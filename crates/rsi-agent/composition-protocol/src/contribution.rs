//! Captured execution inputs and narrow, effect-free contribution callbacks.

use crate::ValidatedDomainProposal;
use async_trait::async_trait;
use rsi_agent_session_protocol::{
    AgentMessageContent, ContributionId, DomainStateView, InputMessageSource, SessionFact,
    SessionFactBody, SessionHeader, StepId, StepToolName, TurnId, step_tool_index,
};
use rsi_sandbox::SandboxMode;
use rsi_tools_protocol::ToolResultIdentity;
use std::{fmt, sync::Arc};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

mod batch;
mod catalog;
mod fork;
mod publication;
pub use batch::{ContributionBatch, ContributionInput};
pub use catalog::{
    ContributionCatalog, ContributionKind, ContributionRegistrar, ContributionRegistrarContract,
    ContributionRegistration, ContributionStage,
};
pub use fork::{ForkTransform, ForkTransformContext};
pub use publication::{
    DraftPublicationReceipt, Publication, PublicationObserver, PublicationReceipt,
};

/// Maximum callbacks in one immutable Agent composition.
pub const MAXIMUM_AGENT_CONTRIBUTIONS: usize = 64;
/// Maximum entered inputs returned by a complete contribution stage.
pub const MAXIMUM_CONTRIBUTION_INPUTS: usize = 512;
/// Maximum encoded input bytes staged before one business commit.
pub const MAXIMUM_CONTRIBUTION_INPUT_BYTES: usize = 16 * 1024 * 1024;

/// Failures at the contribution admission or execution seam.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum ContributionError {
    /// Invalid returned data or callback failure.
    #[error("invalid contribution: {0}")]
    Invalid(String),
    /// Two registrations claim one contribution identity.
    #[error("duplicate contribution: {0:?}")]
    Duplicate(ContributionId),
    /// A bounded contribution set or output is full.
    #[error("contribution capacity exceeded")]
    Capacity,
    /// The unpublished registration stage has closed.
    #[error("contribution stage is closed")]
    Closed,
    /// The registering generation is unavailable or from another Runtime.
    #[error("contribution registration ownership is unavailable")]
    RegistrationUnavailable,
}

/// Result across the process-local contribution seam.
pub type ContributionResult<T> = Result<T, ContributionError>;

/// One immutable pair of durable watermarks captured before callbacks run.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ContributionHorizon {
    /// Inclusive canonical Fact watermark.
    pub fact_seq: u64,
    /// Inclusive canonical control watermark.
    pub control_seq: u64,
}

/// Bounded claim-visible page; the cursor may pass Facts invisible to this claim.
#[derive(Clone, Debug)]
pub struct ContributionFactPage {
    /// Ordered Facts at or below the captured horizon.
    pub facts: Vec<Arc<SessionFact>>,
    /// Inclusive scanned cursor, including omitted claim-invisible Facts.
    pub through_seq: u64,
}

/// Read-only access to one claim's captured history. No Store write authority.
#[async_trait]
pub trait ContributionFactReader: fmt::Debug + Send + Sync {
    /// Reads a bounded page after a cursor, never crossing the captured horizon.
    async fn read(&self, after_seq: u64, limit: usize) -> ContributionResult<ContributionFactPage>;
}

/// Consistent immutable inputs shared by every callback in one stage.
#[derive(Clone, Debug)]
pub struct ContributionContext {
    /// Workspace override shared by the Step's contributors.
    pub working_directory: Option<Arc<rsi_agent_session_protocol::ExecutionCoordinates>>,
    /// Frozen execution Header.
    pub header: Arc<SessionHeader>,
    /// Exact non-durable execution authority captured from the live claim.
    pub execution: Option<rsi_execution::ExecutionLease>,
    /// Exact executing Turn.
    pub turn_id: TurnId,
    /// Exact acceptance Fact sequence; later queued acceptances may precede this Step.
    pub accepted_fact_seq: u64,
    /// Latest direct Human input covered by an earlier preparation, or zero.
    pub prepared_human_seq: u64,
    /// Current open Step.
    pub step_id: StepId,
    /// Watermarks captured with these domain states.
    pub horizon: ContributionHorizon,
    /// Complete bounded current domain set.
    pub domains: Arc<[DomainStateView]>,
    /// Bounded claim-scoped historical reader.
    pub facts: Arc<dyn ContributionFactReader>,
}

