//! Runtime-independent bounded managed-process contracts.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

mod duplex;
mod pty;
mod tail;
pub use duplex::*;
pub use pty::*;
pub use tail::OutputTail;

use async_trait::async_trait;
use rsi_meta_contract::LocalContract;
use rsi_sandbox::{ConfinedProcess, MAXIMUM_SANDBOX_ARGUMENTS, MAXIMUM_SANDBOX_PLAN_BYTES};
#[cfg(not(windows))]
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::sync::Arc;
use thiserror::Error;

/// Maximum captured bytes retained for either stdout or stderr.
pub const MAXIMUM_PROCESS_STREAM_BYTES: usize = 4 * 1024 * 1024;
/// Maximum explicit batch stdin bytes.
pub const MAXIMUM_PROCESS_STDIN_BYTES: usize = 4 * 1024 * 1024;
/// Maximum explicit child environment entries.
pub const MAXIMUM_PROCESS_ENVIRONMENT_ENTRIES: usize = 4_096;
/// Maximum aggregate encoded bytes retained by one explicit child environment.
pub const MAXIMUM_PROCESS_ENVIRONMENT_BYTES: usize = 1024 * 1024;
// '=' after the name and NUL after the value.
const ENVIRONMENT_FRAMING_BYTES: usize = 2;
/// Maximum provider-wide simultaneous live processes.
pub const MAXIMUM_ACTIVE_PROCESSES: usize = 256;
/// Maximum provider-wide capture reservation.
pub const MAXIMUM_PROCESS_CAPTURE_BYTES: usize = 64 * 1024 * 1024;
/// Maximum TERM-to-KILL grace in milliseconds.
pub const MAXIMUM_PROCESS_GRACE_MS: u64 = 60_000;

/// Exact local program and the complete environment supplied to its child.
#[derive(Clone)]
pub struct NativeLaunch {
    /// Sandbox-produced executable, arguments and enforcement evidence.
    pub plan: ConfinedProcess,
    /// Complete child environment without any ambient merge.
    pub environment: Vec<(OsString, OsString)>,
}

impl fmt::Debug for NativeLaunch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeLaunch")
            .field("plan", &self.plan)
            .field("environment_entries", &self.environment.len())
            .finish()
    }
}

/// Optional complete-stream recovery for a batch process.
#[derive(Clone, Debug)]
pub struct ProcessCapture {
    /// Scope in which to publish each complete stream.
    pub sink: Arc<dyn rsi_spill::CaptureSink>,
    /// Pure, nonblocking predicate over the entire retained stream at EOF.
    /// If it returns true the caller needs no extra copy. Omit for full
    /// capture. A stream that overflows its tail always starts capture.
    pub inline: Option<fn(&[u8]) -> bool>,
}

/// Fully specified managed-process request after Sandbox confinement.
#[derive(Clone, Debug)]
pub struct ProcessSpec<P = NativeLaunch> {
    /// Scope and caller's need for complete-output recovery.
    pub capture: Option<ProcessCapture>,
    /// Exact confined executable, argv, cwd, and enforcement evidence.
    pub process: P,
    /// Exact batch bytes written to stdin before it is closed.
    pub stdin: Vec<u8>,
    /// Retained stdout tail bytes.
    pub stdout_max_bytes: usize,
    /// Retained stderr tail bytes.
    pub stderr_max_bytes: usize,
    /// TERM-to-KILL escalation grace.
    pub termination_grace_ms: u64,
}

impl<P> ProcessSpec<P> {
    /// Moves the exact options into another provider's prepared-plan representation.
    pub fn try_map_process<Q>(self, map: impl FnOnce(P) -> Result<Q>) -> Result<ProcessSpec<Q>> {
        Ok(ProcessSpec {
            capture: self.capture,
            process: map(self.process)?,
            stdin: self.stdin,
            stdout_max_bytes: self.stdout_max_bytes,
            stderr_max_bytes: self.stderr_max_bytes,
            termination_grace_ms: self.termination_grace_ms,
        })
    }
}

