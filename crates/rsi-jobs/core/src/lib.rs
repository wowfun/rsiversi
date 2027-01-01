//! Runtime-independent process-local background Jobs contracts.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_meta_contract::LocalContract;
use serde::{Deserialize, Serialize};
use std::any::Any;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use thiserror::Error;

/// Maximum job, producer, or scope-component bytes.
pub const MAXIMUM_JOB_IDENTIFIER_BYTES: usize = 256;
/// Maximum UTF-8 bytes in the human-facing job name.
pub const MAXIMUM_JOB_LABEL_BYTES: usize = 256;
/// Maximum components in one generic owner scope.
pub const MAXIMUM_JOB_SCOPE_COMPONENTS: usize = 8;
/// Default simultaneous live jobs in one authority generation.
pub const DEFAULT_MAXIMUM_ACTIVE_JOBS_PER_SCOPE: usize = 10;
/// Default simultaneous live jobs in one provider generation.
pub const DEFAULT_MAXIMUM_ACTIVE_JOBS: usize = 256;
/// Default retained job records in one authority generation.
pub const DEFAULT_MAXIMUM_RETAINED_JOBS_PER_SCOPE: usize = 256;
/// Default retained job records in one provider generation.
pub const DEFAULT_MAXIMUM_RETAINED_JOBS: usize = 1_024;
/// Maximum records returned by one exact-scope list.
pub const MAXIMUM_JOBS_PER_LIST: usize = 256;
/// Most raw bytes the Job Tools return inline for either output stream.
pub const MAXIMUM_JOB_TOOL_STREAM_BYTES: usize = 128 * 1024;

/// Generic bounded owner identity used for isolated authority and cleanup.
///
/// Components remain separate so higher layers preserve exact identities
/// without delimiter escaping or a dependency from Jobs back to those layers.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct JobScopeId {
    namespace: String,
    components: Vec<String>,
}

impl JobScopeId {
    /// Creates one scope from an identifier namespace and exact components.
    pub fn new<I, S>(namespace: impl Into<String>, components: I) -> Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let namespace = namespace.into();
        validate_identifier("job scope namespace", &namespace)?;
        let components = components.into_iter().map(Into::into).collect::<Vec<_>>();
        if components.is_empty() || components.len() > MAXIMUM_JOB_SCOPE_COMPONENTS {
            return Err(JobsError::InvalidInput(format!(
                "job scope must contain 1..={MAXIMUM_JOB_SCOPE_COMPONENTS} components"
            )));
        }
        for component in &components {
            validate_identifier("job scope component", component)?;
        }
        Ok(Self {
            namespace,
            components,
        })
    }

    /// Returns the owning namespace.
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// Returns the exact ordered owner components.
    pub fn components(&self) -> &[String] {
        &self.components
    }
}

/// Provider-owned revocation cell behind one scope-authority generation.
///
/// This is exposed only for provider implementations. Application code should
/// use [`JobScopeAuthority`] exclusively.
#[doc(hidden)]
#[derive(Debug)]
pub struct JobScopeAuthorityState {
    id: JobScopeId,
    provider_id: u64,
    generation: u64,
    roster: OnceLock<Box<tokio::sync::Notify>>,
    revoked: AtomicBool,
    outcome_unknown: AtomicBool,
}

impl JobScopeAuthorityState {
    fn notify_roster(&self) {
        if let Some(roster) = self.roster.get() {
            roster.notify_waiters();
        }
    }

    /// Reads revocation without cloning a scope identity.
    #[doc(hidden)]
    pub fn is_active(&self) -> bool {
        !self.revoked.load(Ordering::Acquire)
    }

    /// Revokes the provider-owned state without reconstructing an authority.
    #[doc(hidden)]
    pub fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
        self.notify_roster();
    }
}

/// Opaque cloneable process-local authority for one Jobs scope generation.
///
/// It deliberately implements neither serialization nor construction from a
/// [`JobScopeId`]. Identity locates a scope; this value authorizes operations.
#[derive(Clone)]
pub struct JobScopeAuthority {
    state: Arc<JobScopeAuthorityState>,
}

