//! One lossless byte queue per duplex child. Only its pipe owner can publish EOF.
use rsi_process::{DuplexOutput, DuplexRead, MAXIMUM_DUPLEX_CHUNK_BYTES, ProcessError, Result};
use std::{
    collections::VecDeque,
    fmt::Debug,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{
    io::{AsyncRead, AsyncReadExt as _},
    sync::Notify,
};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Default)]
struct Queue {
    bytes: VecDeque<u8>,
    terminal: Option<Result<()>>,
}

#[derive(Debug)]
pub(crate) struct Output<R> {
    capacity: usize,
    queue: Mutex<Queue>,
    data: Notify,
    space: Notify,
    reading: AtomicBool,
    _reservation: Arc<R>,
}

impl<R> Output<R> {
    pub(crate) fn new(capacity: usize, reservation: Arc<R>) -> (Arc<Self>, Writer<R>) {
        let output = Arc::new(Self {
            capacity,
            queue: Mutex::default(),
            data: Notify::new(),
            space: Notify::new(),
            reading: AtomicBool::new(false),
            _reservation: reservation,
        });
        let writer = Writer {
            output: output.clone(),
            result: None,
        };
        (output, writer)
    }

    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn pump(&self, mut pipe: impl AsyncRead + Unpin) -> Result<()> {
        let mut buffer = vec![0; self.capacity.min(8192)];
        loop {
            let free = self.capacity - self.queue().bytes.len();
            if free == 0 {
                self.space.notified().await;
                continue;
            }
            // While the pipe read is pending the consumer can only free space.
            let size = free.min(buffer.len());
            let count = pipe
                .read(&mut buffer[..size])
                .await
                .map_err(|error| ProcessError::Io(error.to_string()))?;
            if count == 0 {
                return Ok(());
            }
            let mut state = self.queue();
            let bytes = &mut state.bytes;
            let was_empty = bytes.is_empty();
            let next = bytes.len() + count;
            if next > bytes.capacity() {
                let capacity = next.max(bytes.capacity() * 2).min(self.capacity);
                bytes.reserve_exact(capacity - bytes.len());
            }
            bytes.extend(&buffer[..count]);
            drop(state);
            if was_empty {
                self.data.notify_one();
            }
        }
    }
}

// Constructed before spawn so even an unpolled task closes the queue.
pub(crate) struct Writer<R> {
    output: Arc<Output<R>>,
    result: Option<Result<()>>,
}

impl<R> Writer<R> {
    pub(crate) async fn drain(
        mut self,
        pipe: impl AsyncRead + Unpin,
        stop: CancellationToken,
    ) -> Result<()> {
        let result = tokio::select! {
            biased;
            () = stop.cancelled() => Err(ProcessError::Io("duplex stdout cancelled before EOF".into())),
            result = self.output.pump(pipe) => result,
        };
        self.result = Some(result.clone());
        result
    }
}

impl<R> Drop for Writer<R> {
    fn drop(&mut self) {
        self.output.queue().terminal = Some(self.result.take().unwrap_or_else(|| {
            Err(ProcessError::Io(
                "duplex stdout task ended before publishing its result".into(),
            ))
        }));
        self.output.data.notify_one();
    }
}

struct ReadGuard<'a>(&'a AtomicBool);
impl Drop for ReadGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[async_trait::async_trait]
impl<R: Debug + Send + Sync + 'static> DuplexOutput for Output<R> {
    async fn read(&self, maximum: usize) -> Result<DuplexRead> {
        if !(1..=MAXIMUM_DUPLEX_CHUNK_BYTES).contains(&maximum) {
            return Err(ProcessError::InvalidInput(
                "duplex reads require 1..=64 KiB".into(),
            ));
        }
        if self.reading.swap(true, Ordering::Acquire) {
            return Err(ProcessError::Capacity);
        }
        let _guard = ReadGuard(&self.reading);
        loop {
            {
                let mut state = self.queue();
                if !state.bytes.is_empty() {
                    let was_full = state.bytes.len() == self.capacity;
                    let size = maximum.min(state.bytes.len());
                    let (head, tail) = state.bytes.as_slices();
                    let first = size.min(head.len());
                    let mut bytes = Vec::with_capacity(size);
                    bytes.extend_from_slice(&head[..first]);
                    bytes.extend_from_slice(&tail[..size - first]);
                    state.bytes.drain(..size);
                    let eof = state.bytes.is_empty() && matches!(state.terminal, Some(Ok(())));
                    drop(state);
                    if was_full {
                        self.space.notify_one();
                    }
                    return Ok(DuplexRead { bytes, eof });
                }
                if let Some(terminal) = &state.terminal {
                    terminal.clone()?;
                    return Ok(DuplexRead {
                        bytes: vec![],
                        eof: true,
                    });
                }
            }
            self.data.notified().await;
        }
    }
}

#[cfg(test)]
mod tests;
