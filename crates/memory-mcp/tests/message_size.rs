//! Every response line stays within the documented limit, whatever is stored and
//! whatever ID the client chose.

use std::{sync::Arc, time::Duration};

use memory_core::{
    AgentId, Draft, MAX_CONTENT_BYTES, MAX_TAG_BYTES, MAX_TAGS, MAX_TITLE_BYTES, Memory, MemoryId,
    MemoryKind, ProjectId, Revision, Scope, Timestamp, WorkspaceId,
};
use memory_mcp::{DeleteTool, MAX_LINE_BYTES, dto::Failure, serve};
use memory_search::MAX_LIST_OFFSET;
use memory_storage::{Filter, LiteralQuery, Page, Results, Stats, Storage, StorageError, Summary};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex},
    task::JoinHandle,
    time::timeout,
};

const PATIENCE: Duration = Duration::from_secs(20);
const ITEMS: u32 = 100;

/// Holds memories that differ only in their ID, each with as many versions.
struct Shelf {
    items: u32,
    title: String,
    content: String,
}

impl Shelf {
    fn select<T>(&self, page: Page, item: impl Fn(u32) -> T) -> Results<T> {
        let end = self.items.min(page.offset() + page.limit());
        let more = end < self.items;
        Results {
            items: (page.offset()..end).map(item).collect(),
            next_offset: (more && end <= MAX_LIST_OFFSET).then_some(end),
            truncated: more && end > MAX_LIST_OFFSET,
        }
    }

    fn page(&self, page: Page) -> Results<Summary> {
        let time = Timestamp::from_unix_seconds(1).unwrap();
        let agent = AgentId::new("agent").unwrap();
        let summary = |n| Summary {
            id: MemoryId::new(&format!("id-{n}")).unwrap(),
            revision: Revision::FIRST,
            kind: MemoryKind::TaskProgress,
            title: self.title.clone(),
            tags: vec![],
            importance: 0,
            confidence: 0,
            author: agent.clone(),
            last_editor: agent.clone(),
            created_at: time,
            updated_at: time,
            expires_at: None,
        };
        self.select(page, summary)
    }

    fn memory(&self, id: MemoryId) -> Memory {
        let scope = Scope {
            workspace: WorkspaceId::new("w").unwrap(),
            project: ProjectId::new("p").unwrap(),
        };
        let draft = Draft {
            kind: MemoryKind::TaskProgress,
            title: "t".into(),
            content: self.content.clone(),
            tags: vec![],
            sources: vec![],
            importance: 0,
            confidence: 0,
            expires_at: None,
        };
        let author = AgentId::new("agent").unwrap();
        let time = Timestamp::from_unix_seconds(1).unwrap();
        Memory::create(id, scope, author, time, draft).unwrap()
    }
}

impl Storage for Shelf {
    async fn get(&self, id: MemoryId) -> Result<Memory, StorageError> {
        Ok(self.memory(id))
    }

    async fn save(&self, _: Draft) -> Result<Memory, StorageError> {
        Err(StorageError::Internal)
    }

    async fn update(&self, _: MemoryId, _: Revision, _: Draft) -> Result<Memory, StorageError> {
        Err(StorageError::Internal)
    }

    async fn delete_permanently(&self, _: MemoryId, _: Revision) -> Result<(), StorageError> {
        Err(StorageError::Internal)
    }

    async fn list(&self, _: Filter, page: Page) -> Result<Results<Summary>, StorageError> {
        Ok(self.page(page))
    }

    async fn search(
        &self,
        _: LiteralQuery,
        _: Filter,
        page: Page,
    ) -> Result<Results<Summary>, StorageError> {
        Ok(self.page(page))
    }

    async fn history(&self, id: MemoryId, page: Page) -> Result<Results<Memory>, StorageError> {
        Ok(self.select(page, |_| self.memory(id.clone())))
    }

    async fn stats(&self) -> Result<Stats, StorageError> {
        Err(StorageError::Internal)
    }
}

struct Session {
    input: DuplexStream,
    output: BufReader<DuplexStream>,
    server: JoinHandle<Result<(), Failure>>,
}

impl Session {
    fn start(title: &str, content: &str) -> Self {
        Self::holding(ITEMS, title, content)
    }