impl JobScopeAuthority {
    /// Observes coalesced roster changes for this exact scope generation.
    pub fn roster_changed(&self) -> tokio::sync::futures::Notified<'_> {
        self.state.roster.get_or_init(Box::default).notified()
    }

    /// Invalidates this generation's roster after a provider transition.
    #[doc(hidden)]
    pub fn notify_roster(&self) {
        self.state.notify_roster();
    }

    /// Returns the bounded human-readable scope identity.
    pub fn id(&self) -> &JobScopeId {
        &self.state.id
    }

    /// Creates provider-owned authority state.
    #[doc(hidden)]
    pub fn provider_owned(id: JobScopeId, provider_id: u64, generation: u64) -> Self {
        Self {
            state: Arc::new(JobScopeAuthorityState {
                id,
                provider_id,
                generation,
                roster: OnceLock::new(),
                revoked: AtomicBool::new(false),
                outcome_unknown: AtomicBool::new(false),
            }),
        }
    }

    /// Rebuilds a provider handle from its live weak lookup.
    #[doc(hidden)]
    pub fn from_provider_state(state: Arc<JobScopeAuthorityState>) -> Self {
        Self { state }
    }

    /// Returns a weak provider lookup.
    #[doc(hidden)]
    pub fn provider_state(&self) -> Weak<JobScopeAuthorityState> {
        Arc::downgrade(&self.state)
    }

    /// Returns whether this authority belongs to one provider.
    #[doc(hidden)]
    pub fn belongs_to(&self, provider_id: u64) -> bool {
        self.state.provider_id == provider_id
    }

    /// Returns the provider-local authority generation.
    #[doc(hidden)]
    pub fn generation(&self) -> u64 {
        self.state.generation
    }

    /// Returns whether two values share the exact authority generation.
    #[doc(hidden)]
    pub fn same_generation(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.state, &other.state)
    }

    /// Returns whether this value owns supplied provider state.
    #[doc(hidden)]
    pub fn owns_provider_state(&self, state: &Arc<JobScopeAuthorityState>) -> bool {
        Arc::ptr_eq(&self.state, state)
    }

    /// Revokes every clone of this exact authority generation.
    #[doc(hidden)]
    pub fn revoke(&self) {
        self.state.revoke();
    }

    /// Records uncertainty for this exact provider-owned generation.
    #[doc(hidden)]
    pub fn mark_outcome_unknown(&self) {
        self.state.outcome_unknown.store(true, Ordering::Release);
    }

    /// Reads the monotonic uncertainty flag, even after revocation or reporting.
    #[doc(hidden)]
    pub fn has_unknown_outcome(&self) -> bool {
        self.state.outcome_unknown.load(Ordering::Acquire)
    }

    /// Returns whether this exact authority generation remains open.
    pub fn is_active(&self) -> bool {
        self.state.is_active()
    }
}

impl fmt::Debug for JobScopeAuthority {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("JobScopeAuthority")
            .field("id", self.id())
            .field("active", &self.is_active())
            .finish_non_exhaustive()
    }
}

/// Move-only trusted request passed to one named producer.
pub struct JobRequest {
    type_name: &'static str,
    value: Box<dyn Any + Send>,
}

impl JobRequest {
    /// Wraps one process-local typed request.
    pub fn new<T>(value: T) -> Self
    where
        T: Send + 'static,
    {
        Self {
            type_name: std::any::type_name::<T>(),
            value: Box::new(value),
        }
    }

    /// Takes the request when its concrete type matches.
    pub fn downcast<T: 'static>(self) -> Option<T> {
        self.value.downcast::<T>().ok().map(|value| *value)
    }
}

impl fmt::Debug for JobRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("JobRequest")
            .field("type_name", &self.type_name)
            .finish_non_exhaustive()
    }
}

/// Latest status of one process-local job.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    /// Producer control has been published and remains live.
    Running,
    /// Cancellation was requested and settlement is pending.
    Stopping,
    /// Work completed successfully.
    Completed,
    /// Work settled with an execution failure.
    Failed,
    /// Work may have taken effect, but its outcome cannot be established.
    OutcomeUnknown,
    /// Work settled after cancellation.
    Cancelled,
}

impl JobStatus {
    /// Returns whether this status is terminal.
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::OutcomeUnknown
        )
    }
}

