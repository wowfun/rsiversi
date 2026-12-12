//! Session authorization and generation lifetime for independent terminal scopes.
use super::{Arc, LocalSessionHandle, PathBuf, Result, SessionError, SessionId, StoreError};
use rsi_pty_protocol::{PtyProvider, PtyScope};
use rsi_session_protocol::terminal::{Operation, PtyError, Reply, Request};
mod creation;
use std::{
    collections::BTreeMap,
    sync::{
        Mutex as StdMutex,
        atomic::{AtomicUsize, Ordering},
    },
};

#[derive(Debug)]
pub(super) struct Terminals {
    changed: tokio::sync::Notify,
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
    pub(super) async fn read_output(
        &self,
        session: &SessionId,
        terminal: &str,
        attachment: &str,
        stream_epoch: u64,
        cursor: u64,
        wait_for_output: bool,
    ) -> Result<rsi_pty_protocol::OutputPage> {
        let Some(scope) = self.scope(session, false)? else {
            return Err(unavailable(
                "live terminal ID is unavailable in this service generation",
            ));
        };
        match scope
            .entry
            .scope
            .execute(Operation::Read {
                terminal: terminal.to_owned(),
                attachment: attachment.to_owned(),
                stream_epoch,
                cursor,
                wait_for_output,
            })
            .await?
        {
            Reply::Output(page) => Ok(page),
            _ => Err(PtyError::OutcomeUnknown.into()),
        }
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
            Some(scope.entry.mutation.lock().await)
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
    pub(super) async fn stop(&self) -> Result<()> {
        let _stopping = self.stopping.lock().await;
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
            .terminals
            .as_ref()
            .ok_or_else(|| unavailable("terminal provider is absent"))?
            .scope(&self.session_id, false)?
            .ok_or_else(|| {
                if create {
                    SessionError::TerminalKeyRetired
                } else {
                    unavailable("terminal scope retired")
                }
            })?;
        Ok(Box::new(creation::Held {
            scope: scope.entry.scope.clone(),
            attachment,
        }))
    }
    fn terminal_owner(&self) -> Option<&rsi_api_protocol::DeviceId> {
        match &self.origin {
            rsi_api_protocol::CallOrigin::Local => None,
            rsi_api_protocol::CallOrigin::Device(device) => Some(&device.id),
        }
    }
    pub(super) async fn read_terminal_catalog(
        &self,
    ) -> Result<rsi_session_protocol::terminal::Catalog> {
        let _admission = self.admit()?;
        let _activity = self.begin_read()?;
        let terminals = self
            .terminals
            .as_ref()
            .ok_or_else(|| unavailable("terminal provider is absent"))?;
        let header = self.header_snapshot().await?;
        let selected = self
            .turns
            .working_directory(&header, None)
            .await
            .map_err(super::map_turn_error)?;
        let cwd = PathBuf::from(selected.path());
        let location = header.coordinates().location().clone();
        let local = location == rsi_execution::ExecutionLocation::Local;
        let sandbox = terminal_mode(local, header.settings().sandbox())?;
        let shells = discover_shells(cfg!(windows) && local, local)?;
        let default_shell = shells
            .first()
            .ok_or_else(|| unavailable("no terminal shell is available on this target"))?;
        let bindings = terminals
            .bindings(&self.session_id, self.terminal_owner())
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
            .terminals
            .as_ref()
            .ok_or_else(|| unavailable("terminal provider is absent"))?;
        loop {
            let changed = terminals.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if !terminals
                .bindings(&self.session_id, self.terminal_owner())
                .await?
                .iter()
                .any(|row| row.key == key)
            {
                return Ok(());
            }
            changed.await;
        }
    }
    pub(super) async fn terminal_request(&self, request: Request) -> Result<Reply> {
        let admission = self.admit_mutation()?;
        request.validate()?;
        if self.projection_stopped.is_cancelled() {
            return Err(SessionError::ShuttingDown);
        }
        let terminals = self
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
        let activity = self.begin_activity()?;
        enum KeyAction {
            Create {
                size: rsi_pty_protocol::Size,
                shell: String,
                title: Option<String>,
                launch: TerminalLaunch,
            },
            Rename(String),
            Close,
        }
        let (key, action) = match request {
            Request::Create {
                key,
                size,
                shell,
                title,
            } => {
                let header = self.header_snapshot().await?;
                let persisted =
                    self.store
                        .header(&self.session_id)
                        .await
                        .map_err(|error| match error {
                            StoreError::NotFound(_) => {
                                unavailable("persist this Session before opening a terminal")
                            }
                            error => SessionError::Backend(error.to_string()),
                        })?;
                if persisted != *header {
                    return Err(unavailable("Session Header is no longer current"));
                }
                let normalized_title = title
                    .as_deref()
                    .map(rsi_session_protocol::terminal::normalize_title)
                    .transpose()?;
                let (shell_id, launch) = self
                    .prepare_terminal(terminals, &header, size, shell.as_deref())
                    .await?;
                (
                    key,
                    KeyAction::Create {
                        size,
                        shell: shell_id,
                        title: normalized_title,
                        launch,
                    },
                )
            }
            Request::Rename { key, title } => (key, KeyAction::Rename(title)),
            Request::CloseKey { key } => (key, KeyAction::Close),
            Request::Operate { operation } => {
                let execution = if matches!(
                    operation,
                    Operation::Input { .. } | Operation::Resize { .. }
                ) {
                    self.execution_lease()?
                } else {
                    None
                };
                return terminals
                    .operate(&self.session_id, operation, execution)
                    .await;
            }
        };
        let identity = (self.session_id.clone(), self.terminal_owner().cloned(), key);
        let terminals = terminals.clone();
        // The admitted key mutation settles even if its caller loses the reply.
        tokio::runtime::Handle::try_current()
            .map_err(|_| unavailable("terminal creation keys require a runtime"))?
            .spawn(async move {
                let _guards = (admission, activity);
                match action {
                    KeyAction::Create {
                        size,
                        shell,
                        title,
                        launch,
                    } => {
                        terminals
                            .create_keyed(identity, size, shell, title, launch)
                            .await
                    }
                    KeyAction::Rename(title) => terminals.rename_keyed(identity, title).await,
                    KeyAction::Close => terminals.close_keyed(identity).await,
                }
            })
            .await
            .map_err(|_| PtyError::OutcomeUnknown)?
    }
}
enum TerminalLaunch {
    Native(rsi_process::PtyProcessSpec),
    Execution(rsi_process::PtyProcessSpec<rsi_execution::PreparedProcess>),
}
impl LocalSessionHandle {
    async fn prepare_terminal(
        &self,
        terminals: &Terminals,
        header: &super::SessionHeader,
        size: rsi_pty_protocol::Size,
        requested_shell: Option<&str>,
    ) -> Result<(String, TerminalLaunch)> {
        let lease = self.execution_lease()?;
        let coordinates = self.validate_workspace(header, lease.as_ref()).await?;
        let workspace = PathBuf::from(coordinates.path());
        let local = lease.as_ref().is_none_or(|lease| {
            *lease.binding().location() == rsi_execution::ExecutionLocation::Local
        });
        let windows = cfg!(windows) && local;
        let mode = terminal_mode(local, header.settings().sandbox())?;
        let shell = manual_shell(windows, local, &workspace, requested_shell)?;
        let shell_id = shell.id;
        let environment = shell.environment;
        let request = rsi_sandbox::ProcessRequest {
            stdio: rsi_sandbox::ProcessStdio::Pty,
            mode,
            program: shell.program,
            arguments: shell.arguments,
            cwd: workspace.clone(),
            workspace,
        };
        if let Some(lease) = lease {
            let program = if *lease.binding().location() == rsi_execution::ExecutionLocation::Local
            {
                lease
                    .resolve_local_program(rsi_execution::ResolvedProgram {
                        program: request.program.clone(),
                        environment,
                    })
                    .await
            } else {
                lease.resolve_program("terminal").await
            }
            .map_err(|_| unavailable("terminal shell is unavailable on its target"))?;
            let process = lease
                .prepare(request.map_program(|_| program))
                .await
                .map_err(|_| {
                    unavailable("the target sandbox cannot provide a controlling terminal")
                })?;
            Ok((
                shell_id,
                TerminalLaunch::Execution(rsi_process::PtyProcessSpec {
                    process,
                    size: size.native(),
                    termination_grace_ms: 250,
                }),
            ))
        } else {
            let process = terminals.sandbox.confine(request).await.map_err(|_| {
                unavailable("the frozen sandbox cannot provide a controlling terminal")
            })?;
            Ok((
                shell_id,
                TerminalLaunch::Native(rsi_process::PtyProcessSpec {
                    process: rsi_process::NativeLaunch {
                        plan: process,
                        environment,
                    },
                    size: size.native(),
                    termination_grace_ms: 250,
                }),
            ))
        }
    }
}
struct ManualShell {
    id: String,
    program: PathBuf,
    arguments: Vec<String>,
    environment: Vec<(std::ffi::OsString, std::ffi::OsString)>,
}
fn normalized_shell_stem(program: &std::path::Path) -> String {
    let raw = program.to_string_lossy();
    let name = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_owned()
}
fn push_shell_option(
    shells: &mut Vec<rsi_session_protocol::terminal::ShellOption>,
    seen_stems: &mut std::collections::BTreeSet<String>,
    id: &str,
    label: &str,
    program: PathBuf,
    arguments: &[&str],
    is_default: bool,
) {
    let stem = normalized_shell_stem(&program);
    if stem.is_empty() || !seen_stems.insert(stem) {
        return;
    }
    shells.push(rsi_session_protocol::terminal::ShellOption {
        id: id.into(),
        label: label.into(),
        program,
        arguments: arguments.iter().map(|arg| (*arg).into()).collect(),
        is_default,
    });
}
fn discover_shells(
    windows: bool,
    local: bool,
) -> Result<Vec<rsi_session_protocol::terminal::ShellOption>> {
    let mut shells = Vec::new();
    let mut seen_stems = std::collections::BTreeSet::new();
    if windows {
        let (default_program, _) = windows_shell()?;
        push_shell_option(
            &mut shells,
            &mut seen_stems,
            "powershell",
            "Windows PowerShell",
            default_program,
            &["-NoLogo", "-NoProfile"],
            true,
        );
        let mut pwsh_candidates = Vec::new();
        for env_key in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(base) = std::env::var_os(env_key).map(PathBuf::from) {
                pwsh_candidates.push(base.join("PowerShell/7/pwsh.exe"));
            }
        }
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                pwsh_candidates.push(dir.join("pwsh.exe"));
            }
        }
        if let Some(pwsh) = pwsh_candidates.into_iter().find(|path| path.is_file()) {
            push_shell_option(
                &mut shells,
                &mut seen_stems,
                "pwsh",
                "PowerShell 7",
                pwsh,
                &["-NoLogo", "-NoProfile"],
                false,
            );
        }
        if let Some(root) = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .filter(|root| root.is_absolute())
        {
            let cmd = root.join("System32/cmd.exe");
            if cmd.is_file() {
                push_shell_option(
                    &mut shells,
                    &mut seen_stems,
                    "cmd",
                    "Command Prompt",
                    cmd,
                    &[],
                    false,
                );
            }
        }
        let mut git_bash_candidates = Vec::new();
        for env_key in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(base) = std::env::var_os(env_key).map(PathBuf::from) {
                git_bash_candidates.push(base.join("Git/bin/bash.exe"));
                git_bash_candidates.push(base.join("Git/usr/bin/bash.exe"));
            }
        }
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            git_bash_candidates.push(local_app_data.join("Programs/Git/bin/bash.exe"));
        }
        if let Some(git_bash) = git_bash_candidates.into_iter().find(|path| path.is_file()) {
            push_shell_option(
                &mut shells,
                &mut seen_stems,
                "git-bash",
                "Git Bash",
                git_bash,
                &["--noprofile", "--norc", "-i"],
                false,
            );
        }
        return Ok(shells);
    }
    let bash_program = if local && !std::path::Path::new("/bin/bash").is_file() {
        let fallback = PathBuf::from("/usr/bin/bash");
        if fallback.is_file() {
            fallback
        } else {
            PathBuf::from("/bin/bash")
        }
    } else {
        PathBuf::from("/bin/bash")
    };
    push_shell_option(
        &mut shells,
        &mut seen_stems,
        "bash",
        "Bash",
        bash_program,
        &["--noprofile", "--norc", "-i"],
        true,
    );
    if local {
        for (id, label, candidates, args) in [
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
            ("sh", "POSIX sh", &["/bin/sh", "/usr/bin/sh"][..], &["-i"][..]),
        ] {
            if let Some(program) = candidates
                .iter()
                .map(PathBuf::from)
                .find(|path| path.is_file())
            {
                push_shell_option(&mut shells, &mut seen_stems, id, label, program, args, false);
            }
        }
    }
    Ok(shells)
}
fn manual_shell(
    windows: bool,
    local: bool,
    workspace: &std::path::Path,
    selector: Option<&str>,
) -> Result<ManualShell> {
    let shells = discover_shells(windows, local)?;
    let selected = match selector {
        None => shells
            .into_iter()
            .next()
            .ok_or_else(|| unavailable("no terminal shell is available on this target"))?,
        Some(requested) => shells
            .into_iter()
            .find(|option| {
                option.id.eq_ignore_ascii_case(requested)
                    || option.program.to_str().is_some_and(|path| {
                        if windows {
                            path.eq_ignore_ascii_case(requested)
                        } else {
                            path == requested
                        }
                    })
            })
            .ok_or_else(|| {
                PtyError::Invalid("requested terminal shell is not in the authorized catalog".into())
            })?,
    };
    let environment = if windows {
        windows_shell()?.1
    } else {
        vec![
            ("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into()),
            ("HOME".into(), workspace.as_os_str().into()),
            ("SHELL".into(), selected.program.as_os_str().into()),
            ("TERM".into(), "xterm-256color".into()),
            ("LANG".into(), "C.UTF-8".into()),
            ("HISTFILE".into(), "/dev/null".into()),
        ]
    };
    Ok(ManualShell {
        id: selected.id,
        program: selected.program,
        arguments: selected.arguments,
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
    if local && !cfg!(target_os = "linux")
        || !matches!(agent, SandboxMode::ReadOnly | SandboxMode::WorkspaceWrite)
    {
        return Err(unavailable(
            "this target requires Linux Bash with ReadOnly or WorkspaceWrite Bubblewrap",
        ));
    }
    Ok(agent)
}

const DEFAULT_WINDOWS_PATHEXT: &str =
    ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC;.CPL";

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
    let mut environment = Vec::with_capacity(WINDOWS_TERMINAL_ENV.len() + 2);
    let mut seen = std::collections::BTreeSet::new();
    for name in WINDOWS_TERMINAL_ENV {
        if let Some(value) = lookup(name).filter(|value| !value.is_empty())
            && seen.insert(name.to_ascii_uppercase())
        {
            environment.push(((*name).into(), value));
        }
    }
    for (name, fallback) in [
        ("SystemRoot", Some(root.as_os_str().to_os_string())),
        ("windir", Some(root.as_os_str().to_os_string())),
        ("ComSpec", Some(windows_comspec(root))),
        ("PATHEXT", Some(DEFAULT_WINDOWS_PATHEXT.into())),
        ("SystemDrive", windows_system_drive(root)),
        ("TERM", Some("xterm-256color".into())),
    ] {
        if let Some(value) = fallback
            && seen.insert(name.to_ascii_uppercase())
        {
            environment.push((name.into(), value));
        }
    }
    environment
}

// Product-owned shell selection: never copy the Host's credential environment.
fn windows_shell() -> Result<(PathBuf, Vec<(std::ffi::OsString, std::ffi::OsString)>)> {
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .ok_or_else(|| unavailable("Windows SystemRoot is unavailable"))?;
    let program = root.join("System32/WindowsPowerShell/v1.0/powershell.exe");
    if !program.is_file() {
        return Err(unavailable("Windows PowerShell is unavailable"));
    }
    let environment = build_windows_terminal_env(&root, |name| std::env::var_os(name));
    Ok((program, environment))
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
    fn shell_discovery_deduplicates_stems_and_rejects_unverified_programs() {
        let mut shells = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        push_shell_option(
            &mut shells,
            &mut seen,
            "powershell",
            "Windows PowerShell",
            PathBuf::from(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"),
            &["-NoLogo"],
            true,
        );
        push_shell_option(
            &mut shells,
            &mut seen,
            "powershell-dup",
            "Duplicate",
            PathBuf::from(r"C:\Other\POWERSHELL.EXE"),
            &[],
            false,
        );
        push_shell_option(
            &mut shells,
            &mut seen,
            "pwsh",
            "PowerShell 7",
            PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe"),
            &["-NoLogo"],
            false,
        );
        assert_eq!(shells.len(), 2);
        assert_eq!(shells[0].id, "powershell");
        assert!(shells[0].is_default);
        assert_eq!(shells[1].id, "pwsh");

        let ssh_shells = discover_shells(false, false).unwrap();
        assert_eq!(ssh_shells.len(), 1);
        assert_eq!(ssh_shells[0].id, "bash");
        assert!(ssh_shells[0].is_default);
        let rejected = manual_shell(false, false, std::path::Path::new("/work"), Some("/tmp/evil"));
        assert!(matches!(rejected, Err(SessionError::Terminal(PtyError::Invalid(_)))));
        let chosen = manual_shell(false, false, std::path::Path::new("/work"), Some("bash")).unwrap();
        assert_eq!(chosen.id, "bash");
    }

    #[test]
    fn windows_terminal_env_synthesizes_required_console_fallbacks_without_duplicates() {
        let root = std::path::Path::new(r"C:\Windows");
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
        let (program, environment) = windows_shell().unwrap();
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
        fn release_attachment(&self, _terminal: &str, _attachment: &str) {}
        async fn create_execution(
            &self,
            _: rsi_process::PtyProcessSpec<rsi_execution::PreparedProcess>,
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
        async fn create(
            &self,
            spec: rsi_process::PtyProcessSpec,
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
