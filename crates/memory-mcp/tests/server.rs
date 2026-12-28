//! Limits and isolation of the server, using a store whose reads can be held
//! back.

use std::{
    fmt::{Debug, Write as _},
    io::{self, Write as _},
    pin::Pin,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};

use memory_core::{Draft, Memory, MemoryId, Revision};
use memory_mcp::{DeleteTool, MAX_IN_FLIGHT, MAX_LINE_BYTES, dto::Failure, serve, serve_stdio};
use memory_storage::{Filter, LiteralQuery, Page, Results, Stats, Storage, StorageError, Summary};
use serde_json::{Value, json};
use tokio::{
    io::{
        AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadBuf,
        duplex,
    },
    sync::Semaphore,
    task::JoinHandle,
    time::{sleep, timeout},
};
use tracing::{
    Event, Id, Metadata, Subscriber,
    field::{Field, Visit},
    span::{Attributes, Record as SpanRecord},
};

const REQUESTS: usize = 200;
const PATIENCE: Duration = Duration::from_secs(20);

/// Counts reads and holds each one until the gate opens.
struct Gated {
    started: AtomicUsize,
    gate: Semaphore,
}

impl Storage for Gated {
    async fn get(&self, _: MemoryId) -> Result<Memory, StorageError> {
        self.started.fetch_add(1, Ordering::SeqCst);
        let _pass = self.gate.acquire().await;
        Err(StorageError::NotFound)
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

    async fn list(&self, _: Filter, _: Page) -> Result<Results<Summary>, StorageError> {
        Err(StorageError::Internal)
    }

    async fn search(
        &self,
        _: LiteralQuery,
        _: Filter,
        _: Page,
    ) -> Result<Results<Summary>, StorageError> {
        Err(StorageError::Internal)
    }

    async fn history(&self, _: MemoryId, _: Page) -> Result<Results<Memory>, StorageError> {
        Err(StorageError::Internal)
    }

    async fn stats(&self) -> Result<Stats, StorageError> {
        tracing::info!("counting");
        self.started.fetch_add(1, Ordering::SeqCst);
        let _pass = self.gate.acquire().await;
        Ok(Stats {
            total: 0,
            by_kind: vec![],
        })
    }
}

struct Session {
    store: Arc<Gated>,
    input: DuplexStream,
    output: BufReader<DuplexStream>,
    server: JoinHandle<Result<(), Failure>>,
}

fn start(passes: usize, output_bytes: usize) -> Session {
    let store = Arc::new(Gated {
        started: AtomicUsize::new(0),
        gate: Semaphore::new(passes),
    });
    let (input, server_input) = duplex(1 << 20);
    let (server_output, output) = duplex(output_bytes);
    let serving = serve(
        store.clone(),
        DeleteTool::Hidden,
        server_input,
        server_output,
    );
    Session {
        store,
        input,
        output: BufReader::new(output),
        server: tokio::spawn(serving),
    }
}

fn call(id: usize, tool: &str, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0", "id": id, "method": "tools/call",
        "params": {
            "name": tool, "arguments": arguments,
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {}
            }
        }
    })
}

impl Session {
    async fn send(&mut self, message: &Value) {
        let line = format!("{message}\n");
        self.input.write_all(line.as_bytes()).await.unwrap();
    }

    async fn receive(&mut self) -> Value {
        let mut line = String::new();
        let read = timeout(PATIENCE, self.output.read_line(&mut line)).await;
        assert_ne!(
            read.expect("response in time").unwrap(),
            0,
            "unexpected end"
        );
        serde_json::from_str(&line).expect("one JSON document per line")
    }

    /// Wait for real handler activity before testing for a stable count.
    /// On a slow host the server thread may not have started at the first poll.
    async fn started(&self, minimum: usize) -> usize {
        timeout(PATIENCE, async {
            loop {
                let current = self.store.started.load(Ordering::SeqCst);
                if current < minimum {
                    sleep(Duration::from_millis(10)).await;
                    continue;
                }
                sleep(Duration::from_millis(100)).await;
                if self.store.started.load(Ordering::SeqCst) == current {
                    return current;
                }
            }
        })
        .await
        .expect("handler count reaches the minimum and stabilizes")
    }

