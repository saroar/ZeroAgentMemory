//! Bounded stdio framing around the SDK transport.
//!
//! The SDK starts one task per request and does not limit them. This wrapper
//! stops reading input while [`MAX_IN_FLIGHT`] requests are unfinished. A
//! request stays unfinished until its handler has ended and its response has
//! been written, so neither a flood nor a peer that stops reading grows memory.
//! A peer that stops reading for too long ends the session, even while no input
//! is read, because the end of the input could not be noticed then. So does a
//! failed write, because the peer could not see the outcome of further work.
//!
//! Reusing the ID of a cancelled request, or of one whose response is not yet
//! written, ends the session. So does an ID that leaves no room for a response,
//! and cancelling more requests than can be remembered. A request that is too
//! long to read follows the same rules, and is refused if its ID can be found.
//!
//! It also rewrites outgoing protocol errors, because the SDK may quote the
//! rejected input in them, and replaces responses that exceed
//! [`MAX_LINE_BYTES`].

use std::{
    collections::{HashMap, HashSet},
    future::Future,
    io,
    pin::Pin,
    sync::{
        Arc, Weak,
        atomic::{AtomicUsize, Ordering},
    },
};

use rmcp::{
    RoleServer,
    model::{
        ClientJsonRpcMessage, ClientNotification, ErrorCode, ErrorData, GetExtensions,
        JsonRpcMessage, RequestId, ServerJsonRpcMessage,
    },
    transport::{Transport, async_rw::AsyncRwTransport},
};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{OwnedSemaphorePermit, Semaphore, watch},
};

use crate::{input::Input, output::Output};

/// Longest line in bytes in either direction, including the newline.
pub const MAX_LINE_BYTES: usize = 65_536;
/// Longest accepted request ID, as encoded in JSON. The rest of a line has room
/// for every response of fixed size, such as an error or a write receipt.
const MAX_ID_BYTES: usize = MAX_LINE_BYTES - 4096;
/// Most requests that may be unfinished at once.
pub const MAX_IN_FLIGHT: usize = 16;
/// Most cancelled request IDs remembered in one session.
const MAX_CANCELLED_IDS: usize = 1024;
/// Most bytes those IDs may take together.
const MAX_CANCELLED_BYTES: usize = 1 << 20;

/// Prefix of the SDK error that lists missing metadata keys. The keys are
/// constants of the SDK, never input.
const MISSING_META: &str = "request _meta is missing or has malformed required fields: ";

/// Returns how many bytes the JSON encoding takes, without storing it.
pub(crate) fn encoded_len(value: &impl Serialize) -> usize {
    struct Counter(usize);
    impl io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    // What cannot be encoded fits nowhere.
    serde_json::to_writer(&mut counter, value).map_or(usize::MAX, |()| counter.0)
}

/// Held by both the handler and the pending response. Released when both have
/// dropped it.
#[derive(Clone)]
struct Slot {
    _permit: Arc<OwnedSemaphorePermit>,
}

/// IDs of requests cancelled before they were answered. Kept for the whole
/// session, because the transport cannot see when the SDK drops a late result.
#[derive(Default)]
struct CancelledIds {
    ids: HashSet<RequestId>,
    bytes: usize,
}

impl CancelledIds {
    /// Returns `false` and changes nothing if the ID does not fit the limits.
    fn remember(&mut self, id: RequestId) -> bool {
        let size = match &id {
            RequestId::Number(_) => size_of::<i64>(),
            RequestId::String(text) => text.len(),
        };
        if self.ids.len() >= MAX_CANCELLED_IDS || size > MAX_CANCELLED_BYTES - self.bytes {
            return false;
        }
        self.bytes += size;
        self.ids.insert(id);
        true
    }
}

