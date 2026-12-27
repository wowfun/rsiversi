//! Windows pipe ownership; generic request validation stays with Process.
use super::{ProcessLocalConfig, drain, settle_with_input};
use rsi_process::{
    ManagedProcess, ProcessControl, ProcessError, ProcessOutcome, ProcessOutput, ProcessSpec,
    Result,
};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt as _,
    sync::{Notify, OwnedSemaphorePermit, Semaphore},
};
mod duplex;
mod pty;
use rsi_process_native as native;

#[derive(Debug)]
pub(super) struct Service {
    default_capture: Option<Arc<dyn rsi_spill::CaptureSink>>,
    accepting: AtomicBool,
    serial: AtomicU64,
    active: Arc<Semaphore>,
    maximum_active: usize,
    capture: Arc<Semaphore>,
    children: Mutex<BTreeMap<u64, Arc<Child>>>,
    ptys: Mutex<BTreeMap<u64, Arc<pty::Control>>>,
    changed: Notify,
    timeout: Duration,
}
impl Service {
    #[cfg(test)]
    pub(super) fn new(config: ProcessLocalConfig) -> Arc<Self> {
        Self::with_capture(config, None)
    }
    pub(super) fn with_capture(
        config: ProcessLocalConfig,
        default_capture: Option<Arc<dyn rsi_spill::CaptureSink>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            default_capture,
            accepting: AtomicBool::new(true),
            serial: AtomicU64::new(1),
            active: Arc::new(Semaphore::new(config.maximum_active_processes)),
            maximum_active: config.maximum_active_processes,
            capture: Arc::new(Semaphore::new(config.maximum_capture_bytes)),
            children: Mutex::new(BTreeMap::new()),
            ptys: Mutex::new(BTreeMap::new()),
            changed: Notify::new(),
            timeout: Duration::from_millis(config.shutdown_timeout_ms),
        })
    }
    #[expect(
        clippy::too_many_lines,
        reason = "Admission, suspended spawn, Job assignment and rollback share one ownership boundary."
    )]
    async fn start(
        self: &Arc<Self>,
        spec: ProcessSpec,
        capture_stdout: bool,
    ) -> Result<(native::PipeChild, Arc<Child>, Vec<u8>, Duration)> {
        if spec
            .process
            .plan
            .program
            .extension()
            .and_then(|v| v.to_str())
            .is_some_and(|extension| {
                extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
            })
        {
            return Err(ProcessError::InvalidInput("Windows Process requires an explicit native executable; select cmd.exe to run batch files".into()));
        }
        let token = spec
            .process
            .plan
            .owner
            .as_ref()
            .and_then(rsi_sandbox::ProcessPlanOwner::windows_token);
        let native_plan = matches!(
            (&spec.process.plan.stamp.backend, token),
            (rsi_sandbox::SandboxBackend::Unconfined, None)
                | (rsi_sandbox::SandboxBackend::WindowsAcl, Some(_))
        );
        if !spec.process.plan.program.is_absolute()
            || !spec.process.plan.cwd.is_absolute()
            || !native_plan
        {
            return Err(ProcessError::InvalidInput(
                "Windows requires an exact native plan and its matching token".into(),
            ));
        }
        if !self.accepting.load(Ordering::Acquire) {
            return Err(ProcessError::ShuttingDown);
        }
        let slot = self
            .active
            .clone()
            .try_acquire_owned()
            .map_err(|_| ProcessError::Capacity)?;
        let slot = Slot {
            _permit: slot,
            parent: Arc::downgrade(self),
        };
        // Retained tail plus its active read buffer, reserved before native spawn.
        let reserved = spec
            .capture_bytes()?
            .checked_mul(2)
            .and_then(|bytes| u32::try_from(bytes).ok())
            .ok_or(ProcessError::Capacity)?;
        let reservation = Arc::new(
            self.capture
                .clone()
                .try_acquire_many_owned(reserved)
                .map_err(|_| ProcessError::Capacity)?,
        );
        let job = Arc::new(native::Job::new().map_err(spawn_error)?);
        let mut process = native::PipeChild::spawn(native::PipeSpawn {
            program: &spec.process.plan.program,
            arguments: &spec.process.plan.arguments,
            environment: &spec.process.environment,
            cwd: &spec.process.plan.cwd,
            token,
        })
        .await
        .map_err(spawn_error)?;
        let pid = process.id();
        let setup = process.resume(&job);
        if let Err(error) = setup {
            // Cleanup owns the still-suspended/assigned child independently of a
            // cancelled spawn waiter, and keeps its admission until actual reap.
            let cleanup = tokio::spawn(async move {
                let _slot = slot;
                let _reservation = reservation;
                let _ = process.kill().await;
                let _ = process.wait().await;
                let _ = settle_job(&job).await;
            });
            let _ = cleanup.await;
            return Err(spawn_error(error));
        }
        let id = self.serial.fetch_add(1, Ordering::Relaxed);
        let sink = capture_stdout
            .then(|| spec.capture.as_ref().or(self.default_capture.as_ref()))
            .flatten();
        let stdout = Arc::new(if capture_stdout {
            Tail::with_capture(
                spec.stdout_max_bytes,
                reservation.clone(),
                sink.and_then(|sink| sink.capture()),
            )
        } else {
            Tail::disabled(reservation.clone())
        });
        let stderr = Arc::new(Tail::with_capture(
            spec.stderr_max_bytes,
            reservation,
            sink.and_then(|sink| sink.capture()),
        ));
        let child = Arc::new(Child {
            pid,
            job,
            stdout,
            stderr,
            outcome: Mutex::new(None),
            settlement: Mutex::new(None),
            settled: Notify::new(),
            slot: Mutex::new(Some(slot)),
            parent: Arc::downgrade(self),
            id,
            plan: Mutex::new(Some(spec.process.plan)),
            stop: tokio_util::sync::CancellationToken::new(),
        });
        {
            let mut registry = self.children.lock().expect("Windows Process registry");
            registry.insert(id, child.clone());
            if !self.accepting.load(Ordering::Acquire) {
                child.terminate();
            }
        }
        Ok((
            process,
            child,
            spec.stdin,
            Duration::from_millis(spec.termination_grace_ms.max(500)),
        ))
    }
    pub(super) async fn spawn(self: &Arc<Self>, spec: ProcessSpec) -> Result<ManagedProcess> {
        let (mut process, child, input_bytes, grace) = self.start(spec, true).await?;
        let input = process.stdin.take();
        let out = process
            .stdout
            .take()
            .expect("successful piped spawn retains stdout");
        let err = process
            .stderr
            .take()
            .expect("successful piped spawn retains stderr");
        let state = child.clone();
        tokio::spawn(async move {
            let out_task = tokio::spawn(drain(out, state.stdout.clone()));
            let err_task = tokio::spawn(drain(err, state.stderr.clone()));
            let (status, settlement) = settle_with_input(input, input_bytes, async {
                let status = process.wait().await.map_err(io_error);
                (status, settle_job(&state.job).await)
            })
            .await;
            let pipes = settle_pipes(out_task, err_task, grace).await;
            if pipes.is_ok() {
                tokio::join!(
                    async {
                        if let Some(capture) = &state.stdout.capture {
                            capture.finish().await;
                        }
                    },
                    async {
                        if let Some(capture) = &state.stderr.capture {
                            capture.finish().await;
                        }
                    }
                );
            } else {
                for capture in [&state.stdout.capture, &state.stderr.capture]
                    .into_iter()
                    .flatten()
                {
                    capture.abandon();
                }
            }
            let resources_settled = status.is_ok() && settlement.is_ok() && pipes.is_ok();
            let outcome = status.and_then(|status| {
                settlement.and(pipes).map(|()| ProcessOutcome {
                    exit_code: status.code(),
                    signal: None,
                })
            });
            state.finish(outcome, resources_settled);
        });
        Ok(ManagedProcess::new(child))
    }
    pub(super) async fn shutdown(&self) -> Result<()> {
        self.accepting.store(false, Ordering::Release);
        self.active.close();
        self.capture.close();
        for child in self.ptys.lock().expect("Windows PTY registry").values() {
            child.terminate();
        }
        for child in self
            .children
            .lock()
            .expect("Windows Process registry")
            .values()
        {
            child.terminate();
        }
        tokio::time::timeout(self.timeout, async {
            loop {
                let changed = self.changed.notified();
                    if self
                    .children
                    .lock()
                    .expect("Windows Process registry")
                        .is_empty() && self.ptys.lock().expect("Windows PTY registry").is_empty() && self.active.available_permits() == self.maximum_active
                {
                    return;
                }
                    tokio::select! { () = changed => {}, () = tokio::time::sleep(Duration::from_millis(10)) => {} }
            }
        })
        .await
        .map_err(|_| ProcessError::ShutdownTimeout)
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        for child in self.ptys.get_mut().expect("Windows PTY registry").values() {
            child.terminate();
        }
        for child in self
            .children
            .get_mut()
            .expect("Windows Process registry")
            .values()
        {
            child.terminate();
        }
    }
}
#[expect(
    clippy::needless_pass_by_value,
    reason = "Result::map_err consumes the native error."
)]
fn spawn_error(error: std::io::Error) -> ProcessError {
    ProcessError::Spawn(error.to_string())
}
#[expect(
    clippy::needless_pass_by_value,
    reason = "Result::map_err consumes the native error."
)]
fn io_error(error: std::io::Error) -> ProcessError {
    ProcessError::Io(error.to_string())
}