/// Raw producer output stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStream {
    /// Standard output.
    Stdout,
    /// Standard error.
    Stderr,
}

/// Terminal facts retained independently of producer control.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobTerminal {
    /// Terminal status.
    pub status: JobStatus,
    /// Optional process-style exit code.
    pub exit_code: Option<i32>,
    /// Optional process-style terminating signal.
    pub signal: Option<i32>,
    /// Optional bounded producer diagnostic.
    pub message: Option<String>,
}

impl JobTerminal {
    /// Validates terminal invariants.
    pub fn validate(&self) -> Result<()> {
        if !self.status.is_terminal() {
            return Err(JobsError::InvalidInput(
                "job terminal status must be terminal".into(),
            ));
        }
        if self.status == JobStatus::Completed
            && (self.signal.is_some() || self.exit_code.is_some_and(|exit_code| exit_code != 0))
        {
            return Err(JobsError::InvalidInput(
                "completed job cannot carry a signal or nonzero exit code".into(),
            ));
        }
        if self.status == JobStatus::OutcomeUnknown
            && (self.exit_code.is_some() || self.signal.is_some())
        {
            return Err(JobsError::InvalidInput(
                "unknown job outcome cannot assert an exit code or signal".into(),
            ));
        }
        if self.message.as_ref().is_some_and(|message| {
            message.len() > MAXIMUM_JOB_IDENTIFIER_BYTES * 16
                || message.chars().any(|character| character == '\0')
        }) {
            return Err(JobsError::InvalidInput(
                "job terminal message is invalid or too large".into(),
            ));
        }
        Ok(())
    }
}

/// One raw offset-based output read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobOutputRead {
    /// Optional validated producer-issued complete-output reference.
    pub full_output: Option<rsi_spill::SpillRef>,
    /// Retained bytes at or after the requested whole-stream offset.
    pub bytes: Vec<u8>,
    /// Oldest whole-stream offset still retained.
    pub oldest_offset: u64,
    /// Whole-stream offset immediately after the current stream tail.
    pub next_offset: u64,
    /// Whether requested bytes were already dropped.
    pub lossy: bool,
}

/// Existing producer signals for an exact process-local job.
#[derive(Debug)]
pub struct JobOutputWatch {
    /// Process-local ID bound to the invoking effect.
    pub id: String,
    /// Notifications from stdout and stderr when the producer supports them.
    pub changes: Option<[tokio::sync::watch::Receiver<()>; 2]>,
}

/// Display identity of an unsettled job.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ActiveJob {
    /// Process-local identifier.
    pub id: String,
    /// Producer-supplied display name.
    pub label: String,
}

/// Immutable externally visible job facts.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobSummary {
    /// Process-local identifier.
    pub id: String,
    /// Human-facing bounded name.
    pub name: String,
    /// Exact named producer.
    pub producer: String,
    /// Trusted producer caller's optional opaque invocation identity.
    pub origin: Option<String>,
    /// Latest status.
    pub status: JobStatus,
    /// Whether terminal observation is required before turn completion.
    pub requires_report: bool,
    /// Whether terminal facts have been reported.
    pub reported: bool,
    /// Terminal facts when settled.
    pub terminal: Option<JobTerminal>,
    /// Whether producer output/control remains retained.
    pub output_retained: bool,
}

impl JobSummary {
    /// Validates one bounded status snapshot without reporting the job.
    pub fn validate(&self) -> Result<()> {
        if let Some(origin) = &self.origin {
            validate_job_identifier("job origin", origin)?;
        }
        validate_job_label(&self.name)?;
        validate_job_identifier("job id", &self.id)?;
        validate_job_identifier("job producer", &self.producer)?;
        if let Some(terminal) = &self.terminal {
            terminal.validate()?;
            if terminal.status != self.status {
                return Err(JobsError::InvalidInput(
                    "job terminal status differs".into(),
                ));
            }
        } else if self.status.is_terminal() {
            return Err(JobsError::InvalidInput(
                "terminal job lacks terminal facts".into(),
            ));
        }
        if self.reported && (!self.status.is_terminal() || self.output_retained) {
            return Err(JobsError::InvalidInput(
                "reported job retains live control".into(),
            ));
        }
        Ok(())
    }
}

