//! Session authorization and generation lifetime for independent terminal scopes.
use super::access::credential_device;
use super::{Arc, LocalSessionHandle, PathBuf, Result, SessionError, SessionHeader, SessionId};
use rsi_counters::Mutex as StdMutex;
use rsi_pty_protocol::{PtyProvider, PtyScope};
use rsi_session_protocol::terminal::{
    Operation, PtyError, Reply, Request, ShellChoice, ShellOption,
};
mod agent;
mod creation;
use std::{
    collections::BTreeMap,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};

#[derive(Debug)]
pub(super) struct Terminals {
    changed: tokio::sync::Notify,
    agent_opened: tokio::sync::Notify,
    stopping: tokio::sync::Mutex<()>,
    provider: Arc<dyn PtyProvider>,
    sandbox: Arc<dyn rsi_sandbox::Sandbox>,
    state: StdMutex<Registry>,
}
#[derive(Debug, Default)]
struct Registry {
    stopped: bool,
    retired: bool,
    failure: Option<PtyError>,
    scopes: BTreeMap<SessionId, Arc<ScopeEntry>>,
    creations: BTreeMap<creation::Identity, creation::Receipt>,
}
#[derive(Debug)]
struct ScopeEntry {
    scope: Arc<dyn PtyScope>,
    mutation: tokio::sync::Mutex<()>,
    operations: AtomicUsize,
}
impl ScopeEntry {
    fn new(scope: Arc<dyn PtyScope>) -> Arc<Self> {
        Arc::new(Self {
            scope,
            mutation: tokio::sync::Mutex::new(()),
            operations: AtomicUsize::new(0),
        })
    }
}
struct ScopeLease<'a> {
    owner: &'a Terminals,
    session: SessionId,
    entry: Arc<ScopeEntry>,
}
impl Drop for ScopeLease<'_> {
    fn drop(&mut self) {
        let mut state = self
            .owner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.entry.operations.fetch_sub(1, Ordering::AcqRel) == 1
            && self.entry.scope.is_empty()
            && state
                .scopes
                .get(&self.session)
                .is_some_and(|entry| Arc::ptr_eq(entry, &self.entry))
        {
            state.scopes.remove(&self.session);
        }
    }
}
impl Terminals {
    fn running(&self) -> Result<std::sync::MutexGuard<'_, Registry>> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.stopped {
            return Err(SessionError::ShuttingDown);
        }
        Ok(state)
    }
    pub(super) fn busy(&self, session: &SessionId) -> Result<bool> {
        Ok(self.running()?.scopes.get(session).is_some_and(|entry| {
            entry.operations.load(Ordering::Acquire) != 0 || !entry.scope.is_empty()
        }))
    }

    pub(super) fn new(
        provider: Arc<dyn PtyProvider>,
        sandbox: Arc<dyn rsi_sandbox::Sandbox>,
    ) -> Self {
        Self {
            changed: tokio::sync::Notify::new(),
            agent_opened: tokio::sync::Notify::new(),
            stopping: tokio::sync::Mutex::new(()),
            provider,
            sandbox,
            state: StdMutex::new(Registry::default()),
        }
    }
    fn scope(&self, session: &SessionId, create: bool) -> Result<Option<ScopeLease<'_>>> {
        let mut state = self.running()?;
        self.scope_locked(&mut state, session, create)
    }
    fn scope_locked(
        &self,
        state: &mut Registry,
        session: &SessionId,
        create: bool,
    ) -> Result<Option<ScopeLease<'_>>> {
        let entry = if let Some(entry) = state.scopes.get(session) {
            entry.clone()
        } else {
            if !create {
                return Ok(None);
            }
            if state.scopes.len() >= 256 {
                return Err(SessionError::Capacity);
            }
            let entry = ScopeEntry::new(self.provider.scope()?);
            state.scopes.insert(session.clone(), entry.clone());
            entry
        };
        entry.operations.fetch_add(1, Ordering::Relaxed);
        Ok(Some(ScopeLease {
            owner: self,
            session: session.clone(),
            entry,
        }))
    }
    pub(super) fn existing_scope(&self, session: &SessionId) -> Result<Option<Arc<dyn PtyScope>>> {
        Ok(self
            .running()?
            .scopes
            .get(session)
            .map(|entry| entry.scope.clone()))
    }
    async fn operate(
        &self,
        session: &SessionId,
        operation: Operation,
        execution: Option<rsi_execution::ExecutionLease>,
    ) -> Result<Reply> {
        let Some(scope) = self.scope(session, false)? else {
            return match operation {
                Operation::List => Ok(Reply::List(vec![])),
                Operation::CloseAll | Operation::Close { .. } => Ok(Reply::Done),
                _ => Err(unavailable(
                    "live terminal ID is unavailable in this service generation",
                )),
            };
        };
        let closing = matches!(operation, Operation::Close { .. } | Operation::CloseAll);
        let _mutation = if closing {
            Some(rsi_counters::observe!(
                Locking,
                scope.entry.mutation.lock().await
            ))
        } else {
            None
        };
        let result = match execution {
            Some(execution) => scope.entry.scope.execute_with(operation, execution).await,
            None => scope.entry.scope.execute(operation).await,
        };
        if closing {
            self.changed.notify_waiters();
        }
        Ok(result?)
    }
    pub(super) async fn close_session(&self, session: &SessionId) -> Result<()> {
        let _guard = self.stopping.lock().await;
        let scope = self.existing_scope(session)?;
        if let Some(scope) = scope {
            scope.retire().await?;
        }
        let mut state = self.running()?;
        state.scopes.remove(session);
        state.creations.retain(|(id, _, _), _| id != session);
        self.changed.notify_waiters();
        Ok(())
    }
    pub(super) async fn stop(&self) -> Result<()> {
        let _stopping = rsi_counters::observe!(Locking, self.stopping.lock().await);
        let scopes = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.retired {
                return state
                    .failure
                    .clone()
                    .map_or(Ok(()), |error| Err(error.into()));
            }
            state.stopped = true;
            self.changed.notify_waiters();
            state
                .scopes
                .values()
                .map(|entry| entry.scope.clone())
                .collect::<Vec<_>>()
        };
        // Every scope is attempted even if an earlier native reap reports an error.
        let mut failure = None;
        for scope in scopes {
            if let Err(error) = scope.retire().await {
                failure.get_or_insert(error);
            }
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.failure.clone_from(&failure);
        state.scopes.clear();
        state.retired = true;
        failure.map_or(Ok(()), |error| Err(error.into()))
    }
}
impl LocalSessionHandle {
    pub(super) async fn borrow_attachment(
        &self,
        request: Request,
    ) -> Result<Box<dyn rsi_session_protocol::terminal::AttachmentLease>> {
        if !matches!(
            request,
            Request::Create { .. }
                | Request::Operate {
                    operation: Operation::Attach { .. }
                }
        ) {
            return Err(PtyError::Invalid("expected an attachment operation".into()).into());
        }
        let create = matches!(request, Request::Create { .. });
        let Reply::Attached(attachment) = self.terminal_request(request).await? else {
            return Err(PtyError::OutcomeUnknown.into());
        };
        let scope = self
            .services
            .terminals
            .as_ref()
            .ok_or_else(|| unavailable("terminal provider is absent"))?
            .existing_scope(&self.session_id)?
            .ok_or_else(|| {
                if create {
                    SessionError::TerminalKeyRetired
                } else {
                    unavailable("terminal scope retired")
                }
            })?;
        Ok(Box::new(creation::Held { scope, attachment }))
    }
    pub(super) async fn read_terminal_catalog(
        &self,
    ) -> Result<rsi_session_protocol::terminal::Catalog> {
        let _admission = self.admit()?;
        let _activity = self.begin_read()?;
        let terminals = self
            .services
            .terminals
            .as_ref()
            .ok_or_else(|| unavailable("terminal provider is absent"))?;
        let header = self.header_snapshot().await?;
        let selected = self
            .services
            .turns
            .working_directory(&header, None)
            .await
            .map_err(super::map_turn_error)?;
        let cwd = PathBuf::from(selected.path());
        let location = header.coordinates().location().clone();
        let (sandbox, shells) =
            catalog_shells::<ShellOption>(&location, header.settings().sandbox())?;
        let default_shell = &shells[0];
        let bindings = terminals
            .bindings(&self.session_id, credential_device(&self.origin)?)
            .await?;
        Ok(rsi_session_protocol::terminal::Catalog {
            location,
            sandbox,
            program: default_shell.program.clone(),
            arguments: default_shell.arguments.clone(),
            cwd,
            shells,
            bindings,
        })
    }
    pub(super) async fn wait_for_terminal(&self, key: &str) -> Result<()> {
        let _admission = self.admit()?;
        let _activity = self.begin_read()?;
        let terminals = self
            .services
            .terminals
            .as_ref()
            .ok_or_else(|| unavailable("terminal provider is absent"))?;
        terminals
            .wait_key_closed((
                self.session_id.clone(),
                credential_device(&self.origin)?.cloned(),
                key.into(),
            ))
            .await
    }
    pub(super) async fn terminal_request(&self, request: Request) -> Result<Reply> {
        let admission = self.admit_mutation()?;
        request.validate()?;
        if self.services.projection_stopped.is_cancelled() {
            return Err(SessionError::ShuttingDown);
        }
        let terminals = self
            .services
            .terminals
            .as_ref()
            .ok_or_else(|| unavailable("terminal provider is absent"))?;
        if let Request::Operate {
            operation: operation @ Operation::Read { .. },
        } = request
        {
            return self
                .read_until_retired(terminals.operate(&self.session_id, operation, None))
                .await;
        }
        let owner = credential_device(&self.origin)?.cloned();
        let guards = (admission, self.begin_activity()?);
        let binding = |key| {
            (
                terminals.clone(),
                (self.session_id.clone(), owner.clone(), key),
            )
        };
        match request {
            Request::Create {
                key,
                size,
                shell,
                title,
            } => {
                let (terminals, identity) = binding(key);
                let (shell, launch, _) = self
                    .prepare_terminal(
                        &terminals,
                        size,
                        shell.as_deref(),
                        TerminalCaller::Manual(&identity),
                    )
                    .await?;
                settle_keyed(guards, async move {
                    terminals
                        .create_keyed(identity, size, shell, title, launch, None)
                        .await
                })
                .await
            }
            Request::Rename { key, title } => {
                let (terminals, identity) = binding(key);
                settle_keyed(guards, async move {
                    terminals.rename_keyed(identity, title).await
                })
                .await
            }
            Request::CloseKey { key } => {
                let (terminals, identity) = binding(key);
                settle_keyed(guards, async move { terminals.close_keyed(identity).await }).await
            }
            Request::Operate { operation } => {
                let execution = match &operation {
                    Operation::HandBack { terminal, .. } => {
                        terminals
                            .authorize_return(&self.session_id, terminal)
                            .await?
                    }
                    Operation::Input { .. } | Operation::Resize { .. } => self.execution_lease()?,
                    _ => None,
                };
                let mut reply = terminals
                    .operate(&self.session_id, operation, execution)
                    .await?;
                if let Reply::Terminal(status) = &mut reply
                    && status.can_hand_back
                {
                    status.can_hand_back = terminals
                        .authorize_return(&self.session_id, &status.id)
                        .await
                        .is_ok();
                }
                Ok(reply)
            }
        }
    }
}