/// Proposed inputs and typed domain replacements; the framework commits the whole stage.
#[derive(Debug, Default)]
pub struct ContributionOutput {
    /// Actual model-visible text to validate and persist.
    pub inputs: Vec<ContributionInput>,
    /// Complete replacements carrying exact generation handles and CAS revisions.
    pub domains: Vec<ValidatedDomainProposal>,
}

/// Context contribution before a new provider retry series.
#[async_trait]
pub trait ContextContributor: fmt::Debug + Send + Sync + 'static {
    /// Samples inputs once; retries replay the committed inputs.
    async fn contribute(
        &self,
        context: &ContributionContext,
        pending: &[SessionFact],
        cancellation: CancellationToken,
    ) -> ContributionResult<ContributionOutput>;
}

/// Captured `BeforeStep` input plus exact publication identity and frozen catalog.
#[derive(Debug)]
pub struct BeforeStepContext<'a> {
    /// Resolved provider, model and effort for this request series.
    pub selection: &'a rsi_agent_session_protocol::ModelSelection,
    /// Exact registered producer assigned to its durable context inputs.
    pub producer: &'a ContributionId,
    /// Last entered non-Tool context input from this producer in retained Turns.
    /// Uses its Fact timestamp in Unix milliseconds; absent after those Turns
    /// are removed. Reconstructed by Context replay, including fork history.
    pub previous_input_at_ms: Option<u64>,
    /// Read-only claim-scoped snapshot.
    pub captured: &'a ContributionContext,
    /// Original unprepared input Facts for this Turn, in claim order.
    pub pending: &'a [SessionFact],
    /// Result of preceding preset input editors, over the same captured claim set.
    pub previous: Option<&'a rsi_agent_session_protocol::StepInputDecision>,
    /// Framework identity allocated before any process callback begins.
    pub request_id: &'a rsi_agent_session_protocol::DomainRequestId,
    /// Complete sorted catalog names. A producer can only narrow this set.
    pub tools: &'a [StepToolName],
}
/// A restriction on the frozen Tool list. Only the executor applies it.
#[derive(Debug, Clone)]
pub struct StepToolFilter(FilterNames);

#[derive(Debug, Clone)]
enum FilterNames {
    Only(Arc<[String]>),
    Except(&'static [&'static str]),
}

impl StepToolFilter {
    /// Selects a subset of the sorted names offered to this callback.
    ///
    /// # Errors
    /// Unknown or repeated names reject the staged output.
    pub fn only(offered: &[StepToolName], mut names: Vec<String>) -> ContributionResult<Self> {
        if names
            .iter()
            .any(|name| step_tool_index(offered, name).is_none())
        {
            return Err(ContributionError::Invalid(
                "Tool subset contains an unregistered name".into(),
            ));
        }
        names.sort_unstable();
        if names.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(ContributionError::Invalid(
                "duplicate Tool subset name".into(),
            ));
        }
        Ok(Self(FilterNames::Only(names.into())))
    }

    /// Intersects with a contributor's already sorted allowlist. Missing
    /// registrations are ignored, allowing one policy across preset variants.
    pub fn intersection(names: Arc<[String]>) -> Self {
        Self(FilterNames::Only(names))
    }

    /// Hides linked Tool names without copying the whole offered catalog.
    pub const fn except(names: &'static [&'static str]) -> Self {
        Self(FilterNames::Except(names))
    }

    /// Tests one already offered Tool against this restriction.
    pub fn admits(&self, name: &str) -> bool {
        match &self.0 {
            FilterNames::Only(names) => names.binary_search_by(|n| n.as_str().cmp(name)).is_ok(),
            FilterNames::Except(names) => !names.contains(&name),
        }
    }
}