    async fn finish(self) {
        drop(self.input);
        let ended = timeout(PATIENCE, self.server).await;
        assert_eq!(ended.expect("server ends in time").unwrap(), Ok(()));
    }

    /// Like `finish`, for a session that must not end well. Reads no output.
    async fn fail(self) -> Failure {
        drop(self.input);
        let ended = timeout(PATIENCE, self.server).await;
        ended.expect("server ends in time").unwrap().unwrap_err()
    }
}

fn cancel(id: usize) -> Value {
    json!({
        "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": id }
    })
}

#[tokio::test]
async fn a_flood_waits_instead_of_piling_up() {
    let mut session = start(0, 1 << 20);
    for id in 0..REQUESTS {
        session
            .send(&call(id, "memory_get", json!({ "id": "a" })))
            .await;
    }
    assert_eq!(session.started(MAX_IN_FLIGHT).await, MAX_IN_FLIGHT);

    session.store.gate.add_permits(1);
    let mut answered = [false; REQUESTS];
    for _ in 0..REQUESTS {
        let response = session.receive().await;
        assert_eq!(response["result"]["isError"], json!(true));
        let id = usize::try_from(response["id"].as_u64().unwrap()).unwrap();
        assert!(
            !std::mem::replace(&mut answered[id], true),
            "answered twice"
        );
    }
    session.finish().await;
}

#[tokio::test]
async fn cancelling_does_not_admit_more_work_or_leak_capacity() {
    let mut session = start(0, 1 << 20);
    for id in 0..REQUESTS {
        session
            .send(&call(id, "memory_get", json!({ "id": "a" })))
            .await;
        let cancel = json!({
            "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": id }
        });
        session.send(&cancel).await;
    }
    assert_eq!(session.started(MAX_IN_FLIGHT).await, MAX_IN_FLIGHT);

    // Every cancelled read must return its slot for this to be answered.
    session.store.gate.add_permits(1);
    session
        .send(&call(REQUESTS, "memory_stats", json!({})))
        .await;
    while session.receive().await["id"] != json!(REQUESTS) {}
    session.finish().await;
}

#[tokio::test]
async fn reusing_an_unanswered_id_ends_the_session() {
    let mut session = start(0, 1 << 20);
    let held = call(0, "memory_get", json!({ "id": "a" }));
    session.send(&held).await;
    assert_eq!(session.started(1).await, 1);

    session.send(&held).await;
    session
        .send(&call(1, "memory_get", json!({ "id": "a" })))
        .await;
    assert_eq!(
        session.started(1).await,
        1,
        "nothing after the duplicate runs"
    );

    // The first call still gets its only answer. Then the output ends, although
    // the input is still open.
    session.store.gate.add_permits(1);
    assert_eq!(session.receive().await["id"], json!(0));
    let mut rest = String::new();
    let read = timeout(PATIENCE, session.output.read_line(&mut rest)).await;
    assert_eq!(read.expect("output ends in time").unwrap(), 0, "{rest}");
    session.finish().await;
}

#[tokio::test]
async fn reusing_a_cancelled_id_never_gets_the_old_answer() {
    let mut session = start(0, 1 << 20);
    for id in 0..2 {
        session
            .send(&call(id, "memory_get", json!({ "id": "a" })))
            .await;
    }
    assert_eq!(session.started(2).await, 2);

    let cancel = json!({
        "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 0 }
    });
    session.send(&cancel).await;
    session.send(&call(0, "memory_stats", json!({}))).await;
    let started = session.started(2).await;

    // The gate is fair, so the cancelled read ends first. Its result must not
    // be sent. The unrelated call still gets its answer, then the output ends.
    session.store.gate.add_permits(1);
    let response = session.receive().await;
    assert_eq!(response["id"], json!(1), "{response}");
    let mut rest = String::new();
    let read = timeout(PATIENCE, session.output.read_line(&mut rest)).await;
    assert_eq!(read.expect("output ends in time").unwrap(), 0, "{rest}");
    assert_eq!(started, 2, "the reused ID does not run");
    session.finish().await;
}

