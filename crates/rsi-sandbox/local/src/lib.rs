//! Local sandbox backend selection and process planning.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_sandbox::{
    ConfinedProcess, EnforcementStamp, MAXIMUM_SANDBOX_ARGUMENTS, MAXIMUM_SANDBOX_PLAN_BYTES,
    MAXIMUM_SANDBOX_WRAPPER_BYTES, ProcessRequest, Result, Sandbox, SandboxBackend,
    SandboxContract, SandboxError, SandboxFileSystem, SandboxMode, SandboxNetwork, SandboxScratch,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

mod isolated;
#[cfg(target_os = "linux")]
mod runtime_mount;

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows;

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const PROBE_SUCCESS_CODE: i32 = 23;
const BUBBLEWRAP_PROBE_ARGUMENTS: &[&str] = &[
    "--die-with-parent",
    "--new-session",
    "--unshare-all",
    "--share-net",
    "--ro-bind",
    "/",
    "/",
    "--proc",
    "/proc",
    "--dev",
    "/dev",
    "--",
    "/bin/sh",
    "-c",
    "exit 23",
];
const LANDLOCK_PROBE_ARGUMENTS: &[&str] = &["--rsi-landlock-probe", "23"];

/// Feature-probe seam injectable in deterministic tests.
#[async_trait]
pub trait SandboxProbe: fmt::Debug + Send + Sync + 'static {
    /// Returns whether this exact executable succeeds with the probe operation.
    async fn available(&self, path: &Path, arguments: &[&str]) -> Result<bool>;
}

/// Tokio process-backed system probe.
#[derive(Clone, Debug, Default)]
pub struct SystemSandboxProbe;

#[async_trait]
impl SandboxProbe for SystemSandboxProbe {
    async fn available(&self, path: &Path, arguments: &[&str]) -> Result<bool> {
        let mut command = tokio::process::Command::new(path);
        command
            .env_clear()
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let deadline = tokio::time::Instant::now() + PROBE_TIMEOUT;
        let probing = async {
            loop {
                match command.status().await {
                    Ok(status) => return Ok(status.code() == Some(PROBE_SUCCESS_CODE)),
                    Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                    Err(error) => return Err(SandboxError::Probe(error.to_string())),
                }
            }
        };
        match tokio::time::timeout_at(deadline, probing).await {
            Ok(result) if tokio::time::Instant::now() < deadline => result,
            _ => Err(SandboxError::Probe(format!(
                "probe timed out for {}",
                path.display()
            ))),
        }
    }
}

/// Explicit candidate paths accepted by [`SandboxLocalFactory`].
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SandboxLocalConfig {
    /// Absolute parent for private scratch and wrapper staging.
    #[serde(default)]
    pub temporary_root: Option<PathBuf>,
    /// bubblewrap candidates in preference order.
    #[serde(default)]
    pub bubblewrap: Vec<PathBuf>,
    /// Landlock runner candidates in preference order.
    #[serde(default)]
    pub landlock: Vec<PathBuf>,
}