impl ProcessSpec {
    /// Validates platform-neutral request bounds before spawn admission.
    pub fn validate(&self) -> Result<()> {
        validate_pipe_plan(&self.process.plan)?;
        if self.stdin.len() > MAXIMUM_PROCESS_STDIN_BYTES {
            return Err(ProcessError::InvalidInput(format!(
                "process stdin exceeds {MAXIMUM_PROCESS_STDIN_BYTES} bytes"
            )));
        }
        validate_environment(&self.process.environment)?;
        validate_capture(
            self.stdout_max_bytes,
            self.stderr_max_bytes,
            self.termination_grace_ms,
        )?;
        Ok(())
    }

    /// Returns the aggregate capture reservation for this request.
    pub fn capture_bytes(&self) -> Result<usize> {
        self.stdout_max_bytes
            .checked_add(self.stderr_max_bytes)
            .ok_or_else(|| ProcessError::InvalidInput("capture reservation overflow".into()))
    }
}

fn validate_pipe_plan(process: &ConfinedProcess) -> Result<()> {
    if process.stdio != rsi_sandbox::ProcessStdio::Pipes {
        return Err(ProcessError::InvalidInput(
            "pipe execution cannot consume a PTY plan".into(),
        ));
    }
    validate_process_plan(process)
}

fn validate_process_plan(process: &ConfinedProcess) -> Result<()> {
    if process
        .program
        .as_os_str()
        .as_encoded_bytes()
        .contains(&b'\0')
        || process.cwd.as_os_str().as_encoded_bytes().contains(&b'\0')
    {
        return Err(ProcessError::InvalidInput(
            "process executable or working directory contains an invalid byte".into(),
        ));
    }
    if process.arguments.len() > MAXIMUM_SANDBOX_ARGUMENTS {
        return Err(ProcessError::InvalidInput(format!(
            "process argument count exceeds {MAXIMUM_SANDBOX_ARGUMENTS}"
        )));
    }
    let mut process_plan_bytes = process
        .program
        .as_os_str()
        .len()
        .checked_add(process.cwd.as_os_str().len())
        .and_then(|bytes| bytes.checked_add(process.stamp.workspace.as_os_str().len()))
        .ok_or_else(|| ProcessError::InvalidInput("process plan byte count overflowed".into()))?;
    for argument in &process.arguments {
        if argument.as_encoded_bytes().contains(&b'\0') {
            return Err(ProcessError::InvalidInput(
                "process arguments contain an invalid byte".into(),
            ));
        }
        process_plan_bytes = process_plan_bytes
            .checked_add(argument.len())
            .ok_or_else(|| {
                ProcessError::InvalidInput("process plan byte count overflowed".into())
            })?;
    }
    if process_plan_bytes > MAXIMUM_SANDBOX_PLAN_BYTES {
        return Err(ProcessError::InvalidInput(format!(
            "process plan exceeds {MAXIMUM_SANDBOX_PLAN_BYTES} bytes"
        )));
    }
    Ok(())
}

/// Checks a native invocation spelling without resolving the executable.
pub fn validate_program_path(program: &std::path::Path) -> Result<()> {
    if !program.is_absolute()
        || program.as_os_str().len() > MAXIMUM_SANDBOX_PLAN_BYTES
        || program.as_os_str().as_encoded_bytes().contains(&0)
    {
        return Err(ProcessError::InvalidInput(
            "native program path must be bounded, absolute and NUL-free".into(),
        ));
    }
    Ok(())
}