#[tokio::test]
async fn unread_responses_stop_new_work() {
    let mut session = start(1, 1024);
    for id in 0..REQUESTS {
        session
            .send(&call(id, "memory_get", json!({ "id": "a" })))
            .await;
    }
    // A few responses fit in the pipe. The rest hold their slots.
    assert!(session.started(1).await < 2 * MAX_IN_FLIGHT);
    for _ in 0..REQUESTS {
        session.receive().await;
    }
    session.finish().await;
}

#[tokio::test]
async fn output_that_is_never_read_does_not_outlive_the_input() {
    let mut session = start(1, 1024);
    for id in 0..REQUESTS {
        session
            .send(&call(id, "memory_get", json!({ "id": "a" })))
            .await;
    }
    // Every slot is held by a response that cannot be written.
    assert!(session.started(1).await < 2 * MAX_IN_FLIGHT);

    drop(session.input);
    let ended = timeout(PATIENCE, session.server).await;
    let failure = ended.expect("server ends in time").unwrap().unwrap_err();
    assert_eq!(failure.code, "io");
}

#[tokio::test]
async fn output_that_is_never_read_ends_a_session_with_open_input() {
    let mut session = start(1, 16);
    session
        .send(&call(0, "memory_get", json!({ "id": "a" })))
        .await;
    let ended = timeout(PATIENCE, session.server).await;
    let failure = ended.expect("server ends in time").unwrap().unwrap_err();
    assert_eq!(failure.code, "io");
}

#[tokio::test]
async fn closed_output_ends_a_session_with_open_input() {
    let Session {
        store,
        mut input,
        output,
        server,
    } = start(1, 1 << 20);
    drop(output);
    let line = format!("{}\n", call(0, "memory_stats", json!({})));
    input.write_all(line.as_bytes()).await.unwrap();

    // Sooner than output that merely waits would end it.
    let ended = timeout(Duration::from_secs(5), server).await;
    let failure = ended.expect("server ends in time").unwrap().unwrap_err();
    assert_eq!(failure.code, "io");
    assert_eq!(store.started.load(Ordering::SeqCst), 1);
    // Nothing is left that could read another request.
    input.write_all(line.as_bytes()).await.unwrap_err();
}

/// The SDK gives up on such a response before its output counts as stalled.
#[tokio::test]
async fn a_response_unwritten_when_the_session_ends_is_a_failure() {
    let mut session = start(1, 16);
    session
        .send(&call(0, "memory_get", json!({ "id": "a" })))
        .await;
    assert_eq!(session.started(1).await, 1);
    assert_eq!(session.fail().await.code, "io");
}

#[tokio::test]
async fn an_operation_unfinished_when_the_session_ends_is_a_failure() {
    let mut session = start(0, 1 << 20);
    // The answer to one request does not make up for the other.
    let mut list = call(1, "", json!({}));
    list["method"] = json!("tools/list");
    session
        .send(&call(0, "memory_get", json!({ "id": "a" })))
        .await;
    session.send(&list).await;
    assert_eq!(session.receive().await["id"], json!(1));
    assert_eq!(session.fail().await.code, "io");
}

#[tokio::test]
async fn a_cancelled_request_is_not_missed_when_the_session_ends() {
    let mut session = start(0, 1 << 20);
    session
        .send(&call(0, "memory_get", json!({ "id": "a" })))
        .await;
    session.send(&cancel(0)).await;
    session.finish().await;
}

/// A request whose line is too long.
fn oversized(id: usize) -> Value {
    let mut request = call(id, "memory_stats", json!({}));
    request["params"]["padding"] = json!(SECRET.repeat(MAX_LINE_BYTES / SECRET.len()));
    request
}

