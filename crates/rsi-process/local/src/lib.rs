//! Tokio-backed local managed-process provider.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_process::{
    MAXIMUM_ACTIVE_PROCESSES, MAXIMUM_PROCESS_CAPTURE_BYTES, ManagedProcess, Process,
    ProcessContract, ProcessError, ProcessSpec, Result,
};
#[cfg(unix)]
use rsi_process::{ProcessControl, ProcessOutcome, ProcessOutput};
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::collections::{HashMap, VecDeque};
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt as _;
use std::sync::Arc;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use std::sync::{Mutex, Weak};
#[cfg(unix)]
use std::time::Duration;
#[cfg(any(unix, windows))]
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
#[cfg(unix)]
use tokio::sync::Notify;

mod duplex;
mod pty;
mod tail;
#[cfg(windows)]
mod windows;

const DEFAULT_SHUTDOWN_TIMEOUT_MS: u64 = 10_000;
#[cfg(unix)]
const POST_KILL_GROUP_SETTLEMENT_TIMEOUT: Duration = Duration::from_secs(10);

/// Configuration for one local Process provider generation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessLocalConfig {
    /// Use the shared Spill generation scope for batch calls without a supplied sink.
    #[serde(default)]
    pub capture_output: bool,
    /// Maximum simultaneously unsettled direct children.
    #[serde(default = "default_maximum_active_processes")]
    pub maximum_active_processes: usize,
    /// Aggregate retained stdout/stderr reservation.
    #[serde(default = "default_maximum_capture_bytes")]
    pub maximum_capture_bytes: usize,
    /// Provider retirement wait bound.
    #[serde(default = "default_shutdown_timeout_ms")]
    pub shutdown_timeout_ms: u64,
}

const fn default_maximum_active_processes() -> usize {
    MAXIMUM_ACTIVE_PROCESSES
}

const fn default_maximum_capture_bytes() -> usize {
    MAXIMUM_PROCESS_CAPTURE_BYTES
}

const fn default_shutdown_timeout_ms() -> u64 {
    DEFAULT_SHUTDOWN_TIMEOUT_MS
}

impl Default for ProcessLocalConfig {
    fn default() -> Self {
        Self {
            capture_output: false,
            maximum_active_processes: default_maximum_active_processes(),
            maximum_capture_bytes: default_maximum_capture_bytes(),
            shutdown_timeout_ms: default_shutdown_timeout_ms(),
        }
    }
}

