//! Native PTYs share Process admission and cleanup lifetime.
use super::Service;
#[cfg(not(windows))]
use rsi_process::ProcessError;
use rsi_process::{ManagedPtyProcess, PtyProcess, PtyProcessSpec, Result};
#[async_trait::async_trait]
impl PtyProcess for Service {
    async fn spawn(&self, spec: PtyProcessSpec) -> Result<ManagedPtyProcess> {
        spec.validate()?;
        #[cfg(target_os = "linux")]
        {
            self.spawn_pty(&spec)
        }
        #[cfg(windows)]
        {
            self.windows.spawn_pty(spec).await
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = spec;
            Err(ProcessError::Unsupported)
        }
    }
}
#[cfg(target_os = "linux")]
mod native {
    use super::{ManagedPtyProcess, ProcessError, PtyProcessSpec, Result, Service};
    use crate::{
        CaptureReservation, ChildState, POST_KILL_GROUP_SETTLEMENT_TIMEOUT, rollback_admission,
        wait_for_group_disappearance,
    };
    use async_trait::async_trait;
    use futures_util::FutureExt;
    use portable_pty::{CommandBuilder, MasterPty};
    use rsi_process::{MAXIMUM_PTY_IO_BYTES, ProcessOutcome, PtyControl, PtyRead, PtySize};
    use std::fs::File;
    use std::io::Read;
    use std::os::unix::process::ExitStatusExt as _;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tokio::io::unix::AsyncFd;
    use tokio::sync::{Semaphore, mpsc, oneshot};
    use tokio_util::sync::CancellationToken;
    const CHUNK: usize = 8192;
    const OUTPUT_CHUNKS: usize = 8;
    const RESERVED: usize = CHUNK * (OUTPUT_CHUNKS + 1);
    const INPUT_DEADLINE: Duration = Duration::from_millis(500);

