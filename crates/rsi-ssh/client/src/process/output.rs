use super::{Arc, ProcessConnection, ProcessError, ReceiveStream, Result, invalid};
use rsi_process::{DuplexRead, OutputTail, ProcessOutput, ProcessRead};
use std::sync::Mutex;
use tokio::sync::watch;
fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
#[derive(Debug)]
struct Capture {
    tail: OutputTail,
    error: Option<ProcessError>,
}
#[derive(Debug)]
pub(super) struct Tail {
    changes: rsi_process::OutputChanges,
    capture: Mutex<Capture>,
    done: watch::Sender<Option<Result<()>>>,
}
impl Tail {
    pub fn spawn(mut input: ReceiveStream, maximum: usize, client: ProcessConnection) -> Arc<Self> {
        let (done, _) = watch::channel(None);
        let tail = Arc::new(Self {
            changes: rsi_process::OutputChanges::default(),
            capture: Mutex::new(Capture {
                tail: OutputTail::new(maximum),
                error: None,
            }),
            done,
        });
        let retained = tail.clone();
        tokio::spawn(async move {
            let result = async {
                loop {
                    let chunk = input
                        .next()
                        .await
                        .map_err(|_| ProcessError::OutcomeUnknown)?
                        .ok_or(ProcessError::OutcomeUnknown)?;
                    if chunk.bytes == [1] && chunk.eof {
                        return Err(ProcessError::Io("target captured stream failed".into()));
                    }
                    rsi_ssh_protocol::rpc::append_tail(
                        &chunk.bytes,
                        &mut lock(&retained.capture).tail,
                    )
                    .map_err(|_| client.malformed())?;
                    retained.changes.notify();
                    if chunk.eof {
                        return Ok(());
                    }
                }
            }
            .await;
            if let Err(error) = &result {
                lock(&retained.capture).error = Some(error.clone());
            }
            retained.done.send_replace(Some(result));
        });
        tail
    }
    pub async fn finished(&self) -> Result<()> {
        let mut done = self.done.subscribe();
        loop {
            if let Some(result) = done.borrow().clone() {
                return result;
            }
            done.changed()
                .await
                .map_err(|_| ProcessError::OutcomeUnknown)?;
        }
    }
}
impl ProcessOutput for Tail {
    fn changes(&self) -> Option<watch::Receiver<()>> {
        Some(self.changes.subscribe())
    }
    fn read_from(&self, offset: u64) -> Result<ProcessRead> {
        let capture = lock(&self.capture);
        if let Some(error) = &capture.error {
            return Err(error.clone());
        }
        capture.tail.read_from(offset)
    }
    fn peek_tail(&self, maximum: usize) -> Result<ProcessRead> {
        let capture = lock(&self.capture);
        if let Some(error) = &capture.error {
            return Err(error.clone());
        }
        capture.tail.peek_tail(maximum)
    }
}
#[derive(Debug)]
pub(super) struct Lossless {
    inner: tokio::sync::Mutex<LosslessState>,
    client: ProcessConnection,
}
#[derive(Debug)]
struct LosslessState {
    input: ReceiveStream,
    pending: std::vec::IntoIter<u8>,
    eof: bool,
    error: Option<ProcessError>,
}
impl Lossless {
    pub fn new(input: ReceiveStream, client: ProcessConnection) -> Arc<Self> {
        Arc::new(Self {
            inner: tokio::sync::Mutex::new(LosslessState {
                input,
                pending: std::vec::IntoIter::default(),
                eof: false,
                error: None,
            }),
            client,
        })
    }
    pub async fn read(&self, maximum: usize) -> Result<DuplexRead> {
        if !(1..=rsi_process::MAXIMUM_DUPLEX_CHUNK_BYTES).contains(&maximum) {
            return Err(invalid());
        }
        let mut inner = self.inner.try_lock().map_err(|_| ProcessError::Capacity)?;
        if let Some(error) = &inner.error {
            return Err(error.clone());
        }
        if inner.pending.as_slice().is_empty() && !inner.eof {
            let Ok(Some(chunk)) = inner.input.next().await else {
                inner.error = Some(ProcessError::OutcomeUnknown);
                return Err(ProcessError::OutcomeUnknown);
            };
            let mut bytes = chunk.bytes.into_iter();
            match bytes.next() {
                Some(0) if !bytes.as_slice().is_empty() || chunk.eof => {
                    inner.pending = bytes;
                    inner.eof = chunk.eof;
                }
                Some(1) if bytes.as_slice().is_empty() && chunk.eof => {
                    let error = ProcessError::Io("target byte stream failed".into());
                    inner.error = Some(error.clone());
                    return Err(error);
                }
                _ => {
                    let error = self.client.malformed();
                    inner.error = Some(error.clone());
                    return Err(error);
                }
            }
        }
        if inner.pending.len() <= maximum {
            return Ok(DuplexRead {
                bytes: std::mem::take(&mut inner.pending).collect(),
                eof: inner.eof,
            });
        }
        let bytes = inner.pending.as_slice()[..maximum].to_vec();
        inner.pending.nth(maximum - 1);
        Ok(DuplexRead { bytes, eof: false })
    }
}
