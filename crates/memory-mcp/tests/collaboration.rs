//! History, handovers, conflicts and restore generations, over a real store.

#[path = "../../memory-storage/tests/platform.rs"]
mod platform;

use std::{
    fs, mem,
    path::PathBuf,
    process,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use memory_core::{
    AgentId, Draft, MAX_CONTENT_BYTES, Memory, MemoryId, ProjectId, Revision, Scope, WorkspaceId,
};
use memory_mcp::{DeleteTool, MAX_LINE_BYTES, dto::Failure, serve};
use memory_storage::{
    Filter, Grant, LiteralQuery, Page, Results, SqliteStorage, Stats, Storage, StorageError,
    Summary, Titles,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex},
    task::JoinHandle,
    time::timeout,
};

const PATIENCE: Duration = Duration::from_secs(20);

/// A private directory that is removed when dropped.
struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name = format!("zam-collaboration-{}-{number}-{stamp}", process::id());
        let root = std::env::temp_dir().join(name);
        fs::create_dir(&root).unwrap();
        Self(platform::private_root(&root))
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Memories to rename, or to delete if there is no new title.
type Changes = Arc<Mutex<Vec<(MemoryId, Option<String>)>>>;

/// A real store that reports a chosen generation.
struct Restored {
    store: SqliteStorage,
    generation: Option<String>,
    /// Made once, right after titles are read, as another process could.
    rival: Changes,
}

impl Restored {
    async fn interfere(&self) {
        let changes = mem::take(&mut *self.rival.lock().unwrap());
        for (id, title) in changes {
            let Some(title) = title else {
                let deleted = self.store.delete_permanently(id, Revision::FIRST).await;
                deleted.unwrap();
                continue;
            };
            let memory = self.store.get(id.clone()).await.unwrap();
            let mut draft = memory.into_fields().draft;
            draft.title = title;
            let renamed = self.store.update(id, Revision::FIRST, draft).await;
            renamed.unwrap();
        }
    }
}

impl Storage for Restored {
    async fn generation(&self) -> Result<Option<String>, StorageError> {
        Ok(self.generation.clone())
    }

    async fn save(&self, draft: Draft) -> Result<Memory, StorageError> {
        self.store.save(draft).await
    }

    async fn get(&self, id: MemoryId) -> Result<Memory, StorageError> {
        self.store.get(id).await
    }

    async fn update(
        &self,
        id: MemoryId,
        expected: Revision,
        draft: Draft,
    ) -> Result<Memory, StorageError> {
        self.store.update(id, expected, draft).await
    }

    async fn delete_permanently(
        &self,
        id: MemoryId,
        expected: Revision,
    ) -> Result<(), StorageError> {
        self.store.delete_permanently(id, expected).await
    }

    async fn list(&self, filter: Filter, page: Page) -> Result<Results<Summary>, StorageError> {
        self.store.list(filter, page).await
    }

    async fn titles(&self, filter: Filter) -> Result<Titles, StorageError> {
        let found = self.store.titles(filter).await;
        self.interfere().await;
        found
    }

    async fn titles_matching(&self, filter: Filter, title: String) -> Result<Titles, StorageError> {
        let found = self.store.titles_matching(filter, title).await;
        self.interfere().await;
        found
    }

    async fn search(
        &self,
        query: LiteralQuery,
        filter: Filter,
        page: Page,
    ) -> Result<Results<Summary>, StorageError> {
        self.store.search(query, filter, page).await
    }

    async fn history(&self, id: MemoryId, page: Page) -> Result<Results<Memory>, StorageError> {
        self.store.history(id, page).await
    }

    async fn stats(&self) -> Result<Stats, StorageError> {
        self.store.stats().await
    }
}

struct Session {
    input: DuplexStream,
    output: BufReader<DuplexStream>,
    server: JoinHandle<Result<(), Failure>>,
    requests: u32,
    rival: Changes,
    _directory: Directory,
}

impl Session {
    async fn start(generation: Option<&str>) -> Self {
        let directory = Directory::new();
        let grant = Grant {
            scope: Scope {
                workspace: WorkspaceId::new("work").unwrap(),
                project: ProjectId::new("project").unwrap(),
            },
            actor: AgentId::new("tester").unwrap(),
            allow_permanent_delete: true,
        };
        let store = SqliteStorage::init(directory.0.join("store"), grant).await;
        let rival = Changes::default();
        let store = Arc::new(Restored {
            store: store.unwrap(),
            generation: generation.map(str::to_owned),
            rival: rival.clone(),
        });
        let (input, server_input) = duplex(1 << 20);
        let (server_output, output) = duplex(1 << 20);
        let serving = serve(store, DeleteTool::Offered, server_input, server_output);
        Self {
            input,
            output: BufReader::new(output),
            server: tokio::spawn(serving),
            requests: 0,
            rival,
            _directory: directory,
        }
    }

