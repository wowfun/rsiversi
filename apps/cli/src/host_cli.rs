use super::{
    CancellationToken, DAEMON_READINESS_TIMEOUT, Duration, FORCE_HOST_STOP_TIMEOUT,
    HOST_DIAGNOSTICS_INTERVAL, HostCommand, HostOperation, HostOwnerMode, HostProfileId,
    JoinHandle, ProfileCatalog, RsiError, ServiceHostDiagnostics, ServiceHostDiagnosticsSnapshot,
    ServiceHostPaths, StandardServiceDaemon, Stdio, Write, boot, daemon_readiness_timeout_error,
    launch, owner_process_is_current, prepare_standard_composition, probe_service_host,
    report_error, standard_paths,
};
use rsi_service_host::{HostOwnerMetadata, LifecycleIdentity, LifecycleOwner};
#[cfg(target_os = "linux")]
use std::sync::Arc;

#[derive(Debug)]
pub(super) struct ProductHostLauncher;
#[async_trait::async_trait]
impl rsi::LocalHostLauncher for ProductHostLauncher {
    async fn ensure_started(&self, paths: &rsi_host::HostPaths) -> rsi::Result<HostOwnerMetadata> {
        let selected = standard_paths()?;
        validate_launcher_homes(&selected, paths)?;
        start_host_daemon_inner(
            &HostProfileId::new("standard").expect("constant"),
            &selected,
            true,
        )
        .await
    }
}

fn validate_launcher_homes(
    selected: &rsi_host::HostPaths,
    paths: &rsi_host::HostPaths,
) -> rsi::Result<()> {
    if selected.config() != paths.config()
        || selected.data() != paths.data()
        || selected.state() != paths.state()
    {
        return Err(RsiError::Boot(
            "application launcher received different home authorities".into(),
        ));
    }
    Ok(())
}

fn is_upgrade_activation_child() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| {
            exe.parent()
                .and_then(|bin| rsi_installation::upgrade::is_activation_child(bin).ok())
        })
        .unwrap_or(true)
}

pub(super) async fn run_host(command: HostCommand) -> u8 {
    if matches!(command.operation, HostOperation::Serve)
        && (!command.detached_child || is_upgrade_activation_child())
        && let Err(error) = launch::maintain()
    {
        return report_error(&error);
    }
    let result = match command.operation {
        HostOperation::Serve => serve_host_daemon(&command.profile, command.detached_child).await,
        HostOperation::Start => start_host_daemon(&command.profile).await,
        HostOperation::Restart => restart_host_daemon(&command.profile, command.force).await,
        HostOperation::Stop => stop_host_daemon(command.force).await,
        HostOperation::Status => status_host_daemon().await,
        HostOperation::Reload => reload_host_daemon().await,
        #[cfg(feature = "parity-counters")]
        HostOperation::ParityCounters { reset } => print_counters(reset).await,
    };
    result.map_or_else(|error| report_error(&error), |()| 0)
}

#[cfg(target_os = "linux")]
pub(super) enum DaemonControlEvent {
    Daemon(std::result::Result<rsi::Result<()>, tokio::task::JoinError>),
    Stop,
    ReloadSignal(Option<()>),
    ReloadFinished(std::result::Result<(), tokio::task::JoinError>),
}

#[cfg(target_os = "linux")]
pub(super) async fn wait_for_reload_task(
    task: Option<&mut JoinHandle<()>>,
) -> std::result::Result<(), tokio::task::JoinError> {
    match task {
        Some(task) => task.await,
        None => std::future::pending().await,
    }
}

pub(super) async fn stop_reload_task(task: &mut Option<JoinHandle<()>>) {
    let Some(task) = task.take() else {
        return;
    };
    if !task.is_finished() {
        task.abort();
    }
    if let Err(error) = task.await
        && !error.is_cancelled()
    {
        let _ = writeln!(
            std::io::stderr(),
            "Service Host reload task failed during shutdown: {error}"
        );
    }
}