impl SandboxLocalConfig {
    fn validate(&self) -> Result<()> {
        if self
            .temporary_root
            .as_ref()
            .is_some_and(|path| !path.is_absolute())
        {
            return Err(SandboxError::InvalidInput(
                "temporary_root must be absolute".into(),
            ));
        }
        let count = self
            .bubblewrap
            .len()
            .checked_add(self.landlock.len())
            .ok_or_else(|| SandboxError::InvalidInput("candidate count overflow".into()))?;
        if count > 64 {
            return Err(SandboxError::InvalidInput(
                "sandbox candidate count exceeds 64".into(),
            ));
        }
        for path in self.bubblewrap.iter().chain(&self.landlock) {
            if !path.is_absolute() {
                return Err(SandboxError::InvalidInput(
                    "sandbox candidate paths must be absolute".into(),
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct Service {
    #[cfg(windows)]
    temporary_root: Arc<PathBuf>,
    generation: rsi_sandbox::SandboxGeneration,
    backend: Option<Arc<SelectedBackend>>,
    workers: Arc<tokio::sync::Semaphore>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BackendKind {
    Bubblewrap,
    Landlock,
}

#[derive(Debug)]
struct StagedWrapper {
    _directory: tempfile::TempDir,
    path: PathBuf,
}

#[derive(Debug)]
struct SelectedBackend {
    kind: BackendKind,
    sha256: String,
    temporary_root: PathBuf,
    pending: Mutex<Vec<u8>>,
    staged: OnceLock<StagedWrapper>,
    #[cfg(target_os = "linux")]
    runtime_mount: Option<PathBuf>,
}

impl SelectedBackend {
    fn new(kind: BackendKind, bytes: Vec<u8>, sha256: String, temporary_root: PathBuf) -> Self {
        Self {
            kind,
            sha256,
            temporary_root,
            pending: Mutex::new(bytes),
            staged: OnceLock::new(),
            #[cfg(target_os = "linux")]
            runtime_mount: None,
        }
    }

    fn ensure_staged(&self) -> Result<&Path> {
        if let Some(staged) = self.staged.get() {
            return Ok(&staged.path);
        }

        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Another worker may have published the path while we waited.
        if let Some(staged) = self.staged.get() {
            return Ok(&staged.path);
        }
        let staged = materialize_wrapper(&pending, &self.temporary_root)?;
        *pending = Vec::new();
        Ok(&self.staged.get_or_init(|| staged).path)
    }
}

#[derive(Debug)]
struct ProbeBudget {
    remaining: Duration,
}

impl ProbeBudget {
    fn new() -> Self {
        Self {
            remaining: PROBE_TIMEOUT,
        }
    }

    fn exhausted(&self) -> bool {
        self.remaining.is_zero()
    }

    async fn available(
        &mut self,
        probe: &dyn SandboxProbe,
        path: &Path,
        arguments: &[&str],
    ) -> bool {
        if self.exhausted() {
            return false;
        }
        let started = tokio::time::Instant::now();
        let result = tokio::time::timeout(self.remaining, probe.available(path, arguments)).await;
        self.remaining = self.remaining.saturating_sub(started.elapsed());
        match result {
            Ok(Ok(true)) => true,
            Ok(Ok(false) | Err(_)) => false,
            Err(_) => {
                self.remaining = Duration::ZERO;
                false
            }
        }
    }
}

#[async_trait]
impl Sandbox for Service {
    async fn verify_isolated_limits(
        &self,
        request: &rsi_sandbox::IsolatedProcessRequest,
        user_runtime: &Path,
    ) -> Result<()> {
        isolated::verify(self, request, user_runtime).await
    }
    async fn confine_isolated(
        &self,
        request: rsi_sandbox::IsolatedProcessRequest,
    ) -> Result<ConfinedProcess> {
        self.prepare(move |service| service.isolated_plan(request))
            .await
    }

    async fn workspace_read(
        &self,
        request: rsi_sandbox::WorkspaceReadRequest,
    ) -> Result<rsi_sandbox::WorkspaceReadScope> {
        rsi_sandbox::WorkspaceReadScope::new(request, self.generation.clone())
    }
    async fn confine(&self, request: ProcessRequest) -> Result<ConfinedProcess> {
        self.confine_workspace(request, vec![]).await
    }
    async fn confine_workspace(
        &self,
        request: ProcessRequest,
        extra_workspaces: Vec<PathBuf>,
    ) -> Result<ConfinedProcess> {
        self.prepare(move |service| service.confine_view(request, false, extra_workspaces))
            .await
    }
    async fn confine_source_reader(&self, request: ProcessRequest) -> Result<ConfinedProcess> {
        if request.mode != SandboxMode::ReadOnly
            || request.stdio != rsi_sandbox::ProcessStdio::Pipes
        {
            return Err(SandboxError::Unsupported(request.mode));
        }
        self.prepare(move |service| service.confine_view(request, true, vec![]))
            .await
    }
}
impl Service {
    async fn prepare<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Self) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let permit = self
            .workers
            .clone()
            .try_acquire_owned()
            .map_err(|_| SandboxError::Capacity)?;
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work(&service)
        })
        .await
        .map_err(|_| SandboxError::Preparation)?
    }

    fn isolated_plan(
        &self,
        request: rsi_sandbox::IsolatedProcessRequest,
    ) -> Result<ConfinedProcess> {
        request.validate()?;
        let backend = self
            .backend
            .as_ref()
            .ok_or(SandboxError::Unsupported(SandboxMode::ReadOnly))?;
        if backend.kind != BackendKind::Bubblewrap {
            return Err(SandboxError::Unsupported(SandboxMode::ReadOnly));
        }
        if !request.supervisor.is_file() {
            return Err(SandboxError::InvalidInput(
                "missing isolated supervisor".into(),
            ));
        }
        let backend_path = backend.ensure_staged()?;
        let mut arguments: Vec<OsString> = vec![
            "--user".into(),
            "--wait".into(),
            "--pipe".into(),
            "--quiet".into(),
            "--collect".into(),
            format!("--unit={}", request.unit).into(),
            "--property=MemoryMax=1073741824".into(),
            "--property=TasksMax=256".into(),
            "--property=RuntimeMaxSec=600".into(),
            "--property=TimeoutStopSec=10".into(),
            "--property=KillMode=control-group".into(),
            "--property=UMask=0077".into(),
            backend_path.as_os_str().to_owned(),
            "--die-with-parent".into(),
            "--new-session".into(),
            "--unshare-all".into(),
            "--clearenv".into(),
            "--setenv".into(),
            "HOME".into(),
            "/tmp".into(),
            "--setenv".into(),
            "LANG".into(),
            "C.UTF-8".into(),
            "--setenv".into(),
            "PATH".into(),
            "/usr/bin".into(),
        ];
        for mount in &request.mounts {
            let metadata = std::fs::symlink_metadata(&mount.source)
                .map_err(|e| SandboxError::InvalidInput(e.to_string()))?;
            if metadata.file_type().is_symlink() || !(metadata.is_dir() || metadata.is_file()) {
                return Err(SandboxError::InvalidInput(
                    "isolated resource is not a fixed file or directory".into(),
                ));
            }
            arguments.extend([
                "--ro-bind".into(),
                mount.source.as_os_str().to_owned(),
                mount.destination.as_os_str().to_owned(),
            ]);
        }
        arguments.extend([
            "--proc".into(),
            "/proc".into(),
            "--dev".into(),
            "/dev".into(),
            "--tmpfs".into(),
            "/tmp".into(),
            "--chdir".into(),
            "/tmp".into(),
            "--".into(),
            request.program.into_os_string(),
        ]);
        arguments.extend(request.arguments.into_iter().map(OsString::from));
        let mut evidence = stamp(
            SandboxMode::ReadOnly,
            Some(backend),
            request.workspace.clone(),
            SandboxNetwork::Isolated,
        );
        evidence.scratch = rsi_sandbox::SandboxScratch::PrivateTmp;
        evidence.validate()?;
        Ok(ConfinedProcess {
            owner: None,
            stdio: rsi_sandbox::ProcessStdio::Pipes,
            program: request.supervisor,
            arguments,
            cwd: request.workspace,
            stamp: evidence,
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive platform admission decision"
    )]
    fn confine_view(
        &self,
        request: ProcessRequest,
        source_reader: bool,
        extra_workspaces: Vec<PathBuf>,
    ) -> Result<ConfinedProcess> {
        if !extra_workspaces.is_empty()
            && (self
                .backend
                .as_ref()
                .is_none_or(|backend| backend.kind != BackendKind::Bubblewrap)
                || request.mode == SandboxMode::DangerFullAccess
                || request.stdio == rsi_sandbox::ProcessStdio::Pty
                || !cfg!(target_os = "linux")
                || extra_workspaces.len() > 16)
        {
            return Err(SandboxError::Unsupported(request.mode));
        }
        let (program, cwd, workspace) = validate_request(&request)?;
        if request.stdio == rsi_sandbox::ProcessStdio::Pty
            && request.mode == SandboxMode::DangerFullAccess
            && !cfg!(windows)
        {
            return Err(SandboxError::Unsupported(request.mode));
        }
        if request.mode == SandboxMode::DangerFullAccess {
            return Ok(ConfinedProcess {
                owner: None,
                stdio: request.stdio,
                program,
                arguments: request.arguments.into_iter().map(OsString::from).collect(),
                cwd,
                stamp: stamp(request.mode, None, workspace, SandboxNetwork::Host),
            });
        }
        #[cfg(windows)]
        if self.backend.is_none() && !source_reader {
            return windows::confine(request, program, cwd, workspace, &self.temporary_root);
        }
        let backend = self
            .backend
            .as_deref()
            .ok_or(SandboxError::Unsupported(request.mode))?;
        if source_reader && backend.kind != BackendKind::Bubblewrap {
            return Err(SandboxError::Unsupported(request.mode));
        }
        let backend_path = backend.ensure_staged()?;
        if request.mode == SandboxMode::WorkspaceWrite && {
            let launcher = backend_path
                .canonicalize()
                .map_err(|_| SandboxError::Preparation)?;
            launcher.starts_with(&workspace)
                || extra_workspaces
                    .iter()
                    .any(|path| launcher.starts_with(path))
        } {
            return Err(SandboxError::InvalidInput(
                "sandbox launcher overlaps the writable workspace; select another scratch home"
                    .into(),
            ));
        }
        let target_program = program.into_os_string();
        let target_cwd = cwd.clone().into_os_string();
        let target_workspace = workspace.clone().into_os_string();
        let (bind_source, owner) = workspace_source(&request, &cwd, &workspace)?;
        #[cfg(target_os = "linux")]
        let mut owner = owner;
        let arguments = match backend.kind {
            BackendKind::Bubblewrap => {
                let mut arguments = bubblewrap_prefix(source_reader);
                if request.stdio == rsi_sandbox::ProcessStdio::Pty {
                    arguments.retain(|argument| argument != "--new-session");
                }
                #[cfg(target_os = "linux")]
                if !source_reader {
                    runtime_mount::append(
                        &mut arguments,
                        backend.runtime_mount.as_deref(),
                        &request.program,
                        &workspace,
                        &extra_workspaces,
                    )?;
                }
                #[cfg(target_os = "linux")]
                if !extra_workspaces.is_empty() {
                    use std::os::fd::AsRawFd;
                    let mut pins = Vec::with_capacity(extra_workspaces.len());
                    for root in &extra_workspaces {
                        if !root.is_absolute()
                            || root
                                .components()
                                .any(|c| matches!(c, std::path::Component::ParentDir))
                        {
                            return Err(SandboxError::InvalidInput(
                                "extra workspace must be absolute and normalized".into(),
                            ));
                        }
                        let directory = pin_workspace(root)?;
                        arguments.extend([
                            if request.mode == SandboxMode::WorkspaceWrite {
                                "--bind-fd"
                            } else {
                                "--ro-bind-fd"
                            }
                            .into(),
                            directory.as_raw_fd().to_string().into(),
                            root.as_os_str().to_owned(),
                        ]);
                        pins.push(directory);
                    }
                    owner = Some(rsi_sandbox::ProcessPlanOwner::linux_directories(pins));
                }
                arguments.extend([
                    match (request.mode, request.stdio) {
                        (SandboxMode::WorkspaceWrite, rsi_sandbox::ProcessStdio::Pty) => {
                            "--bind-fd"
                        }
                        (_, rsi_sandbox::ProcessStdio::Pty) => "--ro-bind-fd",
                        (SandboxMode::WorkspaceWrite, _) => "--bind",
                        _ => "--ro-bind",
                    }
                    .into(),
                    if request.stdio == rsi_sandbox::ProcessStdio::Pty {
                        "3".into()
                    } else {
                        bind_source.clone()
                    },
                    target_workspace.clone(),
                ]);
                arguments.extend(["--chdir".into(), target_cwd, "--".into(), target_program]);
                arguments.extend(request.arguments.into_iter().map(OsString::from));
                arguments
            }
            BackendKind::Landlock => {
                if request.stdio == rsi_sandbox::ProcessStdio::Pty {
                    return Err(SandboxError::Unsupported(request.mode));
                }
                let mut arguments: Vec<OsString> = vec![
                    "--mode".into(),
                    request.mode.as_str().into(),
                    "--workspace".into(),
                    target_workspace,
                    "--cwd".into(),
                    target_cwd,
                    "--".into(),
                    target_program,
                ];
                arguments.extend(request.arguments.into_iter().map(OsString::from));
                arguments
            }
        };
        let wrapper = backend_path.to_owned();
        let (wrapper, arguments, cwd) = if request.stdio == rsi_sandbox::ProcessStdio::Pty {
            pty_launch(wrapper, arguments, PathBuf::from(bind_source))?
        } else {
            (wrapper, arguments, cwd)
        };
        validate_plan(&wrapper, &arguments, &cwd, &workspace)?;
        let mut evidence = stamp(
            request.mode,
            Some(backend),
            workspace,
            if source_reader {
                SandboxNetwork::Isolated
            } else {
                SandboxNetwork::Host
            },
        );
        evidence.extra_workspaces = extra_workspaces;
        if source_reader {
            evidence.scratch = SandboxScratch::Host;
            evidence.validate()?;
        }
        Ok(ConfinedProcess {
            owner,
            stdio: request.stdio,
            program: wrapper,
            arguments,
            cwd,
            stamp: evidence,
        })
    }
}

fn bubblewrap_prefix(source_reader: bool) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = vec![
        "--die-with-parent".into(),
        "--new-session".into(),
        "--unshare-all".into(),
    ];
    if !source_reader {
        arguments.push("--share-net".into());
    }
    arguments.extend(["--ro-bind".into(), "/".into(), "/".into()]);
    if !source_reader {
        arguments.extend(["--tmpfs".into(), "/tmp".into()]);
    }
    arguments.extend([
        "--proc".into(),
        "/proc".into(),
        "--dev".into(),
        "/dev".into(),
    ]);
    arguments
}

/// Ordinary plugin factory for one selected local sandbox backend.
#[derive(Clone, Debug)]
pub struct SandboxLocalFactory {
    probe: Arc<dyn SandboxProbe>,
    require_restricted_backend: bool,
    installation_root: Option<Arc<Path>>,
}

impl Default for SandboxLocalFactory {
    fn default() -> Self {
        Self {
            probe: Arc::new(SystemSandboxProbe),
            require_restricted_backend: false,
            installation_root: None,
        }
    }
}

impl SandboxLocalFactory {
    /// Creates a factory with an injected feature probe.
    pub fn with_probe(probe: Arc<dyn SandboxProbe>) -> Self {
        Self {
            probe,
            require_restricted_backend: false,
            installation_root: None,
        }
    }

    /// Supplies a canonical prefix admitted by the embedding installation owner.
    #[must_use]
    pub fn with_installation_root(mut self, root: Option<Arc<Path>>) -> Self {
        self.installation_root = root;
        self
    }

    /// Requires a verified restricted backend before activation can publish.
    #[must_use]
    pub fn require_restricted_backend(mut self) -> Self {
        self.require_restricted_backend = true;
        self
    }

    async fn stage_available(
        &self,
        kind: BackendKind,
        path: PathBuf,
        arguments: &'static [&'static str],
        probe_budget: &mut ProbeBudget,
        temporary_root: &Path,
    ) -> rsi_meta::Result<Option<SelectedBackend>> {
        if probe_budget.exhausted() {
            return Ok(None);
        }
        let probe_root = temporary_root.to_owned();
        let prepared =
            tokio::task::spawn_blocking(move || prepare_probe_candidate(kind, &path, &probe_root))
                .await
                .map_err(|error| MetaError::Activation(error.to_string()))?;
        let Ok((backend, probe, created_root)) = prepared else {
            return Ok(None);
        };
        let available = probe_budget
            .available(self.probe.as_ref(), &probe.path, arguments)
            .await;
        drop(probe);
        if created_root {
            let _ = std::fs::remove_dir(temporary_root);
        }
        if available {
            Ok(Some(backend))
        } else {
            Ok(None)
        }
    }
}

#[async_trait]
impl PluginFactory for SandboxLocalFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config: SandboxLocalConfig = SandboxLocalConfig::deserialize(desired)
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        config
            .validate()
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        let retained = config
            .bubblewrap
            .iter()
            .chain(&config.landlock)
            .chain(config.temporary_root.iter())
            .map(|path| path.as_os_str().len())
            .sum();
        Ok(PreparedActivation::unchanged_with_state(config, retained))
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config = plan.take_state::<SandboxLocalConfig>()?;
        let temporary_root = config
            .temporary_root
            .clone()
            .unwrap_or_else(std::env::temp_dir);
        let configured_candidates = config.bubblewrap.len() + config.landlock.len();
        let mut considered_candidates = 0_usize;
        let mut probe_budget = ProbeBudget::new();
        let mut selected = None;
        for path in config.bubblewrap {
            if probe_budget.exhausted() {
                break;
            }
            considered_candidates += 1;
            if let Some(staged) = self
                .stage_available(
                    BackendKind::Bubblewrap,
                    path,
                    BUBBLEWRAP_PROBE_ARGUMENTS,
                    &mut probe_budget,
                    &temporary_root,
                )
                .await?
            {
                selected = Some(staged);
                break;
            }
        }
        if selected.is_none() {
            for path in config.landlock {
                if probe_budget.exhausted() {
                    break;
                }
                considered_candidates += 1;
                if let Some(staged) = self
                    .stage_available(
                        BackendKind::Landlock,
                        path,
                        LANDLOCK_PROBE_ARGUMENTS,
                        &mut probe_budget,
                        &temporary_root,
                    )
                    .await?
                {
                    selected = Some(staged);
                    break;
                }
            }
        }
        if self.require_restricted_backend && selected.is_none() && !cfg!(windows) {
            let reason = if probe_budget.exhausted() {
                let skipped = configured_candidates.saturating_sub(considered_candidates);
                match skipped {
                    0 => "the shared behavior-probe budget was exhausted during candidate probing"
                        .to_owned(),
                    1 => "the shared behavior-probe budget was exhausted during candidate probing; 1 later configured candidate was skipped"
                        .to_owned(),
                    _ => format!(
                        "the shared behavior-probe budget was exhausted during candidate probing; {skipped} later configured candidates were skipped"
                    ),
                }
            } else {
                "no configured candidate passed its behavior probe".to_owned()
            };
            return Err(MetaError::Activation(format!(
                "restricted sandbox backend is required but {reason}"
            )));
        }
        #[cfg(target_os = "linux")]
        if let Some(backend) = selected
            .as_mut()
            .filter(|b| b.kind == BackendKind::Bubblewrap)
        {
            backend.runtime_mount = runtime_mount::current(self.installation_root.as_deref());
        }
        let sandbox: Arc<dyn Sandbox> = Arc::new(Service {
            #[cfg(windows)]
            temporary_root: Arc::new(temporary_root),
            generation: rsi_sandbox::SandboxGeneration::default(),
            backend: selected.map(Arc::new),
            workers: Arc::new(tokio::sync::Semaphore::new(4)),
        });
        plan.provide_local::<SandboxContract>(sandbox)
    }
}