#[tokio::test]
async fn an_oversized_request_is_refused_and_the_session_goes_on() {
    let mut session = start(1, 1 << 20);
    for _ in 0..2 * MAX_IN_FLIGHT {
        session.send(&oversized(0)).await;
        let refusal = session.receive().await;
        assert_eq!(refusal["id"], json!(0));
        assert_eq!(refusal["error"]["code"], json!(-32600));
        assert!(!refusal.to_string().contains(SECRET));
    }
    session.send(&call(0, "memory_stats", json!({}))).await;
    assert_eq!(session.receive().await["result"]["isError"], json!(false));
    session.finish().await;
}

#[tokio::test]
async fn an_oversized_request_cannot_reuse_an_id_either() {
    for cancelled in [false, true] {
        let mut session = start(0, 1 << 20);
        session
            .send(&call(0, "memory_get", json!({ "id": "a" })))
            .await;
        assert_eq!(session.started(1).await, 1);
        if cancelled {
            session.send(&cancel(0)).await;
        }
        session.send(&oversized(0)).await;
        session.send(&call(1, "memory_stats", json!({}))).await;
        assert_eq!(session.started(1).await, 1, "nothing after it runs");

        session.store.gate.add_permits(1);
        if !cancelled {
            let response = session.receive().await;
            assert_eq!(response["id"], json!(0));
            assert!(response.get("error").is_none(), "{response}");
        }
        let mut rest = String::new();
        let read = timeout(PATIENCE, session.output.read_line(&mut rest)).await;
        assert_eq!(read.expect("output ends in time").unwrap(), 0, "{rest}");
        session.finish().await;
    }
}

/// Fails every read.
struct Broken;

impl AsyncRead for Broken {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Poll::Ready(Err(io::Error::other(SECRET)))
    }
}

#[tokio::test]
async fn input_that_fails_is_not_the_end_of_the_input() {
    let request = format!("{}\n", call(0, "memory_stats", json!({})));
    for (sent, answers) in [(String::new(), 0), (request, 1)] {
        let store = Arc::new(Gated {
            started: AtomicUsize::new(0),
            gate: Semaphore::new(1),
        });
        let input = io::Cursor::new(sent).chain(Broken);
        let (server_output, mut output) = duplex(1 << 20);
        let serving = serve(store, DeleteTool::Hidden, input, server_output);
        let ended = timeout(PATIENCE, serving).await;
        let failure = ended.expect("server ends in time").unwrap_err();
        assert_eq!(failure.code, "io");
        assert!(!failure.message.contains(SECRET));

        // What was read before still gets its answer.
        let mut lines = String::new();
        output.read_to_string(&mut lines).await.unwrap();
        assert_eq!(lines.lines().count(), answers, "{lines}");
    }
}

const CHILD: &str = "MEMORY_MCP_TEST_CHILD";

/// Runs itself as a child process, because only a real pipe blocks the thread
/// that writes to standard output.
#[test]
fn unread_standard_output_does_not_keep_the_process_alive() {
    if std::env::var_os(CHILD).is_some() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let store = Arc::new(Gated {
            started: AtomicUsize::new(0),
            gate: Semaphore::new(1),
        });
        let ended = runtime.block_on(serve_stdio(store, DeleteTool::Hidden));
        // Waits for blocked threads, if the session left any in this runtime.
        drop(runtime);
        std::process::exit(if ended.is_err() { 7 } else { 0 });
    }

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "unread_standard_output_does_not_keep_the_process_alive",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // Together the tool lists are larger than a pipe. The input stays open.
    let mut input = child.stdin.take().unwrap();
    for id in 0..MAX_IN_FLIGHT {
        let mut list = call(id, "", json!({}));
        list["method"] = json!("tools/list");
        writeln!(input, "{list}").unwrap();
    }

    let begun = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if begun.elapsed() > PATIENCE {
            child.kill().unwrap();
            child.wait().unwrap();
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(status.expect("process ends in time").code(), Some(7));
}

/// Stands for text that must not be logged.
const SECRET: &str = "hunter2";

/// Keeps the text of every span and event of the process.
struct Capture(Arc<Mutex<String>>);