/// Process-local panel row. Captured bytes and terminal diagnostics stay with the job.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobRosterRow {
    /// Identifier within the service generation.
    pub id: String,
    /// Bounded display label.
    pub name: String,
    /// Optional human-readable purpose supplied by the originating tool.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Original Tool invocation, when one launched the job.
    pub origin: Option<String>,
    /// Latest status.
    pub status: JobStatus,
    /// UTC epoch milliseconds when the job was published.
    pub started_ms: u64,
    /// UTC epoch milliseconds at settlement.
    pub finished_ms: Option<u64>,
    /// A non-consuming output sample is available from this producer.
    pub output_retained: bool,
}

impl JobRosterRow {
    /// Checks bounded metadata and the settlement timestamp at the external boundary.
    pub fn validate(&self) -> Result<()> {
        validate_job_identifier("job id", &self.id)?;
        validate_job_label(&self.name)?;
        if let Some(description) = &self.description {
            validate_job_label(description)?;
        }
        if let Some(origin) = &self.origin {
            validate_job_identifier("job origin", origin)?;
        }
        if self.status.is_terminal() != self.finished_ms.is_some()
            || self.finished_ms.is_some_and(|end| end < self.started_ms)
        {
            return Err(JobsError::InvalidInput(
                "invalid job settlement time".into(),
            ));
        }
        Ok(())
    }
}

/// Result of one output operation, including an atomic status snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobRead {
    /// Job facts at the read boundary.
    pub job: JobSummary,
    /// Standard-output bytes and offsets.
    pub stdout: JobOutputRead,
    /// Standard-error bytes and offsets.
    pub stderr: JobOutputRead,
}

/// Scope-finalization report.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobFinalization {
    /// Any accepted work had uncertain effects, including unpublished or reported work.
    pub outcome_unknown: bool,
    /// Jobs that required reporting and had not been observed before finalization.
    pub unreported: Vec<JobSummary>,
}

/// Trusted in-process Tool extension binding spawned jobs to one invocation.
#[derive(Clone, Debug)]
pub struct JobOrigin(String);
impl JobOrigin {
    /// Constructs a bounded opaque invocation identity.
    pub fn new(value: String) -> Result<Self> {
        validate_job_identifier("job origin", &value)?;
        Ok(Self(value))
    }
    /// Returns the originating invocation identity.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One admitted producer request.
#[derive(Debug)]
pub struct JobSubmission {
    /// Human-facing bounded name.
    pub name: String,
    /// Exact registered producer name.
    pub producer: String,
    /// Trusted caller's invocation identity, never derived from tool arguments.
    pub origin: Option<String>,
    /// Producer-specific trusted request.
    pub request: JobRequest,
    /// Owner of terminal reporting and output retention.
    pub reporting: JobReporting,
}

/// Settlement behavior selected by the caller that owns the submission scope.
#[derive(Clone, Debug)]
pub enum JobReporting {
    /// Releases producer control at settlement.
    Automatic,
    /// A reporting read or scope finalization must collect the terminal facts.
    Required,
    /// An uncollected result can wake its Session.
    Notify {
        /// Owner of completion after a direct start or successful promotion.
        completion: Arc<dyn JobCompletion>,
        /// A foreground observer keeps initial settlement in the invoking Tool.
        foreground: Option<JobScopeAuthority>,
        /// Display purpose separate from the exact producer label.
        description: Option<String>,
    },
}

/// Session background authority supplied to Tools by their execution owner.
#[derive(Clone, Debug)]
pub struct BackgroundJobs {
    /// Stable owner of background work across foreground execution scopes.
    pub scope: JobScopeId,
    /// Routes uncollected settlements to that owner.
    pub completion: Arc<dyn JobCompletion>,
}

/// Receives a published background job's terminal status outside registry locks.
#[async_trait]
pub trait JobCompletion: fmt::Debug + Send + Sync + 'static {
    /// Returns true once the owner accepts the notice. The owner can sample output
    /// through the original scope when the complete output fits its inline budget.
    async fn settled(
        &self,
        job: JobSummary,
        output_bytes: u64,
        jobs: &dyn Jobs,
        scope: &JobScopeAuthority,
    ) -> bool;
}