fn workspace_source(
    request: &ProcessRequest,
    cwd: &Path,
    workspace: &Path,
) -> Result<(OsString, Option<rsi_sandbox::ProcessPlanOwner>)> {
    if request.stdio != rsi_sandbox::ProcessStdio::Pty {
        return Ok((workspace.as_os_str().to_owned(), None));
    }
    if workspace != request.workspace || cwd != request.cwd {
        return Err(SandboxError::InvalidInput(
            "PTY paths must remain canonical".into(),
        ));
    }
    let (source, owner) = pin_pty_workspace(workspace)?;
    Ok((source, Some(owner)))
}

fn pty_launch(
    wrapper: PathBuf,
    arguments: Vec<OsString>,
    cwd: PathBuf,
) -> Result<(PathBuf, Vec<OsString>, PathBuf)> {
    // portable-pty closes extra descriptors. Carry the pin as cwd, then open fd 3
    // in the child. Privileged mode ignores BASH_ENV and inherited shell functions.
    // All caller arguments are positional; none become shell source.
    let mut launch = vec![
        "--noprofile".into(),
        "--norc".into(),
        "-p".into(),
        "-c".into(),
        "exec 3<. && exec \"$@\"".into(),
        "rsi-pty-plan".into(),
        wrapper.into_os_string(),
    ];
    launch.extend(arguments);
    let shell = PathBuf::from("/bin/bash").canonicalize().map_err(|error| {
        SandboxError::InvalidInput(format!("PTY launcher unavailable: {error}"))
    })?;
    Ok((shell, launch, cwd))
}