    fn holding(items: u32, title: &str, content: &str) -> Self {
        let store = Arc::new(Shelf {
            items,
            title: title.into(),
            content: content.into(),
        });
        let (input, server_input) = duplex(1 << 20);
        let (server_output, output) = duplex(1 << 20);
        let serving = serve(store, DeleteTool::Hidden, server_input, server_output);
        Self {
            input,
            output: BufReader::new(output),
            server: tokio::spawn(serving),
        }
    }

    /// Returns the response and the length of its line.
    async fn request(&mut self, id: &Value, method: &str, mut params: Value) -> (Value, usize) {
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {}
        });
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let line = format!("{request}\n");
        assert!(line.len() <= MAX_LINE_BYTES, "the request itself fits");
        self.input.write_all(line.as_bytes()).await.unwrap();

        let mut line = String::new();
        let read = timeout(PATIENCE, self.output.read_line(&mut line)).await;
        read.expect("response in time").unwrap();
        assert!(line.len() <= MAX_LINE_BYTES, "{} bytes", line.len());
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], *id);
        (response, line.len())
    }

    async fn call(&mut self, id: &Value, tool: &str, arguments: Value) -> (Value, usize) {
        let params = json!({ "name": tool, "arguments": arguments });
        let (response, length) = self.request(id, "tools/call", params).await;
        (response["result"].clone(), length)
    }

    async fn finish(self) {
        drop(self.input);
        let ended = timeout(PATIENCE, self.server).await;
        assert_eq!(ended.expect("server ends in time").unwrap(), Ok(()));
    }
}

/// An ID whose encoding, with its quotes, takes `length` bytes.
fn long_id(tag: usize, length: usize) -> Value {
    let width = length - 2;
    json!(format!("{tag:0width$}"))
}

fn assert_too_large(result: &Value) {
    assert_eq!(result["isError"], json!(true));
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("too_large: "), "{text}");
    assert!(result.get("structuredContent").is_none());
}

#[tokio::test]
async fn pages_fit_and_lead_to_every_item_once() {
    for title in [
        "x".repeat(MAX_TITLE_BYTES),
        // Escaped once in the structured content and twice in the text.
        "\"".repeat(MAX_TITLE_BYTES),
        "\u{e9}".repeat(MAX_TITLE_BYTES / 2),
    ] {
        for id_length in [5, 30_000] {
            let mut session = Session::start(&title, "c");
            for (tool, query) in [("memory_list", None), ("memory_search", Some("x"))] {
                let mut seen = Vec::new();
                let mut offset = json!(0);
                while !offset.is_null() {
                    let mut arguments = json!({ "limit": ITEMS, "offset": offset });
                    if let Some(query) = query {
                        arguments["query"] = json!(query);
                    }
                    // Every request needs an ID of its own.
                    let tag = seen.len() + usize::from(query.is_some());
                    let id = long_id(tag, id_length);
                    let (result, length) = session.call(&id, tool, arguments).await;
                    assert_eq!(result["isError"], json!(false), "{result}");
                    let page = &result["structuredContent"];
                    let text = result["content"][1]["text"].as_str().unwrap();
                    assert_eq!(serde_json::from_str::<Value>(text).unwrap(), *page);

                    let items = page["items"].as_array().unwrap();
                    assert!(!items.is_empty());
                    seen.extend(items.iter().map(|item| item["id"].clone()));
                    offset = page["next_offset"].clone();
                    if !offset.is_null() {
                        assert_eq!(offset, json!(seen.len()));
                        // One more item would not have fitted.
                        let item = serde_json::to_string(&items[0]).unwrap();
                        let cost = item.len() + serde_json::to_string(&item).unwrap().len();
                        assert!(length + cost + 32 > MAX_LINE_BYTES, "{length} + {cost}");
                    }
                }
                let all: Vec<_> = (0..ITEMS).map(|n| json!(format!("id-{n}"))).collect();
                assert_eq!(seen, all);
            }
            session.finish().await;
        }
    }
}