#[cfg(target_os = "linux")]
pub(super) async fn next_daemon_control_event<Terminate, Interrupt, Reload>(
    daemon_task: &mut JoinHandle<rsi::Result<()>>,
    terminate: Terminate,
    interrupt: Interrupt,
    reload: Reload,
    reload_signal_enabled: bool,
    reload_task: Option<&mut JoinHandle<()>>,
) -> DaemonControlEvent
where
    Terminate: std::future::Future<Output = Option<()>>,
    Interrupt: std::future::Future<Output = Option<()>>,
    Reload: std::future::Future<Output = Option<()>>,
{
    tokio::select! {
        result = daemon_task => DaemonControlEvent::Daemon(result),
        _ = terminate => DaemonControlEvent::Stop,
        _ = interrupt => DaemonControlEvent::Stop,
        signal = reload, if reload_signal_enabled => DaemonControlEvent::ReloadSignal(signal),
        result = wait_for_reload_task(reload_task) => DaemonControlEvent::ReloadFinished(result),
    }
}

fn acquire_daemon_owner(
    paths: &rsi_host::HostPaths,
    detached_child: bool,
) -> rsi::Result<rsi_service_host::HostOwnerLease> {
    #[cfg(target_os = "linux")]
    if detached_child {
        rustix::process::setsid()
            .map_err(|error| RsiError::Boot(format!("detach Service Host daemon: {error}")))?;
    }
    #[cfg(windows)]
    let _ = detached_child;
    let host_paths = ServiceHostPaths::from_host_paths(paths).map_err(boot)?;
    let lease = rsi_service_host::HostOwnerLease::try_acquire(host_paths).map_err(boot)?;
    rsi::reject_pending_import(paths)?;
    Ok(lease)
}

pub(super) async fn serve_host_daemon(
    profile_id: &HostProfileId,
    detached_child: bool,
) -> rsi::Result<()> {
    let paths = standard_paths()?;
    let owner_lease = acquire_daemon_owner(&paths, detached_child)?;
    #[cfg(target_os = "linux")]
    let [mut terminate, mut interrupt, mut reload] = daemon_signals()?;
    let profile = selected_host_profile(&paths, profile_id)?;
    let (composition, presets) = prepare_standard_composition(None, paths).await?;
    let daemon = match StandardServiceDaemon::start(composition, &profile, owner_lease).await {
        Ok(daemon) => daemon,
        Err(error) => {
            let _ = presets.shutdown().await;
            return Err(error);
        }
    };
    drop(profile);
    #[cfg(target_os = "linux")]
    if detached_child {
        // Publication wakes the launcher. A replacement Host inherits a
        // regular activation lease instead of the socket and has no peer.
        let _ = rustix::net::shutdown(std::io::stdin(), rustix::net::Shutdown::Write);
    }
    #[cfg(target_os = "linux")]
    super::host_runtime::startup_memory::published();
    #[cfg(target_os = "linux")]
    let running = daemon.running();
    let diagnostics = daemon.diagnostics();
    let cancellation = CancellationToken::new();
    let mut daemon_task = tokio::spawn(daemon.run(cancellation.clone()));
    let mut reload_task = None;

    #[cfg(target_os = "linux")]
    let control = async {
        let mut reload_open = true;
        loop {
            let reload_signal_enabled = reload_open && reload_task.is_none();
            match next_daemon_control_event(
                &mut daemon_task,
                terminate.recv(),
                interrupt.recv(),
                reload.recv(),
                reload_signal_enabled,
                reload_task.as_mut(),
            )
            .await
            {
                DaemonControlEvent::Daemon(result) => {
                    break result;
                }
                DaemonControlEvent::Stop => {
                    reload_open = false;
                    cancellation.cancel();
                    stop_reload_task(&mut reload_task).await;
                }
                DaemonControlEvent::ReloadSignal(signal) => {
                    if signal.is_none() {
                        let _ = writeln!(std::io::stderr(), "Service Host SIGHUP listener closed");
                        reload_open = false;
                    } else {
                        reload_task = Some(tokio::spawn(reload_host_profile(Arc::clone(&running))));
                    }
                }
                DaemonControlEvent::ReloadFinished(result) => {
                    if let Err(error) = result {
                        let _ = writeln!(
                            std::io::stderr(),
                            "Service Host reload task failed: {error}"
                        );
                    }
                    reload_task = None;
                }
            }
        }
    };
    #[cfg(windows)]
    let control = async {
        tokio::select! {
            result = &mut daemon_task => result,
            signal = tokio::signal::ctrl_c() => {
                cancellation.cancel();
                let result = daemon_task.await;
                match signal {
                    Ok(()) => result,
                    Err(error) => Ok(Err(RsiError::Boot(format!("console control: {error}")))),
                }
            }
        }
    };
    let (daemon_result, ()) = tokio::join!(control, log_service_host_diagnostics(diagnostics));
    finish_daemon_shutdown(daemon_result, &mut reload_task, async {
        let shutdown = presets.shutdown().await;
        if !shutdown.is_clean() {
            return Err(RsiError::Boot(format!(
                "Agent-preset daemon shutdown reported {} cleanup failures",
                shutdown.report().total_failures()
            )));
        }
        Ok(())
    })
    .await
}