// Keep admission and Session activity until the mutation settles, even if its caller leaves.
async fn settle_keyed<T: Send + 'static>(
    guards: impl Send + 'static,
    mutation: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    tokio::runtime::Handle::try_current()
        .map_err(|_| unavailable("terminal creation keys require a runtime"))?
        .spawn(async move {
            let _guards = guards;
            mutation.await
        })
        .await
        .map_err(|_| PtyError::OutcomeUnknown)?
}

enum TerminalCaller<'a> {
    Manual(&'a creation::Identity),
    Agent(rsi_sandbox::SandboxMode),
}

enum TerminalLaunch {
    Native(rsi_process::PtyProcessSpec),
    Execution(rsi_process::PtyProcessSpec<rsi_execution::PreparedProcess>),
}
impl LocalSessionHandle {
    async fn prepare_terminal(
        &self,
        terminals: &Terminals,
        size: rsi_pty_protocol::Size,
        requested_shell: Option<&str>,
        caller: TerminalCaller<'_>,
    ) -> Result<(String, TerminalLaunch, rsi_execution::ExecutionCoordinates)> {
        let header = self.header_snapshot().await?;
        let lease = self.execution_lease()?;
        let coordinates = self.validate_workspace(&header, lease.as_ref()).await?;
        let workspace = PathBuf::from(coordinates.path());
        let local = lease.as_ref().is_none_or(|lease| {
            *lease.binding().location() == rsi_execution::ExecutionLocation::Local
        });
        let mode = if let TerminalCaller::Agent(requested) = caller {
            let ceiling = self.agent_ceiling(requested, &header).await?;
            let mode = terminal_mode(local, ceiling)?;
            agent::check_sandbox(mode, ceiling)?;
            mode
        } else {
            terminal_mode(local, header.settings().sandbox())?
        };
        let shell = manual_shell(local, &workspace, requested_shell)?;
        let shell_id = shell.id;
        let environment = shell.environment;
        let request = rsi_sandbox::ProcessRequest {
            stdio: rsi_sandbox::ProcessStdio::Pty,
            mode,
            program: (),
            arguments: shell.arguments,
            cwd: workspace.clone(),
            workspace,
        };
        let launch = if let Some(lease) = lease {
            let program = if local {
                lease
                    .resolve_local_program(rsi_execution::ResolvedProgram {
                        program: shell.program,
                        environment,
                    })
                    .await
            } else {
                lease.resolve_program("terminal").await
            }
            .map_err(|_| unavailable("terminal shell is unavailable on its target"))?;
            let process = lease
                .prepare(request.map_program(|()| program))
                .await
                .map_err(|_| {
                    unavailable("the target sandbox cannot provide a controlling terminal")
                })?;
            TerminalLaunch::Execution(rsi_process::PtyProcessSpec {
                process,
                size: size.native(),
                termination_grace_ms: 250,
            })
        } else {
            let process = terminals
                .sandbox
                .confine(request.map_program(|()| shell.program))
                .await
                .map_err(|_| {
                    unavailable("the frozen sandbox cannot provide a controlling terminal")
                })?;
            TerminalLaunch::Native(rsi_process::PtyProcessSpec {
                process: rsi_process::NativeLaunch {
                    plan: process,
                    environment,
                },
                size: size.native(),
                termination_grace_ms: 250,
            })
        };
        self.authorize_terminal(&header, terminals, caller).await?;
        Ok((shell_id, launch, coordinates))
    }