#[cfg(target_os = "linux")]
fn pin_pty_workspace(workspace: &Path) -> Result<(OsString, rsi_sandbox::ProcessPlanOwner)> {
    use std::os::fd::AsRawFd;
    let file = pin_workspace(workspace)?;
    let source = format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd()).into();
    Ok((source, rsi_sandbox::ProcessPlanOwner::new(file)))
}

#[cfg(target_os = "linux")]
fn pin_workspace(workspace: &Path) -> Result<std::fs::File> {
    let fd = rustix::fs::openat2(
        rustix::fs::CWD,
        workspace,
        rustix::fs::OFlags::PATH | rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
        rustix::fs::ResolveFlags::NO_SYMLINKS,
    )
    .map_err(|error| SandboxError::InvalidInput(format!("PTY workspace pin failed: {error}")))?;
    let file = std::fs::File::from(fd);
    let metadata = file
        .metadata()
        .map_err(|error| SandboxError::InvalidInput(error.to_string()))?;
    for protected in ["/", "/tmp"] {
        if matches_protected_root(&metadata, Path::new(protected))? {
            return Err(SandboxError::InvalidInput(
                "PTY workspace pin names a protected root".into(),
            ));
        }
    }
    Ok(file)
}
#[cfg(target_os = "linux")]
fn matches_protected_root(metadata: &std::fs::Metadata, protected: &Path) -> Result<bool> {
    use std::os::unix::fs::MetadataExt;
    match std::fs::metadata(protected) {
        Ok(root) => Ok(metadata.dev() == root.dev() && metadata.ino() == root.ino()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(SandboxError::InvalidInput(error.to_string())),
    }
}
#[cfg(not(target_os = "linux"))]
fn pin_pty_workspace(_: &Path) -> Result<(OsString, rsi_sandbox::ProcessPlanOwner)> {
    Err(SandboxError::InvalidInput(
        "PTY workspace pin requires Linux".into(),
    ))
}

fn validate_request(request: &ProcessRequest) -> Result<(PathBuf, PathBuf, PathBuf)> {
    if request.arguments.len() > MAXIMUM_SANDBOX_ARGUMENTS {
        return Err(SandboxError::InvalidInput(
            "process argument count is too large".into(),
        ));
    }
    if !request.program.is_absolute() {
        return Err(SandboxError::InvalidInput(
            "process program must be absolute".into(),
        ));
    }
    #[cfg(windows)]
    let metadata = std::fs::symlink_metadata(&request.program).and_then(|entry| {
        if entry.is_symlink() {
            std::fs::metadata(&request.program)
        } else {
            Ok(entry)
        }
    });
    #[cfg(not(windows))]
    let metadata = std::fs::metadata(&request.program);
    let metadata = metadata
        .map_err(|error| SandboxError::InvalidInput(format!("program is unavailable: {error}")))?;
    if !metadata.is_file() {
        return Err(SandboxError::InvalidInput(
            "process program is not a file".into(),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(SandboxError::InvalidInput(
                "process program is not executable".into(),
            ));
        }
    }
    // The caller's spelling determines argv[0] and Windows alias dispatch.
    let program = request.program.clone();
    let cwd = canonical_directory(&request.cwd, "cwd")?;
    let workspace = canonical_directory(&request.workspace, "workspace")?;
    if request.mode != SandboxMode::DangerFullAccess {
        if workspace.parent().is_none() {
            return Err(SandboxError::InvalidInput(
                "restricted workspace cannot be the filesystem root".into(),
            ));
        }
        #[cfg(unix)]
        if canonical_optional_directory(Path::new("/tmp"), "system temporary root")?
            .is_some_and(|system_temporary_root| workspace == system_temporary_root)
        {
            return Err(SandboxError::InvalidInput(
                "restricted workspace cannot be the system temporary root".into(),
            ));
        }
    }
    validate_plan(&program, &request.arguments, &cwd, &workspace)?;
    Ok((program, cwd, workspace))
}

fn canonical_directory(path: &Path, kind: &str) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(SandboxError::InvalidInput(format!(
            "{kind} must be a native absolute path"
        )));
    }
    let canonical = path
        .canonicalize()
        .map_err(|error| SandboxError::InvalidInput(format!("{kind} is unavailable: {error}")))?;
    if !canonical.is_dir() {
        return Err(SandboxError::InvalidInput(format!(
            "{kind} is not a directory"
        )));
    }
    Ok(canonical)
}