#[cfg(target_os = "linux")]
fn daemon_signals() -> rsi::Result<[tokio::signal::unix::Signal; 3]> {
    use tokio::signal::unix::{SignalKind, signal};
    let register = |kind, name| {
        signal(kind).map_err(|error| RsiError::Boot(format!("failed to register {name}: {error}")))
    };
    Ok([
        register(SignalKind::terminate(), "SIGTERM")?,
        register(SignalKind::interrupt(), "SIGINT")?,
        register(SignalKind::hangup(), "SIGHUP")?,
    ])
}

fn selected_host_profile(
    paths: &rsi_host::HostPaths,
    profile_id: &HostProfileId,
) -> rsi::Result<rsi::HostProfileDocument> {
    let catalog = ProfileCatalog::new(paths.clone(), rsi_app_catalog::metadata());
    if profile_id.as_str() == "standard" {
        launch::current()?
            .configuration()?
            .service_profile(&catalog)
    } else {
        catalog.host(profile_id).map_err(boot)
    }
}

pub(super) async fn finish_daemon_shutdown(
    daemon_result: std::result::Result<rsi::Result<()>, tokio::task::JoinError>,
    reload_task: &mut Option<JoinHandle<()>>,
    presets: impl std::future::Future<Output = rsi::Result<()>>,
) -> rsi::Result<()> {
    stop_reload_task(reload_task).await;
    let shutdown = presets.await;
    daemon_result
        .map_err(|error| RsiError::Boot(format!("Service Host task failed: {error}")))??;
    shutdown
}

#[cfg(target_os = "linux")]
async fn reload_host_profile(running: Arc<rsi::RunningRsi>) {
    match running.reload().await {
        Ok(outcome) => {
            let _ = writeln!(std::io::stderr(), "Service Host reload: {outcome:?}");
        }
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "Service Host reload failed: {error}");
        }
    }
}

pub(super) async fn log_service_host_diagnostics(
    mut generations: tokio::sync::watch::Receiver<ServiceHostDiagnostics>,
) {
    let mut diagnostics = generations.borrow_and_update().clone();
    let mut previous = ServiceHostDiagnosticsSnapshot::default();
    loop {
        let change = tokio::select! {
            biased;
            change = generations.changed() => Some(change),
            () = async {
                diagnostics.wait_for_anomaly().await;
                tokio::time::sleep(HOST_DIAGNOSTICS_INTERVAL).await;
            } => None,
        };
        let current = diagnostics.snapshot();
        let delta = current.saturating_delta_since(previous);
        if write_service_host_anomalies(std::io::stderr(), delta, change.is_some()) {
            previous = current;
        }
        match change {
            None => {}
            Some(Ok(())) => {
                diagnostics = generations.borrow_and_update().clone();
                previous = ServiceHostDiagnosticsSnapshot::default();
            }
            Some(Err(_)) => return,
        }
    }
}