#[derive(Debug)]
struct Child {
    pid: u32,
    job: Arc<native::Job>,
    stdout: Arc<Tail>,
    stderr: Arc<Tail>,
    outcome: Mutex<Option<Result<ProcessOutcome>>>,
    settlement: Mutex<Option<Result<()>>>,
    settled: Notify,
    slot: Mutex<Option<Slot>>,
    parent: Weak<Service>,
    id: u64,
    plan: Mutex<Option<rsi_sandbox::ConfinedProcess>>,
    stop: tokio_util::sync::CancellationToken,
}
impl Child {
    fn terminate(&self) {
        self.stop.cancel();
        let _ = self.job.terminate();
    }
    fn finish(&self, outcome: Result<ProcessOutcome>, resources_settled: bool) {
        *self.outcome.lock().expect("Windows child outcome") = Some(outcome);
        *self.settlement.lock().expect("Windows child settlement") = Some(if resources_settled {
            Ok(())
        } else {
            Err(ProcessError::OutcomeUnknown)
        });
        if resources_settled {
            self.plan.lock().expect("Windows child plan").take();
            self.slot.lock().expect("Windows child admission").take();
        }
        if let Some(parent) = self.parent.upgrade() {
            if resources_settled {
                parent
                    .children
                    .lock()
                    .expect("Windows Process registry")
                    .remove(&self.id);
            } else {
                parent.accepting.store(false, Ordering::Release);
            }
            parent.changed.notify_waiters();
        }
        self.settled.notify_waiters();
    }
}