/// One staged contribution to the complete atomic `BeforeStep` publication.
#[derive(Debug, Default)]
pub struct BeforeStepOutput {
    /// Ordered edit of the captured inputs. None preserves the preceding decision.
    pub decision: Option<rsi_agent_session_protocol::StepInputDecision>,
    /// Current system guidance, replaced by the next preparation and cleared when the Step closes.
    pub instructions: String,
    /// Durable context inputs and typed domain replacements.
    pub contribution: ContributionOutput,
    /// Retained external resources awaiting the exact canonical receipt.
    pub publications: Vec<Publication>,
    /// Optional restriction on this Step's captured Tools.
    pub tools: Option<StepToolFilter>,
}
/// Staged preparation without ownership of Step acceptance or effect execution.
#[async_trait]
pub trait BeforeStepContributor: fmt::Debug + Send + Sync + 'static {
    /// Runs once per retry series; only canonical publication admits its output.
    async fn prepare(
        &self,
        context: &BeforeStepContext<'_>,
        cancellation: CancellationToken,
    ) -> ContributionResult<BeforeStepOutput>;
}

/// Current Step guidance derived from the final Tool selection.
#[async_trait]
pub trait ToolInstructions: fmt::Debug + Send + Sync + 'static {
    /// Runs after all filters. Empty text contributes no section.
    async fn instructions(
        &self,
        context: &ContributionContext,
        pending: &[SessionFact],
        selected: &[StepToolName],
        cancellation: CancellationToken,
    ) -> ContributionResult<String>;
}

/// The Executor transfers the exact published Facts in model or program order.
#[derive(Debug)]
pub enum SettledToolCall {
    /// A started Tool and its committed result.
    Returned {
        /// The published `ToolIntent` that authorized this invocation.
        intent: Arc<SessionFact>,
        /// The corresponding `ToolResult`.
        result: Arc<SessionFact>,
    },
    /// A `ToolRejected` Fact carries the complete call without an intent.
    Rejected(Arc<SessionFact>),
}

impl SettledToolCall {
    /// Borrows the Fact containing the admitted Tool name and arguments.
    pub const fn request(&self) -> &Arc<SessionFact> {
        match self {
            Self::Returned { intent, .. } => intent,
            Self::Rejected(fact) => fact,
        }
    }

    /// Borrows the final result or refusal.
    pub fn settlement(&self) -> &SessionFact {
        match self {
            Self::Returned { result, .. } => result,
            Self::Rejected(fact) => fact,
        }
    }
}

/// Turn-local observation of one model-direct call after durable settlement.
pub type ToolAdvice = Box<dyn FnMut(&SettledToolCall) -> Option<ContributionInput> + Send>;

/// Factory for independent, effect-free observations in a frozen generation.
pub trait ToolAdvisor: fmt::Debug + Send + Sync + 'static {
    /// Starts an empty chain for a new Turn, Human input or generation.
    fn start(self: Arc<Self>) -> ToolAdvice;
}

/// Selects the settled batches which need a contribution snapshot.
#[derive(Clone, Copy, Debug)]
pub enum PostToolScope {
    /// All results and refusals.
    All,
    /// A successful invocation of the named Tool.
    Successful(&'static str),
}

impl PostToolScope {
    /// Returns whether this settlement selects its batch.
    pub fn matches(self, call: &SettledToolCall) -> bool {
        use rsi_agent_session_protocol::SessionFactBody;
        match self {
            Self::All => true,
            Self::Successful(expected) => matches!(call,
                SettledToolCall::Returned { intent, result }
                    if matches!(intent.body(), SessionFactBody::ToolIntent { name, .. } if name == expected)
                    && matches!(result.body(), SessionFactBody::ToolResult { result, .. } if !result.is_error)
            ),
        }
    }
}

/// Contribution after a source-ordered Tool batch has durably settled.
#[async_trait]
pub trait PostToolContributor: fmt::Debug + Send + Sync + 'static {
    /// Proposes the next model-visible inputs from actual settled Facts.
    async fn contribute(
        &self,
        context: &ContributionContext,
        settled: &[SettledToolCall],
        cancellation: CancellationToken,
    ) -> ContributionResult<ContributionOutput>;
}