pub(super) fn write_service_host_anomalies(
    mut output: impl Write,
    delta: ServiceHostDiagnosticsSnapshot,
    final_delta: bool,
) -> bool {
    use std::fmt::Write as _;
    if !delta.has_anomaly() {
        return false;
    }
    let mut line = format!(
        "Service Host diagnostics final={final_delta} accepted_connections={}",
        delta.accepted_connections
    );
    for (name, count) in [
        ("accept_errors", delta.accept_errors),
        ("peer_credential_errors", delta.peer_credential_errors),
        ("foreign_uid_rejections", delta.foreign_uid_rejections),
        ("capacity_rejections", delta.capacity_rejections),
        ("service_failures", delta.service_failures),
        ("api_rejected_requests", delta.api.rejected_requests),
        ("api_failed_requests", delta.api.failed_requests),
        ("api_connection_failures", delta.api.connection_failures),
        ("api_tls_failures", delta.api.tls_failures),
        ("connection_task_panics", delta.connection_task_panics),
        ("drain_aborted_connections", delta.drain_aborted_connections),
    ] {
        if count != 0 {
            let _ = write!(line, " {name}={count}");
        }
    }
    line.push('\n');
    let _ = output.write_all(line.as_bytes());
    true
}

pub(super) async fn start_host_daemon(profile_id: &HostProfileId) -> rsi::Result<()> {
    launch::maintain()?;
    let owner = start_host_daemon_inner(profile_id, &standard_paths()?, false).await?;
    println!("started\t{}", owner.pid);
    Ok(())
}

async fn start_host_daemon_inner(
    profile_id: &HostProfileId,
    paths: &rsi_host::HostPaths,
    attach: bool,
) -> rsi::Result<HostOwnerMetadata> {
    let host_paths = &ServiceHostPaths::from_host_paths(paths).map_err(boot)?;
    let deadline = tokio::time::Instant::now() + DAEMON_READINESS_TIMEOUT;
    let _startup = loop {
        match rsi_service_host::HostStartupLease::try_acquire(host_paths) {
            Ok(lease) => break lease,
            Err(rsi_service_host::ServiceHostError::OwnerActive)
                if attach && tokio::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Err(error) => return Err(boot(error)),
        }
    };
    // A caller may have waited while an upgrade was interrupted.
    super::core_cli::ensure_no_pending(false)?;
    rsi::reject_pending_import(paths)?;
    if let Some(metadata) = host_paths.read_metadata().map_err(boot)?
        && owner_process_is_current(&metadata).map_err(boot)?
    {
        if attach && metadata.mode == HostOwnerMode::Daemon {
            tokio::time::timeout_at(deadline, probe_service_host(&metadata))
                .await
                .map_err(|_| daemon_readiness_timeout_error())??;
            return Ok(metadata);
        }
        return Err(RsiError::Boot(format!(
            "Service Host owner is already active in {:?} mode",
            metadata.mode
        )));
    }
    spawn_and_wait(
        profile_id,
        paths,
        host_paths,
        None,
        deadline,
        |pid| async move {
            let Some(metadata) = host_paths.read_metadata().map_err(boot)? else {
                return Ok(None);
            };
            if metadata.pid != pid
                || metadata.mode != HostOwnerMode::Daemon
                || metadata.socket_path.as_deref() != Some(host_paths.socket())
                || !owner_process_is_current(&metadata).map_err(boot)?
            {
                return Ok(None);
            }
            tokio::time::timeout_at(deadline, probe_service_host(&metadata))
                .await
                .map_err(|_| daemon_readiness_timeout_error())?
                .map_err(|error| RsiError::Boot(format!("daemon readiness probe: {error}")))?;
            Ok(Some(metadata))
        },
    )
    .await
}

