//! Private JSON text sequences share a helper pipe with ordinary control lines.
use super::{BrowserSession, relay, write_frame};
use rsi_process::{
    DuplexControl, DuplexInput, DuplexLines, DuplexOutput, DuplexRead, MAXIMUM_DUPLEX_CHUNK_BYTES,
    ManagedDuplexProcess, ProcessError, ProcessOutcome, ProcessOutput, Result,
};
use std::{fmt, sync::Arc};
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;

pub(super) const RS: u8 = 0x1e;
const MAXIMUM: usize = 1024 * 1024;

pub(super) fn process(
    session: Arc<BrowserSession>,
    receiver: mpsc::Receiver<Vec<u8>>,
) -> ManagedDuplexProcess {
    ManagedDuplexProcess::new(Arc::new(Control {
        output: Arc::new(Output::new(session.stop.clone(), receiver)),
        input: Arc::new(Input {
            session,
            lines: Mutex::new(DuplexLines::new(MAXIMUM)),
        }),
    }))
}

pub(super) async fn publish(
    sender: Option<&mpsc::Sender<Vec<u8>>>,
    payload: &[u8],
    stop: &CancellationToken,
) -> std::result::Result<(), String> {
    let sender = sender.ok_or("unexpected private MCP record")?;
    if !(1..=MAXIMUM).contains(&payload.len()) {
        return Err("invalid private MCP record length".into());
    }
    let mut line = Vec::with_capacity(payload.len() + 1);
    line.extend_from_slice(payload);
    line.push(b'\n');
    relay(sender, line, stop).await
}

#[derive(Debug)]
struct Input {
    session: Arc<BrowserSession>,
    lines: Mutex<DuplexLines>,
}
#[async_trait::async_trait]
impl DuplexInput for Input {
    async fn write(&self, mut bytes: &[u8]) -> Result<usize> {
        let count = bytes.len();
        if !(1..=MAXIMUM_DUPLEX_CHUNK_BYTES).contains(&count) || self.session.stop.is_cancelled() {
            return Err(ProcessError::OutcomeUnknown);
        }
        let mut lines = self.lines.try_lock().map_err(|_| ProcessError::Capacity)?;
        while let Some(line) = lines.next(&mut bytes)? {
            let mut packet = Vec::with_capacity(line.len() + 2);
            packet.push(RS);
            packet.extend_from_slice(line);
            packet.push(b'\n');
            write_frame(
                &self.session.writes,
                &self.session.stop,
                &self.session.client,
                &packet,
            )
            .await
            .map_err(|_| ProcessError::OutcomeUnknown)?;
        }
        Ok(count)
    }
    async fn close(&self) -> Result<()> {
        self.session.stop.cancel();
        Ok(())
    }
}

struct Stream {
    receiver: mpsc::Receiver<Vec<u8>>,
    pending: std::vec::IntoIter<u8>,
}
struct Output {
    stop: CancellationToken,
    stream: Mutex<Stream>,
}
impl fmt::Debug for Output {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Output").finish_non_exhaustive()
    }
}
impl Output {
    fn new(stop: CancellationToken, receiver: mpsc::Receiver<Vec<u8>>) -> Self {
        Self {
            stop,
            stream: Mutex::new(Stream {
                receiver,
                pending: std::vec::IntoIter::default(),
            }),
        }
    }
}
#[async_trait::async_trait]
impl DuplexOutput for Output {
    async fn read(&self, maximum: usize) -> Result<DuplexRead> {
        if !(1..=MAXIMUM_DUPLEX_CHUNK_BYTES).contains(&maximum) {
            return Err(ProcessError::Capacity);
        }
        let mut stream = self.stream.try_lock().map_err(|_| ProcessError::Capacity)?;
        if stream.pending.as_slice().is_empty() {
            let frame = tokio::select! {
                biased;
                () = self.stop.cancelled() => return Ok(DuplexRead { bytes: vec![], eof:true }),
                message = stream.receiver.recv() => message.ok_or(ProcessError::OutcomeUnknown)?,
            };
            stream.pending = frame.into_iter();
        }
        Ok(DuplexRead::from_frame(&mut stream.pending, maximum, false))
    }
}

#[derive(Debug)]
struct Control {
    input: Arc<Input>,
    output: Arc<Output>,
}
#[async_trait::async_trait]
impl DuplexControl for Control {
    fn pid(&self) -> u32 {
        self.input.session.client.pid()
    }
    fn stdin(&self) -> Arc<dyn DuplexInput> {
        self.input.clone()
    }
    fn stdout(&self) -> Arc<dyn DuplexOutput> {
        self.output.clone()
    }
    fn stderr(&self) -> Arc<dyn ProcessOutput> {
        self.input.session.client.stderr()
    }
    fn terminate(&self) {
        let session = &self.input.session;
        session.stop.cancel();
        session.client.terminate();
        session.browser.terminate();
    }
    async fn wait(&self) -> Result<ProcessOutcome> {
        self.input.session.client.wait().await
    }
    async fn wait_settlement(&self) -> Result<()> {
        self.input
            .session
            .close()
            .await
            .map_err(|_| ProcessError::OutcomeUnknown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn exact_bound_survives_arbitrary_reads_and_excess_never_reaches_the_reader() {
        let (sender, receiver) = mpsc::channel(1);
        let stop = CancellationToken::new();
        let output = Output::new(stop.clone(), receiver);
        assert!(
            publish(Some(&sender), &vec![0; MAXIMUM + 1], &stop)
                .await
                .is_err()
        );
        let payload = b"12345678".repeat(MAXIMUM / 8);
        publish(Some(&sender), &payload, &stop).await.unwrap();
        let mut bytes = Vec::new();
        while bytes.len() <= MAXIMUM {
            let read = output.read(8191).await.unwrap();
            assert!(!read.eof && !read.bytes.is_empty() && read.bytes.len() <= 8191);
            bytes.extend_from_slice(&read.bytes);
        }
        assert_eq!(bytes.pop(), Some(b'\n'));
        assert_eq!(bytes, payload);
        drop(sender);
        assert_eq!(output.read(3).await, Err(ProcessError::OutcomeUnknown));
    }

    #[tokio::test]
    async fn a_cancelled_reader_releases_admission_and_pending_bytes_precede_clean_stop() {
        let (sender, receiver) = mpsc::channel(1);
        let stop = CancellationToken::new();
        let output = Output::new(stop.clone(), receiver);
        {
            let mut waiting = output.read(1);
            assert!(
                waiting
                    .as_mut()
                    .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
                    .is_pending()
            );
            assert_eq!(output.read(1).await, Err(ProcessError::Capacity));
        }
        publish(Some(&sender), b"null", &stop).await.unwrap();
        assert_eq!(output.read(2).await.unwrap().bytes, b"nu");
        stop.cancel();
        assert_eq!(output.read(4).await.unwrap().bytes, b"ll\n");
        assert!(output.read(4).await.unwrap().eof);
    }
}