    async fn authorize_terminal(
        &self,
        header: &Arc<SessionHeader>,
        terminals: &Terminals,
        caller: TerminalCaller<'_>,
    ) -> Result<()> {
        if let TerminalCaller::Manual(identity) = caller
            && !self.is_published()
        {
            let mut state = rsi_counters::observe!(Locking, self.state.lock().await);
            if state.header()? != header {
                return Err(unavailable("Session Header is no longer current"));
            }
            // A closed tab must not publish an otherwise unused draft.
            terminals.running()?.key_is_new(identity)?;
            if self.publish_fresh(&mut state).await?.is_some() {
                return Ok(());
            }
        }
        let persisted = self
            .services
            .store
            .header(&self.session_id)
            .await
            .map_err(super::map_store_error)?;
        if &persisted != header.as_ref() {
            return Err(unavailable("Session Header is no longer current"));
        }
        Ok(())
    }
}

struct ManualShell {
    id: String,
    program: PathBuf,
    arguments: Vec<String>,
    environment: Vec<(std::ffi::OsString, std::ffi::OsString)>,
}

// Discovery borrows the catalog literals. Only an actual launch or the full
// Session catalog needs owned arguments.
pub(super) struct ShellCandidate {
    id: &'static str,
    label: &'static str,
    program: PathBuf,
    args: &'static [&'static str],
    is_default: bool,
}
fn shell(
    id: &'static str,
    label: &'static str,
    program: PathBuf,
    args: &'static [&'static str],
    is_default: bool,
) -> ShellCandidate {
    ShellCandidate {
        id,
        label,
        program,
        args,
        is_default,
    }
}
impl ShellCandidate {
    fn arguments(&self) -> Vec<String> {
        self.args.iter().map(|arg| (*arg).into()).collect()
    }
}
impl From<ShellCandidate> for ShellChoice {
    fn from(shell: ShellCandidate) -> Self {
        Self {
            id: shell.id.into(),
            label: shell.label.into(),
        }
    }
}
impl From<ShellCandidate> for ShellOption {
    fn from(shell: ShellCandidate) -> Self {
        Self {
            id: shell.id.into(),
            label: shell.label.into(),
            arguments: shell.arguments(),
            program: shell.program,
            is_default: shell.is_default,
        }
    }
}

