//! Limits lines before the SDK sees them, and notices input that fails.
//!
//! The SDK would answer an oversized request on its own, past the bookkeeping
//! of request IDs, and would report a failed read as the end of the input.

use std::{
    fmt, io,
    pin::Pin,
    task::{Context, Poll, ready},
};

use rmcp::model::RequestId;
use serde::de::{Deserializer as _, Error as _, IgnoredAny, MapAccess, Visitor};
use tokio::{
    io::{AsyncBufRead, AsyncRead, BufReader, ReadBuf},
    sync::{mpsc, watch},
    time::{Duration, Instant, Sleep, sleep_until},
};

use crate::transport::MAX_LINE_BYTES;

// Bound both tiny frames and a continuous stream without a newline. Waiting
// before consuming more input keeps backpressure in the pipe, without queuing
// any frames or dropping the line in progress.
const WINDOW: Duration = Duration::from_millis(100);
const LINES_PER_WINDOW: usize = 32;
const BYTES_PER_WINDOW: usize = 8 * MAX_LINE_BYTES;

struct Budget {
    reset: Instant,
    bytes: usize,
    lines: usize,
    wait: Option<Pin<Box<Sleep>>>,
}

impl Budget {
    fn new() -> Self {
        Self {
            reset: Instant::now() + WINDOW,
            bytes: BYTES_PER_WINDOW,
            lines: LINES_PER_WINDOW,
            wait: None,
        }
    }

    fn allowance(&mut self, cx: &mut Context<'_>) -> Poll<usize> {
        if Instant::now() >= self.reset {
            *self = Self::new();
        } else if self.bytes == 0 || self.lines == 0 {
            let wait = self
                .wait
                .get_or_insert_with(|| Box::pin(sleep_until(self.reset)));
            ready!(wait.as_mut().poll(cx));
            *self = Self::new();
        }
        Poll::Ready(self.bytes)
    }
}

/// Passes on complete lines of at most [`MAX_LINE_BYTES`], and never more than
/// one per read. The SDK therefore handles each line before the next is read. An
/// unfinished last line is dropped, as the SDK would do.
pub(crate) struct Input<R> {
    inner: BufReader<R>,
    /// The current line, or the start of one that is too long.
    line: Vec<u8>,
    stage: Stage,
    budget: Budget,
    refused: mpsc::Sender<Option<RequestId>>,
    /// Turns `true` when a read fails and stays so.
    failed: watch::Sender<bool>,
}

enum Stage {
    Reading,
    /// The line is too long. The rest of it is dropped.
    Skipping,
    /// The line is complete, and this many bytes of it have been passed on.
    Passing(usize),
}

/// A recoverable ID indicates an invalid request. A parse error has no ID.
pub(crate) type Refusals = mpsc::Receiver<Option<RequestId>>;

/// What [`Input`] tells the transport besides the lines.
pub(crate) struct Signals {
    /// The reading task receives each rejection before reading the next line.
    pub(crate) refused: Refusals,
    /// Turns `true` when a read has failed.
    pub(crate) failed: watch::Receiver<bool>,
}