#[derive(Debug)]
struct Slot {
    _permit: OwnedSemaphorePermit,
    parent: Weak<Service>,
}
impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(parent) = self.parent.upgrade() {
            parent.changed.notify_waiters();
        }
    }
}
#[async_trait::async_trait]
impl ProcessControl for Child {
    fn pid(&self) -> u32 {
        self.pid
    }
    fn stdout(&self) -> Arc<dyn ProcessOutput> {
        self.stdout.clone()
    }
    fn stderr(&self) -> Arc<dyn ProcessOutput> {
        self.stderr.clone()
    }
    fn terminate(&self) {
        self.terminate();
    }
    async fn wait(&self) -> Result<ProcessOutcome> {
        loop {
            let notified = self.settled.notified();
            if let Some(outcome) = self.outcome.lock().expect("Windows child outcome").clone() {
                return outcome;
            }
            notified.await;
        }
    }
}
type Tail = super::tail::Tail<OwnedSemaphorePermit>;

async fn settle_job(job: &native::Job) -> Result<()> {
    if job.active().map_err(io_error)? == 0 {
        return Ok(());
    }
    job.terminate().map_err(io_error)?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if job.active().map_err(io_error)? == 0 {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(|_| ProcessError::SettlementTimeout)?
}
async fn settle_pipes(
    mut out: tokio::task::JoinHandle<Result<()>>,
    mut err: tokio::task::JoinHandle<Result<()>>,
    grace: Duration,
) -> Result<()> {
    let result = tokio::time::timeout(grace, async {
        let (out, err) = tokio::join!(&mut out, &mut err);
        out.map_err(|error| ProcessError::Io(error.to_string()))??;
        err.map_err(|error| ProcessError::Io(error.to_string()))??;
        Ok(())
    })
    .await;
    if let Ok(result) = result {
        return result;
    }
    if !out.is_finished() {
        out.abort();
        let _ = out.await;
    }
    if !err.is_finished() {
        err.abort();
        let _ = err.await;
    }
    Err(ProcessError::Io("Windows pipe drain timed out".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_sandbox::{
        ConfinedProcess, EnforcementStamp, ProcessStdio, SandboxBackend, SandboxFileSystem,
        SandboxMode, SandboxNetwork, SandboxScratch,
    };
    fn specification(
        workspace: &std::path::Path,
        program: &str,
        arguments: &[&str],
    ) -> ProcessSpec {
        ProcessSpec {
            capture: None,
            process: rsi_process::NativeLaunch {
                plan: ConfinedProcess {
                    owner: None,
                    stdio: ProcessStdio::Pipes,
                    program: program.into(),
                    arguments: arguments.iter().map(std::ffi::OsString::from).collect(),
                    cwd: workspace.to_owned(),
                    stamp: EnforcementStamp {
                        extra_workspaces: vec![],
                        requested: SandboxMode::DangerFullAccess,
                        backend: SandboxBackend::Unconfined,
                        workspace: workspace.to_owned(),
                        filesystem: SandboxFileSystem::Unconfined,
                        scratch: SandboxScratch::Host,
                        network: SandboxNetwork::Host,
                    },
                },
                environment: vec![],
            },
            stdin: vec![],
            stdout_max_bytes: 8,
            stderr_max_bytes: 8,
            termination_grace_ms: 1000,
        }
    }
    #[tokio::test]
    async fn implicit_batch_shell_refuses_before_spawn_or_admission() {
        let temporary = tempfile::tempdir().unwrap();
        let service = Service::new(ProcessLocalConfig::default());
        let script = temporary.path().join("implicit.CMD");
        std::fs::write(&script, "echo invoked>marker").unwrap();
        assert!(matches!(
            service
                .spawn(specification(
                    temporary.path(),
                    script.to_str().unwrap(),
                    &[]
                ))
                .await,
            Err(ProcessError::InvalidInput(_))
        ));
        assert!(!temporary.path().join("marker").exists());
        assert_eq!(service.active.available_permits(), service.maximum_active);
        service.shutdown().await.unwrap();
    }
    #[test]
    fn an_empty_job_settles_without_a_timer() {
        let job = native::Job::new().unwrap();
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(settle_job(&job))
            .unwrap();
    }
    #[tokio::test]
    async fn batch_stdin_delivers_raw_bytes_and_eof() {
        let temporary = tempfile::tempdir().unwrap();
        let service = Service::new(ProcessLocalConfig::default());
        for input in [b"".as_slice(), b"a\0b\xff"] {
            let mut request = specification(
                temporary.path(),
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                &[
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "[Console]::OpenStandardInput().CopyTo([Console]::OpenStandardOutput())",
                ],
            );
            request.process.environment =
                vec![("SystemRoot".into(), std::env::var_os("SystemRoot").unwrap())];
            request.stdin = input.to_vec();
            let child = service.spawn(request).await.unwrap();
            let outcome = tokio::time::timeout(Duration::from_secs(10), child.wait())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(outcome.exit_code, Some(0));
            assert_eq!(child.stdout().read_from(0).unwrap().bytes, input);
        }
        service.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn native_windows_job_captures_exact_tails_and_releases_active_admission_after_reap() {
        let temporary = tempfile::tempdir().unwrap();
        let service = Service::new(ProcessLocalConfig {
            maximum_active_processes: 1,
            ..ProcessLocalConfig::default()
        });
        let process = service
            .spawn(specification(
                temporary.path(),
                r"C:\Windows\System32\cmd.exe",
                &["/d", "/c", "echo 1234567890 & echo abcdefghij 1>&2"],
            ))
            .await
            .unwrap();
        let outcome = tokio::time::timeout(Duration::from_secs(10), process.wait())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(outcome.exit_code, Some(0));
        let output = process.stdout().read_from(0).unwrap();
        assert!(output.lossy);
        assert_eq!(output.bytes.len(), 8);
        assert_eq!(output.next_offset - output.oldest_offset, 8);
        assert!(process.stderr().read_from(0).unwrap().lossy);
        let mut request = specification(
            temporary.path(),
            r"C:\Windows\System32\cmd.exe",
            &["/d", "/c", "exit 7"],
        );
        request.stdin = vec![0; rsi_process::MAXIMUM_PROCESS_STDIN_BYTES];
        let second = service.spawn(request).await.unwrap();
        let outcome = tokio::time::timeout(Duration::from_secs(10), second.wait())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(outcome.exit_code, Some(7));
        service.shutdown().await.unwrap();
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn termination_closes_native_descendants_and_a_cancelled_waiter_does_not_own_cleanup() {
        let temporary = tempfile::tempdir().unwrap();
        let service = Service::new(ProcessLocalConfig::default());
        let script = r"$child=Start-Process -PassThru -WindowStyle Hidden -FilePath 'C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe' -ArgumentList '-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 30'; Write-Output $child.Id; Start-Sleep -Seconds 30";
        let process = service
            .spawn(specification(
                temporary.path(),
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                &["-NoProfile", "-NonInteractive", "-Command", script],
            ))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let active = service
                    .children
                    .lock()
                    .unwrap()
                    .values()
                    .next()
                    .unwrap()
                    .job
                    .active()
                    .unwrap();
                if active >= 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(10), process.wait())
                .await
                .is_err()
        );
        service.shutdown().await.unwrap();
        assert!(process.wait().await.unwrap().exit_code.is_some());
        assert!(service.children.lock().unwrap().is_empty());
    }
    #[tokio::test]
    async fn native_spill_captures_before_tail_truncation_and_overflow_keeps_real_exit() {
        use rsi_spill::{SpillReader as _, SpillStore as _};
        let temporary = tempfile::tempdir().unwrap();
        let mut config = rsi_spill_local::SpillLocalConfig::new(temporary.path().join("spill"));
        config.minimum_free_bytes = 0;
        let store = rsi_spill_local::LocalSpillStore::open(config)
            .await
            .unwrap();
        let service = Service::with_capture(
            ProcessLocalConfig::default(),
            Some(store.scope(store.generation_scope())),
        );
        // The native pipe writes binary bytes, without shell text decoding or newline conversion.
        // Even a one-byte tail must let the spill receive the full raw stream.
        for (blocks, retained, complete) in [(80, 1, true), (1025, 32_768, false)] {
            let script = format!(
                "$o=[Console]::OpenStandardOutput();$b=[byte[]]::new(65536);for($i=0;$i -lt {blocks};$i++){{$o.Write($b,0,$b.Length)}};$o.Flush();[Console]::Error.Write('warning');exit 7"
            );
            let mut request = specification(
                temporary.path(),
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                &["-NoProfile", "-NonInteractive", "-Command", &script],
            );
            request.process.environment =
                vec![("SystemRoot".into(), std::env::var_os("SystemRoot").unwrap())];
            request.stdout_max_bytes = retained;
            let managed = service.spawn(request).await.unwrap();
            let outcome = tokio::time::timeout(Duration::from_secs(30), managed.wait())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(outcome.exit_code, Some(7));
            let output = managed.stdout().read_from(0).unwrap();
            assert_eq!(output.next_offset, blocks * 65_536);
            assert_eq!(output.bytes, vec![0; retained]);
            assert_eq!(output.oldest_offset, output.next_offset - retained as u64);
            assert!(output.lossy);
            assert_eq!(output.full_output.is_some(), complete);
            if let Some(reference) = output.full_output {
                assert_eq!(reference.bytes, output.next_offset);
                let mut cursor = 0;
                while cursor < reference.bytes {
                    let page = store
                        .read(&reference.locator, cursor, 65_536)
                        .await
                        .unwrap();
                    page.validate_for(&reference.locator, cursor, 65_536)
                        .unwrap();
                    assert!(page.bytes.iter().all(|byte| *byte == 0));
                    cursor = page.next_offset;
                }
            }
            let warning = managed.stderr().read_from(0).unwrap().full_output.unwrap();
            assert_eq!(
                store
                    .read(&warning.locator, 0, 100)
                    .await
                    .unwrap()
                    .bytes
                    .as_ref(),
                b"warning"
            );
        }
        service.shutdown().await.unwrap();
        store.shutdown().await;
    }
}