/// Replacement can cross product schemas. Only the frozen Lifecycle interface
/// is shared with the executable that initiated the upgrade.
pub(super) async fn start_replacement_host(
    executable: &std::path::Path,
    paths: &rsi_host::HostPaths,
    _startup: &rsi_service_host::HostStartupLease,
) -> rsi::Result<()> {
    let deadline = tokio::time::Instant::now() + rsi::PRODUCT_TRANSITION_TIMEOUT;
    let host_paths = &ServiceHostPaths::from_host_paths(paths).map_err(boot)?;
    if let Some(owner) = host_paths.read_lifecycle_identity().map_err(boot)?
        && owner.is_current().map_err(boot)?
    {
        return Err(RsiError::Boot(
            "a Host became active during core replacement".into(),
        ));
    }
    spawn_and_wait(
        &HostProfileId::new("standard").expect("constant"),
        paths,
        host_paths,
        Some(executable),
        deadline,
        |pid| async move {
            let Some(owner) = host_paths.read_lifecycle_identity().map_err(boot)? else {
                return Ok(None);
            };
            if owner.pid != pid
                || owner.mode != HostOwnerMode::Daemon
                || owner.socket_path.as_deref() != Some(host_paths.socket())
                || !owner.is_current().map_err(boot)?
            {
                return Ok(None);
            }
            let status = tokio::time::timeout_at(
                deadline,
                rsi_service_host::request_lifecycle_identity(
                    &owner,
                    rsi_service_host::LifecycleOperation::Status,
                ),
            )
            .await
            .map_err(|_| daemon_readiness_timeout_error())?
            .map_err(boot)?;
            if status.stopping {
                return Err(RsiError::Boot("new core stopped during readiness".into()));
            }
            Ok(Some(()))
        },
    )
    .await
}

#[cfg(target_os = "linux")]
fn readiness_pair() -> std::io::Result<(tokio::net::UnixStream, std::os::fd::OwnedFd)> {
    let (launcher, input) = std::os::unix::net::UnixStream::pair()?;
    launcher.shutdown(std::net::Shutdown::Write)?;
    launcher.set_nonblocking(true)?;
    Ok((tokio::net::UnixStream::from_std(launcher)?, input.into()))
}