/// Validates a complete explicit child environment and returns the retained
/// name and value bytes, excluding the two framing bytes per entry.
pub fn validate_environment(environment: &[(OsString, OsString)]) -> Result<usize> {
    validate_environment_pairs(environment.iter().map(|(name, value)| (name, value)))
        .map(|bytes| bytes - ENVIRONMENT_FRAMING_BYTES * environment.len())
        .map_err(|error| match error {
            ProcessError::Capacity if environment.len() > MAXIMUM_PROCESS_ENVIRONMENT_ENTRIES => {
                ProcessError::InvalidInput(format!(
                    "process environment exceeds {MAXIMUM_PROCESS_ENVIRONMENT_ENTRIES} entries"
                ))
            }
            ProcessError::Capacity => ProcessError::InvalidInput(format!(
                "process environment exceeds {MAXIMUM_PROCESS_ENVIRONMENT_BYTES} bytes"
            )),
            error => error,
        })
}

/// Validates borrowed native or text pairs and returns their framed byte count.
/// A caller composing a larger selection can reuse the count and distinguish
/// capacity exhaustion from malformed names or values.
pub fn validate_environment_pairs<'a, S: AsRef<OsStr> + ?Sized + 'a>(
    environment: impl ExactSizeIterator<Item = (&'a S, &'a S)> + Clone,
) -> Result<usize> {
    let entries = environment.len();
    if entries > MAXIMUM_PROCESS_ENVIRONMENT_ENTRIES {
        return Err(ProcessError::Capacity);
    }
    let mut environment_bytes = 0_usize;
    #[cfg(not(windows))]
    let ordered = environment
        .clone()
        .is_sorted_by(|(left, _), (right, _)| (*left).as_ref() < (*right).as_ref());
    #[cfg(not(windows))]
    let mut names = BTreeSet::new();
    // Command compares Windows names using the same ordinal rule as spawn.
    // It receives only names and empty values and never starts a process.
    #[cfg(windows)]
    let mut names = std::process::Command::new("");
    for (name, value) in environment {
        let (name, value) = (name.as_ref(), value.as_ref());
        if name.is_empty() {
            return Err(ProcessError::InvalidInput(
                "process environment names must be nonempty".into(),
            ));
        }
        if name.as_encoded_bytes().contains(&b'=')
            || name.as_encoded_bytes().contains(&b'\0')
            || value.as_encoded_bytes().contains(&b'\0')
        {
            return Err(ProcessError::InvalidInput(
                "process environment contains an invalid byte".into(),
            ));
        }
        environment_bytes = environment_bytes
            .saturating_add(name.len())
            .saturating_add(value.len())
            .saturating_add(ENVIRONMENT_FRAMING_BYTES);
        if environment_bytes > MAXIMUM_PROCESS_ENVIRONMENT_BYTES {
            return Err(ProcessError::Capacity);
        }
        #[cfg(not(windows))]
        if !ordered && !names.insert(name) {
            return Err(ProcessError::InvalidInput(
                "process environment names must be unique".into(),
            ));
        }
        #[cfg(windows)]
        if entries > 1 {
            names.env(name, "");
        }
    }
    #[cfg(windows)]
    if entries > 1 && names.get_envs().count() != entries {
        return Err(ProcessError::InvalidInput(
            "process environment names must be unique on Windows".into(),
        ));
    }
    Ok(environment_bytes)
}

fn validate_capture(stdout: usize, stderr: usize, grace: u64) -> Result<()> {
    for (name, value) in [("stdout_max_bytes", stdout), ("stderr_max_bytes", stderr)] {
        if value == 0 || value > MAXIMUM_PROCESS_STREAM_BYTES {
            return Err(ProcessError::InvalidInput(format!(
                "{name} must be within 1..={MAXIMUM_PROCESS_STREAM_BYTES}"
            )));
        }
    }
    if grace == 0 || grace > MAXIMUM_PROCESS_GRACE_MS {
        return Err(ProcessError::InvalidInput(format!(
            "termination_grace_ms must be within 1..={MAXIMUM_PROCESS_GRACE_MS}"
        )));
    }
    Ok(())
}