#[cfg(unix)]
fn canonical_optional_directory(path: &Path, kind: &str) -> Result<Option<PathBuf>> {
    let canonical = match path.canonicalize() {
        Ok(canonical) => canonical,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(SandboxError::InvalidInput(format!(
                "{kind} is unavailable: {error}"
            )));
        }
    };
    if !canonical.is_dir() {
        return Err(SandboxError::InvalidInput(format!(
            "{kind} is not a directory"
        )));
    }
    Ok(Some(canonical))
}

fn validate_plan<T: AsRef<OsStr>>(
    program: &Path,
    arguments: &[T],
    cwd: &Path,
    workspace: &Path,
) -> Result<()> {
    let bytes = program
        .as_os_str()
        .len()
        .checked_add(cwd.as_os_str().len())
        .and_then(|total| total.checked_add(workspace.as_os_str().len()))
        .and_then(|total| {
            arguments.iter().try_fold(total, |sum, argument| {
                sum.checked_add(argument.as_ref().len())
            })
        })
        .ok_or_else(|| SandboxError::InvalidInput("sandbox plan length overflow".into()))?;
    if bytes > MAXIMUM_SANDBOX_PLAN_BYTES {
        return Err(SandboxError::InvalidInput(
            "sandbox process plan is too large".into(),
        ));
    }
    Ok(())
}