impl<R: AsyncRead> Input<R> {
    pub(crate) fn new(inner: R) -> (Self, Signals) {
        let (refuse, refused) = mpsc::channel(1);
        let (fail, failed) = watch::channel(false);
        let input = Self {
            inner: BufReader::new(inner),
            line: Vec::new(),
            stage: Stage::Reading,
            budget: Budget::new(),
            refused: refuse,
            failed: fail,
        };
        (input, Signals { refused, failed })
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for Input<R> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            if let Stage::Passing(passed) = &mut this.stage {
                let rest = &this.line[*passed..];
                let count = rest.len().min(buffer.remaining());
                buffer.put_slice(&rest[..count]);
                *passed += count;
                if *passed == this.line.len() {
                    this.line.clear();
                    this.stage = Stage::Reading;
                }
                return Poll::Ready(Ok(()));
            }

            let allowance = ready!(this.budget.allowance(cx));
            let bytes = match ready!(Pin::new(&mut this.inner).poll_fill_buf(cx)) {
                Ok(bytes) => bytes,
                Err(error) => {
                    this.failed.send_replace(true);
                    return Poll::Ready(Err(error));
                }
            };
            if bytes.is_empty() {
                return Poll::Ready(Ok(()));
            }
            let bytes = &bytes[..bytes.len().min(allowance)];
            let newline = bytes.iter().position(|byte| *byte == b'\n');
            let count = newline.map_or(bytes.len(), |at| at + 1);
            this.budget.bytes -= count;
            this.budget.lines -= usize::from(newline.is_some());
            let kept = count.min(MAX_LINE_BYTES - this.line.len());
            this.line.extend_from_slice(&bytes[..kept]);
            Pin::new(&mut this.inner).consume(count);
            if kept < count {
                this.stage = Stage::Skipping;
            }
            if newline.is_none() {
                continue;
            }

            let refusal = if matches!(this.stage, Stage::Skipping) {
                request_id(&this.line).map(Some)
            } else {
                match ambiguous(&this.line) {
                    Ok(false) => {
                        this.stage = Stage::Passing(0);
                        continue;
                    }
                    Ok(true) => request_id(&this.line).map(Some),
                    // Never attach a partial or untrusted ID to a parse error.
                    Err(_) => Some(None),
                }
            };
            this.line.clear();
            this.stage = Stage::Reading;
            if let Some(id) = refusal {
                // There is room, because the previous rejection has been received.
                return match this.refused.try_send(id) {
                    // Receiving it wakes this task.
                    Ok(()) => Poll::Pending,
                    Err(_) => {
                        this.failed.send_replace(true);
                        Poll::Ready(Err(io::ErrorKind::Other.into()))
                    }
                };
            }
        }
    }
}

/// Check before the SDK turns arguments into key/value maps. Once that
/// happens a second occurrence of a field would silently replace the first.
/// Keep only the keys of currently open objects. The line size and Serde's
/// normal nesting limit bound this pass. Reject objects we cannot fully check.
fn ambiguous(line: &[u8]) -> serde_json::Result<bool> {
    let line = line.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(line);
    if line.iter().all(u8::is_ascii_whitespace) {
        return Ok(false);
    }
    serde_json::from_slice::<Keys>(line).map(|keys| keys.0)
}

struct Keys(bool);

impl<'de> serde::Deserialize<'de> for Keys {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        input.deserialize_any(Self(false))
    }
}

impl<'de> Visitor<'de> for Keys {
    type Value = Self;

    fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("JSON")
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Self, A::Error> {
        let mut keys = std::collections::HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            self.0 |= !keys.insert(key);
            self.0 |= map.next_value::<Keys>()?.0;
        }
        Ok(self)
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(mut self, mut seq: A) -> Result<Self, A::Error> {
        while let Some(value) = seq.next_element::<Keys>()? {
            self.0 |= value.0;
        }
        Ok(self)
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }
}

/// Finds the ID of a request from the start of its line. Returns `None` for
/// other messages, for malformed ones and if the ID comes too late.
fn request_id(start: &[u8]) -> Option<RequestId> {
    // The SDK accepts a byte order mark too.
    let start = start.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(start);
    // Only the last character may be cut off.
    if std::str::from_utf8(start).is_err_and(|error| error.error_len().is_some()) {
        return None;
    }
    let mut fields = Fields::default();
    let mut json = serde_json::Deserializer::from_slice(start);
    let read = json.deserialize_map(&mut fields).and_then(|()| json.end());
    if read.is_err_and(|error| !error.is_eof()) {
        return None;
    }
    // More digits of the ID may have been cut off.
    if fields.id_is_last && ends_in_number(start) {
        return None;
    }
    fields.id.filter(|_| fields.has_method)
}

/// Whether the start of an object ends in a number that is a field's value.
///
/// The digit may also belong to an unfinished key, as in `{"id":1,"v2`. Only
/// after a value does a brace complete the object.
fn ends_in_number(start: &[u8]) -> bool {
    start.last().is_some_and(u8::is_ascii_digit)
        && serde_json::from_slice::<IgnoredAny>(&[start, b"}"].concat()).is_ok()
}