/// One raw offset-based output read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProcessRead {
    /// Retained bytes at or after the requested whole-stream offset.
    pub bytes: Vec<u8>,
    /// Oldest whole-stream offset still retained.
    pub oldest_offset: u64,
    /// Whole-stream offset immediately after the returned/current stream tail.
    pub next_offset: u64,
    /// Whether bytes between the requested offset and retained window were lost.
    pub lossy: bool,
    /// Complete cached stream identity, if published; best-effort and evictable.
    pub full_output: Option<rsi_spill::SpillRef>,
}

/// Lazily allocated change signal for one captured output stream.
#[derive(Debug, Default)]
pub struct OutputChanges(std::sync::OnceLock<tokio::sync::watch::Sender<()>>);
impl OutputChanges {
    /// Subscribes before taking the initial sample.
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<()> {
        self.0
            .get_or_init(|| tokio::sync::watch::channel(()).0)
            .subscribe()
    }
    /// Publishes a committed append to any live readers.
    pub fn notify(&self) {
        if let Some(sender) = self.0.get() {
            let _ = sender.send(());
        }
    }
}

/// Cursor-free reader for one retained raw process stream.
pub trait ProcessOutput: fmt::Debug + Send + Sync + 'static {
    /// Subscribes before a tail read so appends racing that read remain observable.
    fn changes(&self) -> Option<tokio::sync::watch::Receiver<()>>;
    /// Reads retained bytes using whole-stream byte coordinates.
    fn read_from(&self, offset: u64) -> Result<ProcessRead>;
    /// Copies at most 1..=32768 newest bytes without waiting or changing state.
    fn peek_tail(&self, maximum: usize) -> Result<ProcessRead>;
}

/// Direct-child exit facts without caller-owned timeout classification.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProcessOutcome {
    /// Exit code when the process exited normally.
    pub exit_code: Option<i32>,
    /// Platform signal number when a signal terminated the process.
    pub signal: Option<i32>,
}

/// Provider-owned implementation behind one managed process handle.
#[async_trait]
pub trait ProcessControl: fmt::Debug + Send + Sync + 'static {
    /// Returns the direct child/group-leader process id.
    fn pid(&self) -> u32;
    /// Returns the stdout tail reader.
    fn stdout(&self) -> Arc<dyn ProcessOutput>;
    /// Returns the stderr tail reader.
    fn stderr(&self) -> Arc<dyn ProcessOutput>;
    /// Starts idempotent native process-tree termination; the provider owns escalation.
    fn terminate(&self);
    /// Waits for the direct child outcome after both captured pipes settle or hit their drain bound.
    async fn wait(&self) -> Result<ProcessOutcome>;
}

/// Cloneable ownership handle for one exact managed process and retained capture.
#[derive(Clone)]
pub struct ManagedProcess {
    control: Arc<dyn ProcessControl>,
}

impl ManagedProcess {
    /// Creates a handle from one provider-owned control object.
    pub fn new(control: Arc<dyn ProcessControl>) -> Self {
        Self { control }
    }

    /// Returns the direct child/group-leader process id.
    pub fn pid(&self) -> u32 {
        self.control.pid()
    }

    /// Returns the stdout tail reader.
    pub fn stdout(&self) -> Arc<dyn ProcessOutput> {
        self.control.stdout()
    }

    /// Returns the stderr tail reader.
    pub fn stderr(&self) -> Arc<dyn ProcessOutput> {
        self.control.stderr()
    }

    /// Starts idempotent group termination.
    pub fn terminate(&self) {
        self.control.terminate();
    }

    /// Waits for the direct child outcome.
    pub async fn wait(&self) -> Result<ProcessOutcome> {
        self.control.wait().await
    }
}

impl fmt::Debug for ManagedProcess {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ManagedProcess")
            .field("pid", &self.pid())
            .finish_non_exhaustive()
    }
}