pub(crate) struct BoundedTransport<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> {
    inner: AsyncRwTransport<RoleServer, Input<R>, Output<W>>,
    slots: Arc<Semaphore>,
    /// Acquired before reading. Kept across cancelled `receive` calls.
    next: Option<OwnedSemaphorePermit>,
    unanswered: HashMap<RequestId, Slot>,
    /// Responses handed to the SDK. Each pending write owns the other end and
    /// drops it when it ends. Writes hold slots, which bounds this map.
    writing: HashMap<RequestId, Weak<()>>,
    /// Never overlaps `unanswered`.
    cancelled: CancelledIds,
    /// Requests rejected before decoding by the SDK.
    refused: crate::input::Refusals,
    /// The answer to a rejected request. Kept across cancelled `receive`
    /// calls. Nothing else is read until it is written.
    refusal: Option<Pin<Box<dyn Future<Output = io::Result<()>> + Send>>>,
    monitor: Monitor,
}

/// Tells how a session went, because the SDK only logs its problems.
#[derive(Clone)]
pub(crate) struct Monitor {
    stalled: watch::Receiver<bool>,
    unreadable: watch::Receiver<bool>,
    /// Admitted requests that were neither cancelled nor answered completely.
    /// A response that the SDK drops or cannot write stays counted.
    owed: Arc<AtomicUsize>,
}

impl Monitor {
    /// Whether output failed or stalled.
    pub(crate) fn stalled(&self) -> bool {
        *self.stalled.borrow()
    }

    /// Whether the input failed instead of ending.
    pub(crate) fn unreadable(&self) -> bool {
        *self.unreadable.borrow()
    }

    /// Whether a response is missing. Final once the session has ended.
    pub(crate) fn owes_responses(&self) -> bool {
        self.owed.load(Ordering::Relaxed) > 0
    }
}

impl<R, W> BoundedTransport<R, W>
where
    R: AsyncRead + Send + Unpin,
    W: AsyncWrite + Send + Unpin + 'static,
{
    pub(crate) fn new(read: R, write: W) -> Self {
        let (input, signals) = Input::new(read);
        let (output, stalled) = Output::new(write);
        Self {
            inner: AsyncRwTransport::new_server(input, output).with_max_line_length(MAX_LINE_BYTES),
            slots: Arc::new(Semaphore::new(MAX_IN_FLIGHT)),
            next: None,
            unanswered: HashMap::new(),
            writing: HashMap::new(),
            cancelled: CancelledIds::default(),
            refused: signals.refused,
            refusal: None,
            monitor: Monitor {
                stalled,
                unreadable: signals.failed,
                owed: Arc::default(),
            },
        }
    }

    pub(crate) fn monitor(&self) -> Monitor {
        self.monitor.clone()
    }

    /// Whether a new request may use this ID.
    fn admits(&mut self, id: &RequestId) -> bool {
        self.forget_written();
        // Answers are matched by ID alone, so a second request with the ID of
        // an unanswered one would take over its slot and its answer. A
        // cancelled one is never answered, but its handler may still produce a
        // result.
        !self.unanswered.contains_key(id)
            && !self.writing.contains_key(id)
            && !self.cancelled.ids.contains(id)
            && encoded_len(id) <= MAX_ID_BYTES
    }

    fn forget_written(&mut self) {
        self.writing.retain(|_, write| write.strong_count() > 0);
    }

    /// Turns the request's reservation into one that lasts until both returned
    /// values are dropped. Returns `None` if the request is unknown.
    fn begin_writing(&mut self, id: &RequestId) -> Option<(Slot, Arc<()>)> {
        self.forget_written();
        let (id, slot) = self.unanswered.remove_entry(id)?;
        let write = Arc::new(());
        self.writing.insert(id, Arc::downgrade(&write));
        Some((slot, write))
    }

    /// Reserves the ID and the acquired slot for a request, which is then owed a
    /// response. Ends the input and returns `None` if the ID cannot be used.
    fn admit(&mut self, id: &RequestId) -> Option<Slot> {
        if !self.admits(id) {
            self.end_input();
            return None;
        }
        let slot = Slot {
            _permit: Arc::new(self.next.take()?),
        };
        self.unanswered.insert(id.clone(), slot.clone());
        self.monitor.owed.fetch_add(1, Ordering::Relaxed);
        Some(slot)
    }

    /// Only a well-formed ID can reserve a slot in the response map.
    /// Parse errors keep the next read's permit until their write completes.
    fn refuse(&mut self, id: Option<RequestId>) -> Option<()> {
        let error = if let Some(id) = &id {
            self.admit(id)?;
            ErrorData::invalid_request("Invalid request", None)
        } else {
            ErrorData::parse_error("Parse error", None)
        };
        let refusal = self.send(JsonRpcMessage::error(error, id));
        self.refusal = Some(Box::pin(refusal));
        Some(())
    }

    /// Makes every later `receive` return `None`. Responses can still be sent.
    fn end_input(&mut self) {
        self.next = None;
        self.slots.close();
    }

    async fn next_message(&mut self) -> Option<ClientJsonRpcMessage> {
        loop {
            if let Some(refusal) = &mut self.refusal {
                let written = refusal.await;
                self.refusal = None;
                written.ok()?;
            }
            if self.next.is_none() {
                self.next = Some(self.slots.clone().acquire_owned().await.ok()?);
            }
            let mut message = tokio::select! {
                biased;
                Some(id) = self.refused.recv() => {
                    self.refuse(id)?;
                    continue;
                }
                message = self.inner.receive() => message?,
            };
            match &mut message {
                JsonRpcMessage::Request(request) => {
                    let slot = self.admit(&request.id)?;
                    request.request.extensions_mut().insert(slot);
                    return Some(message);
                }
                JsonRpcMessage::Notification(notification) => match &notification.notification {
                    ClientNotification::CancelledNotification(cancelled) => {
                        // The SDK never answers a cancelled request. The slot
                        // stays taken until its handler ends. If the ID cannot
                        // be remembered, this is the last message read.
                        if let Some(id) = &cancelled.params.request_id
                            && let Some((id, _slot)) = self.unanswered.remove_entry(id)
                        {
                            self.monitor.owed.fetch_sub(1, Ordering::Relaxed);
                            if !self.cancelled.remember(id) {
                                self.end_input();
                            }
                        }
                        return Some(message);
                    }
                    ClientNotification::InitializedNotification(_) => return Some(message),
                    _ => {}
                },
                // This server sends no requests, so no answer is expected.
                JsonRpcMessage::Response(_) | JsonRpcMessage::Error(_) => {}
            }
        }
    }
}