/// The fields that make a message a request, as far as they were read.
#[derive(Default)]
struct Fields {
    id: Option<RequestId>,
    /// Whether no complete key has been read after the ID's.
    id_is_last: bool,
    has_method: bool,
}

impl<'de> Visitor<'de> for &mut Fields {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a request")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            self.id_is_last = key == "id";
            match key.as_str() {
                "id" if self.id.is_none() => self.id = Some(map.next_value()?),
                "method" if !self.has_method => {
                    map.next_value::<String>()?;
                    self.has_method = true;
                }
                "id" | "method" | "result" | "error" => {
                    return Err(A::Error::custom("not a request"));
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncReadExt;

    use super::*;

    /// A line of `length` bytes, including the newline.
    fn line(byte: u8, length: usize) -> Vec<u8> {
        let mut line = vec![byte; length - 1];
        line.push(b'\n');
        line
    }

    #[tokio::test(start_paused = true)]
    async fn rate_limits_wait_without_losing_buffered_input() {
        let lines = b"0\n".repeat(LINES_PER_WINDOW + 1);
        let (mut input, _signals) = Input::new(lines.as_slice());
        let start = Instant::now();
        let mut reply = Vec::new();
        input.read_to_end(&mut reply).await.unwrap();
        assert_eq!(lines, reply);
        assert!(start.elapsed() >= WINDOW);

        let mut large = line(b'x', 2 * BYTES_PER_WINDOW + 2);
        large.extend_from_slice(b"{}\n");
        let (mut input, _signals) = Input::new(large.as_slice());
        let start = Instant::now();
        reply.clear();
        input.read_to_end(&mut reply).await.unwrap();
        assert_eq!(reply, b"{}\n");
        assert!(start.elapsed() >= WINDOW * 2);
    }

    #[tokio::test]
    async fn only_complete_lines_within_the_limit_pass() {
        let mut longest = line(b' ', MAX_LINE_BYTES);
        longest[0] = b'0';
        let sent = [
            line(b'1', 3),
            line(b'x', MAX_LINE_BYTES + 1),
            longest.clone(),
            line(b'x', 3 * MAX_LINE_BYTES),
            line(b'c', 1),
            b"unfinished".to_vec(),
        ]
        .concat();
        let (mut input, signals) = Input::new(&sent[..]);
        let mut passed = Vec::new();
        input.read_to_end(&mut passed).await.unwrap();
        assert!(passed == [line(b'1', 3), longest, line(b'c', 1)].concat());
        assert!(signals.refused.is_empty());
        assert!(!*signals.failed.borrow());
    }

    #[tokio::test]
    async fn no_read_goes_past_the_end_of_a_line() {
        let (mut input, _signals) = Input::new(&b"12\n3\n"[..]);
        let mut buffer = [0; 8];
        for expected in [&b"12\n"[..], b"3\n", b""] {
            let count = input.read(&mut buffer).await.unwrap();
            assert_eq!(&buffer[..count], expected);
        }
    }

    #[test]
    fn rejects_repeated_object_keys_at_every_depth() {
        assert!(ambiguous(br#"{"id":1,"id":2}"#).unwrap());
        assert!(ambiguous(br#"{"a":[{"expires_at":1,"expires_\u0061t":null}]}"#).unwrap());
        assert!(ambiguous(b"\xef\xbb\xbf  {\"x\":0,\"x\":1}").unwrap());
        assert!(!ambiguous(br#"{"a":[{"title":"x"},{"title":"y"},null,-2,1.3,true]}"#).unwrap());
        assert!(ambiguous(br#"{"id":1,"id":2,}"#).is_err());
    }

    #[test]
    fn the_id_of_a_request_is_found_in_the_start_of_its_line() {
        for start in [
            r#"{"id":1,"method":"m","params":{"a":"#,
            r#"{"params":{"id":2},"method":"m","id":1,"x":"#,
            r#"{"method":"m","id":1}   "#,
            "\u{feff}{\"id\":1,\"method\":\"m\",\"params\":\"x",
        ] {
            assert_eq!(request_id(start.as_bytes()), Some(RequestId::Number(1)));
        }
        let cut_character = b"{\"id\":1,\"method\":\"m\",\"params\":\"\xE2";
        assert_eq!(request_id(cut_character), Some(RequestId::Number(1)));
    }

    #[test]
    fn an_id_is_used_once_it_is_delimited() {
        for start in [
            r#"{"method":"m","id":12,"#,
            r#"{"method":"m","id":12, "#,
            r#"{"method":"m","id":12 "#,
            r#"{"method":"m","id":12,""#,
            r#"{"method":"m","id":12,"par"#,
            r#"{"method":"m","id":12,"params""#,
            // As unknown as any field in the part that was dropped.
            r#"{"method":"m","id":12,"id"#,
            // The digit at the end belongs to the key.
            r#"{"method":"m","id":12,"v2"#,
            r#"{"method":"m","id":12,"\":1"#,
            r#"{"method":"m","id":12,"\u00"#,
            // The digit at the end belongs to a later value.
            r#"{"method":"m","id":12,"x":3"#,
        ] {
            let id = request_id(start.as_bytes());
            assert_eq!(id, Some(RequestId::Number(12)), "{start}");
        }
        let text = RequestId::String("a1".into());
        for start in [r#"{"method":"m","id":"a1""#, r#"{"method":"m","id":"a1","#] {
            assert_eq!(request_id(start.as_bytes()), Some(text.clone()), "{start}");
        }
    }

    #[tokio::test]
    async fn a_line_cut_right_after_its_id_is_refused_with_it() {
        let head = r#"{"method":"m","params":""#;
        for (tail, refusal) in [
            (r#"","id":12,"#, Some(RequestId::Number(12))),
            (r#"","id":12,"v2"#, Some(RequestId::Number(12))),
            (r#"","id":12"#, None),
        ] {
            let padding = "x".repeat(MAX_LINE_BYTES - head.len() - tail.len());
            let kept = format!("{head}{padding}{tail}");
            assert_eq!(kept.len(), MAX_LINE_BYTES);
            let sent = format!("{kept}345\n0\n");
            let (mut input, mut signals) = Input::new(sent.as_bytes());
            let mut buffer = [0; 8];
            if refusal.is_some() {
                tokio::select! {
                    biased;
                    _ = input.read(&mut buffer) => panic!("the line is refused first"),
                    id = signals.refused.recv() => assert_eq!(id, Some(refusal)),
                }
            }
            // The next line passes either way.
            let count = input.read(&mut buffer).await.unwrap();
            assert_eq!(&buffer[..count], b"0\n");
            assert!(signals.refused.is_empty());
        }
    }

    #[test]
    fn a_doubtful_id_is_not_used() {
        for start in [
            // More digits or a different ID may follow.
            r#"{"method":"m","id":1"#,
            r#"{"method":"m","id": -1"#,
            r#"{"method":"m","id":-"#,
            r#"{"method":"m","id":1."#,
            r#"{"method":"m","id":1.5"#,
            r#"{"method":"m","id":"a"#,
            r#"{"method":"m","id":1,}"#,
            r#"{"method":"m","id":1,2"#,
            r#"{"method":"m","id":1,"id""#,
            r#"{"method":"m","id":1,"id":2"#,
            r#"{"method":"m","id":1,"result""#,
            r#"{"id":1,"#,
            r#"{"id":1,"method":"m","id":2,"params":"#,
            r#"{"id":{},"method":"m","params":"#,
            r#"{"id":1,"params":{"method":"m"},"x":"#,
            r#"{"id":1,"result":{},"x":"#,
            r#"{"id":1,"method":"m","error":{},"x":"#,
            r#"{"id":1,"method":"m","params":]"#,
            r#"{"id":1,"method":"m"}[]"#,
            r#"[{"id":1,"method":"m"}"#,
            "",
        ] {
            assert_eq!(request_id(start.as_bytes()), None, "{start}");
        }
        let not_text = b"{\"id\":1,\"method\":\"m\",\"params\":\"\xE2a";
        assert_eq!(request_id(not_text), None);
    }
}