/// Frozen result selection and domain requirements for one settlement callback.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolSettlementScope {
    /// Observe every result with the current domains.
    All,
    /// Observe only successful results for the listed Tools with the current domains.
    Successful(&'static [&'static str]),
    /// Reconcile retained operations on any result without capturing current domains.
    Retained,
}

/// Read-only inputs for one prepublication Tool result settlement.
#[derive(Debug)]
pub struct ToolSettlementContext<'a> {
    /// Immutable Session settings.
    pub header: &'a SessionHeader,
    /// Exact durable intent of the started Tool.
    pub intent: &'a SessionFact,
    /// Its already settled retained result; no callback can rerun the Tool.
    pub result: &'a rsi_tools_protocol::ToolResult,
    /// Current bounded domain set, empty for [`ToolSettlementScope::Retained`].
    pub domains: &'a [DomainStateView],
}

/// Pure typed state proposals committed atomically with one `ToolResult`.
#[derive(Debug, Default)]
pub struct ToolSettlement {
    /// Retained resources and post-publication observers; no callback runs during proposal capture.
    pub publications: Vec<Publication>,
    /// Requires an uncancelled Turn when Kernel admits the atomic mutation.
    /// Ordinary effect settlement may otherwise publish after cancellation.
    pub require_uncancelled_turn: bool,
    /// Atomic typed domain replacements.
    pub domains: Vec<ValidatedDomainProposal>,
    /// Optional request to conclude after committing this exact result.
    pub conclusion: Option<rsi_agent_session_protocol::ToolConclusion>,
}

/// Pure callback over one result selected by the registration.
pub trait ToolSettlementContributor: fmt::Debug + Send + Sync + 'static {
    /// Has no external effects and returns only validated domain replacements.
    ///
    /// # Errors
    /// Returns an error when the matching Tool result or current domain state
    /// cannot produce a valid replacement.
    fn settle(&self, context: &ToolSettlementContext<'_>) -> ContributionResult<ToolSettlement>;
}

/// Prepared names for which a policy may add constraints or deny execution.
#[derive(Clone, Debug)]
pub enum ToolPolicyScope {
    /// Inspect every call.
    All,
    /// Inspect only this exact name.
    Named(&'static str),
    /// Inspect names a frozen Step filter would exclude.
    Outside(StepToolFilter),
}

impl ToolPolicyScope {
    fn matches(&self, name: &str) -> bool {
        match self {
            Self::All => true,
            Self::Named(expected) => name == *expected,
            Self::Outside(filter) => !filter.admits(name),
        }
    }
}

/// Exact prepared Tool call and already-resolved constraints.
#[derive(Debug)]
pub struct ToolPolicyRequest<'a> {
    /// Identity from the pinned Tool runtime's successful preparation.
    pub identity: &'a ToolResultIdentity,
    /// Prepared model-visible Tool name.
    pub name: &'a str,
    /// Exact arguments subject to the decision.
    pub arguments: &'a serde_json::Value,
    /// Already resolved sandbox requirement.
    pub sandbox: SandboxMode,
    /// Whether earlier policy already requires approval.
    pub require_approval: bool,
}

/// Monotone policy result; no callback can relax existing constraints.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolPolicyDecision {
    /// Preserve current constraints.
    Abstain,
    /// Add an approval requirement.
    RequireApproval,
    /// Short-circuit execution after any required approval, recording this contribution's ID.
    ShortCircuit {
        /// Validated settled Tool outcome published without starting the Tool body.
        result: rsi_tools_protocol::ToolResult,
    },
    /// Reject the prepared call before any Tool intent or start.
    Deny {
        /// Persisted bounded, nonempty diagnostic.
        reason: String,
    },
}