impl<R, W> Transport<RoleServer> for BoundedTransport<R, W>
where
    R: AsyncRead + Send + Unpin,
    W: AsyncWrite + Send + Unpin + 'static,
{
    type Error = io::Error;

    fn send(
        &mut self,
        mut message: ServerJsonRpcMessage,
    ) -> impl Future<Output = io::Result<()>> + Send + 'static {
        let id = match &mut message {
            JsonRpcMessage::Response(response) => Some(response.id.clone()),
            JsonRpcMessage::Error(error) => {
                error.error = sanitize(&error.error);
                error.id.clone()
            }
            _ => None,
        };
        let reserved = id.as_ref().and_then(|id| self.begin_writing(id));
        // The newline counts too. Tools keep their results short enough, so
        // this only catches other responses next to a very long ID.
        if encoded_len(&message) >= MAX_LINE_BYTES {
            let error = ErrorData::internal_error("Response too large", None);
            message = JsonRpcMessage::error(error, id);
        }
        let sending = self.inner.send(message);
        let owed = self.monitor.owed.clone();
        async move {
            let result = sending.await;
            // Not reached if the SDK gives up on the write.
            if reserved.is_some() && result.is_ok() {
                owed.fetch_sub(1, Ordering::Relaxed);
            }
            drop(reserved);
            result
        }
    }

    async fn receive(&mut self) -> Option<ClientJsonRpcMessage> {
        let mut stalled = self.monitor.stalled.clone();
        tokio::select! {
            biased;
            _ = stalled.wait_for(|stalled| *stalled) => None,
            message = self.next_message() => message,
        }
    }

    async fn close(&mut self) -> io::Result<()> {
        self.inner.close().await
    }
}