async fn spawn_and_wait<T, F>(
    profile_id: &HostProfileId,
    paths: &rsi_host::HostPaths,
    host_paths: &ServiceHostPaths,
    source: Option<&std::path::Path>,
    deadline: tokio::time::Instant,
    ready: impl Fn(u32) -> F,
) -> rsi::Result<T>
where
    F: Future<Output = rsi::Result<Option<T>>> + Send,
{
    // Only the child opens providers. Validate source references after checking
    // for an existing owner; later clients use its published Service selection.
    selected_host_profile(paths, profile_id)?;
    // The coordinator remains live through readiness. The child owns both leases;
    // no provider is activated in this short acquisition preflight.
    rsi_service_host::HostOwnerLease::check_available(host_paths).map_err(boot)?;
    let log = host_paths.open_owner_log().map_err(boot)?;
    let stderr = log
        .try_clone()
        .map_err(|error| RsiError::Boot(format!("clone Service Host log: {error}")))?;
    let (executable, _generation) = super::host_runtime::executable(source)?;
    if tokio::time::Instant::now() >= deadline {
        return Err(daemon_readiness_timeout_error());
    }
    #[cfg(target_os = "linux")]
    let mut readiness = None;
    let input = match source {
        Some(_) => Stdio::from(
            rsi_installation::upgrade::activation_input(
                executable
                    .parent()
                    .ok_or_else(|| RsiError::Boot("missing executable parent".into()))?,
            )
            .map_err(|error| RsiError::Boot(format!("open core activation lease: {error}")))?,
        ),
        #[cfg(target_os = "linux")]
        None => {
            let (launcher, input) = readiness_pair().map_err(boot)?;
            readiness = Some(launcher);
            Stdio::from(input)
        }
        #[cfg(windows)]
        None => Stdio::null(),
    };
    let mut command = std::process::Command::new(executable);
    launch::current()?.append_child_options(&mut command);
    command.args([
        "host",
        "serve",
        "--profile",
        profile_id.as_str(),
        "--detached-child",
    ]);
    #[cfg(windows)]
    super::host_runtime::detach(&mut command)?;
    let child = command
        .stdin(input)
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(stderr))
        .spawn()
        .map_err(|error| host_spawn_error(&error))?;
    let mut child = DaemonChildGuard::new(child);
    drop(command); // Release the child endpoint so an early exit also wakes us.
    #[cfg(target_os = "linux")]
    if let Some(launcher) = readiness {
        tokio::time::timeout_at(deadline, launcher.readable())
            .await
            .map_err(|_| daemon_readiness_timeout_error())?
            .map_err(boot)?;
    }
    loop {
        if let Some(status) = child
            .child_mut()
            .try_wait()
            .map_err(|error| RsiError::Boot(format!("wait for Service Host daemon: {error}")))?
        {
            return Err(RsiError::Boot(format!(
                "Service Host daemon exited before readiness with {status}; inspect {}",
                host_paths.owner_log().display()
            )));
        }
        if let Some(result) = ready(child.id()).await? {
            child.disarm();
            return Ok(result);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(RsiError::Boot(format!(
                "Service Host daemon did not become ready within {} seconds; inspect {}",
                DAEMON_READINESS_TIMEOUT.as_secs(),
                host_paths.owner_log().display()
            )));
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn host_spawn_error(error: &std::io::Error) -> RsiError {
    let hint = if cfg!(windows) && error.kind() == std::io::ErrorKind::PermissionDenied {
        ". If a Windows Job prevents breakaway, run rsi from an unrestricted terminal."
    } else {
        ""
    };
    RsiError::Boot(format!("spawn detached Service Host: {error}{hint}"))
}

pub(super) struct DaemonChildGuard(Option<std::process::Child>);

impl DaemonChildGuard {
    fn new(child: std::process::Child) -> Self {
        Self(Some(child))
    }

    fn child_mut(&mut self) -> &mut std::process::Child {
        self.0.as_mut().expect("daemon child guard is armed")
    }

    fn id(&self) -> u32 {
        self.0.as_ref().expect("daemon child guard is armed").id()
    }

    fn disarm(mut self) {
        self.0.take();
    }
}

impl Drop for DaemonChildGuard {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

async fn stop_host_daemon(force: bool) -> rsi::Result<()> {
    let paths = standard_paths()?;
    let host_paths = ServiceHostPaths::from_host_paths(&paths).map_err(boot)?;
    let metadata = host_paths
        .read_lifecycle_owner()
        .map_err(boot)?
        .ok_or_else(|| RsiError::Boot("no Service Host owner metadata exists".into()))?;
    stop_observed(metadata, force, false).await
}

pub(super) async fn stop_observed(
    owner: LifecycleOwner,
    force: bool,
    quiet: bool,
) -> rsi::Result<()> {
    if let LifecycleOwner::Compatible(metadata) = &owner
        && metadata.mode == HostOwnerMode::Daemon
        && let Ok((turns, jobs)) = rsi::active_work_summary(metadata).await
        && (turns > 0 || jobs > 0)
    {
        eprintln!(
            "Stopping this Host interrupts {turns} open turn{} and {jobs} active job{}.",
            if turns == 1 { "" } else { "s" },
            if jobs == 1 { "" } else { "s" }
        );
    }
    let metadata = &owner.into_identity();
    let stopped = if force {
        force_stop(metadata).await?
    } else {
        rsi_service_host::stop_gracefully(metadata)
            .await
            .map_err(|error| match metadata.mode {
                HostOwnerMode::Embedded => boot(error),
                HostOwnerMode::Daemon => RsiError::Boot(format!("{error}; if graceful shutdown cannot complete, explicitly use rsi host stop --force")),
            })?
    };
    if !stopped {
        eprintln!(
            "Service Host PID {} is not running; stale metadata retained for the next host start",
            metadata.pid
        );
    } else if quiet {
        eprintln!("stopped\t{}", metadata.pid);
    } else {
        println!("stopped\t{}", metadata.pid);
    }
    Ok(())
}

async fn force_stop(metadata: &LifecycleIdentity) -> rsi::Result<bool> {
    if !metadata.is_current().map_err(boot)? {
        return Ok(false);
    }
    metadata.force_stop().map_err(boot)?;
    let deadline = tokio::time::Instant::now() + FORCE_HOST_STOP_TIMEOUT;
    while metadata.is_current().map_err(boot)? {
        if tokio::time::Instant::now() >= deadline {
            return Err(RsiError::Boot(format!(
                "Service Host did not exit within {} seconds after force-stop; inspect the verified process before retrying",
                FORCE_HOST_STOP_TIMEOUT.as_secs()
            )));
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    Ok(true)
}

pub(super) async fn restart_host_daemon(
    profile_id: &HostProfileId,
    force: bool,
) -> rsi::Result<()> {
    let paths = standard_paths()?;
    let host_paths = ServiceHostPaths::from_host_paths(&paths).map_err(boot)?;
    if let Some(owner) = host_paths.read_lifecycle_owner().map_err(boot)?
        && owner.is_current().map_err(boot)?
    {
        stop_observed(owner, force, false).await?;
    }
    start_host_daemon(profile_id).await
}

pub(super) async fn status_host_daemon() -> rsi::Result<()> {
    let paths = standard_paths()?;
    let host_paths = ServiceHostPaths::from_host_paths(&paths).map_err(boot)?;
    let Some(owner) = host_paths.read_lifecycle_owner().map_err(boot)? else {
        println!("stopped");
        return Ok(());
    };
    let compatible = matches!(owner, LifecycleOwner::Compatible(_));
    let metadata = owner.into_identity();
    let responsive = compatible
        && metadata.mode == HostOwnerMode::Daemon
        && rsi_service_host::request_lifecycle_identity(
            &metadata,
            rsi_service_host::LifecycleOperation::Status,
        )
        .await
        .is_ok();
    let current = responsive || metadata.is_current().map_err(boot)?;
    println!(
        "{}\tmode={:?}\tpid={}\tepoch={}\tproduct-compatible={}",
        if current && !compatible {
            "incompatible"
        } else if current && (metadata.mode == HostOwnerMode::Embedded || responsive) {
            "running"
        } else if current {
            "unresponsive"
        } else {
            "stale"
        },
        metadata.mode,
        metadata.pid,
        metadata.host_epoch.as_str(),
        compatible
    );
    Ok(())
}

pub(super) async fn reload_host_daemon() -> rsi::Result<()> {
    let reply = rsi::reload_service_host(&standard_paths()?).await?;
    println!("{}", serde_json::to_string(&reply).map_err(boot)?);
    Ok(())
}

#[cfg(feature = "parity-counters")]
async fn print_counters(reset: bool) -> rsi::Result<()> {
    let reply = rsi::parity_counters_snapshot(&standard_paths()?, reset).await?;
    println!("{}", serde_json::to_string(&reply).map_err(boot)?);
    Ok(())
}

#[cfg(test)]
mod launcher_tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn detached_input_is_eof_and_publication_or_exit_wakes_the_launcher() {
        for publish in [true, false] {
            let (launcher, input) = readiness_pair().unwrap();
            assert_eq!(rustix::io::read(&input, &mut [0; 1]).unwrap(), 0);
            assert_eq!(
                launcher.try_read(&mut [0; 1]).unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
            if publish {
                rustix::net::shutdown(&input, rustix::net::Shutdown::Write).unwrap();
            } else {
                drop(input);
            }
            tokio::time::timeout(Duration::from_secs(1), launcher.readable())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(launcher.try_read(&mut [0; 1]).unwrap(), 0);
        }
    }

    #[test]
    fn host_launch_preserves_the_spawn_error_and_limits_job_advice() {
        use std::io::{Error, ErrorKind};

        for (kind, hint) in [
            (ErrorKind::NotFound, false),
            (ErrorKind::PermissionDenied, cfg!(windows)),
        ] {
            let error = host_spawn_error(&Error::new(kind, "test failure")).to_string();
            assert!(error.contains("test failure"));
            assert_eq!(error.contains("Windows Job"), hint);
        }
    }

    #[test]
    fn launcher_requires_all_three_durable_authorities() {
        let root = tempfile::tempdir().unwrap();
        let make = |names: [&str; 5]| {
            let [config, data, state, cache, tmp] = names.map(|name| root.path().join(name));
            rsi_host::HostPaths::new(config, data, state, cache, tmp).unwrap()
        };
        let names = ["config", "data", "state", "cache", "tmp"];
        let selected = make(names);
        validate_launcher_homes(&selected, &make(names)).unwrap();
        for index in 0..3 {
            let mut changed = names;
            changed[index] = "different";
            assert!(
                validate_launcher_homes(&selected, &make(changed)).is_err(),
                "authority {index}"
            );
        }
        validate_launcher_homes(
            &selected,
            &make(["config", "data", "state", "other-cache", "other-tmp"]),
        )
        .unwrap();
    }
}