/// Producer-owned control transferred to Jobs before identifier publication.
/// Synchronous methods must return promptly from retained in-memory state, without
/// blocking I/O or waiting for completion. `wait` owns asynchronous settlement.
#[async_trait]
pub trait JobControl: fmt::Debug + Send + Sync + 'static {
    /// Independent stdout and stderr notifications, installed only by a live observer.
    fn output_changes(&self) -> Option<[tokio::sync::watch::Receiver<()>; 2]> {
        None
    }
    /// Reads raw retained producer output at one whole-stream offset.
    fn read(&self, stream: JobStream, offset: u64) -> Result<JobOutputRead>;
    /// Returns the whole-stream length at settlement. Buffered producers can read their cursor directly.
    fn stream_end(&self, stream: JobStream) -> Result<u64> {
        Ok(self.read(stream, 0)?.next_offset)
    }
    /// Bounded non-consuming tail; `None` means this producer has no preview.
    fn peek(&self, _stream: JobStream, _maximum: usize) -> Result<Option<JobOutputRead>> {
        Ok(None)
    }
    /// Requests idempotent cancellation.
    fn cancel(&self);
    /// Waits for terminal facts. Multiple callers must observe the same value.
    async fn wait(&self) -> Result<JobTerminal>;
}

/// Trusted named work producer.
#[async_trait]
pub trait JobProducer: fmt::Debug + Send + Sync + 'static {
    /// Validates and starts one request, returning ownership control on success.
    async fn start(&self, request: JobRequest) -> Result<Arc<dyn JobControl>>;
}

/// One exact-name producer registration.
#[derive(Clone)]
pub struct JobProducerRegistration {
    /// Exact bounded producer name.
    pub name: String,
    /// Producer implementation.
    pub producer: Arc<dyn JobProducer>,
}

impl fmt::Debug for JobProducerRegistration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("JobProducerRegistration")
            .field("name", &self.name)
            .field("producer", &"<job producer>")
            .finish()
    }
}

type ProducerSettlement =
    Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = Result<()>> + Send>> + Send + Sync + 'static>;

/// Opaque lease for one exact producer generation.
///
/// Dropping withdraws and cancels without waiting. [`Self::retire`] also waits
/// for work admitted through the exact generation to settle.
pub struct JobProducerLease {
    withdraw: Option<Box<dyn FnOnce() + Send + Sync + 'static>>,
    settle: Option<ProducerSettlement>,
}

impl JobProducerLease {
    /// Creates a producer lease from provider-owned lifecycle actions.
    pub fn new<F, S, Fut>(withdraw: F, settle: S) -> Self
    where
        F: FnOnce() + Send + Sync + 'static,
        S: FnOnce() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        Self {
            withdraw: Some(Box::new(withdraw)),
            settle: Some(Box::new(move || Box::pin(settle()))),
        }
    }

    /// Withdraws, cancels, and waits for exact-generation settlement.
    pub async fn retire(mut self) -> Result<()> {
        if let Some(withdraw) = self.withdraw.take() {
            withdraw();
        }
        if let Some(settle) = self.settle.take() {
            settle().await
        } else {
            Ok(())
        }
    }
}

impl fmt::Debug for JobProducerLease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JobProducerLease(..)")
    }
}

impl Drop for JobProducerLease {
    fn drop(&mut self) {
        if let Some(withdraw) = self.withdraw.take() {
            withdraw();
        }
    }
}