fn windows_root(local: bool) -> Result<Option<PathBuf>> {
    if !local || !cfg!(windows) {
        return Ok(None);
    }
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .ok_or_else(|| unavailable("Windows SystemRoot is unavailable"))?;
    Ok(Some(root))
}

fn unix_program(candidates: &[&str]) -> Option<PathBuf> {
    candidates
        .iter()
        .map(Path::new)
        .find(|path| {
            let Ok(meta) = path.metadata() else {
                return false;
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o111 == 0 {
                    return false;
                }
            }
            meta.is_file()
        })
        .map(Path::to_owned)
}

fn unix_alternatives() -> impl Iterator<Item = ShellCandidate> {
    [
        (
            "zsh",
            "Zsh",
            &["/bin/zsh", "/usr/bin/zsh", "/usr/local/bin/zsh"][..],
            &["-f", "-i"][..],
        ),
        (
            "fish",
            "Fish",
            &["/usr/bin/fish", "/usr/local/bin/fish", "/bin/fish"][..],
            &["--no-config", "-i"][..],
        ),
        (
            "sh",
            "POSIX sh",
            &["/bin/sh", "/usr/bin/sh"][..],
            &["-i"][..],
        ),
    ]
    .into_iter()
    .filter_map(|(id, label, candidates, args)| {
        unix_program(candidates).map(|program| shell(id, label, program, args, false))
    })
}

const POWERSHELL_ARGS: &[&str] = &["-NoLogo", "-NoProfile"];
const BASH_ARGS: &[&str] = &["--noprofile", "--norc", "-i"];

fn program_files() -> impl Iterator<Item = PathBuf> {
    ["ProgramFiles", "ProgramFiles(x86)"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
}

fn windows_alternatives(root: &Path) -> impl Iterator<Item = ShellCandidate> + '_ {
    use std::iter::once_with;
    let powershell = once_with(|| {
        let program = program_files()
            .map(|base| base.join("PowerShell/7/pwsh.exe"))
            .find(|path| path.is_file())
            .or_else(|| {
                std::env::split_paths(&std::env::var_os("PATH")?)
                    .filter(|dir| dir.is_absolute())
                    .map(|dir| dir.join("pwsh.exe"))
                    .find(|path| path.is_file())
            })?;
        Some(shell(
            "pwsh",
            "PowerShell 7",
            program,
            POWERSHELL_ARGS,
            false,
        ))
    });
    let cmd = once_with(move || {
        let path = root.join("System32/cmd.exe");
        path.is_file()
            .then(|| shell("cmd", "Command Prompt", path, &[], false))
    });
    let git_bash = once_with(|| {
        let path = program_files()
            .find_map(|base| {
                ["Git/bin/bash.exe", "Git/usr/bin/bash.exe"]
                    .into_iter()
                    .map(|file| base.join(file))
                    .find(|path| path.is_file())
            })
            .or_else(|| {
                let path = PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
                    .join("Programs/Git/bin/bash.exe");
                (path.is_absolute() && path.is_file()).then_some(path)
            })?;
        Some(shell("git-bash", "Git Bash", path, BASH_ARGS, false))
    });
    powershell.chain(cmd).chain(git_bash).flatten()
}

pub(super) fn catalog_shells<T: From<ShellCandidate>>(
    location: &rsi_execution::ExecutionLocation,
    requested: rsi_sandbox::SandboxMode,
) -> Result<(rsi_sandbox::SandboxMode, Vec<T>)> {
    let local = *location == rsi_execution::ExecutionLocation::Local;
    let sandbox = terminal_mode(local, requested)?;
    let root = windows_root(local)?;
    Ok((
        sandbox,
        shell_options(local, root.as_deref())?
            .map(T::from)
            .collect(),
    ))
}

// Each executable owns a single candidate list. Only listing consumes all of them.
fn shell_options(
    local: bool,
    root: Option<&Path>,
) -> Result<impl Iterator<Item = ShellCandidate> + '_> {
    let default = if let Some(root) = root {
        let program = root.join("System32/WindowsPowerShell/v1.0/powershell.exe");
        if !program.is_file() {
            return Err(unavailable("Windows PowerShell is unavailable"));
        }
        shell(
            "powershell",
            "Windows PowerShell",
            program,
            POWERSHELL_ARGS,
            true,
        )
    } else {
        let program = if local {
            unix_program(&["/bin/bash", "/usr/bin/bash"])
                .ok_or_else(|| unavailable("Bash is unavailable"))?
        } else {
            PathBuf::from("/bin/bash")
        };
        shell("bash", "Bash", program, BASH_ARGS, true)
    };
    let unix = (local && root.is_none()).then(unix_alternatives);
    Ok(std::iter::once(default)
        .chain(unix.into_iter().flatten())
        .chain(root.into_iter().flat_map(windows_alternatives)))
}