/// Read-only Tool policy evaluated before approval and execution.
#[async_trait]
pub trait ToolPolicy: fmt::Debug + Send + Sync + 'static {
    /// Adds constraints or denies; it cannot submit mutations or execute the Tool.
    async fn decide(
        &self,
        context: &ContributionContext,
        request: &ToolPolicyRequest<'_>,
        cancellation: CancellationToken,
    ) -> ContributionResult<ToolPolicyDecision>;
}

/// Read-only history at one owner-validated durable Fact horizon.
#[derive(Clone, Debug)]
pub struct CapturedFactHistory {
    /// Highest visible durable Fact sequence.
    pub through_seq: u64,
    /// Cancellation-bound reader, never a Store writer.
    pub facts: Arc<dyn ContributionFactReader>,
}

impl ContributionContext {
    /// Visits the Turn's original Human text after a consumer's Fact cursor.
    /// Pass the pending slice from this callback. Only previously prepared
    /// inputs can require a read from the captured history.
    ///
    /// # Errors
    ///
    /// Returns reader and visitor errors or an invalid history cursor.
    pub async fn visit_human_text(
        &self,
        after: u64,
        pending: &[SessionFact],
        mut visit: impl FnMut(&str) -> ContributionResult<()>,
    ) -> ContributionResult<()> {
        if after > self.horizon.fact_seq {
            return Err(ContributionError::Invalid(
                "input cursor exceeds captured history".into(),
            ));
        }
        let mut input = |fact: &SessionFact| -> ContributionResult<()> {
            match fact.body() {
                SessionFactBody::TurnAccepted { text, .. } => visit(text)?,
                SessionFactBody::InputMessageClaimed {
                    source: InputMessageSource::Human { .. },
                    content,
                    ..
                } => {
                    for part in content {
                        if let AgentMessageContent::Text { text } = part {
                            visit(text)?;
                        }
                    }
                }
                _ => {}
            }
            Ok(())
        };
        let mut cursor = after;
        while cursor < self.prepared_human_seq {
            let limit = (self.prepared_human_seq - cursor).min(128) as usize;
            let page = self.facts.read(cursor, limit).await?;
            if page.through_seq <= cursor || page.through_seq > self.horizon.fact_seq {
                return Err(ContributionError::Invalid(
                    "invalid input history cursor".into(),
                ));
            }
            for fact in page.facts {
                if fact.seq() <= self.prepared_human_seq
                    && fact.body().turn_id() == Some(&self.turn_id)
                {
                    input(&fact)?;
                }
            }
            cursor = page.through_seq;
        }
        for fact in pending {
            if fact.seq() > after {
                input(fact)?;
            }
        }
        Ok(())
    }

    /// Effective workspace for this captured Step.
    pub fn working_coordinates(&self) -> &rsi_agent_session_protocol::ExecutionCoordinates {
        self.working_directory
            .as_deref()
            .unwrap_or_else(|| self.header.coordinates())
    }
}

#[cfg(test)]
mod tests {
    use super::StepToolFilter;

    #[test]
    fn step_tool_filters_only_narrow_the_original_offer() {
        let offered =
            ["create", "list", "read"].map(|name| super::StepToolName::new(name).unwrap());
        let subset = StepToolFilter::only(&offered, vec!["read".into(), "create".into()]).unwrap();
        assert!(subset.admits("create"));
        assert!(subset.admits("read"));
        assert!(!subset.admits("list"));
        assert!(StepToolFilter::only(&offered, vec!["list".into(), "list".into()]).is_err());
        assert!(StepToolFilter::only(&offered, vec!["absent".into()]).is_err());
        let except = StepToolFilter::except(&["create", "absent"]);
        assert!(!except.admits("create"));
        assert!(except.admits("list"));
    }
}