/// Bounded managed-process provider.
#[async_trait]
pub trait Process: fmt::Debug + Send + Sync + 'static {
    /// Spawns one fully specified confined process or rejects before publishing a handle.
    async fn spawn(&self, spec: ProcessSpec) -> Result<ManagedProcess>;
}

/// Nominal Local contract for [`Process`].
#[derive(Debug)]
pub struct ProcessContract;

impl LocalContract for ProcessContract {
    const KEY: &'static str = "rsi.process";
    type Service = dyn Process;
}

/// Closed managed-process failure taxonomy.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum ProcessError {
    /// Common API failure retained by a remote read-only capability.
    #[error(transparent)]
    Api(rsi_api_protocol::ApiError),
    /// Malformed or out-of-bounds request/read.
    #[error("invalid process request: {0}")]
    InvalidInput(String),
    /// Active or retained-capture capacity is exhausted.
    #[error("process capacity is exhausted")]
    Capacity,
    /// The pinned Sandbox rejected preparation before process creation.
    #[error(transparent)]
    Sandbox(rsi_sandbox::SandboxError),
    /// Provider admission closed before the spawn could be published.
    #[error("managed process provider is shutting down")]
    ShuttingDown,
    /// The local platform cannot provide the required lifecycle semantics.
    #[error("managed process execution is unsupported on this platform")]
    Unsupported,
    /// The OS rejected process creation.
    #[error("process spawn failed: {0}")]
    Spawn(String),
    /// Process dispatch or settlement may have taken effect without a verifiable outcome.
    #[error("process outcome is unknown; do not replay")]
    OutcomeUnknown,
    /// An admitted process failed during wait or output drain.
    #[error("process I/O failed: {0}")]
    Io(String),
    /// The direct child was reaped but its terminated process group did not disappear in time.
    #[error("managed process group settlement timed out")]
    SettlementTimeout,
    /// Provider retirement exceeded its finite wait.
    #[error("process shutdown timed out")]
    ShutdownTimeout,
}