/// Keeps the code and replaces any text that could quote the input.
fn sanitize(error: &ErrorData) -> ErrorData {
    let message = match error.code {
        ErrorCode::UNSUPPORTED_PROTOCOL_VERSION => "Unsupported protocol version",
        ErrorCode::PARSE_ERROR => "Parse error",
        ErrorCode::INVALID_REQUEST => "Invalid request",
        ErrorCode::METHOD_NOT_FOUND => "Method not found",
        ErrorCode::INVALID_PARAMS => {
            if error.message.starts_with(MISSING_META) || error.message == crate::UNKNOWN_TOOL {
                return ErrorData::new(error.code, error.message.clone(), None);
            }
            "Invalid params"
        }
        _ => "Internal error",
    };
    let data = (error.code == ErrorCode::UNSUPPORTED_PROTOCOL_VERSION)
        .then(|| version_data(error.data.as_ref()));
    ErrorData::new(error.code, message, data)
}

/// The protocol requires repeating the requested version. Repeat it only if it
/// looks like one.
fn version_data(data: Option<&Value>) -> Value {
    let field = |name| data.and_then(|data| data.get(name));
    let requested = field("requested")
        .and_then(Value::as_str)
        .filter(|text| text.len() == 10 && text.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
        .unwrap_or("unrecognized");
    json!({ "requested": requested, "supported": field("supported") })
}

#[cfg(test)]
mod tests {
    use rmcp::model::{CallToolResult, ContentBlock, ServerResult};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex};

    use super::*;

    struct Peer {
        input: DuplexStream,
        output: DuplexStream,
        transport: BoundedTransport<DuplexStream, DuplexStream>,
    }

    impl Peer {
        fn new() -> Self {
            Self::with_output(MAX_LINE_BYTES)
        }

        /// Unread output waits once it exceeds `bytes`.
        fn with_output(bytes: usize) -> Self {
            let (input, read) = duplex(2 * MAX_LINE_BYTES);
            let (write, output) = duplex(bytes);
            Self {
                input,
                output,
                transport: BoundedTransport::new(read, write),
            }
        }

        /// Whether the transport passes the message on.
        async fn accepts(&mut self, message: Value) -> bool {
            let line = format!("{message}\n");
            self.input.write_all(line.as_bytes()).await.unwrap();
            self.transport.receive().await.is_some()
        }

        async fn accepts_request(&mut self, id: &Value) -> bool {
            self.accepts(json!({ "jsonrpc": "2.0", "id": id, "method": "ping" }))
                .await
        }

        async fn accepts_cancel(&mut self, id: &Value) -> bool {
            self.accepts(json!({
                "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": id }
            }))
            .await
        }

        /// Checks that `fitting` cancellations keep the session open and that
        /// one more is passed on but ends the input.
        async fn fills_up_after(mut self, fitting: usize, id: impl Fn(usize) -> Value) {
            for n in 0..=fitting {
                assert!(self.accepts_request(&id(n)).await, "request {n}");
                assert!(self.accepts_cancel(&id(n)).await, "cancellation {n}");
            }
            assert!(!self.accepts_request(&json!("new")).await);
            assert_eq!(self.transport.cancelled.ids.len(), fitting);
            assert!(self.transport.cancelled.bytes <= MAX_CANCELLED_BYTES);
        }
    }

    #[tokio::test]
    async fn cancelled_ids_are_limited_in_number() {
        Peer::new()
            .fills_up_after(MAX_CANCELLED_IDS, |n| json!(n))
            .await;
    }

    #[tokio::test]
    async fn cancelled_ids_are_limited_in_bytes() {
        const LENGTH: usize = 60_000;
        Peer::new()
            .fills_up_after(MAX_CANCELLED_BYTES / LENGTH, |n| {
                json!(format!("{n:0LENGTH$}"))
            })
            .await;
    }

    #[tokio::test]
    async fn only_unanswered_requests_are_remembered_as_cancelled() {
        let mut peer = Peer::new();
        let id = json!(0);
        assert!(peer.accepts_request(&id).await);
        let answer = ServerJsonRpcMessage::error(
            ErrorData::internal_error("", None),
            Some(RequestId::Number(0)),
        );
        peer.transport.send(answer).await.unwrap();

        // Too late for the answered request, and unknown for all others.
        for n in 0..=MAX_CANCELLED_IDS {
            assert!(peer.accepts_cancel(&json!(n)).await);
        }
        assert!(peer.transport.cancelled.ids.is_empty());
        assert!(peer.accepts_request(&id).await);
    }

    fn answer(id: i64) -> ServerJsonRpcMessage {
        let error = ErrorData::internal_error("", None);
        ServerJsonRpcMessage::error(error, Some(RequestId::Number(id)))
    }

    #[tokio::test]
    async fn an_id_stays_reserved_until_its_response_is_written() {
        for finish_writing in [false, true] {
            let mut peer = Peer::with_output(16);
            let id = json!(0);
            assert!(peer.accepts_request(&id).await);
            let sending = tokio::spawn(peer.transport.send(answer(0)));
            tokio::task::yield_now().await;
            assert!(!sending.is_finished(), "the response does not fit the pipe");

            // Too late to cancel, so the ID is not remembered as cancelled.
            assert!(peer.accepts_cancel(&id).await);
            assert!(peer.transport.cancelled.ids.is_empty());

            if finish_writing {
                let mut line = String::new();
                let mut output = BufReader::new(&mut peer.output);
                output.read_line(&mut line).await.unwrap();
                sending.await.unwrap().unwrap();
            }
            assert_eq!(peer.accepts_request(&id).await, finish_writing);
        }
    }

    #[tokio::test]
    async fn reservations_of_written_responses_do_not_pile_up() {
        let mut peer = Peer::new();
        for id in 0..100 {
            assert!(peer.accepts_request(&json!(id)).await);
            peer.transport.send(answer(id)).await.unwrap();
            assert!(peer.transport.writing.len() <= MAX_IN_FLIGHT);
        }
        assert!(peer.transport.unanswered.is_empty());
    }

    #[tokio::test]
    async fn an_id_that_leaves_no_room_for_a_response_ends_the_input() {
        // The quotes count too.
        let longest = json!("x".repeat(MAX_ID_BYTES - 2));
        let mut peer = Peer::new();
        assert!(peer.accepts_request(&longest).await);

        let too_long = json!("x".repeat(MAX_ID_BYTES - 1));
        let mut peer = Peer::new();
        assert!(!peer.accepts_request(&too_long).await);
        assert!(peer.transport.unanswered.is_empty());
        assert!(!peer.accepts_request(&json!(0)).await);
    }

    #[tokio::test]
    async fn only_cancelled_and_written_responses_are_no_longer_owed() {
        let mut peer = Peer::with_output(256);
        let monitor = peer.transport.monitor();
        assert!(!monitor.owes_responses());

        assert!(peer.accepts_request(&json!(0)).await);
        assert!(monitor.owes_responses());
        peer.transport.send(answer(0)).await.unwrap();
        assert!(!monitor.owes_responses());

        assert!(peer.accepts_request(&json!(1)).await);
        assert!(peer.accepts_cancel(&json!(1)).await);
        assert!(!monitor.owes_responses());

        // The SDK drops a write that takes too long.
        assert!(peer.accepts_request(&json!(2)).await);
        drop(peer.transport.send(answer(2)));
        assert!(monitor.owes_responses());
        assert!(!monitor.stalled());
    }

    #[tokio::test]
    async fn a_response_whose_write_fails_stays_owed() {
        let mut peer = Peer::new();
        let monitor = peer.transport.monitor();
        assert!(peer.accepts_request(&json!(0)).await);
        drop(peer.output);
        peer.transport.send(answer(0)).await.unwrap_err();
        assert!(monitor.owes_responses());
        assert!(monitor.stalled());
    }

    /// An oversized request, with its newline.
    fn oversized(id: &Value) -> String {
        let padding = "x".repeat(MAX_LINE_BYTES);
        format!("{{\"id\":{id},\"method\":\"ping\",\"params\":\"{padding}\"}}\n")
    }

    #[tokio::test]
    async fn a_refusal_is_written_once_although_reading_is_interrupted() {
        let mut peer = Peer::with_output(16);
        let line = oversized(&json!(0));
        peer.input.write_all(line.as_bytes()).await.unwrap();
        let ping = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n";
        peer.input.write_all(ping).await.unwrap();

        // The SDK drops `receive` whenever something else happens.
        for _ in 0..3 {
            let wait = std::time::Duration::from_millis(20);
            let interrupted = tokio::time::timeout(wait, peer.transport.receive()).await;
            assert!(interrupted.is_err(), "the refusal does not fit the pipe");
        }
        assert!(peer.transport.monitor().owes_responses());

        let mut line = String::new();
        let mut output = BufReader::new(&mut peer.output);
        let (next, read) = tokio::join!(peer.transport.receive(), output.read_line(&mut line));
        read.unwrap();
        let refusal: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(refusal["id"], json!(0));
        assert_eq!(refusal["error"]["code"], json!(-32600));
        let Some(JsonRpcMessage::Request(next)) = next else {
            panic!("the next request follows");
        };
        assert_eq!(next.id, RequestId::Number(1));

        line.clear();
        let sending = peer.transport.send(answer(1));
        let (sent, read) = tokio::join!(sending, output.read_line(&mut line));
        sent.unwrap();
        read.unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], json!(1), "one refusal only");
        assert!(!peer.transport.monitor().owes_responses());
    }

    #[tokio::test]
    async fn a_refusal_stays_within_the_limit() {
        for (length, refused) in [(MAX_ID_BYTES, true), (MAX_ID_BYTES + 1, false)] {
            let mut peer = Peer::new();
            // The quotes count too.
            let id = json!("x".repeat(length - 2));
            let line = oversized(&id);
            peer.input.write_all(line.as_bytes()).await.unwrap();
            drop(peer.input);
            assert!(peer.transport.receive().await.is_none());
            assert!(!peer.transport.monitor().owes_responses());

            drop(peer.transport);
            let mut line = String::new();
            let mut output = BufReader::new(&mut peer.output);
            output.read_line(&mut line).await.unwrap();
            assert!(line.len() <= MAX_LINE_BYTES);
            assert_eq!(!line.is_empty(), refused);
        }
    }

    #[tokio::test]
    async fn an_oversized_response_becomes_an_error_with_its_id() {
        // The newline counts too.
        let envelope = encoded_len(&response_of_length(0)) + 1;
        for (excess, sent) in [(0, true), (1, false)] {
            let mut peer = Peer::new();
            assert!(peer.accepts_request(&json!(0)).await);
            let response = response_of_length(MAX_LINE_BYTES - envelope + excess);
            peer.transport.send(response).await.unwrap();

            let mut line = String::new();
            let mut output = BufReader::new(&mut peer.output);
            output.read_line(&mut line).await.unwrap();
            assert!(line.len() <= MAX_LINE_BYTES);
            let line: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(line["id"], json!(0));
            assert_eq!(line.get("result").is_some(), sent);
            assert_eq!(line.get("error").is_some(), !sent);
        }
    }

    fn response_of_length(text: usize) -> ServerJsonRpcMessage {
        let content = vec![ContentBlock::text("x".repeat(text))];
        let result = ServerResult::CallToolResult(CallToolResult::success(content));
        ServerJsonRpcMessage::response(result, RequestId::Number(0))
    }

    #[test]
    fn protocol_errors_do_not_quote_input() {
        for code in [-32700, -32600, -32601, -32602, -32603, -32022, -1] {
            let error = ErrorData::new(
                ErrorCode(code),
                "hunter2",
                Some(json!({ "detail": "hunter2", "requested": "hunter2", "supported": [] })),
            );
            let clean = sanitize(&error);
            assert_eq!(clean.code, error.code);
            assert!(
                !format!("{clean:?}").contains("hunter2"),
                "private data in diagnostic"
            );
        }
    }

    #[test]
    fn useful_protocol_errors_survive() {
        let missing = ErrorData::invalid_params(format!("{MISSING_META}a/b"), None);
        assert_eq!(sanitize(&missing), missing);
        let version = ErrorData::new(
            ErrorCode::UNSUPPORTED_PROTOCOL_VERSION,
            "Unsupported protocol version",
            Some(json!({ "requested": "1999-01-01", "supported": ["2026-07-28"] })),
        );
        assert_eq!(sanitize(&version), version);
    }
}