/// Process-local background-job control plane.
#[async_trait]
pub trait Jobs: fmt::Debug + Send + Sync + 'static {
    /// Registers one exact-name producer generation.
    fn register_producer(&self, registration: JobProducerRegistration) -> Result<JobProducerLease>;
    /// Acquires the live authority generation for one identity.
    fn acquire_scope(&self, id: JobScopeId) -> Result<JobScopeAuthority>;
    /// Looks up a live scope without creating one during activity inspection.
    fn find_scope(&self, id: &JobScopeId) -> Option<JobScopeAuthority>;
    /// Admits one scoped request and publishes its identifier after ownership transfer.
    async fn submit(&self, scope: &JobScopeAuthority, submission: JobSubmission) -> Result<String>;
    /// Promotes a running attachment under the same lock as stop and settlement.
    /// False means the foreground caller still owns settlement.
    fn promote(
        &self,
        scope: &JobScopeAuthority,
        id: &str,
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> Result<bool>;
    /// Lists at most [`MAXIMUM_JOBS_PER_LIST`] exact-scope records oldest-first.
    fn list(&self, scope: &JobScopeAuthority) -> Result<Vec<JobSummary>>;
    /// Lists the status and timing needed by a visible panel, oldest first.
    fn roster(&self, scope: &JobScopeAuthority) -> Result<Vec<JobRosterRow>>;
    /// Resolves the visible invoking effect. A supplied ID must match it exactly.
    fn output_watch(
        &self,
        scope: &JobScopeAuthority,
        id: Option<&str>,
        origin: &str,
    ) -> Result<Option<JobOutputWatch>>;
    /// Requests a human stop without waiting or consuming the terminal result.
    fn request_stop(&self, scope: &JobScopeAuthority, id: &str, origin: &str) -> Result<()>;
    /// Counts all admitted work still awaiting producer settlement.
    fn active_count(&self) -> usize;
    /// Lists only running and stopping identities in the original scope.
    fn active(&self, scope: &JobScopeAuthority) -> Result<Vec<ActiveJob>>;
    /// Gets one exact-scope record.
    fn get(&self, scope: &JobScopeAuthority, id: &str) -> Result<JobSummary>;
    /// Samples tails without reporting or retention; each limit is 1..=32768.
    fn peek(
        &self,
        scope: &JobScopeAuthority,
        id: &str,
        origin: &str,
        limits: [usize; 2],
    ) -> Result<Option<JobRead>>;
    /// Atomically reads both streams. A terminal read also reports the job.
    fn read(
        &self,
        scope: &JobScopeAuthority,
        id: &str,
        stdout_offset: u64,
        stderr_offset: u64,
    ) -> Result<JobRead>;
    /// Waits, atomically reads both streams, and reports the terminal job.
    async fn wait(
        &self,
        scope: &JobScopeAuthority,
        id: &str,
        stdout_offset: u64,
        stderr_offset: u64,
    ) -> Result<JobRead>;
    /// Cancels, waits, reads both complete retained tails, and reports one job.
    async fn kill(&self, scope: &JobScopeAuthority, id: &str) -> Result<JobRead>;
    /// Revokes, cancels, reaps, and reports remaining required work in one scope.
    async fn finalize_scope(&self, scope: &JobScopeAuthority) -> Result<JobFinalization>;
    /// Withdraws admission, cancels all work, and waits under the provider bound.
    async fn cancel_all(&self) -> Result<()>;
}

/// Nominal Local contract for [`Jobs`].
#[derive(Debug)]
pub struct JobsContract;

impl LocalContract for JobsContract {
    const KEY: &'static str = "rsi.jobs";
    type Service = dyn Jobs;
}

/// Closed Jobs failure taxonomy.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum JobsError {
    /// Malformed or out-of-bounds value.
    #[error("invalid job value: {0}")]
    InvalidInput(String),
    /// Active job, retained record, or current scope capacity is exhausted.
    #[error("job capacity is exhausted")]
    Capacity,
    /// Duplicate exact producer registration.
    #[error("job producer `{0}` is already registered")]
    DuplicateProducer(String),
    /// No active exact-name producer.
    #[error("job producer `{0}` is not registered")]
    UnknownProducer(String),
    /// Exact scope authority is revoked, foreign, or stale.
    #[error("job scope authority is closed")]
    ScopeClosed,
    /// No job with this identity is visible to the exact scope.
    #[error("job `{0}` is not available in this scope")]
    UnknownJob(String),
    /// Provider has stopped accepting work.
    #[error("job provider is shutting down")]
    ShuttingDown,
    /// Cancellation did not settle the selected work within the provider bound.
    #[error("job cancellation timed out")]
    CancellationTimeout,
    /// Admitted producer work may have taken effect without a verifiable outcome.
    #[error("job outcome is unknown; do not replay")]
    OutcomeUnknown,
    /// Producer or control failed.
    #[error("job execution failed: {0}")]
    Execution(String),
}

/// Jobs result.
pub type Result<T> = std::result::Result<T, JobsError>;

