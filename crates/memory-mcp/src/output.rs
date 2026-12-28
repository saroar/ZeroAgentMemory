//! Detects a client that has stopped reading or closed its end.

use std::{
    future::Future,
    io,
    pin::Pin,
    task::{Context, Poll, ready},
    time::Duration,
};

use tokio::{
    io::AsyncWrite,
    sync::watch,
    time::{Sleep, sleep},
};

/// Longest time that output may wait without any progress.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Fails for good on the first error, or once output has waited for
/// [`WRITE_TIMEOUT`] without any progress. A slow reader is fine as long as it
/// keeps reading.
pub(crate) struct Output<W> {
    inner: W,
    /// Set while the latest write or flush is waiting.
    deadline: Option<Pin<Box<Sleep>>>,
    /// Turns `true` on any failure and stays so.
    stalled: watch::Sender<bool>,
}

impl<W: AsyncWrite + Unpin> Output<W> {
    /// The receiver turns `true` when the output has failed.
    pub(crate) fn new(inner: W) -> (Self, watch::Receiver<bool>) {
        let (stalled, receiver) = watch::channel(false);
        let output = Self {
            inner,
            deadline: None,
            stalled,
        };
        (output, receiver)
    }

    fn attempt<T>(
        &mut self,
        cx: &mut Context<'_>,
        operation: impl FnOnce(Pin<&mut W>, &mut Context<'_>) -> Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        if !*self.stalled.borrow() {
            if let Poll::Ready(result) = operation(Pin::new(&mut self.inner), cx) {
                self.deadline = None;
                if result.is_err() {
                    // The SDK only logs this, so the session must be told.
                    self.stalled.send_replace(true);
                }
                return Poll::Ready(result);
            }
            let deadline = self
                .deadline
                .get_or_insert_with(|| Box::pin(sleep(WRITE_TIMEOUT)));
            ready!(deadline.as_mut().poll(cx));
            self.stalled.send_replace(true);
        }
        Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
    }
}

impl<W: AsyncWrite + Unpin> AsyncWrite for Output<W> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.attempt(cx, |inner, cx| match inner.poll_write(cx, bytes) {
            // The SDK would turn this into an error where it cannot be seen here.
            Poll::Ready(Ok(0)) if !bytes.is_empty() => {
                Poll::Ready(Err(io::ErrorKind::WriteZero.into()))
            }
            written => written,
        })
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.attempt(cx, |inner, cx| inner.poll_flush(cx))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.attempt(cx, |inner, cx| inner.poll_shutdown(cx))
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_slow_reader_is_not_a_stall() {
        const BYTES: usize = 10;
        let (write, mut read) = duplex(1);
        let (mut output, stalled) = Output::new(write);
        let writing = tokio::spawn(async move { output.write_all(&[0; BYTES]).await });
        for _ in 0..BYTES {
            sleep(WRITE_TIMEOUT - Duration::from_secs(1)).await;
            read.read_u8().await.unwrap();
        }
        writing.await.unwrap().unwrap();
        assert!(!*stalled.borrow());
    }

    /// Accepts `room` bytes, then writes nothing. Fails every flush.
    struct Failing {
        room: usize,
    }

    impl AsyncWrite for Failing {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<io::Result<usize>> {
            let written = bytes.len().min(self.room);
            self.room -= written;
            Poll::Ready(Ok(written))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn a_failed_write_is_final() {
        let (write, read) = duplex(1);
        drop(read);
        let (mut output, stalled) = Output::new(write);
        let error = output.write_all(&[1]).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert!(*stalled.borrow());
    }

    #[tokio::test]
    async fn a_failed_flush_is_final() {
        let (mut output, stalled) = Output::new(Failing { room: 2 });
        output.write_all(&[1]).await.unwrap();
        assert!(!*stalled.borrow());
        let error = output.flush().await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert!(*stalled.borrow());
        output.write_all(&[2]).await.unwrap_err();
    }

    #[tokio::test]
    async fn output_that_accepts_nothing_is_final() {
        let (mut output, stalled) = Output::new(Failing { room: 0 });
        assert_eq!(output.write(&[]).await.unwrap(), 0);
        assert!(!*stalled.borrow());
        let error = output.write(&[1]).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WriteZero);
        assert!(*stalled.borrow());
    }

    #[tokio::test(start_paused = true)]
    async fn a_stall_is_final() {
        let (write, mut read) = duplex(1);
        let (mut output, stalled) = Output::new(write);
        let error = output.write_all(&[1, 2]).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(*stalled.borrow());

        // Reading again must not let a later line follow half of this one.
        assert_eq!(read.read_u8().await.unwrap(), 1);
        output.write_all(&[3]).await.unwrap_err();
        drop(output);
        read.read_u8().await.unwrap_err();
    }
}