impl ProcessLocalConfig {
    fn validate(&self) -> Result<()> {
        if self.maximum_active_processes == 0
            || self.maximum_active_processes > MAXIMUM_ACTIVE_PROCESSES
        {
            return Err(ProcessError::InvalidInput(format!(
                "maximum_active_processes must be within 1..={MAXIMUM_ACTIVE_PROCESSES}"
            )));
        }
        if self.maximum_capture_bytes == 0
            || self.maximum_capture_bytes > MAXIMUM_PROCESS_CAPTURE_BYTES
        {
            return Err(ProcessError::InvalidInput(format!(
                "maximum_capture_bytes must be within 1..={MAXIMUM_PROCESS_CAPTURE_BYTES}"
            )));
        }
        if self.shutdown_timeout_ms == 0 || self.shutdown_timeout_ms > 300_000 {
            return Err(ProcessError::InvalidInput(
                "shutdown_timeout_ms must be within 1..=300000".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Service {
    #[cfg(windows)]
    windows: Arc<windows::Service>,
    #[cfg(unix)]
    default_capture: Option<Arc<dyn rsi_spill::CaptureSink>>,
    #[cfg(unix)]
    config: ProcessLocalConfig,
    #[cfg(unix)]
    state: Arc<ServiceState>,
    #[cfg(unix)]
    groups: Arc<dyn ProcessGroups>,
}

#[cfg(unix)]
#[derive(Debug)]
struct ServiceState {
    inner: Mutex<Registry>,
    changed: Notify,
}

#[cfg(unix)]
#[derive(Debug, Default)]
struct Registry {
    accepting: bool,
    active: usize,
    inflight: usize,
    capture_reserved: usize,
    managed: HashMap<u32, Arc<ChildState>>,
}

#[cfg(unix)]
impl Registry {
    fn accepting() -> Self {
        Self {
            accepting: true,
            ..Self::default()
        }
    }
}

#[cfg(unix)]
type Tail = tail::Tail<CaptureReservation>;

#[cfg(unix)]
#[derive(Debug)]
struct CaptureReservation {
    service: Weak<ServiceState>,
    bytes: usize,
}

#[cfg(unix)]
impl Drop for CaptureReservation {
    fn drop(&mut self) {
        if let Some(service) = self.service.upgrade() {
            let mut registry = lock_registry(&service);
            registry.capture_reserved = registry.capture_reserved.saturating_sub(self.bytes);
        }
    }
}

#[cfg(unix)]
#[derive(Debug)]
struct ChildState {
    plan_owner: Mutex<Option<rsi_sandbox::ProcessPlanOwner>>,
    pid: u32,
    grace: Duration,
    runtime: tokio::runtime::Handle,
    service: Weak<ServiceState>,
    groups: Arc<dyn ProcessGroups>,
    outcome: Mutex<Option<Completion>>,
    settled: Notify,
    active_released: AtomicBool,
    termination_started: AtomicBool,
    duplex_stop: Option<tokio_util::sync::CancellationToken>,
}

#[cfg(unix)]
#[derive(Clone, Debug)]
struct Completion {
    outcome: Result<ProcessOutcome>,
    settlement: Result<()>,
    provisional: bool,
}

#[cfg(unix)]
#[derive(Debug)]
struct ManagedControl {
    child: Arc<ChildState>,
    stdout: Arc<Tail>,
    stderr: Arc<Tail>,
}

#[cfg(unix)]
impl ChildState {
    fn recovery_interrupted(&self) {
        if let Some(service) = self.service.upgrade() {
            lock_registry(&service).accepting = false;
        }
        self.signal_if_current(SignalTier::Kill);
        let mut current = self
            .outcome
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if current.is_none() {
            let error =
                ProcessError::Io("duplex supervisor recovery ended before settlement".into());
            *current = Some(Completion {
                outcome: Err(error.clone()),
                settlement: Err(error),
                provisional: true,
            });
        }
        drop(current);
        // This is an error receipt, not proof of reaping. Retain plan/registry ownership.
        self.settled.notify_waiters();
    }
    fn finish(&self, outcome: Result<ProcessOutcome>, settlement: Result<()>) {
        let mut current = self
            .outcome
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if current.as_ref().is_some_and(|receipt| !receipt.provisional) {
            return;
        }
        // Reaping and pipe settlement precede finish. Captured-output handles may
        // outlive this point but must not retain an execution admission permit.
        let owner = self
            .plan_owner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        drop(owner);
        *current = Some(Completion {
            outcome,
            settlement,
            provisional: false,
        });
        drop(current);
        self.release_active();
        self.settled.notify_waiters();
    }

    fn release_active(&self) {
        if self.active_released.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(service) = self.service.upgrade() {
            let mut registry = lock_registry(&service);
            registry.active = registry.active.saturating_sub(1);
            if registry
                .managed
                .get(&self.pid)
                .is_some_and(|current| std::ptr::eq(Arc::as_ptr(current), std::ptr::from_ref(self)))
            {
                registry.managed.remove(&self.pid);
            }
            drop(registry);
            service.changed.notify_waiters();
        }
    }

    fn group_is_alive(&self) -> bool {
        self.service.upgrade().is_some_and(|service| {
            let registry = lock_registry(&service);
            registry
                .managed
                .get(&self.pid)
                .is_some_and(|current| Arc::as_ptr(current) == std::ptr::from_ref(self))
                && self.groups.is_alive(self.pid)
        })
    }

    fn signal_if_current(&self, tier: SignalTier) {
        let Some(service) = self.service.upgrade() else {
            return;
        };
        let registry = lock_registry(&service);
        if registry
            .managed
            .get(&self.pid)
            .is_some_and(|current| Arc::as_ptr(current) == std::ptr::from_ref(self))
        {
            self.groups.signal(self.pid, tier);
        }
    }
}

#[cfg(unix)]
impl Drop for ChildState {
    fn drop(&mut self) {
        self.release_active();
    }
}

#[cfg(unix)]
impl ChildState {
    fn terminate(self: &Arc<Self>) {
        if let Some(stop) = &self.duplex_stop {
            stop.cancel();
        }
        if self.termination_started.swap(true, Ordering::AcqRel) {
            return;
        }
        self.signal_if_current(SignalTier::Terminate);
        let grace = self.grace;
        let state = Arc::downgrade(self);
        self.runtime.spawn(async move {
            tokio::time::sleep(grace).await;
            if let Some(state) = state.upgrade()
                && state.group_is_alive()
            {
                state.signal_if_current(SignalTier::Kill);
            }
        });
    }

    async fn wait_outcome(&self) -> Result<ProcessOutcome> {
        self.wait_completion().await.outcome
    }
    async fn wait_settlement(&self) -> Result<()> {
        self.wait_completion().await.settlement
    }
    async fn wait_completion(&self) -> Completion {
        loop {
            let notified = self.settled.notified();
            if let Some(completion) = self
                .outcome
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
            {
                return completion;
            }
            notified.await;
        }
    }
}

#[cfg(unix)]
#[async_trait]
impl ProcessControl for ManagedControl {
    fn pid(&self) -> u32 {
        self.child.pid
    }

    fn stdout(&self) -> Arc<dyn ProcessOutput> {
        self.stdout.clone()
    }

    fn stderr(&self) -> Arc<dyn ProcessOutput> {
        self.stderr.clone()
    }

    fn terminate(&self) {
        self.child.terminate();
    }

    async fn wait(&self) -> Result<ProcessOutcome> {
        self.child.wait_outcome().await
    }
}

#[async_trait::async_trait]

impl Process for Service {
    async fn spawn(&self, spec: ProcessSpec) -> Result<ManagedProcess> {
        spec.validate()?;
        #[cfg(unix)]
        {
            let runtime = tokio::runtime::Handle::try_current()
                .map_err(|_| ProcessError::Spawn("Tokio runtime is unavailable".into()))?;
            self.spawn_unix(spec, &runtime)
        }
        #[cfg(windows)]
        {
            self.windows.spawn(spec).await
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = spec;
            Err(ProcessError::Unsupported)
        }
    }
}

impl Service {
    #[cfg(unix)]
    fn new(config: ProcessLocalConfig) -> Self {
        Self::with_groups(config, Arc::new(SystemProcessGroups))
    }

    #[cfg(unix)]
    fn with_groups(config: ProcessLocalConfig, groups: Arc<dyn ProcessGroups>) -> Self {
        Self {
            default_capture: None,
            config,
            state: Arc::new(ServiceState {
                inner: Mutex::new(Registry::accepting()),
                changed: Notify::new(),
            }),
            groups,
        }
    }

    #[cfg(unix)]
    fn spawn_unix(
        &self,
        spec: ProcessSpec,
        runtime: &tokio::runtime::Handle,
    ) -> Result<ManagedProcess> {
        let (child, pid, capture_bytes) = self.admit_and_spawn(&spec, false)?;
        let reservation = Arc::new(CaptureReservation {
            service: Arc::downgrade(&self.state),
            bytes: capture_bytes,
        });
        let mut stdout = Tail::new(spec.stdout_max_bytes, Arc::clone(&reservation));
        let mut stderr = Tail::new(spec.stderr_max_bytes, reservation);
        if let Some(sink) = spec.capture.as_ref().or(self.default_capture.as_ref()) {
            stdout.set_capture(sink.capture());
            stderr.set_capture(sink.capture());
        }
        let stdout = Arc::new(stdout);
        let stderr = Arc::new(stderr);
        let (state, published) = self.publish_child(
            pid,
            spec.termination_grace_ms,
            runtime,
            None,
            spec.process.plan.owner.clone(),
        );
        supervise_child(
            runtime,
            child,
            &state,
            Arc::clone(&stdout),
            Arc::clone(&stderr),
            spec.stdin,
        );

        if !published {
            state.terminate();
            return Err(ProcessError::ShuttingDown);
        }

        let control: Arc<dyn ProcessControl> = Arc::new(ManagedControl {
            child: state,
            stdout,
            stderr,
        });
        Ok(ManagedProcess::new(control))
    }

    #[cfg(unix)]
    fn publish_child(
        &self,
        pid: u32,
        grace: u64,
        runtime: &tokio::runtime::Handle,
        duplex_stop: Option<tokio_util::sync::CancellationToken>,
        plan_owner: Option<rsi_sandbox::ProcessPlanOwner>,
    ) -> (Arc<ChildState>, bool) {
        let state = Arc::new(ChildState {
            plan_owner: Mutex::new(plan_owner),
            pid,
            grace: Duration::from_millis(grace),
            runtime: runtime.clone(),
            service: Arc::downgrade(&self.state),
            groups: Arc::clone(&self.groups),
            outcome: Mutex::new(None),
            settled: Notify::new(),
            active_released: AtomicBool::new(false),
            termination_started: AtomicBool::new(false),
            duplex_stop,
        });
        let published = {
            let mut registry = lock_registry(&self.state);
            registry.managed.insert(pid, Arc::clone(&state));
            registry.inflight = registry
                .inflight
                .checked_sub(1)
                .expect("every spawn publication has an in-flight admission");
            registry.accepting
        };
        self.state.changed.notify_waiters();
        (state, published)
    }

    #[cfg(unix)]
    fn reserve_capture(&self, capture_bytes: usize) -> Result<()> {
        let mut registry = lock_registry(&self.state);
        let capture_after = registry
            .capture_reserved
            .checked_add(capture_bytes)
            .ok_or(ProcessError::Capacity)?;
        if !registry.accepting {
            return Err(ProcessError::ShuttingDown);
        }
        if registry.active >= self.config.maximum_active_processes
            || capture_after > self.config.maximum_capture_bytes
        {
            return Err(ProcessError::Capacity);
        }
        registry.active += 1;
        registry.inflight += 1;
        registry.capture_reserved = capture_after;
        drop(registry);

        Ok(())
    }

    #[cfg(unix)]
    fn admit_and_spawn(
        &self,
        spec: &ProcessSpec,
        persistent_stdin: bool,
    ) -> Result<(tokio::process::Child, u32, usize)> {
        let capture_bytes = spec
            .capture_bytes()?
            .checked_add(if persistent_stdin {
                rsi_process::MAXIMUM_DUPLEX_CHUNK_BYTES
            } else {
                0
            })
            .ok_or(ProcessError::Capacity)?;
        self.reserve_capture(capture_bytes)?;

        let mut command = tokio::process::Command::new(&spec.process.plan.program);
        command
            .args(&spec.process.plan.arguments)
            .current_dir(&spec.process.plan.cwd)
            .env_clear()
            .envs(
                spec.process
                    .environment
                    .iter()
                    .map(|(name, value)| (name, value)),
            )
            .stdin(if spec.stdin.is_empty() && !persistent_stdin {
                std::process::Stdio::null()
            } else {
                std::process::Stdio::piped()
            })
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(false)
            .process_group(0);
        #[cfg(target_os = "linux")]
        if let Some(owner) = &spec.process.plan.owner {
            owner.prepare_command(command.as_std_mut());
        }
        let child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                rollback_admission(&self.state, capture_bytes);
                return Err(ProcessError::Spawn(error.to_string()));
            }
        };
        let pid = child
            .id()
            .expect("a successfully spawned Tokio child has a process id");
        Ok((child, pid, capture_bytes))
    }

    #[cfg(unix)]
    async fn shutdown(&self) -> Result<()> {
        let mut processes = loop {
            let notified = self.state.changed.notified();
            let processes = {
                let mut registry = lock_registry(&self.state);
                registry.accepting = false;
                (registry.inflight == 0)
                    .then(|| registry.managed.values().cloned().collect::<Vec<_>>())
            };
            if let Some(processes) = processes {
                break processes;
            }
            notified.await;
        };
        processes.sort_by_key(|process| process.pid);
        for process in &processes {
            process.terminate();
        }
        let state = Arc::clone(&self.state);
        let mut cleanup = tokio::spawn(async move {
            let _state = state;
            let mut failure = None;
            for process in processes {
                if let Err(error) = process.wait_settlement().await {
                    failure.get_or_insert(error);
                }
            }
            failure.map_or(Ok(()), Err)
        });
        match tokio::time::timeout(
            Duration::from_millis(self.config.shutdown_timeout_ms),
            &mut cleanup,
        )
        .await
        {
            Ok(Ok(result)) => result,
            Ok(Err(error)) => Err(ProcessError::Io(format!(
                "process cleanup task failed: {error}"
            ))),
            Err(_) => Err(ProcessError::ShutdownTimeout),
        }
    }
}

#[cfg(unix)]
fn supervise_child(
    runtime: &tokio::runtime::Handle,
    mut child: tokio::process::Child,
    state: &Arc<ChildState>,
    stdout: Arc<Tail>,
    stderr: Arc<Tail>,
    input: Vec<u8>,
) {
    let stdin = child.stdin.take();
    let stdout_pipe = child
        .stdout
        .take()
        .expect("piped stdout is present after successful spawn");
    let stderr_pipe = child
        .stderr
        .take()
        .expect("piped stderr is present after successful spawn");
    let stdout_task = runtime.spawn(drain(stdout_pipe, stdout.clone()));
    let stderr_task = runtime.spawn(drain(stderr_pipe, stderr.clone()));
    let wait_state = Arc::clone(state);
    let drain_grace = state.grace;
    runtime.spawn(async move {
        let status = settle_with_input(stdin, input, reap_group(&mut child, &wait_state)).await;
        let drain_error = settle_drains(stdout_task, stderr_task, drain_grace).await;
        if drain_error.is_none() {
            // Cache publication has its own bound and cannot consume pipe-drain grace.
            tokio::join!(
                async {
                    if let Some(capture) = &stdout.capture {
                        capture.finish().await;
                    }
                },
                async {
                    if let Some(capture) = &stderr.capture {
                        capture.finish().await;
                    }
                },
            );
        } else {
            for capture in [&stdout.capture, &stderr.capture].into_iter().flatten() {
                capture.abandon();
            }
        }
        let settlement = status.as_ref().map(|_| ()).map_err(Clone::clone);
        let outcome = status.and_then(|status| {
            if let Some(error) = drain_error {
                return Err(ProcessError::Io(error));
            }
            Ok(status)
        });
        drop((stdout, stderr));
        wait_state.finish(outcome, settlement);
    });
}

#[cfg(unix)]
async fn reap_group(
    child: &mut tokio::process::Child,
    wait_state: &Arc<ChildState>,
) -> Result<ProcessOutcome> {
    let status = child
        .wait()
        .await
        .map_err(|error| ProcessError::Io(error.to_string()));
    let group_settlement_timed_out = if wait_state.group_is_alive() {
        wait_state.terminate();
        !wait_for_group_disappearance(
            wait_state,
            wait_state
                .grace
                .saturating_add(POST_KILL_GROUP_SETTLEMENT_TIMEOUT),
        )
        .await
    } else {
        false
    };
    if group_settlement_timed_out {
        return Err(ProcessError::SettlementTimeout);
    }
    status.map(|status| ProcessOutcome {
        exit_code: status.code(),
        signal: status.signal(),
    })
}

#[cfg(unix)]
async fn wait_for_group_disappearance(state: &Arc<ChildState>, timeout: Duration) -> bool {
    tokio::time::timeout(timeout, async {
        let mut delay = Duration::from_millis(5);
        while state.group_is_alive() {
            tokio::time::sleep(delay).await;
            delay = delay.saturating_mul(2).min(Duration::from_millis(250));
        }
    })
    .await
    .is_ok()
}

#[cfg(any(unix, windows))]
async fn settle_with_input<T>(
    stdin: Option<impl AsyncWrite + Unpin>,
    input: Vec<u8>,
    settled: impl Future<Output = T>,
) -> T {
    if input.is_empty() {
        drop(stdin);
        return settled.await;
    }
    let mut stdin = stdin.expect("nonempty batch input has a pipe");
    let write = async move {
        let _ = stdin.write_all(&input).await;
        let _ = stdin.shutdown().await;
    };
    tokio::pin!(settled);
    tokio::select! {
        biased;
        outcome = &mut settled => outcome,
        () = write => settled.await,
    }
}

#[cfg(any(unix, windows))]
async fn drain<R>(mut reader: impl AsyncRead + Unpin, tail: Arc<tail::Tail<R>>) -> Result<()> {
    #[cfg(unix)]
    let mut buffer = [0_u8; 8 * 1024];
    #[cfg(windows)]
    let mut buffer = vec![0; tail.maximum.clamp(8 * 1024, 64 * 1024)];
    loop {
        let read = reader
            .read(&mut buffer)
            .await
            .map_err(|error| ProcessError::Io(error.to_string()))?;
        if read == 0 {
            return Ok(());
        }
        tail.push(&buffer[..read])?;
    }
}

#[cfg(unix)]
fn lock_registry(state: &ServiceState) -> std::sync::MutexGuard<'_, Registry> {
    state
        .inner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(unix)]
fn rollback_admission(state: &ServiceState, capture_bytes: usize) {
    let mut registry = lock_registry(state);
    registry.active = registry.active.saturating_sub(1);
    registry.inflight = registry.inflight.saturating_sub(1);
    registry.capture_reserved = registry.capture_reserved.saturating_sub(capture_bytes);
    drop(registry);
    state.changed.notify_waiters();
}

#[cfg(unix)]
#[derive(Clone, Copy)]
enum SignalTier {
    Terminate,
    Kill,
}

#[cfg(unix)]
trait ProcessGroups: std::fmt::Debug + Send + Sync + 'static {
    fn signal(&self, pid: u32, tier: SignalTier);
    fn is_alive(&self, pid: u32) -> bool;
}

#[cfg(unix)]
#[derive(Debug)]
struct SystemProcessGroups;

#[cfg(unix)]
impl ProcessGroups for SystemProcessGroups {
    fn signal(&self, pid: u32, tier: SignalTier) {
        let Some(pid) = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        else {
            return;
        };
        let signal = match tier {
            SignalTier::Terminate => rustix::process::Signal::TERM,
            SignalTier::Kill => rustix::process::Signal::KILL,
        };
        let _ = rustix::process::kill_process_group(pid, signal);
    }