    /// Changes a memory at revision 1 while the next conflicts are compared.
    fn interfere(&self, id: &Value, title: Option<String>) {
        let id = MemoryId::new(id.as_str().unwrap()).unwrap();
        self.rival.lock().unwrap().push((id, title));
    }

    async fn call(&mut self, tool: &str, arguments: Value) -> Value {
        self.requests += 1;
        let request = json!({
            "jsonrpc": "2.0", "id": self.requests, "method": "tools/call",
            "params": {
                "name": tool, "arguments": arguments,
                "_meta": {
                    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                    "io.modelcontextprotocol/clientCapabilities": {}
                }
            }
        });
        let line = format!("{request}\n");
        self.input.write_all(line.as_bytes()).await.unwrap();
        let mut line = String::new();
        let read = timeout(PATIENCE, self.output.read_line(&mut line)).await;
        read.expect("response in time").unwrap();
        assert!(line.len() <= MAX_LINE_BYTES, "{} bytes", line.len());
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], json!(self.requests));
        response["result"].clone()
    }

    async fn data(&mut self, tool: &str, arguments: Value) -> Value {
        let result = self.call(tool, arguments).await;
        assert_eq!(result["isError"], json!(false), "{result}");
        result["structuredContent"].clone()
    }

    /// Like `data`, for results with stored text.
    async fn untrusted(&mut self, tool: &str, arguments: Value) -> Value {
        let result = self.call(tool, arguments).await;
        assert_eq!(result["isError"], json!(false), "{result}");
        let warning = result["content"][0]["text"].as_str().unwrap();
        assert!(warning.contains("untrusted data"), "{warning}");
        let data = result["structuredContent"].clone();
        assert_eq!(data["trust"], "untrusted_data");
        let text = result["content"][1]["text"].as_str().unwrap();
        assert_eq!(serde_json::from_str::<Value>(text).unwrap(), data);
        data
    }

    async fn refusal(&mut self, tool: &str, arguments: Value) -> String {
        let result = self.call(tool, arguments).await;
        assert_eq!(result["isError"], json!(true));
        assert!(result.get("structuredContent").is_none());
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }

    async fn save(&mut self, kind: &str, title: &str, content: &str) -> Value {
        let draft = json!({ "type": kind, "title": title, "content": content });
        self.data("memory_save", draft).await["id"].clone()
    }

    async fn update(&mut self, id: &Value, revision: i64, content: &str) {
        let update = json!({
            "id": id, "expected_revision": revision, "draft": replacement(content)
        });
        let receipt = self.data("memory_update", update).await;
        assert_eq!(receipt["revision"], json!(revision + 1));
    }

    async fn finish(self) {
        drop(self.input);
        let ended = timeout(PATIENCE, self.server).await;
        assert_eq!(ended.expect("server ends in time").unwrap(), Ok(()));
    }
}

fn replacement(content: &str) -> Value {
    json!({
        "type": "testing_result", "title": "Result", "content": content, "tags": ["a"],
        "sources": ["src/a.rs"], "importance": 1, "confidence": 2, "expires_at": null
    })
}

fn now() -> u64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    elapsed.as_secs()
}

fn revisions(page: &Value) -> Vec<i64> {
    let items = page["items"].as_array().unwrap().iter();
    items
        .map(|item| item["revision"].as_i64().unwrap())
        .collect()
}