/// Managed-process result.
pub type Result<T> = std::result::Result<T, ProcessError>;

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_sandbox::{
        EnforcementStamp, SandboxBackend, SandboxFileSystem, SandboxMode, SandboxNetwork,
        SandboxScratch,
    };

    fn batch() -> ProcessSpec {
        ProcessSpec {
            capture: None,
            process: NativeLaunch {
                plan: ConfinedProcess {
                    owner: None,
                    stdio: rsi_sandbox::ProcessStdio::Pipes,
                    program: "/bin/true".into(),
                    arguments: Vec::new(),
                    cwd: "/".into(),
                    stamp: EnforcementStamp {
                        extra_workspaces: vec![],
                        requested: SandboxMode::DangerFullAccess,
                        backend: SandboxBackend::Unconfined,
                        workspace: "/".into(),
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
            termination_grace_ms: 1,
        }
    }

    #[test]
    fn aggregate_environment_bytes_are_bounded_before_spawn() {
        let mut spec = batch();
        spec.process.environment.push((
            OsString::from("X"),
            OsString::from("x".repeat(2 * 1024 * 1024)),
        ));
        assert!(
            matches!(spec.validate(), Err(ProcessError::InvalidInput(message)) if message.contains("environment"))
        );
    }

    #[test]
    fn native_debug_output_excludes_environment_values() {
        let mut spec = batch();
        spec.process
            .environment
            .push(("EXAMPLE".into(), "private-value".into()));
        assert!(!format!("{spec:?}").contains("private-value"));
    }

    #[test]
    fn environment_names_and_values_reject_process_api_delimiters() {
        for (name, value) in [
            (OsString::from("BAD=NAME"), OsString::from("value")),
            (OsString::from("BAD\0NAME"), OsString::from("value")),
            (OsString::from("NAME"), OsString::from("bad\0value")),
        ] {
            let mut spec = batch();
            spec.process.environment.push((name, value));
            assert!(
                matches!(spec.validate(), Err(ProcessError::InvalidInput(message)) if message.contains("invalid byte")),
                "accepted an environment entry that process APIs cannot represent: {spec:?}"
            );
        }
    }

    #[test]
    fn borrowed_environment_checks_native_name_identity_and_framing() {
        assert_eq!(
            validate_environment_pairs([("A", "one"), ("B", "")].into_iter()),
            Ok(9)
        );
        assert_eq!(
            validate_environment_pairs([("B", ""), ("A", "one")].into_iter()),
            Ok(9)
        );
        assert!(validate_environment_pairs([("B", "x"), ("B", "y")].into_iter()).is_err());
        assert!(
            validate_environment_pairs([("C", "x"), ("A", ""), ("C", "z")].into_iter()).is_err()
        );
        let mut env = std::collections::BTreeMap::from([(
            "X".to_owned(),
            "x".repeat(MAXIMUM_PROCESS_ENVIRONMENT_BYTES - 3),
        )]);
        assert_eq!(
            validate_environment_pairs(env.iter()),
            Ok(MAXIMUM_PROCESS_ENVIRONMENT_BYTES)
        );
        env.get_mut("X").unwrap().push('x');
        assert_eq!(
            validate_environment_pairs(env.iter()),
            Err(ProcessError::Capacity)
        );
        env.insert("X".into(), "short".into());
        env.insert("x".into(), "second".into());
        assert_eq!(
            validate_environment_pairs(env.iter()).is_err(),
            cfg!(windows)
        );
        env.clear();
        env.insert("bad=name".into(), String::new());
        assert!(matches!(
            validate_environment_pairs(env.iter()),
            Err(ProcessError::InvalidInput(_))
        ));
    }

    #[test]
    fn environment_identity_matches_the_host_process_api() {
        for (first, second) in [("RSI_AUDIT_KEY", "rsi_audit_key"), ("RSI_Ä", "rsi_ä")] {
            let aliases = [
                (OsString::from(first), "FIRST".into()),
                (OsString::from(second), "SECOND".into()),
            ];
            assert_eq!(validate_environment(&aliases).is_ok(), !cfg!(windows));
        }
        assert!(
            validate_environment(&[("same".into(), "one".into()), ("same".into(), "two".into())])
                .is_err()
        );
        assert_eq!(
            validate_environment(&[
                ("one".into(), "value".into()),
                ("two".into(), "value".into())
            ]),
            Ok(16)
        );
    }

    #[test]
    fn confined_argv_is_bounded_again_at_the_process_boundary() {
        let mut spec_with_too_many_arguments = batch();
        spec_with_too_many_arguments.process.plan.arguments =
            vec![OsString::from("x"); rsi_sandbox::MAXIMUM_SANDBOX_ARGUMENTS + 1];
        assert!(matches!(
            spec_with_too_many_arguments.validate(),
            Err(ProcessError::InvalidInput(message)) if message.contains("argument count")
        ));

        let mut oversized = spec_with_too_many_arguments;
        oversized.process.plan.arguments = vec![OsString::from(
            "x".repeat(rsi_sandbox::MAXIMUM_SANDBOX_PLAN_BYTES + 1),
        )];
        assert!(matches!(
            oversized.validate(),
            Err(ProcessError::InvalidInput(message)) if message.contains("process plan")
        ));
    }

    #[test]
    fn program_and_cwd_reject_process_api_nul() {
        for (program, cwd) in [
            (OsString::from("bad\0program"), OsString::from("/")),
            (OsString::from("/bin/true"), OsString::from("bad\0cwd")),
        ] {
            let mut spec = batch();
            spec.process.plan.program = program.into();
            spec.process.plan.cwd = cwd.into();
            assert!(
                matches!(spec.validate(), Err(ProcessError::InvalidInput(message)) if message.contains("invalid byte")),
                "accepted a process path that the platform API cannot represent: {spec:?}"
            );
        }
    }
}