    fn is_alive(&self, pid: u32) -> bool {
        i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
            .is_some_and(|pid| group_probe_is_alive(rustix::process::test_kill_process_group(pid)))
    }
}

#[cfg(unix)]
fn group_probe_is_alive(result: rustix::io::Result<()>) -> bool {
    matches!(result, Ok(()) | Err(rustix::io::Errno::PERM))
}

/// Ordinary factory for one local Process provider generation.
#[derive(Clone, Debug, Default)]
pub struct ProcessLocalFactory;

#[async_trait]
impl PluginFactory for ProcessLocalFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config = if desired.is_null() || desired == &serde_json::json!({}) {
            ProcessLocalConfig::default()
        } else {
            serde_json::from_value(desired.clone())
                .map_err(|error| MetaError::InvalidInput(error.to_string()))?
        };
        config
            .validate()
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        let capture_output = config.capture_output;
        let prepared = PreparedActivation::with_state(
            serde_json::to_value(config)
                .map_err(|error| MetaError::InvalidInput(error.to_string()))?,
            config,
            std::mem::size_of::<ProcessLocalConfig>(),
        );
        Ok(if capture_output {
            prepared.requiring_local::<rsi_spill::SpillStoreContract>()
        } else {
            prepared
        })
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config = plan.take_state::<ProcessLocalConfig>()?;
        let default_capture = if config.capture_output {
            let store = plan.local::<rsi_spill::SpillStoreContract>()?;
            Some(store.scope(store.generation_scope()))
        } else {
            None
        };
        #[cfg(unix)]
        let service = {
            let mut service = Service::new(config);
            service.default_capture = default_capture;
            Arc::new(service)
        };
        #[cfg(windows)]
        let service = Arc::new(Service {
            windows: windows::Service::with_capture(config, default_capture),
        });
        #[cfg(not(any(unix, windows)))]
        let service = {
            let _ = (config, default_capture);
            Arc::new(Service {})
        };
        let process: Arc<dyn Process> = service.clone();
        let supply = plan.context().provide_local::<ProcessContract>(process)?;
        let duplex: Arc<dyn rsi_process::DuplexProcess> = service.clone();
        let duplex_supply = plan
            .context()
            .provide_local::<rsi_process::DuplexProcessContract>(duplex)?;
        let pty: Arc<dyn rsi_process::PtyProcess> = service.clone();
        let pty_supply = plan
            .context()
            .provide_local::<rsi_process::PtyProcessContract>(pty)?;
        plan.defer(
            "shutdown local Process provider",
            Box::new(move || {
                Box::pin(async move {
                    #[cfg(unix)]
                    let result = service.shutdown().await.map_err(|error| error.to_string());
                    #[cfg(windows)]
                    let result = service
                        .windows
                        .shutdown()
                        .await
                        .map_err(|error| error.to_string());
                    #[cfg(not(any(unix, windows)))]
                    let result = Ok(());
                    drop(service);
                    drop(supply);
                    drop(duplex_supply);
                    drop(pty_supply);
                    result
                })
            }),
        )
    }
}