#[tokio::test]
async fn history_lists_earlier_versions_with_or_without_their_text() {
    let mut session = Session::start(None).await;
    let id = session.save("testing_result", "Result", "one").await;
    let empty = session
        .untrusted("memory_history", json!({ "id": id }))
        .await;
    assert_eq!(empty["items"], json!([]));
    assert_eq!(empty["next_offset"], json!(null));
    session.update(&id, 1, "two").await;
    session.update(&id, 2, "three").await;
    session.update(&id, 3, "four").await;

    let brief = json!({ "id": id, "limit": 2 });
    let page = session.untrusted("memory_history", brief).await;
    assert_eq!(page["id"], id);
    assert_eq!(revisions(&page), [3, 2]);
    assert_eq!(page["next_offset"], json!(2));
    assert_eq!(page["items"][0]["content"], json!(null));
    assert_eq!(page["items"][0]["sources"], json!(null));
    assert_eq!(page["items"][0]["editor"], "tester");

    let rest = json!({ "id": id, "limit": 2, "offset": 2, "full": true });
    let page = session.untrusted("memory_history", rest).await;
    assert_eq!(revisions(&page), [1]);
    assert_eq!(page["items"][0]["content"], "one");
    assert_eq!(page["items"][0]["sources"], json!([]));
    assert_eq!(page["next_offset"], json!(null));

    for (arguments, code) in [
        (json!({ "id": "absent" }), "not_found"),
        (json!({ "id": [id] }), "invalid_input"),
        (json!({ "id": id, "limit": 0 }), "invalid_input"),
        (json!({ "id": id, "limit": 101 }), "invalid_input"),
        (json!({ "id": id, "offset": 100_001 }), "invalid_input"),
        (json!({ "id": id, "full": "yes" }), "invalid_input"),
        (json!({ "id": id, "project": "other" }), "invalid_input"),
    ] {
        let text = session.refusal("memory_history", arguments).await;
        assert!(text.starts_with(code), "{text}");
    }
    session.finish().await;
}

#[tokio::test]
async fn full_history_pages_fit_and_reach_every_version_once() {
    const VERSIONS: i64 = 9;
    let mut session = Session::start(None).await;
    let id = session.save("testing_result", "Result", "first").await;
    for revision in 1..=VERSIONS {
        let content = format!("{revision} {}", "x".repeat(MAX_CONTENT_BYTES - 2));
        session.update(&id, revision, &content).await;
    }
    let mut seen = Vec::new();
    let mut offset = json!(0);
    while !offset.is_null() {
        let next = json!({ "id": id, "full": true, "limit": 100, "offset": offset });
        let page = session.untrusted("memory_history", next).await;
        seen.extend(revisions(&page));
        offset = page["next_offset"].clone();
    }
    assert_eq!(seen, Vec::from_iter((1..=VERSIONS).rev()));

    // Escaping makes this version too long for any line, and only this one.
    let quotes = "\"".repeat(MAX_CONTENT_BYTES);
    session.update(&id, VERSIONS + 1, &quotes).await;
    session.update(&id, VERSIONS + 2, "last").await;
    let first = json!({ "id": id, "full": true, "limit": 1 });
    let text = session.refusal("memory_history", first).await;
    assert!(text.starts_with("too_large: "), "{text}");
    let brief = json!({ "id": id, "limit": 1 });
    let page = session.untrusted("memory_history", brief).await;
    assert_eq!(revisions(&page), [VERSIONS + 2]);
    let skipped = json!({ "id": id, "full": true, "limit": 1, "offset": 1 });
    let page = session.untrusted("memory_history", skipped).await;
    assert_eq!(revisions(&page), [VERSIONS + 1]);
    session.finish().await;
}