#[tokio::test]
async fn pages_that_end_early_at_the_largest_offset_say_so() {
    // One full page starts at the largest offset, if its items fit.
    let total = MAX_LIST_OFFSET + ITEMS;
    let list = |offset: u32| ("memory_list", json!({ "limit": ITEMS, "offset": offset }));
    // Complete versions come in pages of at most 16.
    let versions = |offset: u32, full: bool| {
        let input = json!({ "id": "a", "full": full, "limit": ITEMS, "offset": offset });
        ("memory_history", input)
    };
    let history = |offset| versions(offset, true);

    let mut session = Session::holding(total, "t", "c");
    for (id, (tool, input), truncated) in [
        (0, list(MAX_LIST_OFFSET), false),
        (1, list(MAX_LIST_OFFSET - 1), true),
        (2, versions(MAX_LIST_OFFSET, false), false),
        (3, history(MAX_LIST_OFFSET), true),
    ] {
        let (result, _) = session.call(&json!(id), tool, input).await;
        let page = &result["structuredContent"];
        assert_eq!(page["next_offset"], json!(null), "{tool} {id}");
        assert_eq!(page["truncated"], json!(truncated), "{tool} {id}");
    }
    session.finish().await;

    let title = "\"".repeat(MAX_TITLE_BYTES);
    let content = "x".repeat(MAX_CONTENT_BYTES / 2);
    let mut session = Session::holding(total, &title, &content);
    for (id, (tool, input), limit) in [
        (0, list(MAX_LIST_OFFSET), 100),
        (1, history(MAX_LIST_OFFSET), 16),
    ] {
        let (result, _) = session.call(&json!(id), tool, input).await;
        let page = &result["structuredContent"];
        assert!((1..limit).contains(&page["items"].as_array().unwrap().len()));
        assert_eq!(page["next_offset"], json!(null), "{tool}");
        assert_eq!(page["truncated"], json!(true), "{tool}");
    }
    // The store cannot continue these pages, but they end early enough.
    for (id, (tool, input), offset) in [
        (2, list(MAX_LIST_OFFSET - 99), MAX_LIST_OFFSET - 99),
        (3, history(MAX_LIST_OFFSET - 15), MAX_LIST_OFFSET - 15),
    ] {
        let (result, _) = session.call(&json!(id), tool, input).await;
        let page = &result["structuredContent"];
        let kept = page["items"].as_array().unwrap().len();
        assert_eq!(page["next_offset"], json!(offset as usize + kept), "{tool}");
        assert_eq!(page["truncated"], json!(false), "{tool}");
    }
    session.finish().await;
}

#[tokio::test]
async fn a_record_that_cannot_fit_is_refused_and_the_session_goes_on() {
    let plain = "x".repeat(MAX_CONTENT_BYTES);
    let mut session = Session::start("t", &plain);
    let (result, _) = session
        .call(&json!(0), "memory_get", json!({ "id": "a" }))
        .await;
    assert_eq!(result["structuredContent"]["content"], json!(plain));
    // The same record next to an ID that takes the room it needs.
    let (result, _) = session
        .call(&long_id(1, 40_000), "memory_get", json!({ "id": "a" }))
        .await;
    assert_too_large(&result);
    session.finish().await;

    let mut session = Session::start("t", &"\"".repeat(MAX_CONTENT_BYTES));
    for id in 0..2 {
        let (result, _) = session
            .call(&json!(id), "memory_get", json!({ "id": "a" }))
            .await;
        assert_too_large(&result);
    }
    session.finish().await;
}

#[tokio::test]
async fn a_page_without_room_for_one_item_is_refused() {
    // Stands for the longest title together with all the tags a memory may have.
    let title = "\"".repeat(MAX_TITLE_BYTES + MAX_TAGS * MAX_TAG_BYTES);
    let mut session = Session::start(&title, "c");
    let id = long_id(0, 61_400);
    let (result, _) = session
        .call(&id, "memory_list", json!({ "limit": ITEMS }))
        .await;
    assert_too_large(&result);
    session.finish().await;
}

#[tokio::test]
async fn a_tool_list_without_room_becomes_a_protocol_error() {
    let mut session = Session::start("t", "c");
    let (response, length) = session.request(&json!(0), "tools/list", json!({})).await;
    let tools = response["result"]["tools"].as_array().unwrap();
    let names = Vec::from_iter(tools.iter().map(|tool| tool["name"].as_str().unwrap()));
    assert_eq!(
        names,
        [
            "memory_save",
            "memory_get",
            "memory_update",
            "memory_search",
            "memory_list",
            "memory_stats",
            "memory_history",
            "memory_handover",
            "memory_conflicts"
        ]
    );
    assert!(length < MAX_LINE_BYTES / 2, "{length} bytes");
    let (response, _) = session
        .request(&long_id(1, 61_000), "tools/list", json!({}))
        .await;
    assert!(response["error"]["message"].is_string());
    assert!(response.get("result").is_none());
    session.finish().await;
}