fn select_shell(
    mut shells: impl Iterator<Item = ShellCandidate>,
    selector: Option<&str>,
    windows: bool,
) -> Result<ShellCandidate> {
    shells
        .find(|option| {
            selector.is_none_or(|requested| {
                option.id.eq_ignore_ascii_case(requested)
                    || option.program.to_str().is_some_and(|path| {
                        if windows {
                            path.eq_ignore_ascii_case(requested)
                        } else {
                            path == requested
                        }
                    })
            })
        })
        .ok_or_else(|| {
            PtyError::Invalid("requested terminal shell is not in the authorized catalog".into())
                .into()
        })
}

fn manual_shell(local: bool, workspace: &Path, selector: Option<&str>) -> Result<ManualShell> {
    let root = windows_root(local)?;
    let selected = select_shell(
        shell_options(local, root.as_deref())?,
        selector,
        root.is_some(),
    )?;
    let environment = if let Some(root) = root {
        build_windows_terminal_env(&root, |name| std::env::var_os(name))
    } else if local {
        vec![
            ("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into()),
            ("HOME".into(), workspace.as_os_str().into()),
            ("SHELL".into(), selected.program.as_os_str().into()),
            ("TERM".into(), "xterm-256color".into()),
            ("LANG".into(), "C.UTF-8".into()),
            ("HISTFILE".into(), "/dev/null".into()),
        ]
    } else {
        Vec::new()
    };
    Ok(ManualShell {
        id: selected.id.into(),
        arguments: selected.arguments(),
        program: selected.program,
        environment,
    })
}

fn unavailable(message: &str) -> SessionError {
    PtyError::Unavailable(message.into()).into()
}

fn terminal_mode(local: bool, agent: rsi_sandbox::SandboxMode) -> Result<rsi_sandbox::SandboxMode> {
    use rsi_sandbox::SandboxMode;
    if local && cfg!(windows) {
        return Ok(SandboxMode::DangerFullAccess);
    }
    if !matches!(agent, SandboxMode::ReadOnly | SandboxMode::WorkspaceWrite) {
        return Err(unavailable(
            "this target requires ReadOnly or WorkspaceWrite terminal confinement",
        ));
    }
    Ok(agent)
}

const DEFAULT_WINDOWS_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC;.CPL";

fn windows_comspec(root: &std::path::Path) -> std::ffi::OsString {
    if let Some(text) = root.to_str() {
        format!("{}\\System32\\cmd.exe", text.trim_end_matches(['\\', '/'])).into()
    } else {
        root.join("System32").join("cmd.exe").into_os_string()
    }
}

fn windows_system_drive(root: &std::path::Path) -> Option<std::ffi::OsString> {
    let text = root.to_str()?;
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        Some(text[..2].into())
    } else {
        None
    }
}

fn build_windows_terminal_env(
    root: &std::path::Path,
    lookup: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    let mut environment = Vec::with_capacity(WINDOWS_TERMINAL_ENV.len() + 1);
    for &name in WINDOWS_TERMINAL_ENV {
        let value = if name == "SystemRoot" {
            Some(root.as_os_str().to_owned())
        } else {
            lookup(name)
                .filter(|value| !value.is_empty())
                .or_else(|| match name {
                    "windir" => Some(root.as_os_str().to_owned()),
                    "ComSpec" => Some(windows_comspec(root)),
                    "PATHEXT" => Some(DEFAULT_WINDOWS_PATHEXT.into()),
                    "SystemDrive" => windows_system_drive(root),
                    _ => None,
                })
        };
        if let Some(value) = value {
            environment.push((name.into(), value));
        }
    }
    environment.push(("TERM".into(), "xterm-256color".into()));
    environment
}