fn read_candidate_bytes(source: &Path) -> Result<(Vec<u8>, String)> {
    use std::io::{ErrorKind, Read as _};
    let mut source = open_candidate(source)?;
    let mut bytes = Vec::new();
    let mut digest = Sha256::new();
    let mut buffer = [0; 8192];
    loop {
        let len = match source.read(&mut buffer) {
            Ok(0) => break,
            Ok(len) => len,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(SandboxError::Probe(error.to_string())),
        };
        if bytes.len().saturating_add(len) > MAXIMUM_SANDBOX_WRAPPER_BYTES {
            return Err(SandboxError::Probe(format!(
                "sandbox wrapper exceeds {MAXIMUM_SANDBOX_WRAPPER_BYTES} bytes"
            )));
        }
        let chunk = &buffer[..len];
        bytes.extend_from_slice(chunk);
        digest.update(chunk);
    }
    Ok((bytes, hex::encode(digest.finalize())))
}

fn materialize_wrapper(bytes: &[u8], temporary_root: &Path) -> Result<StagedWrapper> {
    use std::io::Write as _;
    std::fs::create_dir_all(temporary_root)
        .map_err(|error| SandboxError::Probe(error.to_string()))?;
    let directory = tempfile::Builder::new()
        .prefix("rsi-sandbox-wrapper-")
        .tempdir_in(temporary_root)
        .map_err(|error| SandboxError::Probe(error.to_string()))?;
    let staged = directory.path().join("wrapper");
    let mut destination = create_staged_wrapper(&staged)?;
    destination
        .write_all(bytes)
        .map_err(|error| SandboxError::Probe(error.to_string()))?;
    drop(destination);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o500))
            .map_err(|error| SandboxError::Probe(error.to_string()))?;
    }
    Ok(StagedWrapper {
        _directory: directory,
        path: staged,
    })
}

fn prepare_probe_candidate(
    kind: BackendKind,
    source: &Path,
    temporary_root: &Path,
) -> Result<(SelectedBackend, StagedWrapper, bool)> {
    let (bytes, sha256) = read_candidate_bytes(source)?;
    let created_root = !temporary_root.exists();
    let staged = materialize_wrapper(&bytes, temporary_root)?;
    let backend = SelectedBackend::new(kind, bytes, sha256, temporary_root.to_owned());
    Ok((backend, staged, created_root))
}

#[cfg(unix)]
fn open_candidate(path: &Path) -> Result<std::fs::File> {
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};

    let path_metadata =
        std::fs::symlink_metadata(path).map_err(|error| SandboxError::Probe(error.to_string()))?;
    if path_metadata.file_type().is_symlink() || !path_metadata.file_type().is_file() {
        return Err(SandboxError::Probe(
            "sandbox candidate must be a real regular file".into(),
        ));
    }
    if path_metadata.len() > MAXIMUM_SANDBOX_WRAPPER_BYTES as u64 {
        return Err(SandboxError::Probe(format!(
            "sandbox wrapper exceeds {MAXIMUM_SANDBOX_WRAPPER_BYTES} bytes"
        )));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| SandboxError::Probe(error.to_string()))?;
    let opened = file
        .metadata()
        .map_err(|error| SandboxError::Probe(error.to_string()))?;
    if !opened.file_type().is_file()
        || opened.dev() != path_metadata.dev()
        || opened.ino() != path_metadata.ino()
    {
        return Err(SandboxError::Probe(
            "sandbox candidate changed while opening".into(),
        ));
    }
    Ok(file)
}