    // The pinned Linux portable-pty implementation returns std::process::Child.
    // Retain that native status so Unix signal numbers are not reduced to text.
    struct Reaper(Option<Box<dyn portable_pty::Child + Send + Sync>>);
    impl Reaper {
        fn wait(&mut self) -> Result<ProcessOutcome> {
            let child: &mut dyn portable_pty::Child =
                self.0.as_mut().expect("owned child").as_mut();
            let child = child
                .downcast_mut::<std::process::Child>()
                .ok_or(ProcessError::Unsupported)?;
            let status = child
                .wait()
                .map_err(|error| ProcessError::Io(error.to_string()))?;
            self.0.take();
            Ok(ProcessOutcome {
                exit_code: status.code(),
                signal: status.signal(),
            })
        }
    }
    impl Drop for Reaper {
        fn drop(&mut self) {
            // Thread creation failure or panic must still kill and reap the admitted child.
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
    fn record_failure(outcome: &mut Result<ProcessOutcome>, error: ProcessError) {
        if outcome.is_ok() {
            *outcome = Err(error);
        }
    }
    fn complete_output(
        receipt: Option<Result<()>>,
        outcome: &mut Result<ProcessOutcome>,
        settlement: &mut Result<()>,
        stop: Option<&CancellationToken>,
    ) {
        match receipt {
            Some(Ok(())) => {}
            Some(Err(error)) => record_failure(outcome, error),
            None => {
                let error = ProcessError::Io("PTY output did not settle after reaping".into());
                if settlement.is_ok() {
                    *settlement = Err(error.clone());
                }
                if let Some(stop) = stop {
                    stop.cancel();
                }
                record_failure(outcome, error);
            }
        }
    }
    #[test]
    fn acknowledged_output_error_changes_outcome_without_failing_resource_settlement() {
        let mut outcome = Ok(ProcessOutcome {
            exit_code: Some(0),
            signal: None,
        });
        let mut settlement = Ok(());
        let stop = CancellationToken::new();
        let error = ProcessError::Io("reader failed after releasing its resources".into());
        complete_output(
            Some(Err(error.clone())),
            &mut outcome,
            &mut settlement,
            Some(&stop),
        );
        assert_eq!(outcome, Err(error));
        assert_eq!(settlement, Ok(()));
        assert!(!stop.is_cancelled());
    }
    #[test]
    fn missing_output_receipt_fails_settlement_and_preserves_prior_errors() {
        for prior in [false, true] {
            let mut outcome = if prior {
                Err(ProcessError::SettlementTimeout)
            } else {
                Ok(ProcessOutcome {
                    exit_code: Some(0),
                    signal: None,
                })
            };
            let mut settlement = if prior {
                Err(ProcessError::SettlementTimeout)
            } else {
                Ok(())
            };
            let stop = CancellationToken::new();
            complete_output(None, &mut outcome, &mut settlement, Some(&stop));
            assert!(stop.is_cancelled());
            let error = if prior {
                ProcessError::SettlementTimeout
            } else {
                ProcessError::Io("PTY output did not settle after reaping".into())
            };
            assert_eq!(outcome, Err(error.clone()));
            assert_eq!(settlement, Err(error));
        }
    }
    #[test]
    fn later_io_failure_preserves_the_original_settlement_error() {
        let mut outcome = Err(ProcessError::SettlementTimeout);
        record_failure(&mut outcome, ProcessError::Io("input".into()));
        record_failure(&mut outcome, ProcessError::Io("output".into()));
        assert!(matches!(outcome, Err(ProcessError::SettlementTimeout)));
    }
    struct Control {
        child: Arc<ChildState>,
        master: Mutex<Box<dyn MasterPty + Send>>,
        master_io: Arc<AsyncFd<File>>,
        writing: Arc<Semaphore>,
        output: tokio::sync::Mutex<mpsc::Receiver<Vec<u8>>>,
        _reservation: Arc<CaptureReservation>,
    }
    impl std::fmt::Debug for Control {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("PtyControl")
                .field("pid", &self.child.pid)
                .finish_non_exhaustive()
        }
    }
    #[async_trait]
    impl PtyControl for Control {
        fn pid(&self) -> u32 {
            self.child.pid
        }
        async fn read(&self) -> Result<PtyRead> {
            let mut output = self.output.try_lock().map_err(|_| ProcessError::Capacity)?;
            if let Some(mut bytes) = output.recv().await {
                while bytes.len() + CHUNK <= MAXIMUM_PTY_IO_BYTES {
                    let Ok(more) = output.try_recv() else { break };
                    bytes.extend_from_slice(&more);
                }
                Ok(PtyRead { bytes, eof: false })
            } else {
                // A failing native drain remains a failure after its buffered prefix.
                self.child.wait_outcome().await?;
                Ok(PtyRead {
                    bytes: vec![],
                    eof: true,
                })
            }
        }
        async fn write(&self, bytes: &[u8]) -> Result<usize> {
            if bytes.is_empty() || bytes.len() > MAXIMUM_PTY_IO_BYTES {
                return Err(ProcessError::InvalidInput(
                    "PTY writes require 1..=64 KiB".into(),
                ));
            }
            let permit = self
                .writing
                .clone()
                .try_acquire_owned()
                .map_err(|_| ProcessError::Capacity)?;
            let _permit = permit;
            tokio::time::timeout(INPUT_DEADLINE, async {
                loop {
                    if self.child.termination_started.load(Ordering::Acquire) {
                        return Err(ProcessError::ShuttingDown);
                    }
                    let mut ready = self
                        .master_io
                        .writable()
                        .await
                        .map_err(|error| ProcessError::Io(error.to_string()))?;
                    match ready.try_io(|fd| {
                        rustix::io::write(fd.get_ref(), bytes).map_err(std::io::Error::from)
                    }) {
                        Ok(Ok(0)) => return Err(ProcessError::Io("PTY input closed".into())),
                        Ok(Ok(count)) => return Ok(count),
                        Ok(Err(error)) if error.kind() == std::io::ErrorKind::Interrupted => {}
                        Ok(Err(error)) => return Err(ProcessError::Io(error.to_string())),
                        Err(_) => {}
                    }
                }
            })
            .await
            .map_err(|_| ProcessError::Io("PTY input capacity deadline exceeded".into()))?
        }
        async fn resize(&self, size: PtySize) -> Result<()> {
            size.validate()?;
            if self.child.termination_started.load(Ordering::Acquire) {
                return Err(ProcessError::ShuttingDown);
            }
            self.master
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .resize(native_size(size))
                .map_err(|error| ProcessError::Io(error.to_string()))
        }
        fn terminate(&self) {
            self.child.terminate();
        }
        async fn wait(&self) -> Result<ProcessOutcome> {
            self.child.wait_outcome().await
        }
    }
    // portable-pty exposes the native master only as a raw fd. Duplicate it while
    // its owner is borrowed. One owned descriptor handles both readiness directions.
    #[allow(unsafe_code)]
    fn master_file(master: &dyn MasterPty) -> Result<File> {
        let raw = master.as_raw_fd().ok_or(ProcessError::Unsupported)?;
        // SAFETY: the pinned Linux portable-pty master owns this descriptor and
        // cannot be dropped while borrowed here. The borrowed fd never escapes;
        // fcntl creates an independently owned CLOEXEC descriptor before return.
        let borrowed = unsafe { std::os::fd::BorrowedFd::borrow_raw(raw) };
        let owned = rustix::io::fcntl_dupfd_cloexec(borrowed, 0).map_err(spawn_error)?;
        let flags = rustix::fs::fcntl_getfl(&owned).map_err(spawn_error)?;
        rustix::fs::fcntl_setfl(&owned, flags | rustix::fs::OFlags::NONBLOCK)
            .map_err(spawn_error)?;
        Ok(owned.into())
    }
    fn native_size(size: PtySize) -> portable_pty::PtySize {
        portable_pty::PtySize {
            rows: size.rows,
            cols: size.columns,
            pixel_width: 0,
            pixel_height: 0,
        }
    }
    fn spawn_error(error: impl std::fmt::Display) -> ProcessError {
        ProcessError::Spawn(error.to_string())
    }
    async fn drain(master: &AsyncFd<File>, output: mpsc::Sender<Vec<u8>>) -> Result<()> {
        let mut buffer = Box::new([0; CHUNK]);
        loop {
            let mut ready = master
                .readable()
                .await
                .map_err(|err| ProcessError::Io(err.to_string()))?;
            let mut used = 0;
            // Linux can return short reads from a continuously readable PTY.
            // Forward all immediately available bytes, including the prefix at EOF.
            let end = loop {
                match ready.try_io(|fd| fd.get_ref().read(&mut buffer[used..])) {
                    Ok(Ok(0)) => break Some(Ok(())),
                    Ok(Ok(n)) => {
                        used += n;
                        if used == CHUNK {
                            break None;
                        }
                    }
                    // A Linux master reports EIO when the last slave closes.
                    Ok(Err(error)) if error.raw_os_error() == Some(5) => break Some(Ok(())),
                    Ok(Err(error)) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Ok(Err(error)) => break Some(Err(ProcessError::Io(error.to_string()))),
                    Err(_) => break None,
                }
            };
            if used > 0 {
                let Ok(slot) = output.reserve().await else {
                    return Ok(());
                };
                slot.send(buffer[..used].to_vec());
            }
            if let Some(result) = end {
                return result;
            }
        }
    }
    #[tokio::test(start_paused = true)]
    async fn reaping_keeps_its_deadline_with_an_open_slave_or_full_queue() {
        use std::io::Write;
        use std::os::fd::OwnedFd;
        use std::os::unix::net::UnixStream;

        let service = Service::with_groups(
            crate::ProcessLocalConfig::default(),
            Arc::new(crate::tests::StubbornProcessGroups::default()),
        );
        for full in [false, true] {
            service.reserve_capture(0).unwrap();
            let stop = CancellationToken::new();
            let (state, _) = service.publish_child(
                42,
                20,
                &tokio::runtime::Handle::current(),
                Some(stop.clone()),
                None,
            );
            let (sender, reaped) = oneshot::channel();
            sender
                .send(Ok(ProcessOutcome {
                    exit_code: Some(0),
                    signal: None,
                }))
                .unwrap();
            let (slave, mut holder) = UnixStream::pair().unwrap();
            slave.set_nonblocking(true).unwrap();
            let input = AsyncFd::new(File::from(OwnedFd::from(slave))).unwrap();
            let (output, mut received) = mpsc::channel(1);
            if full {
                output.try_send(vec![1]).unwrap();
                holder.write_all(b"more").unwrap();
                drop(input.readable().await.unwrap());
            }
            let start = tokio::time::Instant::now();
            tokio::time::timeout(
                Duration::from_secs(1),
                supervise(
                    state.clone(),
                    reaped,
                    Arc::new(Semaphore::new(1)),
                    drain(&input, output),
                ),
            )
            .await
            .unwrap();
            assert_eq!(start.elapsed(), state.grace);
            assert!(stop.is_cancelled());
            assert!(state.wait_settlement().await.is_err());
            assert_eq!(crate::lock_registry(&service.state).active, 0);
            if full {
                assert_eq!(received.recv().await.unwrap(), vec![1]);
            }
            assert!(received.is_closed());
            drop(holder);
        }
    }
    async fn settle_child(
        settling: &Arc<ChildState>,
        child_result: oneshot::Receiver<Result<ProcessOutcome>>,
        finishing_writes: Arc<Semaphore>,
    ) -> (Result<ProcessOutcome>, Result<()>) {
        let mut outcome = child_result
            .await
            .unwrap_or_else(|_| Err(ProcessError::Io("PTY reaper failed".into())));
        let mut settlement = outcome.as_ref().map(|_| ()).map_err(Clone::clone);
        if settling.group_is_alive() {
            settling.terminate();
            if !wait_for_group_disappearance(
                settling,
                settling
                    .grace
                    .saturating_add(POST_KILL_GROUP_SETTLEMENT_TIMEOUT),
            )
            .await
            {
                record_failure(&mut outcome, ProcessError::SettlementTimeout);
                settlement = Err(ProcessError::SettlementTimeout);
            }
        }
        // Stop new input after reaping, while normal output still drains in order.
        settling.termination_started.store(true, Ordering::Release);
        if tokio::time::timeout(
            settling.grace.max(INPUT_DEADLINE),
            finishing_writes.acquire_owned(),
        )
        .await
        .is_err()
        {
            if settlement.is_ok() {
                settlement = Err(ProcessError::Io(
                    "PTY input did not settle after reaping".into(),
                ));
            }
            record_failure(
                &mut outcome,
                ProcessError::Io("PTY input did not settle after reaping".into()),
            );
        }
        (outcome, settlement)
    }
    async fn supervise(
        state: Arc<ChildState>,
        reaped: oneshot::Receiver<Result<ProcessOutcome>>,
        writing: Arc<Semaphore>,
        read: impl Future<Output = Result<()>>,
    ) {
        // Drain through child exit, but a full queue or another open slave
        // cannot delay reaping or extend the output deadline. Drop the reader
        // and its capture reservation before reporting settlement.
        let (status, receipt) = {
            let drain = std::panic::AssertUnwindSafe(read).catch_unwind();
            let child = settle_child(&state, reaped, writing);
            tokio::pin!(drain, child);
            tokio::select! {
                result = &mut drain => {
                    if !matches!(result, Ok(Ok(()))) {
                        state.terminate();
                    }
                    (child.await, Some(result))
                }
                status = &mut child => (status, tokio::time::timeout(state.grace, drain).await.ok()),
            }
        };
        let (mut outcome, mut settlement) = status;
        let output = receipt.map(|result| {
            result.unwrap_or_else(|_| Err(ProcessError::Io("PTY reader panicked".into())))
        });
        complete_output(
            output,
            &mut outcome,
            &mut settlement,
            state.duplex_stop.as_ref(),
        );
        state.finish(outcome, settlement);
    }
    impl Service {
        pub(super) fn spawn_pty(&self, spec: &PtyProcessSpec) -> Result<ManagedPtyProcess> {
            let runtime = tokio::runtime::Handle::try_current()
                .map_err(|_| ProcessError::Spawn("Tokio runtime is unavailable".into()))?;
            self.reserve_capture(RESERVED)?;
            let spawned = (|| {
                let pair = portable_pty::native_pty_system()
                    .openpty(native_size(spec.size))
                    .map_err(spawn_error)?;
                let fd = master_file(pair.master.as_ref())?;
                let master_io = Arc::new(AsyncFd::new(fd).map_err(spawn_error)?);
                let mut command = CommandBuilder::new(&spec.process.plan.program);
                command.args(&spec.process.plan.arguments);
                command.cwd(&spec.process.plan.cwd);
                command.env_clear();
                for (name, value) in &spec.process.environment {
                    command.env(name, value);
                }
                let child = Reaper(Some(
                    pair.slave.spawn_command(command).map_err(spawn_error)?,
                ));
                drop(pair.slave);
                Ok::<_, ProcessError>((pair.master, master_io, child))
            })();
            let (master, master_io, mut child) = match spawned {
                Ok(spawned) => spawned,
                Err(error) => {
                    rollback_admission(&self.state, RESERVED);
                    return Err(error);
                }
            };
            let Some(pid) = child.0.as_ref().and_then(|child| child.process_id()) else {
                rollback_admission(&self.state, RESERVED);
                return Err(ProcessError::Unsupported);
            };
            let reservation = Arc::new(CaptureReservation {
                service: Arc::downgrade(&self.state),
                bytes: RESERVED,
            });
            let stop = CancellationToken::new();
            let (state, published) = self.publish_child(
                pid,
                spec.termination_grace_ms,
                &runtime,
                Some(stop.clone()),
                spec.process.plan.owner.clone(),
            );
            let (output, receiver) = mpsc::channel(OUTPUT_CHUNKS);
            let reader = Arc::clone(&master_io);
            let read_retained = Arc::clone(&reservation);
            let (child_done, child_result) = oneshot::channel();
            let waiter_thread = std::thread::Builder::new()
                .name("rsi-pty-reap".into())
                .spawn(move || {
                    let _ = child_done.send(child.wait());
                });
            let writing = Arc::new(Semaphore::new(1));
            let read = async move {
                let _retained = read_retained;
                tokio::select! { biased;
                    () = stop.cancelled() => Ok(()),
                    result = drain(&reader, output) => result,
                }
            };
            runtime.spawn(supervise(
                state.clone(),
                child_result,
                writing.clone(),
                read,
            ));
            if waiter_thread.is_err() || !published {
                state.terminate();
                return Err(if published {
                    ProcessError::Spawn("PTY worker creation failed".into())
                } else {
                    ProcessError::ShuttingDown
                });
            }
            Ok(ManagedPtyProcess::new(Arc::new(Control {
                child: state,
                master: Mutex::new(master),
                master_io,
                writing,
                output: tokio::sync::Mutex::new(receiver),
                _reservation: reservation,
            })))
        }
    }
}