#[cfg(unix)]
async fn settle_drains(
    stdout: tokio::task::JoinHandle<Result<()>>,
    stderr: tokio::task::JoinHandle<Result<()>>,
    grace: Duration,
) -> Option<String> {
    DrainTasks::new(stdout, stderr).settle(grace).await
}

#[cfg(unix)]
type DrainResult = std::result::Result<Result<()>, tokio::task::JoinError>;

#[cfg(unix)]
struct DrainTasks {
    stdout: Option<tokio::task::JoinHandle<Result<()>>>,
    stderr: Option<tokio::task::JoinHandle<Result<()>>>,
    out: Option<DrainResult>,
    err: Option<DrainResult>,
}

#[cfg(unix)]
impl DrainTasks {
    fn new(
        stdout: tokio::task::JoinHandle<Result<()>>,
        stderr: tokio::task::JoinHandle<Result<()>>,
    ) -> Self {
        Self {
            stdout: Some(stdout),
            stderr: Some(stderr),
            out: None,
            err: None,
        }
    }
    // Borrowed joins stay with the supervisor owner if this wait is interrupted.
    async fn settle(&mut self, grace: Duration) -> Option<String> {
        let deadline = tokio::time::sleep(grace);
        tokio::pin!(deadline);
        let mut timed_out = false;
        while self.stdout.is_some() || self.stderr.is_some() {
            tokio::select! { biased;
                result = async { self.stdout.as_mut().expect("pending stdout").await }, if self.stdout.is_some() => {
                    self.out = Some(result); self.stdout = None;
                },
                result = async { self.stderr.as_mut().expect("pending stderr").await }, if self.stderr.is_some() => {
                    self.err = Some(result); self.stderr = None;
                },
                () = &mut deadline => {
                    timed_out = true;
                    if let Some(task) = &self.stdout { task.abort(); }
                    if let Some(task) = &self.stderr { task.abort(); }
                    // A task can finish between the deadline and abort. Its actual
                    // join result wins; an already joined task must never be polled twice.
                    if let Some(task) = &mut self.stdout { self.out = Some(task.await); self.stdout = None; }
                    if let Some(task) = &mut self.stderr { self.err = Some(task.await); self.stderr = None; }
                    break;
                }
            }
        }
        match (
            self.out.as_ref().expect("stdout joined"),
            self.err.as_ref().expect("stderr joined"),
        ) {
            (Ok(Ok(())), Ok(Ok(()))) => None,
            (out, err) => {
                let reason = if timed_out {
                    "pipe drain timed out before EOF"
                } else {
                    "pipe closed before clean EOF"
                };
                Some(format!(
                    "{reason}: stdout drain={out:?}, stderr drain={err:?}"
                ))
            }
        }
    }
}