#[cfg(not(unix))]
fn open_candidate(path: &Path) -> Result<std::fs::File> {
    let metadata =
        std::fs::symlink_metadata(path).map_err(|error| SandboxError::Probe(error.to_string()))?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Err(SandboxError::Probe(
            "sandbox candidate must be a real regular file".into(),
        ));
    }
    if metadata.len() > MAXIMUM_SANDBOX_WRAPPER_BYTES as u64 {
        return Err(SandboxError::Probe(format!(
            "sandbox wrapper exceeds {MAXIMUM_SANDBOX_WRAPPER_BYTES} bytes"
        )));
    }
    std::fs::File::open(path).map_err(|error| SandboxError::Probe(error.to_string()))
}

fn create_staged_wrapper(path: &Path) -> Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o500).custom_flags(libc::O_CLOEXEC);
    }
    options
        .open(path)
        .map_err(|error| SandboxError::Probe(error.to_string()))
}

fn stamp(
    mode: SandboxMode,
    backend: Option<&SelectedBackend>,
    workspace: PathBuf,
    network: SandboxNetwork,
) -> EnforcementStamp {
    let filesystem = match mode {
        SandboxMode::ReadOnly => SandboxFileSystem::ReadOnly,
        SandboxMode::WorkspaceWrite => SandboxFileSystem::WorkspaceWrite,
        SandboxMode::DangerFullAccess => SandboxFileSystem::Unconfined,
    };
    let durable_backend = match backend {
        Some(SelectedBackend {
            kind: BackendKind::Bubblewrap,
            sha256,
            ..
        }) => SandboxBackend::Bubblewrap {
            sha256: sha256.clone(),
        },
        Some(SelectedBackend {
            kind: BackendKind::Landlock,
            sha256,
            ..
        }) => SandboxBackend::Landlock {
            sha256: sha256.clone(),
        },
        None => SandboxBackend::Unconfined,
    };
    let scratch = if backend.is_some_and(|backend| backend.kind == BackendKind::Bubblewrap) {
        SandboxScratch::PrivateTmp
    } else {
        SandboxScratch::Host
    };
    let stamp = EnforcementStamp {
        extra_workspaces: vec![],
        requested: mode,
        backend: durable_backend,
        workspace,
        filesystem,
        scratch,
        network,
    };
    debug_assert!(stamp.validate().is_ok());
    stamp
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn wrapper_staging_is_lazy_uses_selected_scratch_parent_and_cleans_up() {
        let root = tempfile::tempdir().unwrap();
        let scratch = root.path().join("selected");
        let source = root.path().join("candidate");
        let contents = b"staging fixture".repeat(1800);
        std::fs::write(&source, &contents).unwrap();
        let (backend, probe, created_root) =
            prepare_probe_candidate(BackendKind::Landlock, &source, &scratch).unwrap();
        assert_eq!(
            probe.path.parent().unwrap().parent(),
            Some(scratch.as_path())
        );
        assert_eq!(std::fs::read(&probe.path).unwrap(), contents);
        drop(probe);
        if created_root {
            let _ = std::fs::remove_dir(&scratch);
        }
        assert!(
            !scratch.exists(),
            "probe cleanup must leave zero files or empty scratch root on disk while idle"
        );
        std::fs::write(&source, b"replacement").unwrap();
        std::fs::write(&scratch, b"unavailable").unwrap();
        assert!(backend.ensure_staged().is_err());
        std::fs::remove_file(&scratch).unwrap();
        let staged_path = backend.ensure_staged().unwrap();
        let staged_dir = staged_path.parent().unwrap().to_owned();
        assert_eq!(staged_dir.parent(), Some(scratch.as_path()));
        assert_eq!(std::fs::read(staged_path).unwrap(), contents);
        assert!(std::ptr::eq(staged_path, backend.ensure_staged().unwrap()));
        assert_eq!(backend.pending.lock().unwrap().capacity(), 0);
        assert_eq!(backend.sha256, hex::encode(Sha256::digest(&contents)));
        drop(backend);
        assert!(!staged_dir.exists());
    }

    #[test]
    fn scratch_configuration_rejects_relative_paths_before_activation() {
        let config: SandboxLocalConfig = serde_json::from_value(serde_json::json!({
            "temporary_root": "relative"
        }))
        .unwrap();
        assert!(matches!(
            config.validate(),
            Err(SandboxError::InvalidInput(_))
        ));
    }

    #[test]
    fn writable_workspace_cannot_replace_the_staged_launcher() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().canonicalize().unwrap();
        let source = workspace.join("source");
        std::fs::write(&source, b"launcher").unwrap();
        let (bytes, sha256) = read_candidate_bytes(&source).unwrap();
        let backend =
            SelectedBackend::new(BackendKind::Landlock, bytes, sha256, workspace.join(".tmp"));
        let service = Service {
            #[cfg(windows)]
            temporary_root: Arc::new(workspace.join(".tmp")),
            generation: rsi_sandbox::SandboxGeneration::default(),
            backend: Some(Arc::new(backend)),
            workers: Arc::new(tokio::sync::Semaphore::new(4)),
        };
        let request = ProcessRequest {
            stdio: rsi_sandbox::ProcessStdio::Pipes,
            mode: SandboxMode::WorkspaceWrite,
            program: std::env::current_exe().unwrap(),
            arguments: vec![],
            cwd: workspace.clone(),
            workspace,
        };
        assert!(
            matches!(service.confine_view(request, false, vec![]), Err(SandboxError::InvalidInput(message)) if message.contains("launcher overlaps"))
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_pty_preserves_explicit_full_access_and_refuses_restricted_requests() {
        let directory = tempfile::tempdir().unwrap();
        let service = Service {
            #[cfg(windows)]
            temporary_root: Arc::new(std::env::temp_dir()),
            generation: rsi_sandbox::SandboxGeneration::default(),
            backend: None,
            workers: Arc::new(tokio::sync::Semaphore::new(4)),
        };
        for mode in [
            SandboxMode::DangerFullAccess,
            SandboxMode::ReadOnly,
            SandboxMode::WorkspaceWrite,
        ] {
            let result = service
                .confine(ProcessRequest {
                    stdio: rsi_sandbox::ProcessStdio::Pty,
                    mode,
                    program: PathBuf::from(std::env::var_os("SystemRoot").unwrap())
                        .join("System32/cmd.exe"),
                    arguments: vec![],
                    cwd: directory.path().to_owned(),
                    workspace: directory.path().to_owned(),
                })
                .await;
            if mode == SandboxMode::DangerFullAccess {
                let plan = result.unwrap();
                assert_eq!(plan.stdio, rsi_sandbox::ProcessStdio::Pty);
                assert_eq!(plan.stamp.requested, mode);
                assert_eq!(plan.stamp.backend, SandboxBackend::Unconfined);
            } else {
                assert!(
                    matches!(result, Err(SandboxError::Unsupported(actual)) if actual == mode),
                    "a restricted Windows request must never become an unconfined PTY"
                );
            }
        }
    }

    #[test]
    fn restricted_workspace_rejects_its_native_root_but_accepts_a_directory() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = directory.path().canonicalize().unwrap();
        let mut request = ProcessRequest {
            stdio: rsi_sandbox::ProcessStdio::Pipes,
            mode: SandboxMode::WorkspaceWrite,
            program: std::env::current_exe().unwrap(),
            arguments: vec![],
            cwd: workspace.clone(),
            workspace: workspace.ancestors().last().unwrap().to_path_buf(),
        };
        assert!(matches!(
            validate_request(&request),
            Err(SandboxError::InvalidInput(message)) if message == "restricted workspace cannot be the filesystem root"
        ));
        request.workspace = workspace;
        assert!(validate_request(&request).is_ok());
    }

    #[derive(Debug)]
    struct AvailableProbe {
        calls: AtomicUsize,
    }

    #[async_trait]
    impl SandboxProbe for AvailableProbe {
        async fn available(&self, _path: &Path, _arguments: &[&str]) -> Result<bool> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn elapsed_staging_time_does_not_consume_behavior_probe_budget() {
        let mut budget = ProbeBudget::new();
        tokio::time::advance(PROBE_TIMEOUT + Duration::from_secs(1)).await;
        let probe = AvailableProbe {
            calls: AtomicUsize::new(0),
        };

        assert!(
            budget
                .available(&probe, Path::new("/staged/backend"), &[])
                .await
        );
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
    }

    #[cfg(unix)]
    #[test]
    fn missing_optional_protected_directory_is_not_a_request_failure() {
        let temporary = tempfile::tempdir().unwrap();
        let missing = temporary.path().join("missing");

        assert!(matches!(
            canonical_optional_directory(&missing, "optional protected directory"),
            Ok(None)
        ));
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn pinned_root_identity_skips_absent_roots_but_recognizes_existing_ones() {
        let temporary = tempfile::tempdir().unwrap();
        let metadata = temporary.path().metadata().unwrap();
        assert!(!matches_protected_root(&metadata, &temporary.path().join("absent")).unwrap());
        assert!(matches_protected_root(&metadata, temporary.path()).unwrap());
    }
}

#[cfg(test)]
mod worker_tests {
    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn cancelled_waiters_retain_worker_capacity_and_staged_backend_until_completion() {
        let scratch = tempfile::tempdir().unwrap();
        let backend = SelectedBackend::new(
            BackendKind::Landlock,
            b"worker-test".to_vec(),
            hex::encode(Sha256::digest(b"worker-test")),
            scratch.path().to_owned(),
        );
        let staged_wrapper = backend.ensure_staged().unwrap();
        let path = staged_wrapper.parent().unwrap().to_owned();
        let service = Service {
            #[cfg(windows)]
            temporary_root: Arc::new(std::env::temp_dir()),
            generation: rsi_sandbox::SandboxGeneration::default(),
            backend: Some(Arc::new(backend)),
            workers: Arc::new(tokio::sync::Semaphore::new(4)),
        };
        let runtime_thread = std::thread::current().id();
        let workers = service.workers.clone();
        let mut releases = Vec::new();
        for _ in 0..4 {
            let (entered, started) = tokio::sync::oneshot::channel();
            let (release, wait) = std::sync::mpsc::channel();
            releases.push(release);
            let owner = service.clone();
            assert!(
                std::ptr::eq(
                    service.backend.as_deref().unwrap(),
                    owner.backend.as_deref().unwrap(),
                ),
                "worker copied selected runner"
            );
            let waiter = tokio::spawn(async move {
                owner
                    .prepare(move |_| {
                        assert_ne!(runtime_thread, std::thread::current().id());
                        entered.send(()).unwrap();
                        wait.recv_timeout(Duration::from_secs(5)).unwrap();
                        Ok(())
                    })
                    .await
            });
            tokio::time::timeout(Duration::from_secs(2), started)
                .await
                .unwrap()
                .unwrap();
            waiter.abort();
            assert!(waiter.await.unwrap_err().is_cancelled());
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert!(matches!(
            service.prepare(|_| Ok(())).await,
            Err(SandboxError::Capacity)
        ));
        drop(service);
        assert!(path.exists(), "live workers own the staged executable");
        for release in releases {
            release.send(()).unwrap();
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            while workers.available_permits() != 4 || path.exists() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
    }
}