const WINDOWS_TERMINAL_ENV: &[&str] = &[
    "SystemRoot",
    "SystemDrive",
    "windir",
    "ComSpec",
    "PATH",
    "PATHEXT",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "TEMP",
    "TMP",
    "HOMEDRIVE",
    "HOMEPATH",
    "USERNAME",
    "USERDOMAIN",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramData",
    "PSModulePath",
];

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    mod keyed;
    #[test]
    fn selecting_a_shell_stops_discovery_and_rejects_unverified_programs() {
        let path = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe";
        for selector in [
            None,
            Some("PowerShell"),
            Some(path),
            Some(path.to_ascii_uppercase().as_str()),
        ] {
            let default = shell(
                "powershell",
                "Windows PowerShell",
                PathBuf::from(path),
                POWERSHELL_ARGS,
                true,
            );
            let options = std::iter::once(default)
                .chain(std::iter::from_fn(|| panic!("unrelated shell probe")));
            let selected = select_shell(options, selector, true).unwrap();
            assert_eq!(selected.id, "powershell");
            assert!(selected.is_default);
        }
        let ssh_shells = shell_options(false, None).unwrap().collect::<Vec<_>>();
        assert_eq!(ssh_shells.len(), 1);
        assert_eq!(ssh_shells[0].id, "bash");
        assert!(ssh_shells[0].is_default);
        for path in ["/tmp/evil", "/tmp/bash", "/BIN/BASH"] {
            let rejected = manual_shell(false, Path::new("/work"), Some(path));
            assert!(matches!(
                rejected,
                Err(SessionError::Terminal(PtyError::Invalid(_)))
            ));
        }
        let chosen = manual_shell(false, Path::new("/work"), Some("bash")).unwrap();
        assert_eq!(chosen.id, "bash");
        assert!(chosen.environment.is_empty());
    }

    #[test]
    fn remote_catalog_offers_only_target_shells_and_respects_confinement() {
        use rsi_sandbox::SandboxMode;
        let remote = rsi_execution::ExecutionLocation::Ssh {
            target: rsi_execution::ExecutionTargetId::parse("a".repeat(32)).unwrap(),
        };
        let (policy, choices) =
            catalog_shells::<ShellChoice>(&remote, SandboxMode::ReadOnly).unwrap();
        assert_eq!(policy, SandboxMode::ReadOnly);
        assert_eq!(
            choices,
            [ShellChoice {
                id: "bash".into(),
                label: "Bash".into()
            }]
        );
        assert!(catalog_shells::<ShellChoice>(&remote, SandboxMode::DangerFullAccess).is_err());
    }

    #[test]
    fn local_catalog_contains_each_executable_once_in_preference_order() {
        let (_, shells) = catalog_shells::<ShellOption>(
            &rsi_execution::ExecutionLocation::Local,
            rsi_sandbox::SandboxMode::WorkspaceWrite,
        )
        .unwrap();
        let mut seen = std::collections::BTreeSet::new();
        for (position, option) in shells.iter().enumerate() {
            assert!(option.program.is_absolute());
            assert!(option.program.is_file());
            assert_eq!(option.is_default, position == 0);
            let stem = option.program.file_stem().unwrap().to_ascii_lowercase();
            assert!(seen.insert(stem));
            let selected = manual_shell(true, Path::new("/work"), Some(&option.id)).unwrap();
            assert_eq!(selected.program, option.program);
            assert_eq!(selected.arguments, option.arguments);
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_discovery_skips_a_non_executable_candidate() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let bash =
            unix_program(&[file.path().to_str().unwrap(), "/bin/bash", "/usr/bin/bash"]).unwrap();
        assert_eq!(bash, unix_program(&["/bin/bash", "/usr/bin/bash"]).unwrap());
    }

    #[test]
    fn terminal_environment_uses_the_root_that_selected_the_program() {
        let root = std::path::Path::new(r"C:\Windows");
        let environment = build_windows_terminal_env(root, |name| {
            if name == "SystemRoot" {
                return Some(r"D:\Other".into());
            }
            None
        });
        let (_, selected) = environment
            .iter()
            .find(|(name, _)| name == "SystemRoot")
            .unwrap();
        assert_eq!(selected, root.as_os_str());
    }

    #[test]
    fn windows_terminal_env_synthesizes_required_console_fallbacks_without_duplicates() {
        let root = std::path::Path::new(r"C:\Windows");
        let all = build_windows_terminal_env(root, |_| Some("present".into()));
        let names: std::collections::BTreeSet<_> = all
            .iter()
            .map(|(key, _)| key.to_ascii_uppercase())
            .collect();
        assert_eq!(names.len(), all.len());
        let empty = build_windows_terminal_env(root, |_| None);
        let lookup_entry = |env: &[(std::ffi::OsString, std::ffi::OsString)], target: &str| {
            env.iter()
                .filter(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case(target))
                .map(|(_, value)| value.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(lookup_entry(&empty, "SystemRoot"), vec![r"C:\Windows"]);
        assert_eq!(lookup_entry(&empty, "windir"), vec![r"C:\Windows"]);
        assert_eq!(
            lookup_entry(&empty, "ComSpec"),
            vec![r"C:\Windows\System32\cmd.exe"]
        );
        assert_eq!(
            lookup_entry(&empty, "PATHEXT"),
            vec![DEFAULT_WINDOWS_PATHEXT]
        );
        assert_eq!(lookup_entry(&empty, "SystemDrive"), vec!["C:"]);
        assert_eq!(lookup_entry(&empty, "TERM"), vec!["xterm-256color"]);

        let ambient = [
            ("pathext", ".COM;.EXE"),
            ("comspec", r"D:\Custom\cmd.exe"),
            ("WINDIR", r"C:\Windows"),
            ("systemdrive", "C:"),
        ];
        let populated = build_windows_terminal_env(root, |name| {
            ambient
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| (*value).into())
        });
        assert_eq!(lookup_entry(&populated, "PATHEXT"), vec![".COM;.EXE"]);
        assert_eq!(
            lookup_entry(&populated, "ComSpec"),
            vec![r"D:\Custom\cmd.exe"]
        );
        assert_eq!(lookup_entry(&populated, "windir"), vec![r"C:\Windows"]);
        assert_eq!(lookup_entry(&populated, "SystemDrive"), vec!["C:"]);
        assert_eq!(lookup_entry(&populated, "TERM"), vec!["xterm-256color"]);
    }

    #[test]
    fn agent_terminal_must_fit_the_actual_process_sandbox() {
        use rsi_sandbox::SandboxMode::{DangerFullAccess, ReadOnly, WorkspaceWrite};
        for (i, actual) in [ReadOnly, WorkspaceWrite, DangerFullAccess]
            .into_iter()
            .enumerate()
        {
            for (j, ceiling) in [ReadOnly, WorkspaceWrite, DangerFullAccess]
                .into_iter()
                .enumerate()
            {
                assert_eq!(agent::check_sandbox(actual, ceiling).is_ok(), i <= j);
            }
        }
    }

    #[test]
    fn manual_terminal_policy_is_local_to_the_target() {
        use rsi_sandbox::SandboxMode;
        for agent in [
            SandboxMode::ReadOnly,
            SandboxMode::WorkspaceWrite,
            SandboxMode::DangerFullAccess,
        ] {
            if cfg!(windows) {
                assert_eq!(
                    terminal_mode(true, agent).unwrap(),
                    SandboxMode::DangerFullAccess
                );
            }
            if agent == SandboxMode::DangerFullAccess {
                assert!(terminal_mode(false, agent).is_err());
            } else {
                assert_eq!(terminal_mode(false, agent).unwrap(), agent);
            }
        }
    }
    #[cfg(windows)]
    #[test]
    fn windows_terminal_selects_native_shell_and_only_noncredential_environment() {
        let ManualShell {
            program,
            environment,
            ..
        } = manual_shell(true, Path::new("unused"), None).unwrap();
        assert!(program.is_absolute());
        assert_eq!(program.file_name().unwrap(), "powershell.exe");
        assert!(environment.iter().all(|(name, _)| name == "TERM"
            || WINDOWS_TERMINAL_ENV.iter().any(|allowed| name == allowed)));
        assert!(
            !environment
                .iter()
                .any(|(name, _)| name.to_string_lossy().contains("KEY")
                    || name.to_string_lossy().contains("TOKEN"))
        );
    }

    #[derive(Debug)]
    struct Scope {
        empty: AtomicBool,
        calls: AtomicUsize,
        hold: AtomicBool,
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
        fail: bool,
    }
    impl Scope {
        fn new(hold: bool, fail: bool) -> Arc<Self> {
            Arc::new(Self {
                empty: AtomicBool::new(true),
                calls: AtomicUsize::new(0),
                hold: AtomicBool::new(hold),
                entered: tokio::sync::Notify::new(),
                release: tokio::sync::Notify::new(),
                fail,
            })
        }
    }
    #[async_trait]
    impl PtyScope for Scope {
        fn output(
            &self,
            _: String,
            _: String,
            _: u64,
            _: u64,
            _: bool,
        ) -> rsi_pty_protocol::OutputStream {
            panic!("cleanup must not subscribe to output")
        }
        fn release_attachment(&self, _terminal: &str, _attachment: &str) {}
        async fn create_execution(
            &self,
            _: rsi_process::PtyProcessSpec<rsi_execution::PreparedProcess>,
            _: rsi_pty_protocol::Creator,
        ) -> rsi_pty_protocol::Result<rsi_pty_protocol::Attachment> {
            unreachable!()
        }
        async fn execute_with(
            &self,
            _: Operation,
            _: rsi_execution::ExecutionLease,
        ) -> rsi_pty_protocol::Result<Reply> {
            unreachable!()
        }
        fn is_empty(&self) -> bool {
            self.empty.load(Ordering::Acquire)
        }
        fn phase(&self, id: &str) -> rsi_pty_protocol::Result<Option<rsi_pty_protocol::Phase>> {
            Ok((id == "shell" && !self.is_empty()).then_some(rsi_pty_protocol::Phase::Running))
        }
        fn status(&self, _: &str) -> rsi_pty_protocol::Result<rsi_pty_protocol::Terminal> {
            unreachable!()
        }
        async fn create(
            &self,
            spec: rsi_process::PtyProcessSpec,
            _: rsi_pty_protocol::Creator,
        ) -> rsi_pty_protocol::Result<rsi_pty_protocol::Attachment> {
            self.release.notified().await;
            assert!(self.empty.swap(false, Ordering::AcqRel));
            Ok(rsi_pty_protocol::Attachment {
                terminal: rsi_pty_protocol::Terminal {
                    id: "shell".into(),
                    size: rsi_pty_protocol::Size {
                        rows: spec.size.rows,
                        columns: spec.size.columns,
                    },
                    sandbox: spec.process.plan.stamp.requested,
                    phase: rsi_pty_protocol::Phase::Running,
                    controller: Some("writer".into()),
                    controller_epoch: 1,
                    can_hand_back: false,
                },
                id: "writer".into(),
                stream_epoch: 1,
            })
        }
        async fn execute(&self, operation: Operation) -> rsi_pty_protocol::Result<Reply> {
            assert!(
                matches!(operation, Operation::Close { .. } | Operation::CloseAll),
                "cleanup must not issue List"
            );
            self.empty.store(true, Ordering::Release);
            if self.fail {
                Err(PtyError::Io("fixture reap failure".into()))
            } else {
                Ok(Reply::Done)
            }
        }
        async fn retire(&self) -> rsi_pty_protocol::Result<()> {
            self.calls.fetch_add(1, Ordering::AcqRel);
            self.entered.notify_one();
            loop {
                let release = self.release.notified();
                if !self.hold.load(Ordering::Acquire) {
                    break;
                }
                release.await;
            }
            if self.fail {
                Err(PtyError::Io("fixture reap failure".into()))
            } else {
                Ok(())
            }
        }
    }
    #[derive(Debug)]
    struct Unused;
    impl PtyProvider for Unused {
        fn scope(&self) -> rsi_pty_protocol::Result<Arc<dyn PtyScope>> {
            Ok(Scope::new(false, false))
        }
    }
    #[async_trait]
    impl rsi_sandbox::Sandbox for Unused {
        async fn workspace_read(
            &self,
            _: rsi_sandbox::WorkspaceReadRequest,
        ) -> rsi_sandbox::Result<rsi_sandbox::WorkspaceReadScope> {
            unreachable!()
        }
        async fn confine(
            &self,
            _: rsi_sandbox::ProcessRequest,
        ) -> rsi_sandbox::Result<rsi_sandbox::ConfinedProcess> {
            unreachable!()
        }
    }
    fn registry(first: Arc<Scope>, second: Arc<Scope>) -> Arc<Terminals> {
        let registry = Arc::new(Terminals::new(Arc::new(Unused), Arc::new(Unused)));
        for (id, scope) in [("first", first), ("second", second)] {
            registry
                .state
                .lock()
                .unwrap()
                .scopes
                .insert(SessionId::new(id).unwrap(), ScopeEntry::new(scope));
        }
        registry
    }

    #[tokio::test]
    async fn retirement_attempts_all_scopes_and_retains_the_first_failure() {
        let first = Scope::new(false, true);
        let second = Scope::new(false, false);
        let registry = registry(first.clone(), second.clone());
        for _ in 0..2 {
            assert!(
                matches!(registry.stop().await, Err(SessionError::Terminal(PtyError::Io(message))) if message == "fixture reap failure")
            );
        }
        assert_eq!(first.calls.load(Ordering::Acquire), 1);
        assert_eq!(second.calls.load(Ordering::Acquire), 1);
        assert!(registry.state.lock().unwrap().scopes.is_empty());
        assert!(matches!(
            registry.busy(&SessionId::new("unrelated").unwrap()),
            Err(SessionError::ShuttingDown)
        ));
    }

    #[tokio::test]
    async fn cancelled_retirement_retains_scopes_until_a_retry_finishes() {
        let first = Scope::new(true, false);
        let second = Scope::new(false, false);
        let registry = registry(first.clone(), second.clone());
        let task = {
            let registry = registry.clone();
            tokio::spawn(async move { registry.stop().await })
        };
        first.entered.notified().await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(registry.state.lock().unwrap().stopped);
        assert_eq!(registry.state.lock().unwrap().scopes.len(), 2);
        tokio::select! { biased;
            result = registry.stop() => panic!("retirement returned before cleanup: {result:?}"),
            () = std::future::ready(()) => {},
        }
        first.hold.store(false, Ordering::Release);
        first.release.notify_waiters();
        registry.stop().await.unwrap();
        assert_eq!(second.calls.load(Ordering::Acquire), 1);
        assert!(registry.state.lock().unwrap().scopes.is_empty());
    }
    #[test]
    fn incidental_entry_clone_does_not_retain_an_empty_scope() {
        let registry = Terminals::new(Arc::new(Unused), Arc::new(Unused));
        let id = SessionId::new("empty").unwrap();
        let lease = registry.scope(&id, true).unwrap().unwrap();
        let retained = lease.entry.clone();
        drop(lease);
        assert!(registry.state.lock().unwrap().scopes.is_empty());
        drop(retained);
    }

    #[tokio::test]
    async fn closing_releases_empty_scopes_even_after_errors_without_listing() {
        for fail in [false, true] {
            let registry = Terminals::new(Arc::new(Unused), Arc::new(Unused));
            let id = SessionId::new("closed").unwrap();
            let backing = Scope::new(false, fail);
            backing.empty.store(false, Ordering::Release);
            registry
                .state
                .lock()
                .unwrap()
                .scopes
                .insert(id.clone(), ScopeEntry::new(backing));
            assert_eq!(
                registry
                    .operate(&id, Operation::CloseAll, None)
                    .await
                    .is_err(),
                fail
            );
            assert!(registry.state.lock().unwrap().scopes.is_empty());
        }
    }

    #[test]
    fn empty_scopes_reclaim_capacity_only_after_the_last_operation() {
        let registry = Terminals::new(Arc::new(Unused), Arc::new(Unused));
        for index in 0..300 {
            let id = SessionId::new(format!("session-{index}")).unwrap();
            let first = registry.scope(&id, true).unwrap().unwrap();
            let second = registry.scope(&id, false).unwrap().unwrap();
            drop(first);
            assert_eq!(registry.state.lock().unwrap().scopes.len(), 1);
            drop(second);
            assert!(registry.state.lock().unwrap().scopes.is_empty());
        }
        let id = SessionId::new("retained").unwrap();
        let backing = Scope::new(false, false);
        backing.empty.store(false, Ordering::Release);
        registry
            .state
            .lock()
            .unwrap()
            .scopes
            .insert(id.clone(), ScopeEntry::new(backing.clone()));
        let lease = registry.scope(&id, true).unwrap().unwrap();
        drop(lease);
        assert!(registry.scope(&id, false).unwrap().is_some());
        let lease = registry.scope(&id, false).unwrap().unwrap();
        backing.empty.store(true, Ordering::Release);
        drop(lease);
        assert!(registry.state.lock().unwrap().scopes.is_empty());
    }
}