#[cfg(unix)]
impl Drop for DrainTasks {
    fn drop(&mut self) {
        if let Some(task) = &self.stdout {
            task.abort();
        }
        if let Some(task) = &self.stderr {
            task.abort();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use rsi_sandbox::{
        ConfinedProcess, EnforcementStamp, SandboxBackend, SandboxFileSystem, SandboxMode,
        SandboxNetwork, SandboxScratch,
    };
    use std::ffi::OsString;
    use std::path::PathBuf;

    #[tokio::test(start_paused = true)]
    async fn drain_join_preserves_clean_completion_and_never_repolls_a_joined_task() {
        let out = tokio::spawn(async { Ok(()) });
        let err = tokio::spawn(async { Ok(()) });
        while !out.is_finished() || !err.is_finished() {
            tokio::task::yield_now().await;
        }
        assert!(settle_drains(out, err, Duration::ZERO).await.is_none());
        let out = tokio::spawn(async { Ok(()) });
        let err = tokio::spawn(std::future::pending::<Result<()>>());
        while !out.is_finished() {
            tokio::task::yield_now().await;
        }
        let error = settle_drains(out, err, Duration::from_millis(100))
            .await
            .unwrap();
        assert!(error.contains("stdout drain=Ok(Ok(()))"), "{error}");
        assert!(error.contains("Cancelled"), "{error}");
    }
    #[tokio::test(start_paused = true)]
    async fn drain_join_retains_io_failure_when_the_other_drain_times_out() {
        let out = tokio::spawn(async { Err(ProcessError::Io("fixture failure".into())) });
        let err = tokio::spawn(std::future::pending::<Result<()>>());
        let error = settle_drains(out, err, Duration::from_millis(100))
            .await
            .unwrap();
        assert!(error.contains("fixture failure"), "{error}");
        assert!(error.contains("Cancelled"), "{error}");
    }
    #[tokio::test(start_paused = true)]
    async fn interrupted_drain_wait_retains_completed_and_pending_join_ownership() {
        use std::{
            future::Future as _,
            task::{Context, Poll, Waker},
        };
        let out = tokio::spawn(async { Ok(()) });
        while !out.is_finished() {
            tokio::task::yield_now().await;
        }
        let err = tokio::spawn(std::future::pending::<Result<()>>());
        let abort = err.abort_handle();
        let mut drains = DrainTasks::new(out, err);
        {
            let mut wait = std::pin::pin!(drains.settle(Duration::from_secs(1)));
            assert!(matches!(
                wait.as_mut().poll(&mut Context::from_waker(Waker::noop())),
                Poll::Pending
            ));
        }
        assert!(matches!(drains.out, Some(Ok(Ok(())))));
        assert!(drains.stdout.is_none());
        assert!(drains.stderr.is_some());
        abort.abort();
        let error = drains.settle(Duration::from_secs(1)).await.unwrap();
        assert!(error.contains("stdout drain=Ok(Ok(()))"), "{error}");
        assert!(error.contains("Cancelled"), "{error}");
        assert!(drains.stderr.is_none());
    }

    #[derive(Debug, Default)]
    pub(super) struct StubbornProcessGroups {
        alive: AtomicBool,
        terminated: AtomicBool,
        killed: AtomicBool,
        changed: Notify,
    }

    impl StubbornProcessGroups {
        async fn wait_until_terminated(&self) {
            loop {
                let changed = self.changed.notified();
                if self.terminated.load(Ordering::Acquire) {
                    return;
                }
                changed.await;
            }
        }
    }

    impl ProcessGroups for StubbornProcessGroups {
        fn signal(&self, _pid: u32, tier: SignalTier) {
            match tier {
                SignalTier::Terminate => self.terminated.store(true, Ordering::Release),
                SignalTier::Kill => self.killed.store(true, Ordering::Release),
            }
            self.changed.notify_waiters();
        }

        fn is_alive(&self, _pid: u32) -> bool {
            self.alive.load(Ordering::Acquire)
        }
    }

    pub(super) fn immediate_process() -> ProcessSpec {
        let workspace = std::env::current_dir().unwrap().canonicalize().unwrap();
        ProcessSpec {
            capture: None,
            process: rsi_process::NativeLaunch {
                plan: ConfinedProcess {
                    owner: None,
                    stdio: rsi_sandbox::ProcessStdio::Pipes,
                    program: PathBuf::from("/bin/sh").canonicalize().unwrap(),
                    arguments: vec![OsString::from("-c"), OsString::from("exit 0")],
                    cwd: workspace.clone(),
                    stamp: EnforcementStamp {
                        extra_workspaces: vec![],
                        requested: SandboxMode::DangerFullAccess,
                        backend: SandboxBackend::Unconfined,
                        workspace,
                        filesystem: SandboxFileSystem::Unconfined,
                        scratch: SandboxScratch::Host,
                        network: SandboxNetwork::Host,
                    },
                },
                environment: Vec::new(),
            },
            stdin: Vec::new(),
            stdout_max_bytes: 1,
            stderr_max_bytes: 1,
            termination_grace_ms: 50,
        }
    }

    fn child_state(
        pid: u32,
        service: &Arc<ServiceState>,
        groups: Arc<dyn ProcessGroups>,
    ) -> Arc<ChildState> {
        Arc::new(ChildState {
            plan_owner: Mutex::new(None),
            pid,
            grace: Duration::from_millis(1),
            runtime: tokio::runtime::Handle::current(),
            service: Arc::downgrade(service),
            groups,
            outcome: Mutex::new(None),
            settled: Notify::new(),
            active_released: AtomicBool::new(false),
            termination_started: AtomicBool::new(false),
            duplex_stop: None,
        })
    }

    #[tokio::test]
    async fn a_stale_pid_owner_neither_removes_nor_signals_its_replacement() {
        let service = Arc::new(ServiceState {
            inner: Mutex::new(Registry {
                accepting: true,
                active: 2,
                ..Registry::default()
            }),
            changed: Notify::new(),
        });
        let groups = Arc::new(StubbornProcessGroups::default());
        let old_groups: Arc<dyn ProcessGroups> = groups.clone();
        let replacement_groups: Arc<dyn ProcessGroups> = groups.clone();
        let old = child_state(42, &service, old_groups);
        let replacement = child_state(42, &service, replacement_groups);
        lock_registry(&service)
            .managed
            .insert(42, Arc::clone(&replacement));

        old.release_active();

        old.terminate();
        tokio::task::yield_now().await;

        let registry = lock_registry(&service);
        assert_eq!(registry.active, 1);
        assert!(
            registry
                .managed
                .get(&42)
                .is_some_and(|current| Arc::ptr_eq(current, &replacement)),
            "retiring the old owner must preserve the replacement for a reused PID"
        );
        assert!(!groups.terminated.load(Ordering::Acquire));
        assert!(!groups.killed.load(Ordering::Acquire));
    }

    #[test]
    fn permission_denied_group_probe_still_reports_a_live_group() {
        assert!(group_probe_is_alive(Err(rustix::io::Errno::PERM)));
        assert!(!group_probe_is_alive(Err(rustix::io::Errno::SRCH)));
    }

    #[tokio::test(start_paused = true)]
    async fn unkillable_descendant_fails_within_a_bound_and_releases_active_capacity() {
        let groups = Arc::new(StubbornProcessGroups {
            alive: AtomicBool::new(true),
            ..StubbornProcessGroups::default()
        });
        let service = Service::with_groups(
            ProcessLocalConfig {
                maximum_active_processes: 1,
                maximum_capture_bytes: 4,
                shutdown_timeout_ms: 1_000,
                ..ProcessLocalConfig::default()
            },
            groups.clone(),
        );
        let managed = service.spawn(immediate_process()).await.unwrap();

        let waiting = tokio::spawn({
            let managed = managed.clone();
            async move { managed.wait().await }
        });
        groups.wait_until_terminated().await;
        let result = tokio::time::timeout(Duration::from_secs(75), waiting)
            .await
            .map(|joined| joined.unwrap());
        groups.alive.store(false, Ordering::Release);
        assert!(
            matches!(result, Ok(Err(ProcessError::SettlementTimeout))),
            "unexpected wait result: {result:?}"
        );
        assert!(groups.terminated.load(Ordering::Acquire));
        assert!(groups.killed.load(Ordering::Acquire));

        let replacement = service.spawn(immediate_process()).await.unwrap();
        assert_eq!(replacement.wait().await.unwrap().exit_code, Some(0));
        drop((replacement, managed));
        assert!(service.shutdown().await.is_ok());
    }
    #[tokio::test(start_paused = true)]
    async fn duplex_resource_settlement_preserves_group_failure() {
        use rsi_process::DuplexProcessSpec;
        let groups = Arc::new(StubbornProcessGroups {
            alive: AtomicBool::new(true),
            ..StubbornProcessGroups::default()
        });
        let service = Service::with_groups(ProcessLocalConfig::default(), groups.clone());
        let managed = rsi_process::DuplexProcess::spawn(
            &service,
            DuplexProcessSpec {
                process: immediate_process().process,
                stdout_buffer_bytes: 64,
                stderr_max_bytes: 64,
                termination_grace_ms: 1,
            },
        )
        .await
        .unwrap();
        groups.wait_until_terminated().await;
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(75), managed.wait_settlement())
                .await
                .unwrap(),
            Err(ProcessError::SettlementTimeout)
        );
        assert_eq!(managed.wait().await, Err(ProcessError::SettlementTimeout));
        groups.alive.store(false, Ordering::Release);
        service.shutdown().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn retirement_reports_the_failure_of_a_child_it_joins() {
        let groups = Arc::new(StubbornProcessGroups {
            alive: AtomicBool::new(true),
            ..StubbornProcessGroups::default()
        });
        let service = Service::with_groups(
            ProcessLocalConfig {
                shutdown_timeout_ms: 30_000,
                ..ProcessLocalConfig::default()
            },
            groups.clone(),
        );
        let managed = service.spawn(immediate_process()).await.unwrap();
        groups.wait_until_terminated().await;
        assert_eq!(
            service.shutdown().await,
            Err(ProcessError::SettlementTimeout)
        );
        assert_eq!(managed.wait().await, Err(ProcessError::SettlementTimeout));
        assert!(lock_registry(&service.state).managed.is_empty());
        groups.alive.store(false, Ordering::Release);
    }
}
