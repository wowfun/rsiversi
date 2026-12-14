//! One blocking worker per Windows pipe with exclusive cancellation.
use super::native;
use rsi_acp::Error;
use std::{
    fs::File,
    io::{Read as _, Write as _},
    sync::{Arc, mpsc::SyncSender},
    thread::JoinHandle,
    time::Duration,
};
use tokio::sync::{Mutex, OwnedMappedMutexGuard, mpsc};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct Worker {
    thread: JoinHandle<()>,
    requests: SyncSender<Vec<u8>>,
    replies: mpsc::Receiver<std::io::Result<Vec<u8>>>,
    // A completed read awaiting its next caller or a reusable write buffer.
    buffered: Option<Vec<u8>>,
}

type Lease = OwnedMappedMutexGuard<Option<Worker>, Worker>;

#[derive(Debug)]
pub(super) struct Pipe {
    worker: Arc<Mutex<Option<Worker>>>,
    stop: CancellationToken,
}

impl Pipe {
    pub(super) fn new(mut file: File, input: bool) -> std::io::Result<Self> {
        let (requests, receive) = std::sync::mpsc::sync_channel::<Vec<u8>>(1);
        let (send, replies) = mpsc::channel(1);
        let thread = std::thread::Builder::new()
            .name("rsi-acp-pipe".into())
            .spawn(move || {
                while let Ok(mut bytes) = receive.recv() {
                    let result = if input {
                        bytes.resize(rsi_acp::MAX_CHUNK_BYTES, 0);
                        file.read(&mut bytes).map(|size| {
                            bytes.truncate(size);
                            bytes
                        })
                    } else {
                        file.write_all(&bytes).map(|()| bytes)
                    };
                    if send.try_send(result).is_err() {
                        break;
                    }
                }
            })?;
        let worker = Worker {
            thread,
            requests,
            replies,
            buffered: None,
        };
        Ok(Self {
            worker: Arc::new(Mutex::new(Some(worker))),
            stop: CancellationToken::new(),
        })
    }

    async fn acquire(&self) -> Result<Lease, Error> {
        let slot = self.worker.clone().lock_owned().await;
        if self.stop.is_cancelled() {
            return Err(Error::Closed);
        }
        tokio::sync::OwnedMutexGuard::try_map(slot, Option::as_mut).map_err(|_| Error::Closed)
    }

    async fn transfer(&self, worker: Lease, bytes: Vec<u8>) -> Result<(Lease, Vec<u8>), Error> {
        worker.requests.try_send(bytes).map_err(|_| Error::Closed)?;
        let mut pending = Pending(Some(worker));
        let replies = &mut pending.0.as_mut().unwrap().replies;
        let result = tokio::select! {
            () = self.stop.cancelled() => return Err(Error::Closed),
            result = replies.recv() => result,
        };
        let worker = pending.0.take().unwrap();
        Ok((
            worker,
            result.ok_or(Error::Closed)?.map_err(|_| Error::Closed)?,
        ))
    }

    pub(super) async fn read(&self, bytes: Vec<u8>) -> Result<Vec<u8>, Error> {
        let mut worker = self.acquire().await?;
        if let Some(completed) = worker.buffered.take() {
            return Ok(completed);
        }
        self.transfer(worker, bytes).await.map(|(_, chunk)| chunk)
    }

    pub(super) async fn write(&self, bytes: &[u8]) -> Result<(), Error> {
        let frame = self.stop.drop_guard_ref();
        let mut worker = self.acquire().await?;
        let mut buffer = worker.buffered.take().unwrap_or_default();
        for chunk in bytes.chunks(rsi_acp::MAX_CHUNK_BYTES) {
            buffer.clear();
            buffer.extend_from_slice(chunk);
            (worker, buffer) = self.transfer(worker, buffer).await?;
        }
        worker.buffered = Some(buffer);
        frame.disarm();
        Ok(())
    }

    pub(super) async fn close(&self) -> Result<(), Error> {
        self.stop.cancel();
        let mut slot = self.worker.lock().await;
        if let Some(worker) = slot.take() {
            // The lease covers the native operation and its receipt. Only
            // the channel wait can remain at this point.
            drop(worker.requests);
            worker.thread.join().map_err(|_| Error::Closed)?;
        }
        Ok(())
    }
}

// The receiver owns the only lease until the synchronous call has settled.
// Cancellation cannot race the next request, even if the caller disappears.
struct Pending(Option<Lease>);
impl Drop for Pending {
    fn drop(&mut self) {
        let Some(mut worker) = self.0.take() else {
            return;
        };
        if let Ok(result) = worker.replies.try_recv() {
            worker.buffered = result.ok();
            return;
        }
        native::cancel(&worker.thread);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    result = worker.replies.recv() => {
                        worker.buffered = result.and_then(Result::ok);
                        return;
                    }
                    () = tokio::time::sleep(Duration::from_millis(2)) => {
                        native::cancel(&worker.thread);
                    }
                }
            }
        });
    }
}

#[cfg(test)]
#[tokio::test]
async fn completed_read_survives_cancellation_and_the_same_worker_reads_again() {
    use std::os::windows::io::OwnedHandle;
    let (input, mut writer) = std::io::pipe().unwrap();
    let pipe = Pipe::new(File::from(OwnedHandle::from(input)), true).unwrap();
    let worker = pipe.acquire().await.unwrap();
    let thread = worker.thread.thread().id();
    writer.write_all(b"first").unwrap();
    worker.requests.try_send(Vec::new()).unwrap();
    let pending = Pending(Some(worker));
    tokio::time::timeout(Duration::from_secs(1), async {
        while pending.0.as_ref().unwrap().replies.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    drop(pending);
    writer.write_all(b"second").unwrap();
    assert_eq!(pipe.read(Vec::new()).await.unwrap(), b"first");
    assert_eq!(pipe.read(Vec::new()).await.unwrap(), b"second");
    assert_eq!(pipe.acquire().await.unwrap().thread.thread().id(), thread);
    tokio::time::timeout(Duration::from_secs(1), async {
        let (read, close) = tokio::join!(
            biased;
            pipe.read(Vec::new()),
            pipe.close()
        );
        assert!(read.is_err());
        close.unwrap();
    })
    .await
    .unwrap();
}