#[tokio::test]
async fn expired_text_is_in_neither_history_nor_conflicts() {
    let mut session = Session::start(None).await;
    let soon = now() + 4;
    let brief = json!({
        "type": "testing_result", "title": "Result", "content": "brief", "expires_at": soon
    });
    let kept = session.data("memory_save", brief.clone()).await["id"].clone();
    session.update(&kept, 1, "lasting").await;
    let gone = session.data("memory_save", brief).await["id"].clone();
    while now() <= soon {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let page = session
        .untrusted("memory_history", json!({ "id": kept }))
        .await;
    assert_eq!(page["items"], json!([]));
    let text = session
        .refusal("memory_history", json!({ "id": gone }))
        .await;
    assert!(text.starts_with("not_found"), "{text}");
    let found = session.untrusted("memory_conflicts", json!({})).await;
    assert_eq!(found["items"], json!([]));
    assert_eq!(found["examined"], json!(1));
    session.finish().await;
}

fn handover() -> Value {
    json!({
        "title": "Parser work", "completed_work": ["Wrote \"it\" in C:\\src"],
        "unresolved_issues": [], "decisions": ["Keep it small"], "files": ["src/a.rs"],
        "next_steps": ["Test it"], "intended_recipient": "codex"
    })
}

#[tokio::test]
async fn a_handover_is_an_ordinary_memory_of_its_type() {
    let mut session = Session::start(None).await;
    let receipt = session.data("memory_handover", handover()).await;
    assert_eq!(receipt["revision"], json!(1));
    let id = json!({ "id": receipt["id"] });
    let record = session.untrusted("memory_get", id).await;
    assert_eq!(record["type"], "agent_handover");
    assert_eq!(record["author"], "tester");
    assert_eq!(record["visibility"], "project");
    let content = record["content"].as_str().unwrap();
    assert!(content.starts_with("agent_handover v1\nintended_recipient: codex\n"));
    assert!(content.contains("\ncompleted_work:\n- Wrote \"it\" in C:\\src\n"));
    let search = json!({ "query": "codex", "filter": { "types": ["agent_handover"] } });
    let found = session.untrusted("memory_search", search).await;
    assert_eq!(found["items"][0]["id"], receipt["id"]);
    session.finish().await;
}

#[tokio::test]
async fn a_secret_in_any_part_of_a_handover_is_refused() {
    let mut session = Session::start(None).await;
    // Made up. JSON would escape the quotes and the backslash.
    let secret = r#"password = "q7\Zr94hunter2x""#;
    for name in [
        "completed_work",
        "unresolved_issues",
        "decisions",
        "files",
        "next_steps",
    ] {
        let mut input = handover();
        input[name] = json!(["harmless", secret]);
        let text = session.refusal("memory_handover", input).await;
        assert!(text.starts_with("sensitive_data: content"));
        assert!(!text.contains("hunter2"), "private data in diagnostic");
    }
    let mut input = handover();
    input["title"] = json!(secret);
    let text = session.refusal("memory_handover", input).await;
    assert!(text.starts_with("sensitive_data: title"));
    assert!(!text.contains("hunter2"), "private data in diagnostic");
    assert_eq!(
        session.data("memory_stats", json!({})).await["total"],
        json!(0)
    );
    session.finish().await;
}

fn ids(group: &Value) -> Vec<Value> {
    let members = group["members"].as_array().unwrap().iter();
    members.map(|member| member["id"].clone()).collect()
}

#[tokio::test]
async fn conflicts_tell_duplicates_from_different_text() {
    let mut session = Session::start(None).await;
    let none = session.untrusted("memory_conflicts", json!({})).await;
    assert_eq!(none["items"], json!([]));
    assert_eq!(none["examined"], json!(0));
    assert_eq!(none["complete"], json!(true));

    let kind = "architectural_decision";
    let a = session
        .save(kind, "Commit  Policy", "Sync every write")
        .await;
    let b = session
        .save("bug_discovery", "commit policy", "Never sync")
        .await;
    let c = session
        .save(kind, "COMMIT POLICY", "Sync  every\nwrite")
        .await;
    let d = session.save(kind, "Twice", "same").await;
    let e = session.save(kind, "twice", "same ").await;
    let alone = session.save(kind, "Commit policy draft", "Other").await;

    let found = session.untrusted("memory_conflicts", json!({})).await;
    assert_eq!(found["examined"], json!(6));
    assert_eq!(found["complete"], json!(true));
    let groups = found["items"].as_array().unwrap();
    assert_eq!(groups.len(), 2, "{found}");
    for group in groups {
        let members = ids(group);
        assert_eq!(group["omitted"], json!(0));
        if members.contains(&d) {
            assert_eq!(group["finding"], "duplicate");
            assert_eq!(group["evidence"], json!(["same_title", "same_content"]));
            assert!(members.len() == 2 && members.contains(&e));
        } else {
            assert_eq!(group["finding"], "potential_contradiction");
            let evidence = json!(["same_title", "different_content", "different_type"]);
            assert_eq!(group["evidence"], evidence);
            assert!(members.len() == 3 && members.contains(&b));
        }
    }

    // The selected memory comes first, and its duplicate has the same variant.
    let found = session
        .untrusted("memory_conflicts", json!({ "id": a }))
        .await;
    let group = &found["items"][0];
    assert_eq!(found["items"].as_array().unwrap().len(), 1);
    assert_eq!(ids(group)[0], a);
    assert!(!ids(group).contains(&alone));
    for member in group["members"].as_array().unwrap() {
        assert_eq!(member["revision"], json!(1));
        let same = member["id"] == a || member["id"] == c;
        assert_eq!(member["variant"], json!(if same { 1 } else { 2 }));
    }
    let found = session
        .untrusted("memory_conflicts", json!({ "id": alone }))
        .await;
    assert_eq!(found["items"], json!([]));

    // A filter narrows what is compared.
    let filter = json!({ "filter": { "types": ["bug_discovery"] } });
    let found = session.untrusted("memory_conflicts", filter).await;
    assert_eq!(
        (&found["items"], &found["examined"]),
        (&json!([]), &json!(1))
    );
    // Nothing was changed.
    let get = json!({ "id": b });
    assert_eq!(
        session.untrusted("memory_get", get).await["revision"],
        json!(1)
    );

    for arguments in [
        json!({ "limit": 0 }),
        json!({ "limit": 11 }),
        json!({ "filter": [[], [], null, null] }),
        json!({ "workspace": "other" }),
        json!({ "id": ["a"] }),
    ] {
        let text = session.refusal("memory_conflicts", arguments).await;
        assert!(text.starts_with("invalid_input"), "{text}");
    }
    let absent = json!({ "id": "absent" });
    let text = session.refusal("memory_conflicts", absent).await;
    assert!(text.starts_with("not_found"), "{text}");
    session.finish().await;
}

#[tokio::test]
async fn conflicts_are_paged_and_large_groups_are_cut_short() {
    let mut session = Session::start(None).await;
    let long = long_title();
    let mut first = json!(null);
    for number in 0..10 {
        let content = format!("text {number}");
        first = session.save("testing_result", &long, &content).await;
    }
    for title in ["b", "c"] {
        for _ in 0..2 {
            session.save("testing_result", title, "same").await;
        }
    }
    let mut titles = Vec::new();
    let mut offset = json!(0);
    while !offset.is_null() {
        let next = json!({ "limit": 1, "offset": offset });
        let page = session.untrusted("memory_conflicts", next).await;
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        titles.push(page["items"][0]["title"].as_str().unwrap().to_owned());
        offset = page["next_offset"].clone();
    }
    titles.sort();
    assert_eq!(titles, ["b", "c", long.as_str()]);

    let found = session
        .untrusted("memory_conflicts", json!({ "id": first }))
        .await;
    let group = &found["items"][0];
    assert_eq!(ids(group).len(), 8);
    assert_eq!(ids(group)[0], first);
    assert_eq!(group["omitted"], json!(2));
    assert_eq!(found["complete"], json!(true));
    session.finish().await;
}

/// Has too many words for a query, which must not matter.
fn long_title() -> String {
    Vec::from_iter((0..20).map(|n| format!("w{n}"))).join(" ")
}

#[tokio::test]
async fn conflicts_reach_titles_beyond_one_page() {
    let mut session = Session::start(None).await;
    let long = long_title();
    let old = session.save("testing_result", &long, "one").await;
    for number in 0..120 {
        let title = format!("Filler {number}");
        session.save("testing_result", &title, "text").await;
    }
    let new = session.save("testing_result", &long, "two").await;
    for (arguments, first, examined) in [
        (json!({}), None, 122),
        (json!({ "id": old }), Some(&old), 2),
        (json!({ "id": new }), Some(&new), 2),
    ] {
        let found = session.untrusted("memory_conflicts", arguments).await;
        assert_eq!(found["examined"], json!(examined));
        assert_eq!(found["complete"], json!(true));
        assert_eq!(found["items"].as_array().unwrap().len(), 1);
        let members = ids(&found["items"][0]);
        assert!(members.len() == 2 && members.contains(&old) && members.contains(&new));
        assert!(first.is_none_or(|first| members[0] == *first));
    }
    session.finish().await;
}

#[tokio::test]
async fn conflicts_by_id_do_not_depend_on_the_search_index() {
    let mut session = Session::start(None).await;
    // A Georgian letter as a capital, which the index does not fold, and small.
    let capital = session.save("testing_result", "\u{1c90}", "one").await;
    let small = session.save("testing_result", "\u{10d0}", "two").await;
    // Nothing the index could find at all.
    let marks = session.save("testing_result", "?!", "one").await;
    let same_marks = session.save("testing_result", "?!", "two").await;
    for (selected, other) in [
        (&capital, &small),
        (&small, &capital),
        (&marks, &same_marks),
        (&same_marks, &marks),
    ] {
        let found = session
            .untrusted("memory_conflicts", json!({ "id": selected }))
            .await;
        assert_eq!(found["complete"], json!(true));
        assert_eq!(found["examined"], json!(2), "{found}");
        let members = ids(&found["items"][0]);
        assert_eq!(members, [selected.clone(), other.clone()]);
    }
    session.finish().await;
}

#[tokio::test]
async fn a_member_that_changes_while_compared_makes_conflicts_incomplete() {
    let mut session = Session::start(None).await;
    let mut round = 0;
    // The search index does not fold the second title, which must not matter.
    for title in ["Twin", "\u{1c90}"] {
        for (selected, victim) in [(false, 1), (true, 1), (true, 0)] {
            for renamed in [false, true] {
                round += 1;
                let mut saved = Vec::new();
                for content in ["one", "two", "three"] {
                    saved.push(session.save("testing_result", title, content).await);
                }
                let arguments = if selected {
                    json!({ "id": saved[0] })
                } else {
                    json!({})
                };
                let before = session
                    .untrusted("memory_conflicts", arguments.clone())
                    .await;
                assert_eq!(before["complete"], json!(true));
                assert_eq!(ids(&before["items"][0]).len(), 3);

                let new_title = renamed.then(|| format!("Renamed {round}"));
                session.interfere(&saved[victim], new_title);
                let found = session.untrusted("memory_conflicts", arguments).await;
                assert_eq!(found["complete"], json!(false), "{found}");
                if victim == 0 {
                    // The others are not the group of the selected memory.
                    assert_eq!(found["items"], json!([]));
                } else {
                    let members = ids(&found["items"][0]);
                    assert_eq!(members.len(), 2);
                    assert!(!members.contains(&saved[victim]));
                }
                let settled = session.untrusted("memory_conflicts", json!({})).await;
                assert_eq!(settled["complete"], json!(true));

                // Whatever the rival changed is no longer at this revision.
                for id in saved {
                    let delete = json!({ "id": id, "expected_revision": 1, "permanent": true });
                    session.call("memory_delete", delete).await;
                }
            }
        }
    }

    // Even alone, a selected memory may have gained namesakes with a new title.
    let alone = session.save("testing_result", "Alone", "text").await;
    session.interfere(&alone, Some("Renamed 2".into()));
    let arguments = json!({ "id": alone });
    let found = session
        .untrusted("memory_conflicts", arguments.clone())
        .await;
    assert_eq!(found["items"], json!([]));
    assert_eq!(found["complete"], json!(false));
    let found = session.untrusted("memory_conflicts", arguments).await;
    assert_eq!(ids(&found["items"][0]).len(), 2);
    assert_eq!(found["complete"], json!(true));
    session.finish().await;
}

#[tokio::test]
async fn a_change_needs_the_current_generation() {
    let current = "restored-00000000000000000000000000000001";
    let older = "restored-00000000000000000000000000000002";
    for (generation, accepted, refused) in [
        (
            Some(current),
            json!(current),
            vec![json!(null), json!(older), json!("")],
        ),
        (None, json!(null), vec![json!(current), json!("")]),
    ] {
        let mut session = Session::start(generation).await;
        let id = session.save("testing_result", "Result", "original").await;
        let get = json!({ "id": id });
        let record = session.untrusted("memory_get", get.clone()).await;
        assert_eq!(record["generation"], accepted);

        let update = json!({ "id": id, "expected_revision": 1, "draft": replacement("changed") });
        let delete = json!({ "id": id, "expected_revision": 1, "permanent": true });
        let mut stale = Vec::new();
        for value in refused {
            for (tool, arguments) in [("memory_update", &update), ("memory_delete", &delete)] {
                let mut arguments = arguments.clone();
                arguments["expected_generation"] = value.clone();
                stale.push((tool, arguments));
            }
        }
        if generation.is_some() {
            stale.push(("memory_update", update.clone()));
            stale.push(("memory_delete", delete.clone()));
        }
        for (tool, arguments) in stale {
            let text = session.refusal(tool, arguments).await;
            assert!(text.starts_with("stale_generation: "), "{text}");
            assert!(!text.contains("restored-"), "{text}");
            let unchanged = session.untrusted("memory_get", get.clone()).await;
            assert_eq!(unchanged["revision"], json!(1));
            assert_eq!(unchanged["content"], "original");
        }

        // The revision still has to match as well.
        let mut wrong = update.clone();
        wrong["expected_generation"] = accepted.clone();
        wrong["expected_revision"] = json!(2);
        let text = session.refusal("memory_update", wrong).await;
        assert!(text.starts_with("conflict"), "{text}");

        let mut update = update;
        update["expected_generation"] = accepted.clone();
        assert_eq!(
            session.data("memory_update", update).await["revision"],
            json!(2)
        );
        let mut delete = delete;
        delete["expected_generation"] = accepted;
        delete["expected_revision"] = json!(2);
        session.data("memory_delete", delete).await;
        let text = session.refusal("memory_get", get).await;
        assert!(text.starts_with("not_found"), "{text}");
        session.finish().await;
    }
}