/// Validates one bounded producer/job identifier.
pub fn validate_job_identifier(kind: &str, value: &str) -> Result<()> {
    validate_identifier(kind, value)
}

/// Checks the bounded display text accepted from a producer or wire summary.
pub fn validate_job_label(value: &str) -> Result<()> {
    if value.is_empty() || value.len() > MAXIMUM_JOB_LABEL_BYTES || value.contains(char::is_control)
    {
        return Err(JobsError::InvalidInput(
            "job name must be bounded nonempty display text".into(),
        ));
    }
    Ok(())
}

fn validate_identifier(kind: &str, value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > MAXIMUM_JOB_IDENTIFIER_BYTES
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b':'))
    {
        return Err(JobsError::InvalidInput(format!(
            "{kind} must be bounded nonempty ASCII"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{JobRequest, JobStatus, JobTerminal};

    #[test]
    fn producer_takes_an_exclusive_payload_without_sharing_it() {
        let request = JobRequest::new(std::cell::Cell::new(42));
        let value = request.downcast::<std::cell::Cell<i32>>().unwrap();
        assert_eq!(value.into_inner(), 42);
        assert!(JobRequest::new(42).downcast::<String>().is_none());
    }

    #[test]
    fn completed_terminal_rejects_process_failure_evidence() {
        for (exit_code, signal) in [(Some(7), None), (None, Some(9)), (Some(0), Some(9))] {
            let terminal = JobTerminal {
                status: JobStatus::Completed,
                exit_code,
                signal,
                message: None,
            };
            assert!(terminal.validate().is_err(), "accepted {terminal:?}");
        }
        for exit_code in [None, Some(0)] {
            JobTerminal {
                status: JobStatus::Completed,
                exit_code,
                signal: None,
                message: None,
            }
            .validate()
            .unwrap();
        }
    }
}

#[cfg(test)]
mod authority_properties {
    use super::*;
    #[test]
    fn roster_waits_borrow_the_lazy_signal_and_wake_only_their_generation() {
        use std::pin::pin;
        use std::task::{Context, Waker};
        let id = JobScopeId::new("jobs", ["live"]).unwrap();
        let scope = JobScopeAuthority::provider_owned(id.clone(), 1, 1);
        let other = JobScopeAuthority::provider_owned(id, 1, 2);
        scope.notify_roster();
        assert!(scope.state.roster.get().is_none());
        let mut first = pin!(scope.roster_changed());
        let mut second = pin!(scope.roster_changed());

        let mut cx = Context::from_waker(Waker::noop());
        other.notify_roster();
        assert!(first.as_mut().poll(&mut cx).is_pending());
        scope.notify_roster();
        assert!(first.as_mut().poll(&mut cx).is_ready());
        assert!(second.as_mut().poll(&mut cx).is_ready());
        let mut last = pin!(scope.roster_changed());
        assert!(last.as_mut().poll(&mut cx).is_pending());
        scope.revoke();
        assert!(last.as_mut().poll(&mut cx).is_ready());
    }
    #[test]
    fn revocation_and_uncertainty_are_monotonic_and_exact_generation_scoped() {
        for mask in 0_u16..256 {
            let id = JobScopeId::new("property", ["scope"]).unwrap();
            let first = JobScopeAuthority::provider_owned(id.clone(), 7, 9);
            let clone = first.clone();
            assert!(std::ptr::eq(first.id(), clone.id()));
            let successor = JobScopeAuthority::provider_owned(id, 7, 9);
            assert!(!first.same_generation(&successor));
            let (mut revoked, mut unknown) = (false, false);
            for step in 0..8 {
                if mask & (1 << step) != 0 {
                    clone.revoke();
                    revoked = true;
                } else {
                    first.mark_outcome_unknown();
                    unknown = true;
                }
                assert_eq!(first.is_active(), !revoked);
                assert_eq!(clone.has_unknown_outcome(), unknown);
                assert!(successor.is_active());
                assert!(!successor.has_unknown_outcome());
                assert!(first.belongs_to(7));
                assert!(!first.belongs_to(8));
            }
            let weak = first.provider_state();
            drop(first);
            assert!(weak.upgrade().is_some());
            drop(clone);
            assert!(weak.upgrade().is_none());
        }
    }
}
