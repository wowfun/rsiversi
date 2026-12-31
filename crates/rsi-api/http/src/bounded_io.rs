use futures_util::future::BoxFuture;
use rsi_meta::{Deadline, Execution};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Reserve one deadline through flush. A blocked or repeated write arms its timer.
pub(crate) struct WriteBound<T> {
    inner: T,
    execution: Execution,
    deadline: WriteDeadline,
}

enum WriteDeadline {
    Idle,
    Started(Deadline),
    Waiting(BoxFuture<'static, ()>),
}

impl WriteDeadline {
    fn check(&mut self, cx: &mut Context<'_>, arm: bool) -> io::Result<()> {
        if arm && let Self::Started(deadline) = self {
            *self = Self::Waiting(deadline.timer());
        }
        let expired = match self {
            Self::Idle => false,
            Self::Started(deadline) => deadline.has_elapsed(),
            Self::Waiting(alarm) => alarm.as_mut().poll(cx).is_ready(),
        };
        if expired {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "HTTP write deadline elapsed",
            ))
        } else {
            Ok(())
        }
    }
}

impl<T: AsyncWrite + Unpin> WriteBound<T> {
    pub fn new(inner: T, execution: Execution) -> Self {
        Self {
            inner,
            execution,
            deadline: WriteDeadline::Idle,
        }
    }

    fn poll_output<R>(
        &mut self,
        cx: &mut Context<'_>,
        writing: bool,
        operation: impl FnOnce(Pin<&mut T>, &mut Context<'_>) -> Poll<io::Result<R>>,
    ) -> Poll<io::Result<R>> {
        if writing && matches!(self.deadline, WriteDeadline::Idle) {
            self.deadline =
                WriteDeadline::Started(self.execution.deadline_after(Duration::from_secs(30)));
        } else {
            self.deadline.check(cx, writing)?;
        }
        let result = operation(Pin::new(&mut self.inner), cx);
        if result.is_pending() && matches!(self.deadline, WriteDeadline::Started(_)) {
            self.deadline.check(cx, true)?;
        }
        result
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for WriteBound<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(context, buffer)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for WriteBound<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.poll_output(cx, !bytes.is_empty(), |io, cx| io.poll_write(cx, bytes))
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffers: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.poll_output(
            cx,
            buffers.iter().any(|buffer| !buffer.is_empty()),
            |io, cx| io.poll_write_vectored(cx, buffers),
        )
    }
    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = self.poll_output(cx, false, AsyncWrite::poll_flush);
        if matches!(result, Poll::Ready(Ok(()))) {
            self.deadline = WriteDeadline::Idle;
        }
        result
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_output(cx, true, AsyncWrite::poll_shutdown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn immediate_write_and_flush_need_no_timer_driver() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let execution = Execution::native(runtime.handle().clone());
        runtime.block_on(async {
            let mut writer = WriteBound::new(tokio::io::sink(), execution);
            writer.write_all(b"ready").await.unwrap();
            writer.flush().await.unwrap();
        });
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_flush_of_an_immediate_write_still_expires() {
        let execution = Execution::native(tokio::runtime::Handle::current());
        let mut writer = WriteBound::new(tokio::io::sink(), execution);
        assert_eq!(
            writer
                .write_vectored(&[io::IoSlice::new(b"ready")])
                .await
                .unwrap(),
            5
        );
        tokio::time::advance(Duration::from_secs(31)).await;
        assert_eq!(
            writer.flush().await.unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_blocked_first_write_wakes_at_the_deadline() {
        let (mut writer, _reader) = tokio::io::duplex(1);
        writer.write_all(b"x").await.unwrap();
        let execution = Execution::native(tokio::runtime::Handle::current());
        let mut writer = WriteBound::new(writer, execution);
        let start = tokio::time::Instant::now();
        let error = tokio::time::timeout(Duration::from_secs(31), writer.write_all(b"y"))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(start.elapsed(), Duration::from_secs(30));
    }

    #[tokio::test(start_paused = true)]
    async fn write_progress_does_not_renew_the_flush_deadline() {
        let (writer, mut reader) = tokio::io::duplex(8);
        let execution = Execution::native(tokio::runtime::Handle::current());
        let mut writer = WriteBound::new(writer, execution);
        writer.write_all(b"early").await.unwrap();
        tokio::time::advance(Duration::from_secs(4)).await;
        let mut write = Box::pin(writer.write_all(&[1; 32]));
        assert!(write.as_mut().now_or_never().is_none());
        tokio::time::advance(Duration::from_secs(20)).await;
        reader.read_exact(&mut [0; 4]).await.unwrap();
        assert!(write.as_mut().now_or_never().is_none());
        tokio::time::advance(Duration::from_secs(7)).await;
        assert_eq!(write.await.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test(start_paused = true)]
    async fn completed_flush_allows_an_idle_subscription_to_wait_for_another_event() {
        let (writer, _reader) = tokio::io::duplex(8);
        let execution = Execution::native(tokio::runtime::Handle::current());
        let mut writer = WriteBound::new(writer, execution);
        writer.write_all(b"a").await.unwrap();
        writer.flush().await.unwrap();
        tokio::time::advance(Duration::from_secs(35)).await;
        writer.write_all(b"b").await.unwrap();
        writer.flush().await.unwrap();
    }
}