impl Capture {
    fn write(&self, record: impl FnOnce(&mut dyn Visit)) {
        struct Text<'a>(&'a mut String);
        impl Visit for Text<'_> {
            fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
                writeln!(self.0, "{field}={value:?}").unwrap();
            }
        }
        record(&mut Text(&mut self.0.lock().unwrap()));
    }
}

impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, span: &Attributes<'_>) -> Id {
        self.write(|text| span.record(text));
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, values: &SpanRecord<'_>) {
        self.write(|text| values.record(text));
    }

    fn event(&self, event: &Event<'_>) {
        self.write(|text| event.record(text));
    }

    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

const SUBSCRIBER_CHILD: &str = "MEMORY_MCP_TEST_SUBSCRIBER_CHILD";

/// Neither success of the test harness, which it also reports if it runs no
/// test at all, nor its code for a failed test.
const ALL_ASSERTED: i32 = 7;

/// Runs itself as a child process, because the subscriber and what `tracing`
/// remembers about each place that logs are shared with all other tests.
#[test]
fn messages_never_reach_the_subscriber_of_the_process() {
    if std::env::var_os(SUBSCRIBER_CHILD).is_some() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(log_a_session());
        std::process::exit(ALL_ASSERTED);
    }

    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "messages_never_reach_the_subscriber_of_the_process",
            "--nocapture",
        ])
        .env(SUBSCRIBER_CHILD, "1")
        .output()
        .unwrap();
    assert_eq!(
        child.status.code(),
        Some(ALL_ASSERTED),
        "{}{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
}

/// Needs a process of its own.
async fn log_a_session() {
    let log = Arc::new(Mutex::new(String::new()));
    tracing::subscriber::set_global_default(Capture(log.clone())).unwrap();

    let mut session = start(1, 1 << 20);
    for line in [
        // Not JSON, not a message, a foreign notification and an early one.
        format!("{{ {SECRET}"),
        json!({ "jsonrpc": "2.0", "id": { SECRET: 1 }, "method": SECRET }).to_string(),
        json!({ "jsonrpc": "2.0", "method": SECRET, "params": [SECRET] }).to_string(),
        json!({
            "jsonrpc": "2.0", "method": "notifications/cancelled",
            "params": { "requestId": SECRET, "reason": SECRET }
        })
        .to_string(),
        json!({
            "jsonrpc": "2.0", "id": 0, "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": { "name": SECRET, "version": SECRET }
            }
        })
        .to_string(),
        // The same again once the session has begun.
        format!("{{ {SECRET}"),
        json!({ "jsonrpc": "2.0", "id": { SECRET: 1 }, "method": SECRET }).to_string(),
        call(1, SECRET, json!({ "id": SECRET })).to_string(),
        call(2, "memory_get", json!({ "id": SECRET })).to_string(),
    ] {
        session.input.write_all(line.as_bytes()).await.unwrap();
        session.input.write_all(b"\n").await.unwrap();
    }
    session.send(&call(3, "memory_stats", json!({}))).await;
    while session.receive().await["id"] != json!(3) {}
    session.finish().await;
    tracing::info!("after the session");

    // Copied, so that a failure here does not poison the lock of the subscriber.
    let log = log.lock().unwrap().clone();
    let leak = log.lines().find(|line| line.contains(SECRET));
    assert_eq!(leak, None);
    // Everything else is still logged, also by the store during a session.
    assert!(log.contains("counting"));
    assert!(log.contains("after the session"));
}

/// Dropping the future must stop the session and release the store.
#[tokio::test]
async fn an_abandoned_session_ends() {
    let mut session = start(0, 1 << 20);
    session
        .send(&call(0, "memory_get", json!({ "id": "a" })))
        .await;
    assert_eq!(session.started(1).await, 1);

    session.server.abort();
    let mut rest = String::new();
    let read = timeout(PATIENCE, session.output.read_line(&mut rest)).await;
    assert_eq!(read.expect("output ends in time").unwrap(), 0, "{rest}");
    let released = async {
        while Arc::strong_count(&session.store) > 1 {
            sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(PATIENCE, released).await.expect("store released");
}
