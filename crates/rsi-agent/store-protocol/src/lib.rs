//! Mechanical durable Agent Store seam.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_agent_session_protocol::{
    ActivationId, AgentControlRecord, AgentMessage, AgentPath, ForkTurnSelection,
    MAXIMUM_DURABLE_AGENT_TREE_NODES, MAXIMUM_FACTS_PER_READ, MAXIMUM_PENDING_AGENT_MESSAGES,
    MessageDelivery, MessageDiscardReason, MessageId, MessageTarget, SessionFact, SessionFactBody,
    SessionHeader, SessionId, StepId, TurnId, validate_control_sequence, validate_fact_sequence,
};
pub use rsi_execution_protocol::ExecutionLocations;
use rsi_meta_contract::LocalContract;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use thiserror::Error;

mod activation;
pub use activation::apply_activation_control;
mod activity;
mod claim;
pub use claim::{
    MailboxSelection, StoreClaimOrder, StoreFactAppend, StoreInputClaim, StoreMailboxSelection,
    StoreSelectedMessage,
};
mod inherited;
pub use inherited::{
    InheritedAccess, InheritedCursor, InheritedInterval, InheritedReadError,
    capture_inherited_intervals,
};
mod maintenance;
mod maintenance_id;
pub use maintenance_id::MaintenanceOperationId;
mod references;
pub use maintenance::{
    CasGcReceipt, CasGcRequest, CasGcTarget, MAXIMUM_PURGE_BLOCKERS, PurgeBlocker, PurgePreview,
    PurgeReceipt, PurgeRequest, PurgeTarget, StoreMaintenance,
};
pub use references::{
    control_references, fact_references, header_references, native_control_references,
};
mod domain;
mod prompt_title;
pub use activity::*;
pub use prompt_title::{MAXIMUM_PROMPT_TITLE_BYTES, prompt_title};
mod queue;
pub use queue::{
    StoreQueueReceipt, validate_queue_successor, validate_queue_suffix, validate_queue_withdrawal,
};
mod evidence;
mod suffix;
mod window;
pub use domain::{
    StoreDomainAdmissionSnapshot, StoreDomainFactCheck, StoreDomainHead, StoreDomainState,
    StoreDomainStatePage, StoreDomainValues, StoreDomainWatermarks, StoreGenerationSelection,
    StoreTurnDomainUsage, domain_heads_after,
};
pub use evidence::{EvidenceDigests, EvidenceOriginal, EvidenceResolveError};
pub use suffix::{MAXIMUM_STORE_SUFFIX_FACTS, StoreFactSuffix, validate_suffix_limits};
pub use window::{
    MAXIMUM_STORE_WINDOW_FACTS, StoreFactOmission, StoreFactWindow, StoreHistoryWindow,
    validate_window_limits,
};

/// Current operator feedback and the Session cut at which it was observed.
#[derive(Clone, Debug)]
pub struct StoreMessageFeedback {
    /// Coordinates for an atomic compare-and-append.
    pub watermarks: StoreSessionWatermarks,
    /// Last surviving rating at this cut.
    pub current: Option<rsi_agent_session_protocol::SavedMessageFeedback>,
}

/// Checks a canonical feedback append. Existing ratings have already established the immutable
/// target. Only the first put after absence needs the local Fact at this control's cut.
pub fn validate_feedback_append(
    change: &rsi_agent_session_protocol::MessageFeedbackChange,
    head: Option<&rsi_agent_session_protocol::SavedMessageFeedback>,
    valid_target: impl FnOnce() -> Result<bool>,
) -> Result<()> {
    if change.decide(head) != rsi_agent_session_protocol::FeedbackDecision::Append {
        return Err(StoreError::Invalid(
            "feedback change requires its exact live predecessor and a changed value".into(),
        ));
    }
    if head.is_none() && !valid_target()? {
        return Err(StoreError::Invalid(
            "feedback target must be a finalized local assistant message".into(),
        ));
    }
    Ok(())
}

/// Exact `SQLite` and in-memory Store schema version.
pub const AGENT_STORE_SCHEMA_VERSION: u32 = 81;

/// Limits the number of independently retained grants at each parent.
pub const MAXIMUM_DIRECT_INDEPENDENT_FORKS: usize = 256;
/// Maximum Facts in one atomic append.
pub const MAXIMUM_STORE_BATCH_FACTS: usize = 512;
/// Maximum encoded bytes in one atomic append.
pub const MAXIMUM_STORE_BATCH_BYTES: usize = 64 * 1024 * 1024;
/// Maximum aggregate encoded bytes returned by one Fact page.
pub const MAXIMUM_STORE_FACT_PAGE_BYTES: usize = MAXIMUM_STORE_BATCH_BYTES;
/// Maximum aggregate encoded bytes returned by one Agent-control page.
pub const MAXIMUM_STORE_CONTROL_PAGE_BYTES: usize = MAXIMUM_STORE_BATCH_BYTES;
/// Maximum aggregate encoded Agent-message bytes returned in one mailbox prefix.
pub const MAXIMUM_STORE_MAILBOX_PAGE_BYTES: usize = MAXIMUM_STORE_BATCH_BYTES / 2;

/// Verifies tree membership and the plugin child's recovery directory across parent preset changes.
pub fn validate_agent_lineage(header: &SessionHeader, parent: &SessionHeader) -> Result<()> {
    let child = header
        .fork_origin()
        .ok_or_else(|| StoreError::Invalid("Agent child requires a parent".into()))?;
    if &child.root_session_id != parent.agent_root_id()
        || child.parent.session_id() != parent.session_id()
    {
        return Err(StoreError::Invalid(
            "Agent child root differs from its parent's durable root".into(),
        ));
    }
    if matches!(
        child.parent,
        rsi_agent_session_protocol::AgentParent::Session { .. }
    ) {
        let path = parent.agent_path().segments();
        if child.path.segments().split_last().map(|(_, prefix)| prefix) != Some(path)
            || header.creation_cwd() != parent.creation_cwd()
        {
            return Err(StoreError::Invalid(
                "plugin child does not match its captured parent Header, path or creation directory".into(),
            ));
        }
    } else if header.creation_coordinates() != parent.creation_coordinates() {
        return Err(StoreError::Invalid(
            "Agent fork working directory differs from its parent".into(),
        ));
    }
    Ok(())
}

/// Verifies the plugin's parent capture in the same transaction that inserts the child.
pub fn validate_agent_parent(header: &SessionHeader, parent: &SessionHeader) -> Result<()> {
    validate_agent_lineage(header, parent)?;
    if let Some(rsi_agent_session_protocol::AgentParent::Session {
        parent_header_fingerprint,
        ..
    }) = header.fork_origin().map(|origin| &origin.parent)
        && parent.fingerprint() != *parent_header_fingerprint
    {
        return Err(StoreError::Invalid(
            "plugin child does not match its captured parent Header".into(),
        ));
    }
    Ok(())
}

/// Validates that a mailbox claim points to its exact newly appended model-visible input Fact.
pub fn validate_message_claim_fact(
    message: &AgentMessage,
    turn_id: &TurnId,
    step_id: &StepId,
    minimum_claimed_fact_seq: u64,
    fact: Option<&SessionFact>,
) -> Result<()> {
    let expected_source = message.claimed_source();
    let Some(fact) = fact.filter(|fact| fact.seq() >= minimum_claimed_fact_seq) else {
        return Err(StoreError::Invalid(
            "mailbox claim must reference a newly appended input Fact".into(),
        ));
    };
    match fact.body() {
        SessionFactBody::InputMessageClaimed {
            turn_id: entered_turn_id,
            step_id: entered_step_id,
            source,
            content,
        } if entered_turn_id == turn_id
            && entered_step_id == step_id
            && source == &expected_source
            && content == &message.content =>
        {
            Ok(())
        }
        _ => Err(StoreError::Invalid(
            "mailbox claim does not match its newly appended input Fact".into(),
        )),
    }
}
/// Maximum immutable CAS object size.
pub const MAXIMUM_STORE_CAS_BYTES: usize = 64 * 1024 * 1024;
/// Maximum durable session identities in one enumeration page.
pub const MAXIMUM_SESSIONS_PER_READ: usize = 256;
/// Maximum opaque Context checkpoint bytes retained for one session.
pub const MAXIMUM_CONTEXT_CHECKPOINT_BYTES: usize =
    rsi_agent_session_protocol::MAXIMUM_CONTEXT_CHECKPOINT_BYTES;

/// Mechanical role of one Fact in the Store's per-turn membership index.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoreFactTurnRole {
    /// Creates one accepted turn boundary.
    Acceptance,
    /// Closes one accepted turn boundary.
    Terminal,
    /// Belongs strictly inside one currently open turn boundary.
    Event,
}

impl StoreFactTurnRole {
    /// Returns the shared corruption diagnostic for a rejected membership update.
    pub const fn rejected_message(self) -> &'static str {
        match self {
            Self::Acceptance => "durable turn was accepted more than once",
            Self::Terminal => "terminal references a closed or unknown turn",
            Self::Event => "nonterminal Fact references a closed or unknown turn",
        }
    }
}

/// Classifies one validated Fact body for mechanical turn indexing.
pub fn store_fact_turn_role(body: &SessionFactBody) -> Option<(StoreFactTurnRole, &TurnId)> {
    let turn = body.turn_id()?;
    let role = match body {
        SessionFactBody::TurnAccepted { .. }
        | SessionFactBody::MessageTurnAccepted { .. }
        | SessionFactBody::ImageRequested { .. } => StoreFactTurnRole::Acceptance,
        SessionFactBody::TurnTerminal { .. } => StoreFactTurnRole::Terminal,
        _ => StoreFactTurnRole::Event,
    };
    Some((role, turn))
}

/// Opaque bounded Context-owned checkpoint returned by the mechanical Store.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredContextCheckpoint {
    /// Immutable Session header fingerprint used for fail-soft invalidation.
    pub header_fingerprint: String,
    /// Exact durable session sequence folded into the checkpoint.
    pub through_seq: u64,
    /// Context-owned versioned bytes.
    pub bytes: rsi_api_protocol::RetainedBytes,
}

impl StoredContextCheckpoint {
    /// Revalidates mechanical fingerprint, cursor, and byte bounds.
    pub fn validate(&self) -> Result<()> {
        if self.header_fingerprint.len() != 64
            || !self
                .header_fingerprint
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
        {
            return Err(StoreError::Invalid(
                "checkpoint header fingerprint must be lowercase SHA-256".into(),
            ));
        }
        if self.through_seq == 0
            || self.bytes.is_empty()
            || self.bytes.len() > MAXIMUM_CONTEXT_CHECKPOINT_BYTES
        {
            return Err(StoreError::Invalid(
                "checkpoint cursor and bytes must be nonzero and bounded".into(),
            ));
        }
        Ok(())
    }
}

/// Durable-tail compare-and-set input for one opaque Context checkpoint.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WriteContextCheckpoint {
    /// Exact target session.
    pub session_id: SessionId,
    /// Durable tail observed after terminal durability.
    pub expected_durable_seq: u64,
    /// Opaque checkpoint to install.
    pub checkpoint: StoredContextCheckpoint,
}

impl WriteContextCheckpoint {
    /// Revalidates mechanical bounds before Store I/O.
    pub fn validate(&self) -> Result<()> {
        self.checkpoint.validate()?;
        if self.checkpoint.through_seq != self.expected_durable_seq {
            return Err(StoreError::Invalid(
                "checkpoint cursor must equal its expected durable tail".into(),
            ));
        }
        Ok(())
    }
}

/// Atomic compare-and-append input.
#[derive(Clone, Debug)]
pub struct AppendBatch {
    /// Exact target session.
    pub session_id: SessionId,
    /// Current durable sequence observed by the caller.
    pub expected_seq: u64,
    /// Header supplied only when creating the durable session.
    pub header: Option<SessionHeader>,
    /// Nonempty exact contiguous suffix.
    pub facts: Vec<Arc<SessionFact>>,
}

impl AppendBatch {
    /// Revalidates a complete atomic append without Store state.
    pub fn validate(&self) -> Result<()> {
        if self.facts.is_empty() || self.facts.len() > MAXIMUM_STORE_BATCH_FACTS {
            return Err(StoreError::Invalid(format!(
                "Store append must contain 1..={MAXIMUM_STORE_BATCH_FACTS} Facts"
            )));
        }
        if self.facts.iter().any(|fact| {
            matches!(
                fact.body(),
                SessionFactBody::TurnTerminal { .. } | SessionFactBody::ImportedExchange { .. }
            )
        }) {
            return Err(StoreError::Invalid(
                "terminal and imported Facts require a correlated atomic Agent commit".into(),
            ));
        }
        if let Some(header) = &self.header
            && (header.session_id() != &self.session_id || self.expected_seq != 0)
        {
            return Err(StoreError::Invalid(
                "a creation header must match the session and expected sequence zero".into(),
            ));
        }
        validate_fact_sequence(self.expected_seq, self.facts.iter().map(AsRef::as_ref))
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        let bytes = self.facts.iter().try_fold(0_usize, |total, fact| {
            total
                .checked_add(fact.encoded_len())
                .ok_or_else(|| StoreError::Invalid("Store batch size overflow".into()))
        })?;
        if bytes > MAXIMUM_STORE_BATCH_BYTES {
            return Err(StoreError::Invalid(format!(
                "Store append exceeds {MAXIMUM_STORE_BATCH_BYTES} encoded bytes"
            )));
        }
        Ok(())
    }
}

/// Durable watermark returned by one successful append.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AppendCommit {
    /// Exact sequence now durable.
    pub durable_seq: u64,
}

/// One session suffix inside a closed multi-session Agent commit.
#[derive(Clone, Debug)]
pub struct AtomicSessionAppend {
    /// Exact target session.
    pub session_id: SessionId,
    /// Current durable Fact sequence observed by the caller.
    pub expected_fact_seq: u64,
    /// Current durable control sequence observed by the caller.
    pub expected_control_seq: u64,
    /// Header supplied only for the single newly durable session.
    pub header: Option<SessionHeader>,
    /// Explicit Facts, completed by canonical inputs referenced by claim controls.
    pub facts: Vec<Arc<SessionFact>>,
    /// Optional exact contiguous Agent-control suffix.
    pub controls: Vec<AgentControlRecord>,
}

impl AtomicSessionAppend {
    fn validate(&self) -> Result<(usize, StoreClaimOrder)> {
        if self.facts.is_empty() && self.controls.is_empty() {
            return Err(StoreError::Invalid(
                "atomic Agent session append must contain Facts or control records".into(),
            ));
        }
        if self.facts.len() > MAXIMUM_STORE_BATCH_FACTS
            || self.controls.len() > MAXIMUM_STORE_BATCH_FACTS
        {
            return Err(StoreError::Invalid(format!(
                "atomic Agent suffixes may contain at most {MAXIMUM_STORE_BATCH_FACTS} records"
            )));
        }
        if let Some(header) = &self.header
            && (header.session_id() != &self.session_id
                || self.expected_fact_seq != 0
                || self.expected_control_seq != 0)
        {
            return Err(StoreError::Invalid(
                "new Agent session Header must match zero Fact/control cursors".into(),
            ));
        }
        let order = self.claim_order()?;
        validate_control_sequence(self.expected_control_seq, &self.controls)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        self.validate_terminal_boundary()?;
        if order.reference_count() == 0
            && let Some(mut check) = StoreDomainFactCheck::new(&self.controls)
        {
            for fact in &self.facts {
                check.push(fact)?;
            }
            check.finish()?;
        }
        self.validate_domain_commits()?;
        validate_queue_suffix(&self.controls)?;
        let bytes = self
            .facts
            .iter()
            .map(|fact| fact.encoded_len())
            .chain(self.controls.iter().map(AgentControlRecord::encoded_len))
            .try_fold(0_usize, |total, bytes| {
                total
                    .checked_add(bytes)
                    .ok_or_else(|| StoreError::Invalid("atomic Agent commit size overflow".into()))
            })?;
        Ok((bytes, order))
    }

    fn validate_import(&self) -> Result<()> {
        use rsi_agent_session_protocol::AgentControlRecordBody;
        let Some(header) = self
            .header
            .as_ref()
            .filter(|header| header.execution_owner().is_none() && header.fork_origin().is_none())
        else {
            return Err(StoreError::Invalid("import requires a fresh root".into()));
        };
        if !matches!(self.controls.as_slice(), [control]
            if matches!(control.body(), AgentControlRecordBody::DomainStateCommitted {commit}
                if commit.source().is_initial() && commit.source().is_generation()))
        {
            return Err(StoreError::Invalid(
                "import requires an initial generation".into(),
            ));
        }
        let mut after = header.created_at_ms();
        for fact in &self.facts {
            let SessionFactBody::ImportedExchange { asked_at_ms, .. } = fact.body() else {
                return Err(StoreError::Invalid(
                    "import cannot include execution".into(),
                ));
            };
            if *asked_at_ms < after {
                return Err(StoreError::Invalid("import times must not decrease".into()));
            }
            after = fact.timestamp_ms();
        }
        Ok(())
    }

    fn validate_terminal_boundary(&self) -> Result<()> {
        use rsi_agent_session_protocol::AgentControlRecordBody;
        let mut terminals = self.facts.iter().filter(|fact| {
            matches!(
                fact.body(),
                SessionFactBody::TurnTerminal { .. } | SessionFactBody::ImportedExchange { .. }
            )
        });
        let terminal = terminals.next();
        if terminal
            .is_some_and(|fact| matches!(fact.body(), SessionFactBody::ImportedExchange { .. }))
        {
            return self.validate_import();
        }
        if terminals.next().is_some() {
            return Err(StoreError::Invalid(
                "one Session append may contain at most one terminal Fact".into(),
            ));
        }
        let mut markers = self
            .controls
            .iter()
            .enumerate()
            .filter_map(|(index, control)| match control.body() {
                AgentControlRecordBody::TurnBoundaryRecorded {
                    turn_id,
                    terminal_fact_seq,
                } => Some((index, turn_id, terminal_fact_seq)),
                _ => None,
            });
        let marker = markers.next();
        if markers.next().is_some() {
            return Err(StoreError::Invalid(
                "a terminal boundary marker must occur exactly once".into(),
            ));
        }
        match (terminal, marker) {
            (None, None) => Ok(()),
            (Some(fact), Some((index, turn_id, fact_seq)))
                if index + 1 == self.controls.len()
                    && Some(turn_id) == fact.body().turn_id()
                    && *fact_seq == fact.seq() =>
            {
                Ok(())
            }
            _ => Err(StoreError::Invalid(
                "terminal Fact requires its exact same-append boundary as the final control".into(),
            )),
        }
    }

    fn validate_domain_commits(&self) -> Result<()> {
        use rsi_agent_session_protocol::AgentControlRecordBody;
        let mut requests = BTreeSet::new();
        let mut command_messages = BTreeSet::new();
        for (index, record) in self.controls.iter().enumerate() {
            if let AgentControlRecordBody::DomainStateCommitted { commit } = record.body() {
                for (offset, input) in commit.command_inputs().iter().enumerate() {
                    let accepted = self.controls.get(index + offset + 1).ok_or_else(|| {
                        StoreError::Invalid(
                            "command input is missing from its atomic append".into(),
                        )
                    })?;
                    if !matches!(accepted.body(), AgentControlRecordBody::MessageAccepted { message, delivery, .. }
                        if message == input.message.as_ref() && delivery == &input.delivery)
                        || !command_messages.insert(&input.message.message_id)
                    {
                        return Err(StoreError::Invalid(
                            "command input differs from its exact domain publication".into(),
                        ));
                    }
                }
                if commit.source().is_initial() {
                    let standalone_selection = commit.source().is_generation()
                        && self.controls.len() == 1
                        && self.facts.first().is_none_or(|fact| {
                            matches!(fact.body(), SessionFactBody::ImportedExchange { .. })
                        });
                    let acceptance = || {
                        self.facts.iter().any(|fact| {
                            matches!(
                                fact.body(),
                                SessionFactBody::TurnAccepted { .. }
                                    | SessionFactBody::MessageTurnAccepted { .. }
                                    | SessionFactBody::ImageRequested { .. }
                            )
                        }) || self.controls.iter().any(|control| {
                            matches!(
                                control.body(),
                                AgentControlRecordBody::MessageAccepted { .. }
                            )
                        })
                    };
                    if self.header.is_none()
                        || record.seq() != 1
                        || !(standalone_selection || acceptance())
                    {
                        return Err(StoreError::Invalid("control one of the fresh Header requires a standalone generation selection or first acceptance".into()));
                    }
                }
                if let Some(request) = commit.request_id()
                    && !requests.insert(request)
                {
                    return Err(StoreError::DomainRequestConflict {
                        request_id: request.to_string(),
                    });
                }
            }
        }
        for control in &self.controls {
            if let AgentControlRecordBody::MessageAccepted { message, .. } = control.body()
                && matches!(
                    message.source,
                    rsi_agent_session_protocol::AgentMessageSource::Command { .. }
                )
                && !command_messages.contains(&message.message_id)
            {
                return Err(StoreError::Invalid(
                    "command input requires a same-append domain binding".into(),
                ));
            }
        }
        Ok(())
    }
}

/// Closed atomic mutation used by Agent-control transitions.
#[derive(Clone, Debug)]
pub struct AtomicAgentCommit {
    /// One source/target pair plus at most one new child session.
    pub sessions: Vec<AtomicSessionAppend>,
    /// Exact active activations which must own their sessions before applying appends.
    pub required_active_activations: Vec<AgentActivationGuard>,
    /// Root whose complete strict descendants must be quiescent after all appends, before commit.
    pub quiescent_descendants_of: Option<AgentQuiescenceGuard>,
}

/// Selects execution ownership for an atomic descendant-quiescence check.
#[derive(Clone, Debug)]
pub struct AgentQuiescenceGuard {
    /// Subtree whose strict descendants are checked in the write transaction.
    pub session_id: SessionId,
    /// True excludes every branch crossing an independent plugin ownership edge.
    pub activation_owned_only: bool,
}
impl From<SessionId> for AgentQuiescenceGuard {
    fn from(session_id: SessionId) -> Self {
        Self {
            session_id,
            activation_owned_only: false,
        }
    }
}
impl AgentQuiescenceGuard {
    /// Activation settlement excludes independently owned plugin branches.
    pub const fn activation(session_id: SessionId) -> Self {
        Self {
            session_id,
            activation_owned_only: true,
        }
    }
}

impl AtomicAgentCommit {
    /// Checks the complete batch. Zip the returned claim orders with the original
    /// sessions. Unused slots are empty and require no allocation.
    pub fn validate(&self) -> Result<[StoreClaimOrder; 3]> {
        let mut orders: [StoreClaimOrder; 3] = Default::default();
        if self.sessions.is_empty() || self.sessions.len() > orders.len() {
            return Err(StoreError::Invalid(
                "atomic Agent commit must touch 1..=3 sessions".into(),
            ));
        }
        if self.required_active_activations.len() > MAXIMUM_SESSIONS_PER_READ {
            return Err(StoreError::Invalid(
                "atomic Agent guard set exceeds its bounded session count".into(),
            ));
        }
        if !unique_ids(
            self.required_active_activations
                .iter()
                .map(|guard| &guard.session_id),
        ) {
            return Err(StoreError::Invalid(
                "atomic Agent commit repeats an activation guard session".into(),
            ));
        }
        let mut headers = 0_usize;
        let mut bytes = 0_usize;
        for (index, session) in self.sessions.iter().enumerate() {
            if self.sessions[..index]
                .iter()
                .any(|prior| prior.session_id == session.session_id)
            {
                return Err(StoreError::Invalid(
                    "atomic Agent commit repeats a session".into(),
                ));
            }
            headers += usize::from(session.header.is_some());
            let (size, order) = session.validate()?;
            orders[index] = order;
            bytes = bytes
                .checked_add(size)
                .ok_or_else(|| StoreError::Invalid("atomic Agent commit size overflow".into()))?;
        }
        if headers > 1 {
            return Err(StoreError::Invalid(
                "atomic Agent commit may create at most one session".into(),
            ));
        }
        if bytes > MAXIMUM_STORE_BATCH_BYTES {
            return Err(StoreError::Invalid(format!(
                "atomic Agent commit exceeds {MAXIMUM_STORE_BATCH_BYTES} encoded bytes"
            )));
        }
        Ok(orders)
    }
}

/// Exact active-activation compare guard for an Agent transaction.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentActivationGuard {
    /// Session which must still own the activation.
    pub session_id: SessionId,
    /// Exact activation identity expected by the caller.
    pub activation_id: ActivationId,
}

/// Indexed lifecycle phase for the single active activation of one session.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum StoreActivationPhase {
    /// Its Turn has not durably terminated.
    Running,
    /// Its wait Tool durably released the executor lane.
    Parked,
    /// Its Turn ended but descendant work still prevents settlement.
    WaitingForDescendants,
}

/// Bounded current activation projection maintained from durable controls.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreActiveActivation {
    /// Exact active identity.
    pub activation_id: ActivationId,
    /// Optional direct parent session for a non-root activation.
    pub parent_session_id: Option<SessionId>,
    /// Turn claimed by the activation once its waking message is entered.
    pub turn_id: Option<TurnId>,
    /// Current indexed lifecycle phase.
    pub phase: StoreActivationPhase,
    /// Parent-mailbox bytes reserved for this activation's completion.
    pub completion_reserved_bytes: Option<u64>,
}

/// Durable Fact/control watermarks for one touched session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreSessionWatermarks {
    /// Exact touched session.
    pub session_id: SessionId,
    /// Fact watermark after commit.
    pub durable_fact_seq: u64,
    /// Agent-control watermark after commit.
    pub durable_control_seq: u64,
}

/// Result of one successful atomic Agent commit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AtomicAgentCommitResult {
    /// Watermarks in request order.
    pub sessions: Vec<StoreSessionWatermarks>,
}

/// One bounded contiguous durable Agent-control page.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreControlPage {
    /// Cursor supplied by the caller.
    pub after_seq: u64,
    /// Ordered contiguous records after the cursor.
    pub records: Vec<AgentControlRecord>,
    /// Final Fact watermark of each record's committing append, in record order.
    pub fact_cursors: Vec<u64>,
    /// Exact Fact tail captured in the same read snapshot.
    pub durable_fact_seq: u64,
    /// Exact durable control tail at read time.
    pub durable_seq: u64,
}

impl StoreControlPage {
    /// Returns whether this page reaches the read-time durable tail.
    pub fn caught_up(&self) -> bool {
        self.records
            .last()
            .map_or(self.after_seq, AgentControlRecord::seq)
            == self.durable_seq
    }

    /// Revalidates the contiguous bounded page.
    pub fn validate(&self) -> Result<()> {
        validate_control_sequence(self.after_seq, &self.records)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        if self.fact_cursors.len() != self.records.len()
            || self.fact_cursors.windows(2).any(|pair| pair[0] > pair[1])
            || self
                .fact_cursors
                .last()
                .is_some_and(|cursor| *cursor > self.durable_fact_seq)
        {
            return Err(StoreError::Corrupt(
                "control Fact anchors are inconsistent".into(),
            ));
        }
        let encoded_bytes = self.records.iter().try_fold(0_usize, |total, record| {
            total
                .checked_add(record.encoded_len())
                .ok_or_else(|| StoreError::Corrupt("control page size overflow".into()))
        })?;
        if encoded_bytes > MAXIMUM_STORE_CONTROL_PAGE_BYTES {
            return Err(StoreError::Corrupt(format!(
                "control page exceeds {MAXIMUM_STORE_CONTROL_PAGE_BYTES} encoded bytes"
            )));
        }
        let last = self
            .records
            .last()
            .map_or(self.after_seq, AgentControlRecord::seq);
        if self.after_seq > self.durable_seq || last > self.durable_seq {
            return Err(StoreError::Corrupt(
                "control page cursor exceeds its durable watermark".into(),
            ));
        }
        Ok(())
    }
}

/// Stable cursor for one root's globally ordered ready messages.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreReadyMessageCursor {
    /// Timestamp at which the message became waking input.
    pub timestamp_ms: u64,
    /// Target session tie-breaker.
    pub session_id: SessionId,
    /// Per-session control-sequence tie-breaker.
    pub control_seq: u64,
}

/// One unclaimed waking message selected from the durable ready index.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreReadyMessage {
    /// Target session.
    pub session_id: SessionId,
    /// Accepted message identity.
    pub message_id: MessageId,
    /// Authority-neutral source classification from the mailbox index.
    pub source_kind: rsi_agent_session_protocol::AgentMessageSourceKind,
    /// Durable control sequence at which the message became waking input.
    pub control_seq: u64,
    /// Timestamp at which the message became waking input.
    pub timestamp_ms: u64,
    /// Current delivery horizon.
    pub target: MessageTarget,
}

impl StoreReadyMessage {
    /// Returns the exclusive cursor after this entry.
    pub fn cursor(&self) -> StoreReadyMessageCursor {
        StoreReadyMessageCursor {
            timestamp_ms: self.timestamp_ms,
            session_id: self.session_id.clone(),
            control_seq: self.control_seq,
        }
    }
}

/// One bounded page for a single Agent-tree root.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreReadyMessagePage {
    /// Strictly ordered unclaimed waking messages.
    pub messages: Vec<StoreReadyMessage>,
    /// Whether another message exists for this root.
    pub has_more: bool,
}

/// Indexed durable lifecycle of one accepted mailbox message.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum StoreAgentMessageState {
    /// Accepted and not yet claimed or discarded.
    Pending,
    /// Atomically entered one activation Turn and Step.
    Claimed {
        /// Owning activation.
        activation_id: ActivationId,
        /// Turn which accepted the message.
        turn_id: TurnId,
        /// Step into which the message entered.
        step_id: StepId,
        /// Exact durable input Fact sequence.
        claimed_fact_seq: u64,
    },
    /// Accepted input which will never be claimed.
    Discarded {
        /// Stable discard reason.
        reason: MessageDiscardReason,
        /// Exact control record which discarded it.
        control_seq: u64,
    },
}

/// One bounded mailbox entry projected by the Store-owned message index.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreAgentMessage {
    /// Stable slot and original ready-order position, separate from actual acceptance.
    pub queue_slot: rsi_agent_session_protocol::QueueSlot,
    /// Immutable ingress intent.
    pub delivery: rsi_agent_session_protocol::MessageDelivery,
    /// Original resolved steering Turn; retained after promotion for audit.
    pub bound_turn_id: Option<TurnId>,
    /// Original acceptance time used by promoted Human steering FIFO.
    pub accepted_timestamp_ms: u64,
    /// Exact accepted message payload.
    pub message: AgentMessage,
    /// Root which owns the target Agent tree.
    pub root_session_id: SessionId,
    /// Current delivery horizon.
    pub target: MessageTarget,
    /// Whether pending input belongs in the waking ready index.
    pub wake_required: bool,
    /// Exact acceptance control sequence.
    pub accepted_control_seq: u64,
    /// Current indexed lifecycle.
    pub state: StoreAgentMessageState,
}

/// Whether an ingress can advance from a Step to the next Turn on settlement.
#[must_use]
pub fn message_permits_promotion(
    source: rsi_agent_session_protocol::AgentMessageSourceKind,
    delivery: MessageDelivery,
    bound_turn: Option<&TurnId>,
) -> bool {
    matches!(
        source,
        rsi_agent_session_protocol::AgentMessageSourceKind::Completion
    ) || delivery == MessageDelivery::Steer && bound_turn.is_some()
}

/// A promoted steer keeps its original slot. Other notices join at promotion.
#[must_use]
pub fn message_promotion_order(
    delivery: MessageDelivery,
    slot: (u64, u64),
    promotion: (u64, u64),
) -> (u64, u64) {
    if delivery == MessageDelivery::Steer {
        slot
    } else {
        promotion
    }
}

impl StoreAgentMessage {
    /// Reads one checked acceptance. The message is a JSON subtree of the
    /// control, so the control length normally proves it fits a page.
    pub fn from_acceptance(
        record: AgentControlRecord,
        slot: Option<rsi_agent_session_protocol::QueueSlot>,
    ) -> Result<Self> {
        let accepted_control_seq = record.seq();
        let accepted_timestamp_ms = record.timestamp_ms();
        let length = record.encoded_len();
        let rsi_agent_session_protocol::AgentControlRecordBody::MessageAccepted {
            message,
            delivery,
            bound_turn_id,
            root_session_id,
            target,
            wake_required,
        } = record.into_body()
        else {
            return Err(StoreError::Corrupt(
                "mailbox acceptance is not a message control".into(),
            ));
        };
        if length > MAXIMUM_STORE_MAILBOX_PAGE_BYTES
            && message
                .encoded_len()
                .map_err(|error| StoreError::Corrupt(error.to_string()))?
                > MAXIMUM_STORE_MAILBOX_PAGE_BYTES
        {
            return Err(StoreError::Corrupt(
                "Agent message exceeds mailbox byte capacity".into(),
            ));
        }
        Ok(Self {
            queue_slot: slot.unwrap_or_else(|| {
                rsi_agent_session_protocol::QueueSlot::initial(
                    &message.message_id,
                    accepted_timestamp_ms,
                    accepted_control_seq,
                )
            }),
            delivery,
            bound_turn_id,
            accepted_timestamp_ms,
            message,
            root_session_id,
            target,
            wake_required,
            accepted_control_seq,
            state: StoreAgentMessageState::Pending,
        })
    }

    /// Includes the exact message in an inspection prefix or closes that
    /// prefix. A later smaller message cannot fill a gap in acceptance order.
    pub fn take_page_bytes(&self, remaining: &mut usize) -> Result<bool> {
        let bytes = self
            .message
            .encoded_len()
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        let fits = bytes <= *remaining;
        *remaining = remaining.saturating_sub(bytes);
        Ok(fits)
    }

    /// Ensures a bound next-Step steer cannot be consumed by another Turn.
    pub fn validate_claim_turn(&self, turn_id: &TurnId) -> Result<()> {
        if self.target == MessageTarget::NextStep
            && self
                .bound_turn_id
                .as_ref()
                .is_some_and(|bound| bound != turn_id)
        {
            return Err(StoreError::Corrupt(
                "steering claim differs from its bound Turn".into(),
            ));
        }
        Ok(())
    }
    /// Whether this immutable ingress may be promoted when its activation ends.
    pub fn permits_promotion(&self) -> bool {
        message_permits_promotion(
            self.message.source.kind(),
            self.delivery,
            self.bound_turn_id.as_ref(),
        )
    }

    /// Ready ordering on promotion; human steering preserves acceptance FIFO.
    pub fn promotion_order(&self, timestamp_ms: u64, control_seq: u64) -> (u64, u64) {
        message_promotion_order(
            self.delivery,
            (self.queue_slot.timestamp_ms, self.queue_slot.control_seq),
            (timestamp_ms, control_seq),
        )
    }

    /// Revalidates one indexed projection independently of its table encoding.
    pub fn validate(&self, durable_control_seq: u64) -> Result<()> {
        self.queue_slot
            .validate(self.accepted_control_seq)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        let accepted_target = match self.delivery {
            MessageDelivery::NextStep => MessageTarget::NextStep,
            MessageDelivery::Steer if self.bound_turn_id.is_some() => MessageTarget::NextStep,
            MessageDelivery::NextTurn | MessageDelivery::Steer => MessageTarget::NextTurn,
        };
        self.delivery
            .validate_route(&self.message, accepted_target, self.bound_turn_id.as_ref())
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        if self.accepted_timestamp_ms == 0
            || self.wake_required != (self.target == MessageTarget::NextTurn)
            || self.target != accepted_target
                && !(self.permits_promotion() && self.target == MessageTarget::NextTurn)
        {
            return Err(StoreError::Corrupt(
                "mailbox ingress disagrees with current route".into(),
            ));
        }
        self.message
            .validate()
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        if self.accepted_control_seq == 0 || self.accepted_control_seq > durable_control_seq {
            return Err(StoreError::Corrupt(
                "mailbox acceptance exceeds the durable control watermark".into(),
            ));
        }
        match &self.state {
            StoreAgentMessageState::Claimed {
                claimed_fact_seq, ..
            } if *claimed_fact_seq == 0 => {
                return Err(StoreError::Corrupt(
                    "claimed mailbox message has no entered Fact".into(),
                ));
            }
            StoreAgentMessageState::Discarded { control_seq, .. }
                if *control_seq <= self.accepted_control_seq
                    || *control_seq > durable_control_seq =>
            {
                return Err(StoreError::Corrupt(
                    "mailbox discard sequence is outside its durable interval".into(),
                ));
            }
            StoreAgentMessageState::Pending
            | StoreAgentMessageState::Claimed { .. }
            | StoreAgentMessageState::Discarded { .. } => {}
        }
        Ok(())
    }
}

/// Pending-message routing metadata without message-body allocation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StorePendingMessage {
    /// Stable initial identity and ordering, without allocating message content.
    pub queue_slot: rsi_agent_session_protocol::QueueSlot,
    /// Immutable source class; presentation policy decides which classes are editable.
    pub source_kind: rsi_agent_session_protocol::AgentMessageSourceKind,
    /// Whether invocation options differ from the default value.
    pub has_turn_options: bool,
    /// Exact cancellation/retry identity.
    pub message_id: MessageId,
    /// Immutable caller intent.
    pub delivery: rsi_agent_session_protocol::MessageDelivery,
    /// Current resolved route.
    pub target: MessageTarget,
    /// Whether immutable source/intent allows next-Step promotion.
    pub permits_promotion: bool,
    /// Original immutable steering Turn binding.
    pub bound_turn_id: Option<TurnId>,
    /// Original durable acceptance cursor.
    pub accepted_control_seq: u64,
}

/// One atomic bounded Session inspection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreSessionInspection {
    /// Validated immutable Header.
    pub header: SessionHeader,
    /// Exact durable Fact tail at this snapshot.
    pub durable_fact_seq: u64,
    /// Exact durable control tail at this snapshot.
    pub durable_control_seq: u64,
    /// Pending message metadata in original acceptance order.
    pub pending: Vec<StorePendingMessage>,
    /// Earliest accepted nonterminal Turn, when present.
    pub active_turn_id: Option<TurnId>,
    /// Current activation lifecycle phase.
    pub activation_phase: Option<StoreActivationPhase>,
    /// Descendant membership and activity from this same snapshot.
    pub tree: StoreAgentSubtreeSnapshot,
}

impl StoreSessionInspection {
    /// Revalidates cardinality, identity, and cursor consistency.
    pub fn validate(&self) -> Result<()> {
        self.tree.validate()?;
        if self.tree.session.session_id != *self.header.session_id()
            || self.tree.session.durable_control_seq != self.durable_control_seq
            || self.active_turn_id.is_some() != self.tree.session.has_open_turn
            || self.activation_phase.is_some() != self.tree.session.has_active_activation
            || self.pending.len() > MAXIMUM_PENDING_AGENT_MESSAGES
        {
            return Err(StoreError::Corrupt(
                "Session inspection identity or bounds disagree".into(),
            ));
        }
        let mut previous = 0;
        if !unique_ids(self.pending.iter().map(|entry| &entry.queue_slot.id)) {
            return Err(StoreError::Corrupt(
                "Session inspection repeats a queue slot".into(),
            ));
        }
        if !unique_ids(self.pending.iter().map(|entry| &entry.message_id)) {
            return Err(StoreError::Corrupt(
                "Session inspection repeats a message".into(),
            ));
        }
        for entry in &self.pending {
            entry
                .queue_slot
                .validate(entry.accepted_control_seq)
                .map_err(|error| StoreError::Corrupt(error.to_string()))?;
            let route_valid = matches!(
                (entry.delivery, entry.target, entry.bound_turn_id.is_some()),
                (MessageDelivery::NextTurn, MessageTarget::NextTurn, false)
                    | (MessageDelivery::NextStep, MessageTarget::NextStep, false)
                    | (MessageDelivery::Steer, MessageTarget::NextTurn, _)
                    | (MessageDelivery::Steer, MessageTarget::NextStep, true)
            ) || (entry.permits_promotion
                && entry.delivery == MessageDelivery::NextStep
                && entry.target == MessageTarget::NextTurn
                && entry.bound_turn_id.is_none());
            if entry.accepted_control_seq <= previous
                || entry.accepted_control_seq > self.durable_control_seq
                || !route_valid
            {
                return Err(StoreError::Corrupt(
                    "Session inspection mailbox order disagrees".into(),
                ));
            }
            previous = entry.accepted_control_seq;
        }
        Ok(())
    }
}

/// One atomic inbox control cut, without Header, message bodies or tree materialization.
#[derive(Clone, Debug, Eq, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "Independent indexed presence and pause facts; Kernel owns their scheduling policy"
)]
pub struct StoreInboxControlState {
    /// Exact durable Fact tail at this snapshot.
    pub durable_fact_seq: u64,
    /// Exact durable control tail at this snapshot.
    pub durable_control_seq: u64,
    /// Whether queued inputs are suspended.
    pub inbox_paused: bool,
    /// Whether any accepted Turn lacks a terminal Fact.
    pub has_open_turn: bool,
    /// Whether a Conversation activation still owns driver work or cleanup.
    pub has_active_activation: bool,
    /// Whether unpaused input can wake a driver.
    pub has_waking_message: bool,
    /// Every pending identity in acceptance order, or empty when not requested.
    pub pending_message_ids: Vec<MessageId>,
}

/// Selects the pending queue before paging and decoding its payloads.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MailboxRead {
    /// Both targets in acceptance order.
    All,
    /// Both targets and the exact status of one message, including a terminal one.
    WithMessage(MessageId),
}

/// Atomic bounded view of one session mailbox selection at one control watermark.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StoreAgentMailbox {
    /// Whether pending next-Turn inputs are suspended at this captured cut.
    pub inbox_paused: bool,
    /// Optional exact message requested by identity, including terminal states.
    pub selected: Option<StoreAgentMessage>,
    /// Byte-bounded prefix of the selected pending messages in acceptance order.
    pub pending: Vec<StoreAgentMessage>,
    /// Complete count for the same selection, including omitted suffix entries.
    pub pending_count: usize,
    /// Exact durable control tail at read time.
    pub durable_control_seq: u64,
    /// Exact durable Fact tail captured in the same Store snapshot.
    pub durable_fact_seq: u64,
}

/// Atomic metadata-only view of one session mailbox.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StoreAgentMailboxSummary {
    /// Whether pending next-Turn inputs are suspended at this captured cut.
    pub inbox_paused: bool,
    /// Complete pending-message count at the Store snapshot.
    pub pending_count: usize,
    /// Pending command inputs explicitly injected for the next Step.
    pub injected_commands: usize,
    /// Source of the first pending next-Step input in acceptance order, if any.
    pub first_pending_step_source: Option<rsi_agent_session_protocol::AgentMessageSourceKind>,
    /// Pending promotable next-Step identities in acceptance order at the same snapshot.
    pub pending_promotable_message_ids: Vec<MessageId>,
    /// Pending continuation identities, superseded by a waking ordinary input.
    pub pending_continuation_ids: Vec<MessageId>,
    /// Exact durable control tail at the same Store snapshot.
    pub durable_control_seq: u64,
    /// Exact durable Fact tail at the same Store snapshot.
    pub durable_fact_seq: u64,
}

impl StoreAgentMailboxSummary {
    /// Revalidates the protocol-owned pending-message bound.
    pub fn validate(&self) -> Result<()> {
        let selected =
            self.pending_promotable_message_ids.len() + self.pending_continuation_ids.len();
        if self.pending_count > MAXIMUM_PENDING_AGENT_MESSAGES
            || self.injected_commands > self.pending_count
            || (self.pending_count == 0 && self.first_pending_step_source.is_some())
            || selected > self.pending_count
            || !unique_ids(
                self.pending_promotable_message_ids
                    .iter()
                    .chain(&self.pending_continuation_ids),
            )
        {
            return Err(StoreError::Corrupt(
                "mailbox summary exceeds its bound or repeats a pending identity".into(),
            ));
        }
        Ok(())
    }
}

impl StoreAgentMailbox {
    /// Checks count, ordering, identities and indexed state after the provider
    /// has admitted the payload prefix with [`StoreAgentMessage::take_page_bytes`].
    pub fn validate_index(&self) -> Result<()> {
        if self.pending_count > MAXIMUM_PENDING_AGENT_MESSAGES
            || self.pending.len() > self.pending_count
            || (self.pending_count > 0 && self.pending.is_empty())
        {
            return Err(StoreError::Corrupt(
                "indexed mailbox exceeds its pending-message bound".into(),
            ));
        }
        let mut previous = 0_u64;
        if !unique_ids(self.pending.iter().map(|entry| &entry.message.message_id)) {
            return Err(StoreError::Corrupt(
                "indexed pending mailbox repeats a message".into(),
            ));
        }
        for entry in &self.pending {
            entry.validate(self.durable_control_seq)?;
            if !matches!(entry.state, StoreAgentMessageState::Pending)
                || entry.accepted_control_seq <= previous
            {
                return Err(StoreError::Corrupt(
                    "indexed pending mailbox is not strictly ordered or contains a settled message"
                        .into(),
                ));
            }
            previous = entry.accepted_control_seq;
        }
        if let Some(selected) = &self.selected {
            selected.validate(self.durable_control_seq)?;
        }
        Ok(())
    }
}

/// One durable direct-child descriptor from immutable Header lineage.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreAgentChild {
    /// Exact child session identity.
    pub session_id: SessionId,
    /// Stable path within the shared Agent tree.
    pub path: rsi_agent_session_protocol::AgentPath,
    /// Stable parent-allocated task name.
    pub task_name: String,
}

/// One bounded lexical page of direct Agent children.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreAgentChildPage {
    /// Direct children ordered by session identity.
    pub children: Vec<StoreAgentChild>,
    /// Whether another direct child exists.
    pub has_more: bool,
}

impl StoreAgentChildPage {
    /// Checks child paths and lexical order against the requested page.
    pub fn validate(&self, after: Option<&SessionId>, limit: usize) -> Result<()> {
        rsi_counters::observe!(Verification);
        rsi_counters::observe!(Budgets);
        if self.children.len() > limit.min(MAXIMUM_SESSIONS_PER_READ)
            || (self.children.is_empty() && self.has_more)
        {
            return Err(StoreError::Corrupt(
                "Agent-child page has invalid bounds".into(),
            ));
        }
        let mut previous = after;
        for child in &self.children {
            if previous.is_some_and(|previous| previous >= &child.session_id)
                || child.path.depth() == 0
            {
                return Err(StoreError::Corrupt(
                    "Agent-child page is not strictly ordered or names a root".into(),
                ));
            }
            previous = Some(&child.session_id);
        }
        Ok(())
    }
}

/// Durable activity flags and watermark for one Session in a single read snapshot.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools)] // Independent indexed activity predicates can coexist; they are not lifecycle alternatives.
pub struct StoreAgentSessionStatus {
    /// Durable inbox suspension; queued inputs remain visible while paused.
    pub inbox_paused: bool,
    /// Exact Session identity.
    pub session_id: SessionId,
    /// Durable control tail.
    pub durable_control_seq: u64,
    /// Last `ActivationSettled` sequence in this snapshot, or zero; never beyond its tail.
    pub last_settled_control_seq: u64,
    /// An accepted Turn has no terminal Fact.
    pub has_open_turn: bool,
    /// An activation remains active, including parked or waiting phases.
    pub has_active_activation: bool,
    /// At least one message requires activation.
    pub has_waking_message: bool,
}

/// Immutable descendant lineage with activity from the same snapshot.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreAgentDescendantStatus {
    /// Immutable execution owner, distinct from the inherited history path.
    pub execution_owner: rsi_agent_session_protocol::ExecutionOwner,
    /// Durable Session activity.
    pub status: StoreAgentSessionStatus,
    /// Direct parent identity.
    pub parent_session_id: SessionId,
    /// Immutable Agent path.
    pub path: AgentPath,
    /// Immutable task name.
    pub task_name: String,
}

/// Atomic bounded view of one Session and its complete strict descendants.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreAgentSubtreeSnapshot {
    /// Root activity captured with descendant membership.
    pub session: StoreAgentSessionStatus,
    /// Descendants in strict lexical Session order.
    pub descendants: Vec<StoreAgentDescendantStatus>,
}

impl StoreAgentSubtreeSnapshot {
    fn index(&self, id: &SessionId) -> Option<usize> {
        self.descendants
            .binary_search_by(|child| child.status.session_id.cmp(id))
            .ok()
    }

    /// Resolves one strict descendant in a validated snapshot.
    pub fn descendant(&self, id: &SessionId) -> Option<&StoreAgentDescendantStatus> {
        self.index(id).map(|i| &self.descendants[i])
    }

    /// Reads the root or any descendant's activity at the same cut.
    pub fn status(&self, id: &SessionId) -> Option<&StoreAgentSessionStatus> {
        if self.session.session_id == *id {
            Some(&self.session)
        } else {
            self.descendant(id).map(|child| &child.status)
        }
    }

    /// Tests whether a strict descendant belongs to this root's activation lifetime.
    /// Requires a validated snapshot; parent lookup uses its strict Session ordering.
    pub fn activation_owns(&self, descendant: &StoreAgentDescendantStatus) -> bool {
        let mut next = descendant;
        for _ in 0..MAXIMUM_DURABLE_AGENT_TREE_NODES {
            if !matches!(
                next.execution_owner,
                rsi_agent_session_protocol::ExecutionOwner::TurnActivation { .. }
            ) {
                return false;
            }
            if next.parent_session_id == self.session.session_id {
                return true;
            }
            let Some(parent) = self.descendant(&next.parent_session_id) else {
                return false;
            };
            next = parent;
        }
        false
    }
    /// Checks tree size, strict identity ordering, and closed, acyclic lineage.
    pub fn validate(&self) -> Result<()> {
        if self.descendants.len() >= MAXIMUM_DURABLE_AGENT_TREE_NODES {
            return Err(StoreError::Corrupt(
                "Agent subtree exceeds its node bound".into(),
            ));
        }
        let mut previous = None;
        for status in
            std::iter::once(&self.session).chain(self.descendants.iter().map(|child| &child.status))
        {
            if status.last_settled_control_seq > status.durable_control_seq {
                return Err(StoreError::Corrupt(
                    "settlement sequence exceeds the captured control tail".into(),
                ));
            }
        }
        for descendant in &self.descendants {
            descendant
                .execution_owner
                .validate()
                .map_err(|error| StoreError::Corrupt(error.to_string()))?;
            if descendant.execution_owner.session_id() != &descendant.parent_session_id {
                return Err(StoreError::Corrupt(
                    "execution owner differs from the immutable parent".into(),
                ));
            }
            rsi_agent_session_protocol::validate_identifier(
                "subagent task name",
                &descendant.task_name,
            )
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
            let id = &descendant.status.session_id;
            if id == &self.session.session_id
                || previous.is_some_and(|previous| previous >= id)
                || descendant.path.depth() == 0
            {
                return Err(StoreError::Corrupt(
                    "Agent subtree has invalid identity ordering or lineage".into(),
                ));
            }
            previous = Some(id);
        }
        // Each walk marks only previously unseen edges. Reaching an earlier
        // walk joins a chain already proved to end at this root.
        let mut visited = vec![0; self.descendants.len()];
        for start in 0..self.descendants.len() {
            let mut i = start;
            let walk = start + 1;
            while visited[i] == 0 {
                visited[i] = walk;
                let parent = &self.descendants[i].parent_session_id;
                if parent == &self.session.session_id {
                    break;
                }
                i = self
                    .index(parent)
                    .ok_or_else(|| StoreError::Corrupt("Agent subtree parent is missing".into()))?;
                if visited[i] == walk {
                    return Err(StoreError::Corrupt("Agent subtree contains a cycle".into()));
                }
            }
        }
        Ok(())
    }
}

impl StoreReadyMessagePage {
    /// Checks the page against the exclusive cursor supplied by the caller.
    pub fn validate(&self, after: Option<&StoreReadyMessageCursor>) -> Result<()> {
        rsi_counters::observe!(Verification);
        rsi_counters::observe!(Budgets);
        if self.messages.len() > MAXIMUM_SESSIONS_PER_READ
            || (self.messages.is_empty() && self.has_more)
        {
            return Err(StoreError::Corrupt(
                "ready-message page has invalid bounds".into(),
            ));
        }
        let mut previous = after.map(|key| (key.timestamp_ms, &key.session_id, key.control_seq));
        for message in &self.messages {
            let current = (
                message.timestamp_ms,
                &message.session_id,
                message.control_seq,
            );
            if previous.is_some_and(|key| current <= key) {
                return Err(StoreError::Corrupt(
                    "ready-message page is not strictly ordered".into(),
                ));
            }
            previous = Some(current);
        }
        Ok(())
    }
}

/// One bounded contiguous durable Fact page.
#[derive(Clone, Debug, PartialEq)]
pub struct StoreFactPage {
    /// Cursor supplied by the caller.
    pub after_seq: u64,
    /// Ordered contiguous Facts after the cursor.
    pub facts: Vec<SessionFact>,
    /// Exact durable tail at read time.
    pub durable_seq: u64,
}

impl StoreFactPage {
    /// Returns whether this page reaches the read-time durable tail.
    pub fn caught_up(&self) -> bool {
        self.facts.last().map_or(self.after_seq, SessionFact::seq) == self.durable_seq
    }

    /// Checks the cursor and effective count supplied to the Store as well as the page itself.
    pub fn validate_for(&self, after_seq: u64, limit: usize) -> Result<()> {
        if self.after_seq != after_seq || self.facts.len() > limit {
            return Err(StoreError::Corrupt(
                "Fact page differs from requested cursor or count".into(),
            ));
        }
        self.validate()
    }

    /// Revalidates cursor, contiguity, and watermark relationships.
    pub fn validate(&self) -> Result<()> {
        validate_fact_sequence(self.after_seq, &self.facts)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        let last = self.facts.last().map_or(self.after_seq, SessionFact::seq);
        if self.after_seq > self.durable_seq || last > self.durable_seq {
            return Err(StoreError::Corrupt(
                "Fact page cursor exceeds its durable watermark".into(),
            ));
        }
        let bytes = self.facts.iter().try_fold(0_usize, |total, fact| {
            total
                .checked_add(fact.encoded_len())
                .ok_or_else(|| StoreError::Corrupt("Fact page size overflow".into()))
        })?;
        if bytes > MAXIMUM_STORE_FACT_PAGE_BYTES {
            return Err(StoreError::Corrupt(format!(
                "Fact page exceeds {MAXIMUM_STORE_FACT_PAGE_BYTES} encoded bytes"
            )));
        }
        Ok(())
    }
}

/// One bounded backward page returned in ascending durable sequence order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreBackwardFactPage {
    /// Durable control tail from the same snapshot as `durable_seq`.
    pub durable_control_seq: u64,
    /// Effective exclusive cursor. Input zero resolves to one past the read-time tail.
    pub before_seq: u64,
    /// Ordered contiguous Facts immediately before the cursor.
    pub facts: Vec<SessionFact>,
    /// Exact durable tail at read time.
    pub durable_seq: u64,
    /// Whether at least one earlier Fact existed at read time.
    pub has_more: bool,
}

impl StoreBackwardFactPage {
    /// Revalidates cursor, contiguity, watermark, count, and byte bounds.
    pub fn validate(&self) -> Result<()> {
        let maximum_before = self
            .durable_seq
            .checked_add(1)
            .ok_or_else(|| StoreError::Corrupt("durable sequence is exhausted".into()))?;
        if self.before_seq == 0
            || self.before_seq > maximum_before
            || self.facts.len() > MAXIMUM_FACTS_PER_READ
            || (self.facts.is_empty() && self.has_more)
        {
            return Err(StoreError::Corrupt(
                "backward Fact page has invalid cursor or count bounds".into(),
            ));
        }
        let expected_after = self
            .facts
            .first()
            .map_or(self.before_seq - 1, |fact| fact.seq() - 1);
        validate_fact_sequence(expected_after, &self.facts)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        match self.facts.last() {
            Some(fact) if fact.seq() != self.before_seq - 1 => {
                return Err(StoreError::Corrupt(
                    "backward Fact page does not end immediately before its cursor".into(),
                ));
            }
            None if self.before_seq != 1 => {
                return Err(StoreError::Corrupt(
                    "empty backward Fact page does not begin at the initial cursor".into(),
                ));
            }
            _ => {}
        }
        let bytes = self.facts.iter().try_fold(0_usize, |total, fact| {
            total
                .checked_add(fact.encoded_len())
                .ok_or_else(|| StoreError::Corrupt("backward Fact page size overflow".into()))
        })?;
        if bytes > MAXIMUM_STORE_FACT_PAGE_BYTES {
            return Err(StoreError::Corrupt(format!(
                "backward Fact page exceeds {MAXIMUM_STORE_FACT_PAGE_BYTES} encoded bytes"
            )));
        }
        Ok(())
    }
}

/// One bounded ordered page selected from a single durable turn stream.
#[derive(Clone, Debug, PartialEq)]
pub struct StoreTurnFactPage {
    /// Exact selected turn.
    pub turn_id: TurnId,
    /// Exclusive session-sequence cursor supplied by the caller.
    pub after_seq: u64,
    /// Ordered Facts belonging to the selected turn after the cursor.
    pub facts: Vec<SessionFact>,
    /// Exact session durable tail at read time.
    pub durable_seq: u64,
    /// Whether at least one later Fact for this turn existed at read time.
    pub has_more: bool,
}

impl StoreTurnFactPage {
    /// Revalidates selection, ordering, watermark, and page bounds.
    pub fn validate(&self) -> Result<()> {
        if self.after_seq > self.durable_seq
            || self.facts.len() > MAXIMUM_FACTS_PER_READ
            || (self.facts.is_empty() && self.has_more)
        {
            return Err(StoreError::Corrupt(
                "turn Fact page has invalid cursor or count bounds".into(),
            ));
        }
        let mut previous = self.after_seq;
        let mut encoded_bytes = 0_usize;
        for fact in &self.facts {
            if fact.seq() <= previous || fact.seq() > self.durable_seq {
                return Err(StoreError::Corrupt(
                    "turn Fact page is not strictly ordered within its watermark".into(),
                ));
            }
            if fact.body().turn_id() != Some(&self.turn_id) {
                return Err(StoreError::Corrupt(
                    "turn Fact page contains a Fact for another turn".into(),
                ));
            }
            encoded_bytes = encoded_bytes
                .checked_add(fact.encoded_len())
                .ok_or_else(|| StoreError::Corrupt("turn Fact page size overflow".into()))?;
            previous = fact.seq();
        }
        if encoded_bytes > MAXIMUM_STORE_FACT_PAGE_BYTES {
            return Err(StoreError::Corrupt(format!(
                "turn Fact page exceeds {MAXIMUM_STORE_FACT_PAGE_BYTES} encoded bytes"
            )));
        }
        Ok(())
    }
}

/// Mechanically validated acceptance and optional terminal boundary for one turn.
#[derive(Clone, Debug, PartialEq)]
pub struct StoreTurnBoundary {
    turn_id: TurnId,
    accepted: SessionFact,
    terminal: Option<SessionFact>,
    durable_seq: u64,
}

/// Immutable paired parent boundary resolved for one fork request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreForkBoundary {
    /// Exclusive Fact cursor before the first selected completed Turn.
    pub resolved_after_seq: u64,
    /// Last inherited Fact sequence, or zero for no inherited history.
    pub resolved_fact_seq: u64,
    /// Exact canonical control horizon at the selected cut, or zero.
    pub resolved_control_seq: u64,
    /// Completed turns selected by the request.
    pub effective_turns: u64,
}

impl StoreForkBoundary {
    /// Extends a balanced native window when the requested count reaches the
    /// initial conversation. Each imported Fact is one complete exchange.
    pub fn with_imports(
        mut self,
        selection: &ForkTurnSelection,
        prefix: u64,
        first_native: u64,
    ) -> Result<Self> {
        let count = match selection {
            ForkTurnSelection::None => 0,
            ForkTurnSelection::All => prefix,
            ForkTurnSelection::Last(n) => prefix.min(n.get().saturating_sub(self.effective_turns)),
        };
        if count == 0 {
            return Ok(self);
        }
        if self.effective_turns == 0 {
            self.resolved_fact_seq = prefix;
            self.resolved_control_seq = 1;
        } else if self.resolved_after_seq >= first_native {
            return Err(StoreError::Invalid(
                "fork would span an unselected execution".into(),
            ));
        }
        self.resolved_after_seq = prefix - count;
        self.effective_turns += count;
        Ok(self)
    }
}

impl StoreTurnBoundary {
    /// Validates indexed boundary Facts and constructs one narrow Store result.
    pub fn new(
        turn_id: TurnId,
        accepted: SessionFact,
        terminal: Option<SessionFact>,
        durable_seq: u64,
    ) -> Result<Self> {
        if accepted.seq() > durable_seq
            || accepted.body().turn_id() != Some(&turn_id)
            || !matches!(
                accepted.body(),
                SessionFactBody::TurnAccepted { .. }
                    | SessionFactBody::MessageTurnAccepted { .. }
                    | SessionFactBody::ImageRequested { .. }
            )
        {
            return Err(StoreError::Corrupt(
                "turn boundary acceptance does not match its index".into(),
            ));
        }
        if let Some(terminal) = &terminal
            && (terminal.seq() <= accepted.seq()
                || terminal.seq() > durable_seq
                || terminal.body().turn_id() != Some(&turn_id)
                || !matches!(terminal.body(), SessionFactBody::TurnTerminal { .. }))
        {
            return Err(StoreError::Corrupt(
                "turn boundary terminal does not match its index".into(),
            ));
        }
        Ok(Self {
            turn_id,
            accepted,
            terminal,
            durable_seq,
        })
    }

    /// Returns the exact selected turn.
    pub const fn turn_id(&self) -> &TurnId {
        &self.turn_id
    }

    /// Returns the session sequence containing turn acceptance.
    pub const fn accepted_seq(&self) -> u64 {
        self.accepted.seq()
    }

    /// Returns the exact typed acceptance Fact.
    pub const fn accepted(&self) -> &SessionFact {
        &self.accepted
    }

    /// Returns the optional typed terminal Fact.
    pub const fn terminal(&self) -> Option<&SessionFact> {
        self.terminal.as_ref()
    }

    /// Returns the exact session durable tail observed with the boundary.
    pub const fn durable_seq(&self) -> u64 {
        self.durable_seq
    }

    /// Consumes the boundary into its validated indexed values.
    pub fn into_parts(self) -> (TurnId, SessionFact, Option<SessionFact>, u64) {
        (self.turn_id, self.accepted, self.terminal, self.durable_seq)
    }
}

/// One mechanically indexed accepted turn without a terminal Fact.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreOpenTurn {
    /// Exact durable turn identity.
    pub turn_id: TurnId,
    /// Session Fact sequence containing its acceptance.
    pub accepted_seq: u64,
}

/// One bounded page of open turns ordered by acceptance sequence.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreOpenTurnPage {
    /// Exclusive acceptance-sequence cursor supplied by the caller.
    pub after_accepted_seq: u64,
    /// Open turns after the cursor.
    pub turns: Vec<StoreOpenTurn>,
    /// Exact session durable tail at read time.
    pub durable_seq: u64,
    /// Control tail from the same snapshot as the open turns and Fact tail.
    pub durable_control_seq: u64,
    /// Latest working-directory change from that snapshot, including on an empty page.
    pub working_directory: Option<WorkingDirectoryChange>,
    /// Whether at least one later open turn existed at read time.
    pub has_more: bool,
}

impl StoreOpenTurnPage {
    /// Revalidates ordering, uniqueness, cursor, and page bounds.
    pub fn validate(&self) -> Result<()> {
        if self.after_accepted_seq > self.durable_seq
            || self.turns.len() > MAXIMUM_FACTS_PER_READ
            || (self.turns.is_empty() && self.has_more)
        {
            return Err(StoreError::Corrupt(
                "open-turn page has invalid cursor or count bounds".into(),
            ));
        }
        let mut previous = self.after_accepted_seq;
        if !unique_ids(self.turns.iter().map(|turn| &turn.turn_id)) {
            return Err(StoreError::Corrupt(
                "open-turn page repeats a turn identity".into(),
            ));
        }
        for turn in &self.turns {
            if turn.accepted_seq <= previous || turn.accepted_seq > self.durable_seq {
                return Err(StoreError::Corrupt(
                    "open-turn page is not strictly ordered within its watermark".into(),
                ));
            }
            previous = turn.accepted_seq;
        }
        Ok(())
    }
}

/// Bounded immutable Header and durable Fact watermark for one history source.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreHistorySource {
    /// Immutable Session Header.
    pub header: SessionHeader,
    /// Durable Fact watermark observed in the same snapshot.
    pub durable_fact_seq: u64,
}

/// One bounded page of history sources in strictly increasing `SessionId` order.
#[derive(Clone, Debug)]
pub struct StoreHistorySourcePage {
    /// Last live `SessionId` examined within `limit` (including blank sessions), for monotonic cursor advancement.
    pub last_scanned: Option<SessionId>,
    /// Per-identity results in ascending `SessionId` order; non-blank rows only.
    pub entries: Vec<(SessionId, Result<StoreHistorySource>)>,
    /// Whether at least one later live Session existed at read time.
    pub has_more: bool,
}

impl StoreHistorySourcePage {
    /// Checks an ordered projection against the requested scan, including skipped blank rows.
    pub fn validate(&self, after: Option<&SessionId>, limit: usize) -> Result<()> {
        rsi_counters::observe!(Verification);
        let Some(last) = self.last_scanned.as_ref() else {
            if self.has_more || !self.entries.is_empty() {
                return Err(StoreError::Corrupt(
                    "history page has no scan cursor".into(),
                ));
            }
            return Ok(());
        };
        rsi_counters::observe!(Budgets);
        if self.entries.len() > limit.min(MAXIMUM_SESSIONS_PER_READ)
            || after.is_some_and(|start| last <= start)
            || (self.entries.len() == limit && self.entries.last().map(|(id, _)| id) != Some(last))
        {
            return Err(StoreError::Corrupt(
                "history scan exceeds its requested bounds".into(),
            ));
        }
        let mut previous = after;
        for (id, entry) in &self.entries {
            if previous.is_some_and(|previous| id <= previous)
                || id > last
                || entry
                    .as_ref()
                    .is_ok_and(|source| source.header.session_id() != id)
            {
                return Err(StoreError::Corrupt(
                    "history page has unordered or misidentified entries".into(),
                ));
            }
            previous = Some(id);
        }
        Ok(())
    }
}

/// One bounded lexical page of durable Session identities.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StoreSessionPage {
    /// Strictly increasing identities after the cursor.
    pub sessions: Vec<SessionId>,
    /// Whether at least one later identity existed at read time.
    pub has_more: bool,
}

impl StoreSessionPage {
    /// Drops the lookahead after reading ordered IDs with an admitted limit.
    #[must_use]
    pub fn from_lookahead(mut sessions: Vec<SessionId>, limit: usize) -> Self {
        let has_more = sessions.len() > limit;
        sessions.truncate(limit);
        Self { sessions, has_more }
    }

    /// Checks result bounds and order against the caller's actual request.
    pub fn validate(&self, after: Option<&SessionId>, limit: usize) -> Result<()> {
        rsi_counters::observe!(Verification);
        rsi_counters::observe!(Budgets);
        if self.sessions.len() > limit.min(MAXIMUM_SESSIONS_PER_READ)
            || (self.sessions.is_empty() && self.has_more)
        {
            return Err(StoreError::Corrupt(
                "session enumeration page has invalid bounds".into(),
            ));
        }
        let mut previous = after;
        for session in &self.sessions {
            if previous.is_some_and(|previous| session <= previous) {
                return Err(StoreError::Corrupt(
                    "session enumeration is not strictly lexical".into(),
                ));
            }
            previous = Some(session);
        }
        Ok(())
    }
}

/// Exact cursor for creation-time-descending session enumeration.
#[derive(Clone, Debug, Hash, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreRecentSessionCursor {
    /// Durable creation timestamp in Unix milliseconds.
    pub created_at_ms: u64,
    /// Session identity used as the deterministic tie-breaker.
    pub session_id: SessionId,
}

/// Attachment needs the immutable identity or an editable reservation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StoreAttachment {
    /// A reservation without a Fact or control suffix.
    Blank(SessionHeader),
    /// The first suffix has made the Header immutable.
    Published(SessionHeader),
}

impl From<StoreRecentSession> for StoreAttachment {
    fn from(row: StoreRecentSession) -> Self {
        if row.is_blank() {
            Self::Blank(row.header)
        } else {
            Self::Published(row.header)
        }
    }
}

/// One durable session summary ordered by creation time and identity descending.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreRecentSession {
    /// Short label from the first entered human text, before user overrides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_title: Option<String>,
    /// Latest working-directory control observed in the same snapshot as the Header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<WorkingDirectoryChange>,
    /// Complete validated immutable Header selected in the listing snapshot.
    pub header: SessionHeader,
    /// Latest qualifying activity in that snapshot; never earlier than creation.
    pub last_activity_ms: u64,
    /// Durable Fact watermark in that snapshot.
    pub durable_fact_seq: u64,
    /// Durable control watermark in that snapshot.
    pub durable_control_seq: u64,
}

/// Latest Host-selected local workspace and its authenticated position in the control stream.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkingDirectoryChange {
    /// Last change in this Session.
    pub seq: std::num::NonZeroU64,
    /// Canonical local coordinates selected at that position.
    pub coordinates: rsi_agent_session_protocol::ExecutionCoordinates,
}

impl WorkingDirectoryChange {
    /// Decodes an indexed change in its owning Session's execution location.
    pub fn new(
        location: &rsi_agent_session_protocol::ExecutionLocation,
        seq: u64,
        cwd: String,
    ) -> Result<Self> {
        use rsi_agent_session_protocol::{ExecutionCoordinates, ExecutionLocation};
        if location != &ExecutionLocation::Local {
            return Err(StoreError::Invalid(
                "working-directory changes require a local Session".into(),
            ));
        }
        Ok(Self {
            seq: std::num::NonZeroU64::new(seq)
                .ok_or_else(|| StoreError::Invalid("missing working-directory control".into()))?,
            coordinates: ExecutionCoordinates::new(ExecutionLocation::Local, cwd)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
        })
    }
}

impl StoreRecentSession {
    /// Effective workspace at this snapshot.
    pub fn working_coordinates(&self) -> &rsi_agent_session_protocol::ExecutionCoordinates {
        self.working_directory
            .as_ref()
            .map_or_else(|| self.header.coordinates(), |change| &change.coordinates)
    }
    /// A catalogued identity whose first Agent admission has not happened yet.
    pub fn is_blank(&self) -> bool {
        self.durable_fact_seq == 0 && self.durable_control_seq == 0
    }

    /// Returns the exact cursor selecting rows after this summary.
    pub fn cursor(&self) -> StoreRecentSessionCursor {
        StoreRecentSessionCursor {
            created_at_ms: self.header.created_at_ms(),
            session_id: self.header.session_id().clone(),
        }
    }
}

/// Atomic catalog transition before the first Agent admission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlankWrite {
    /// Record the proposed root at both watermarks zero.
    Insert,
    /// The same blank Header is already durable.
    Keep,
    /// The saved predecessor permits changing its preset.
    SelectPreset,
}

impl BlankWrite {
    /// Compares the ordinary root and its preset while the Store owns its writer.
    pub fn compare(
        saved: Option<(&SessionHeader, bool)>,
        header: &SessionHeader,
        previous: Option<&rsi_agent_session_protocol::AgentPresetId>,
    ) -> Result<Self> {
        let plugin_child = matches!(
            header.execution_owner(),
            Some(rsi_agent_session_protocol::ExecutionOwner::Plugin { .. })
        );
        if header.history_origin().is_some()
            || (!plugin_child
                && (header.execution_owner().is_some() || header.protection().is_some()))
        {
            return Err(StoreError::Invalid(
                "a blank Header requires an ordinary root or an unseeded plugin child".into(),
            ));
        }
        match saved {
            None if previous.is_none() => Ok(Self::Insert),
            Some((prior, true)) if prior == header => Ok(Self::Keep),
            Some((prior, true))
                if !plugin_child
                    && Some(prior.agent_preset_id()) == previous
                    && prior
                        .clone()
                        .with_agent_preset_id(header.agent_preset_id().clone())
                        .map_err(|error| StoreError::Invalid(error.to_string()))?
                        == *header =>
            {
                Ok(Self::SelectPreset)
            }
            _ => Err(StoreError::Invalid(
                "Session no longer has the expected blank Header".into(),
            )),
        }
    }
}

/// One bounded creation-time-descending page of durable sessions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreRecentSessionPage {
    /// Strictly descending rows after the cursor.
    pub sessions: Vec<StoreRecentSession>,
    /// Whether at least one later page row existed at read time.
    pub has_more: bool,
}

impl StoreRecentSessionPage {
    /// Checks count and descending order against the actual requested page.
    pub fn validate(&self, after: Option<&StoreRecentSessionCursor>, limit: usize) -> Result<()> {
        rsi_counters::observe!(Verification);
        rsi_counters::observe!(Budgets);
        if self.sessions.len() > limit.min(MAXIMUM_SESSIONS_PER_READ)
            || (self.sessions.is_empty() && self.has_more)
        {
            return Err(StoreError::Corrupt(
                "recent-session page has invalid bounds".into(),
            ));
        }
        let mut previous = after.map(|cursor| (cursor.created_at_ms, &cursor.session_id));
        for session in &self.sessions {
            let current = (session.header.created_at_ms(), session.header.session_id());
            if previous.is_some_and(|previous| current >= previous) {
                return Err(StoreError::Corrupt(
                    "recent-session page is not strictly descending".into(),
                ));
            }
            previous = Some(current);
        }
        Ok(())
    }
}

/// Immutable CAS object identity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CasObjectRef {
    /// Lowercase SHA-256 digest.
    pub sha256: String,
    /// Exact object byte length.
    pub byte_len: u64,
}

/// Retained, non-serializable publication ownership through canonical commit.
#[derive(Clone)]
pub struct PreparedCasObject {
    object: CasObjectRef,
    _retained: Arc<dyn std::any::Any + Send + Sync>,
}
impl fmt::Debug for PreparedCasObject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("PreparedCasObject")
            .field(&self.object)
            .finish()
    }
}
impl PreparedCasObject {
    /// Backend constructor; retained ownership must prevent collection until Drop.
    pub fn new(object: CasObjectRef, retained: impl Send + Sync + 'static) -> Result<Self> {
        object.validate()?;
        Ok(Self {
            object,
            _retained: Arc::new(retained),
        })
    }
    /// Portable descriptor, which by itself does not retain publication ownership.
    pub fn reference(&self) -> &CasObjectRef {
        &self.object
    }
}
impl std::ops::Deref for PreparedCasObject {
    type Target = CasObjectRef;
    fn deref(&self) -> &CasObjectRef {
        &self.object
    }
}
impl PartialEq for PreparedCasObject {
    fn eq(&self, other: &Self) -> bool {
        self.object == other.object
    }
}
impl Eq for PreparedCasObject {}
impl PartialEq<CasObjectRef> for PreparedCasObject {
    fn eq(&self, other: &CasObjectRef) -> bool {
        &self.object == other
    }
}
impl PartialEq<PreparedCasObject> for CasObjectRef {
    fn eq(&self, other: &PreparedCasObject) -> bool {
        self == &other.object
    }
}

impl<'de> Deserialize<'de> for CasObjectRef {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WireRef {
            sha256: String,
            byte_len: u64,
        }
        let wire = WireRef::deserialize(deserializer)?;
        let reference = Self {
            sha256: wire.sha256,
            byte_len: wire.byte_len,
        };
        reference
            .validate()
            .map(|()| reference)
            .map_err(serde::de::Error::custom)
    }
}

impl CasObjectRef {
    /// Revalidates a bounded immutable object reference.
    pub fn validate(&self) -> Result<()> {
        if self.sha256.len() != 64
            || !self
                .sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
            || self.byte_len == 0
            || self.byte_len > MAXIMUM_STORE_CAS_BYTES as u64
        {
            return Err(StoreError::Invalid(
                "CAS reference must contain lowercase SHA-256 and bounded nonzero length".into(),
            ));
        }
        Ok(())
    }
}

/// Keeps a successful session validation available through a dependent operation.
/// Dropping the caller must not release this lease while dispatched work still uses it.
#[derive(Clone)]
pub struct SessionValidationLease {
    _keepalive: Arc<dyn Send + Sync>,
}

impl SessionValidationLease {
    /// Retains the shared validation handle without exposing the adapter type.
    pub fn new(keepalive: Arc<impl Send + Sync + 'static>) -> Self {
        Self {
            _keepalive: keepalive,
        }
    }
}

impl fmt::Debug for SessionValidationLease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SessionValidationLease")
            .finish_non_exhaustive()
    }
}

/// Backward window of conversation-relevant durable Facts for derived Chat projection.
#[derive(Clone, Debug, PartialEq)]
pub struct StoreConversationFactWindow {
    /// Last review before the window, for intents split from their model response.
    pub preceding_review: Option<rsi_agent_session_protocol::auto_review::Badge>,
    /// Source-ordered review outcomes whose model settlement is in the window.
    pub reviews: Vec<rsi_agent_session_protocol::auto_review::Badge>,
    /// Number of imported exchanges and accepted Turns ending before this window.
    pub earlier_turns: u64,
    /// Any open Turn at the durable tail. Explicit history cursors omit this observation.
    pub latest_has_open_turn: Option<bool>,
    /// Pending message metadata at this cut, empty for a backward cursor.
    pub pending: Vec<StorePendingMessage>,
    /// Inbox suspension at this cut for a latest window.
    pub inbox_paused: bool,
    /// Durable control watermark paired with `durable_seq`.
    pub durable_control_seq: u64,
    /// Exclusive upper bound used for this backward scan.
    pub before_seq: u64,
    /// Durable Fact watermark at snapshot capture.
    pub durable_seq: u64,
    /// Whether earlier local Facts remain before `first_scanned_seq`.
    pub has_more: bool,
    /// Earliest Fact sequence covered by this backward scan (even if filtered out as non-display).
    pub first_scanned_seq: Option<u64>,
    /// Conversation-relevant Facts in ascending sequence order.
    pub facts: Vec<SessionFact>,
}

/// Records required to preview one indexed Turn without replaying its Tool history.
#[derive(Debug, PartialEq)]
pub struct StoreTurnExcerpt {
    /// Acceptance sequence, or the sequence of the imported exchange.
    pub seq: u64,
    /// First Human input or the complete imported exchange.
    pub prompt: Option<SessionFact>,
    /// Last text-bearing conversation settlement, only after a terminal.
    pub response: Option<SessionFact>,
}

impl StoreTurnExcerpt {
    /// Recognizes direct Human input, including a turn claimed from the mailbox.
    #[must_use]
    pub fn is_prompt(fact: &SessionFact) -> bool {
        matches!(
            fact.body(),
            SessionFactBody::ImportedExchange { .. }
                | SessionFactBody::TurnAccepted { .. }
                | SessionFactBody::InputMessageClaimed {
                    source: rsi_agent_session_protocol::InputMessageSource::Human { .. },
                    ..
                }
        )
    }

    /// A completed model request may contain only Tool calls or reasoning.
    #[must_use]
    pub fn is_response(fact: &SessionFact) -> bool {
        use rsi_agent_session_protocol::{ModelEventPurpose, ModelStreamRecord};
        matches!(fact.body(), SessionFactBody::ModelAttemptSettled {
            purpose:ModelEventPurpose::Conversation, attempt, ..
        } if attempt.records().iter().any(|record| matches!(record, ModelStreamRecord::Text { .. })))
    }
}

/// Mechanical durable operations under one already-held writer lease.
#[async_trait]
pub trait SessionStore: fmt::Debug + Send + Sync + 'static {
    /// Registers a blank. Only ordinary roots can replace their preset from the saved predecessor.
    async fn save_blank(
        &self,
        _header: SessionHeader,
        _previous_preset: Option<rsi_agent_session_protocol::AgentPresetId>,
    ) -> Result<()> {
        Err(StoreError::Unsupported("shared blank Sessions".into()))
    }
    /// Explicit optional maintenance capability; absence is Unsupported, never implicit deletion.
    fn maintenance(&self) -> Option<&dyn StoreMaintenance> {
        None
    }
    /// Reads up to 64 exact indexed summaries in one snapshot, preserving input order.
    /// Missing identities return None; no Header or transcript body is read.
    async fn session_activity_summaries(
        &self,
        sessions: &[SessionId],
    ) -> Result<Vec<Option<StoreActivityRow>>>;
    /// Reads live activity metadata in one snapshot without history or Header bodies.
    async fn list_session_activity(
        &self,
        locations: &rsi_execution_protocol::ExecutionLocations,
        scope: ActivityScope<'_>,
        after: Option<&StoreActivityCursor>,
        limit: usize,
    ) -> Result<StoreActivityPage>;
    /// Reads complete bounded group membership in one snapshot, or explicit overflow.
    async fn session_order_seed(
        &self,
        locations: &rsi_execution_protocol::ExecutionLocations,
        coordinates: Option<&rsi_agent_session_protocol::ExecutionCoordinates>,
    ) -> Result<StoreOrderSeed>;
    /// Validates the selected history and retains its proof through dependent reads.
    /// Call before acquiring a payload materialization reservation.
    /// Proof-retention capacity refuses with `ValidationBusy` rather than waiting
    /// for other leases that the same dependent operation may already hold.
    async fn prepare_session(&self, session_id: &SessionId) -> Result<SessionValidationLease>;
    /// Looks up one local answer's current rating and both Session cursors from one cut.
    async fn read_message_feedback(
        &self,
        id: &SessionId,
        message: std::num::NonZeroU64,
    ) -> Result<StoreMessageFeedback>;

    /// Reads both durable cursors from one metadata snapshot without replaying history.
    async fn read_watermarks(&self, session_id: &SessionId) -> Result<StoreSessionWatermarks>;

    /// Captures a canonical suffix and its Fact horizon in one read transaction.
    /// Like `read_facts`, this does not establish a Session validation proof.
    /// The first body and every later body must fit remaining bytes before copying.
    async fn read_fact_suffix(
        &self,
        session_id: &SessionId,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<StoreFactSuffix>;

    /// Atomically creates a session if needed and appends one nonterminal Fact suffix.
    /// Terminals require `commit_agent` with their exact control boundary.
    async fn append(&self, batch: AppendBatch) -> Result<AppendCommit>;
    /// Applies one closed Agent-control commit across up to three sessions.
    async fn commit_agent(&self, commit: AtomicAgentCommit) -> Result<AtomicAgentCommitResult> {
        commit.validate()?;
        Err(StoreError::Invalid(
            "this Agent Store does not support Agent-control commits".into(),
        ))
    }
    /// Validates one session's mechanical durable invariants.
    async fn validate_session(&self, session_id: &SessionId) -> Result<()>;
    /// Reads bounded immutable metadata without scanning session history.
    async fn header(&self, session_id: &SessionId) -> Result<SessionHeader>;

    /// Authenticate the direct parent in a descendant's selected history.
    async fn read_inherited_header(
        &self,
        access: &InheritedAccess,
    ) -> std::result::Result<(SessionHeader, Option<SessionValidationLease>), InheritedReadError>
    {
        access.live(self).await
    }
    /// Read only the selected inherited interval while its descendant is live.
    async fn read_inherited_facts(
        &self,
        access: &InheritedAccess,
        cursor: InheritedCursor,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<Vec<SessionFact>> {
        let limit = access.limit(cursor, limit, maximum_bytes)?;
        let id = &access.origin().parent_session_id;
        // A validation lease can outlive the live parent, even on the terminal empty page.
        self.read_watermarks(id).await?;
        if limit == 0 {
            return Ok(Vec::new());
        }
        match cursor {
            InheritedCursor::After(seq) => {
                Ok(self.read_facts(id, seq, limit, maximum_bytes).await?.facts)
            }
            InheritedCursor::Before(seq) => Ok(self
                .read_facts_before(id, seq, limit, maximum_bytes)
                .await?
                .facts),
        }
    }
    /// Selects one live Header and its publication state without reading transcript data.
    async fn attachment_header(&self, session_id: &SessionId) -> Result<StoreAttachment> {
        self.session_summary(session_id).await.map(Into::into)
    }
    /// Reads the Header, activity and Fact/control watermarks from one metadata snapshot.
    /// Missing or retired Sessions are not found; this read never loads transcript.
    async fn session_summary(&self, session_id: &SessionId) -> Result<StoreRecentSession>;
    /// Reads ordered per-item access projections from one metadata snapshot.
    /// The selection contains 1..=256 distinct identities. Item failures preserve slots.
    async fn session_access(
        &self,
        sessions: &[SessionId],
    ) -> Result<Vec<Result<StoreSessionAccess>>>;
    /// Reads ordered validated activity cuts from one durable snapshot.
    /// The selection contains 1..=64 unique identities; item failures preserve slots.
    async fn session_activity_cuts(
        &self,
        sessions: &[SessionId],
    ) -> Result<Vec<Result<StoreActivityCut>>>;

    /// Reads payload-free Domain and Fact cuts for state-sensitive preparation.
    async fn read_domain_watermarks(
        &self,
        session_id: &SessionId,
    ) -> Result<StoreDomainWatermarks> {
        let _ = session_id;
        Err(StoreError::Unsupported(
            "this Store does not support Domain watermarks".into(),
        ))
    }
    /// Reads the current executable selection and its simultaneous stream cuts.
    async fn read_executable_generation(
        &self,
        session_id: &SessionId,
    ) -> Result<(StoreDomainWatermarks, Option<StoreGenerationSelection>)> {
        let page = self.read_domain_states(session_id, None, None).await?;
        Ok((
            StoreDomainWatermarks {
                fact_seq: page.durable_fact_seq,
                control_seq: page.durable_control_seq,
                domain_seq: page.domain_control_seq,
            },
            page.generation,
        ))
    }
    /// Reads complete current heads and watermarks from one validated snapshot.
    async fn read_domain_admission(
        &self,
        session_id: &SessionId,
    ) -> Result<StoreDomainAdmissionSnapshot>;
    /// Returns the selected domain (or all domains) and watermarks from one validated snapshot.
    async fn read_domain_states(
        &self,
        session_id: &SessionId,
        at_control_seq: Option<u64>,
        domain: Option<&str>,
    ) -> Result<StoreDomainStatePage> {
        let _ = (session_id, at_control_seq, domain);
        Err(StoreError::Invalid(
            "this Agent Store does not support domain state reads".into(),
        ))
    }
    /// Returns up to `limit` newest replacements of one Domain's selected registration.
    /// The control horizon is inclusive. An absent registration has no versions.
    async fn read_domain_versions(
        &self,
        session_id: &SessionId,
        domain: &str,
        at_control_seq: Option<u64>,
        limit: usize,
    ) -> Result<Vec<StoreDomainState>> {
        let _ = (session_id, domain, at_control_seq, limit);
        Err(StoreError::Invalid(
            "this Agent Store does not support domain version reads".into(),
        ))
    }
    /// Resolves one request identity to its exact canonical `DomainStateCommitted` control.
    /// None denotes an uncommitted request; absence never licenses replay of external effects.
    async fn read_domain_request(
        &self,
        session_id: &SessionId,
        request_id: &rsi_agent_session_protocol::DomainRequestId,
    ) -> Result<Option<AgentControlRecord>> {
        let _ = (session_id, request_id);
        Err(StoreError::Invalid(
            "this Agent Store does not support domain request lookup".into(),
        ))
    }
    /// Returns the latest immutable acceptance belonging to a stable queue slot.
    async fn read_queue_slot(
        &self,
        session: &SessionId,
        slot: &rsi_agent_session_protocol::QueueSlotId,
    ) -> Result<Option<StoreAgentMessage>> {
        let _ = (session, slot);
        Err(StoreError::Invalid(
            "Store does not support queue slots".into(),
        ))
    }
    /// Returns the validated canonical receipt for this operation, if committed.
    async fn read_queue_mutation(
        &self,
        session: &SessionId,
        operation: &rsi_agent_session_protocol::QueueOperationId,
    ) -> Result<Option<StoreQueueReceipt>> {
        let _ = (session, operation);
        Err(StoreError::Invalid(
            "Store does not support queue receipts".into(),
        ))
    }
    /// Counts retained admitted identities for inspection and index validation.
    async fn queue_mutation_count(&self, session: &SessionId) -> Result<usize> {
        let _ = session;
        Err(StoreError::Invalid(
            "Store does not support queue receipts".into(),
        ))
    }
    /// Reads exact Turn-attributed canonical domain-control usage from derived indexes.
    async fn read_turn_domain_usage(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
    ) -> Result<StoreTurnDomainUsage> {
        let _ = (session_id, turn_id);
        Err(StoreError::Invalid(
            "this Agent Store does not support Turn domain usage".into(),
        ))
    }
    /// Reads at most `limit` contiguous Facts after one cursor.
    ///
    /// Checks lengths against `maximum_bytes` before body allocation. An oversized
    /// first record returns `ReadRequiresCapacity`; later records end a short page.
    /// Canonical pages validate the selected interval, not unrelated history or
    /// derived indexes. Execution callers retain `prepare_session` across reads.
    async fn read_facts(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<StoreFactPage>;
    /// Projects review inputs from a prepared Session. The same limits as
    /// `read_facts` apply to scanned coordinates before filtering.
    async fn read_review_facts(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<rsi_agent_session_protocol::auto_review::TranscriptPage> {
        let page = self
            .read_facts(session_id, after_seq, limit, maximum_bytes)
            .await?;
        page.validate_for(after_seq, limit)?;
        Ok(rsi_agent_session_protocol::auto_review::TranscriptPage {
            through_seq: page.facts.last().map_or(after_seq, SessionFact::seq),
            facts: page.facts,
        })
    }

    /// Reads a bounded forward interval, omitting originals larger than the entire
    /// caller budget before body allocation. Omitted coordinates still advance.
    /// Shares `read_facts`' canonical interval validation boundary.
    async fn read_fact_window(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<StoreFactWindow> {
        let _ = (session_id, after_seq);
        validate_window_limits(limit, maximum_bytes)?;
        Err(StoreError::Invalid(
            "this Agent Store does not support forward Fact windows".into(),
        ))
    }
    /// Reads at most `limit` contiguous Agent-control records after one cursor.
    /// Shares `read_facts`' canonical interval boundary; control decisions require
    /// `prepare_session` before interpreting the result.
    async fn read_controls(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<StoreControlPage> {
        let _ = (session_id, after_seq);
        validate_page_limits(limit, maximum_bytes)?;
        Err(StoreError::Invalid(
            "this Agent Store does not support Agent-control reads".into(),
        ))
    }
    /// Reads at most `limit` contiguous Facts immediately before one exclusive cursor.
    ///
    /// Cursor zero selects one past the read-time durable tail. Results are
    /// always returned in ascending sequence order.
    /// Shares `read_facts`' canonical interval validation boundary.
    async fn read_facts_before(
        &self,
        session_id: &SessionId,
        exclusive_before_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<StoreBackwardFactPage>;
    /// Reads conversation-relevant Facts from the latest `limit` Fact window
    /// before `exclusive_before_seq`, retaining every language attempt stage
    /// and skipping internal records when supported by the Store. For a zero cursor,
    /// include inbox metadata and open-Turn state from the same snapshot.
    async fn read_conversation_facts_before(
        &self,
        session_id: &SessionId,
        exclusive_before_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<StoreConversationFactWindow>;
    /// Reads one local outline coordinate in acceptance order, including imports.
    async fn read_turn_excerpt(
        &self,
        session_id: &SessionId,
        number: std::num::NonZeroU64,
    ) -> Result<StoreTurnExcerpt>;
    /// Returns the most recent earlier intent of the same purpose for request comparison.
    async fn previous_model_intent(
        &self,
        session: &SessionId,
        before: u64,
        purpose: rsi_agent_session_protocol::ModelEventPurpose,
    ) -> Result<Option<u64>> {
        let mut cursor = before;
        while cursor > 1 {
            let page = self
                .read_facts_before(session, cursor, 64, MAXIMUM_STORE_FACT_PAGE_BYTES)
                .await?;
            if let Some(fact) = page.facts.iter().rev().find(|fact| matches!(fact.body().language_attempt().map(|attempt| attempt.stage),
                Some(rsi_agent_session_protocol::LanguageAttemptStage::Prepared(_, previous, _)) if previous == purpose)) {
                return Ok(Some(fact.seq()));
            }
            if !page.has_more {
                break;
            }
            cursor = page
                .facts
                .first()
                .ok_or_else(|| StoreError::Corrupt("empty backward fact page".into()))?
                .seq();
        }
        Ok(None)
    }

    /// Returns the latest paid stage of this explicit command. Reopening a session
    /// may report this evidence but cannot repeat provider dispatch.
    async fn manual_compaction_fact(
        &self,
        session: &SessionId,
        command: &rsi_agent_session_protocol::DomainRequestId,
    ) -> Result<Option<SessionFact>> {
        let mut before = self
            .session_summary(session)
            .await?
            .durable_fact_seq
            .checked_add(1)
            .ok_or_else(|| StoreError::Corrupt("fact sequence exhausted".into()))?;
        while before > 1 {
            let page = self
                .read_facts_before(session, before, 64, MAXIMUM_STORE_FACT_PAGE_BYTES)
                .await?;
            let next = page.facts.first().map(SessionFact::seq);
            if let Some(latest) = page.facts.into_iter().rev().find(|fact| {
                matches!(fact.body(),
                SessionFactBody::ManualCompaction { command_id, .. } if command_id == command)
            }) {
                return Ok(Some(latest));
            }
            if !page.has_more {
                break;
            }
            before = next.ok_or_else(|| StoreError::Corrupt("empty backward fact page".into()))?;
        }
        Ok(None)
    }

    /// Tests one exact Turn's durable model-intent identity without retaining history.
    /// Indexed stores can answer directly; the default consumes bounded Fact pages.
    async fn contains_model_intent(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
        effect_id: &rsi_agent_session_protocol::EffectId,
    ) -> Result<bool> {
        let mut after = 0;
        loop {
            let page = self
                .read_turn_facts(
                    session_id,
                    turn_id,
                    after,
                    64,
                    MAXIMUM_STORE_FACT_PAGE_BYTES,
                )
                .await?;
            page.validate()?;
            if page.turn_id != *turn_id || page.after_seq != after || page.facts.len() > 64 {
                return Err(StoreError::Corrupt(
                    "model intent lookup returned another page selection".into(),
                ));
            }
            if page.facts.iter().any(|fact| matches!(fact.body(),
                rsi_agent_session_protocol::SessionFactBody::ModelIntent { effect_id: existing, .. } if existing == effect_id)) {
                return Ok(true);
            }
            if !page.has_more {
                return Ok(false);
            }
            after = page
                .facts
                .last()
                .ok_or_else(|| StoreError::Corrupt("empty continuing Turn page".into()))?
                .seq();
        }
    }
    /// Reads at most `limit` ordered Facts for one exact turn after a session cursor.
    async fn read_turn_facts(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<StoreTurnFactPage>;
    /// Reads and validates the indexed acceptance and optional terminal boundary for one turn.
    async fn read_turn_boundary(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
    ) -> Result<StoreTurnBoundary>;
    /// Resolves an exact completed-turn prefix at a typed immutable boundary.
    async fn resolve_fork_boundary(
        &self,
        session_id: &SessionId,
        point: &rsi_agent_session_protocol::ForkPoint,
        selection: ForkTurnSelection,
    ) -> Result<StoreForkBoundary> {
        let _ = (session_id, point, selection);
        Err(StoreError::Invalid(
            "this Agent Store does not support fork boundaries".into(),
        ))
    }
    /// Lists at most `limit` accepted turns without a terminal Fact.
    async fn list_open_turns(
        &self,
        session_id: &SessionId,
        after_accepted_seq: u64,
        limit: usize,
    ) -> Result<StoreOpenTurnPage>;
    /// Lists at most `limit` durable session identities after an exclusive lexical cursor.
    async fn list_sessions(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<StoreSessionPage>;
    /// An unchanged epoch permits reuse of native history horizons already read at that epoch.
    fn history_write_epoch(&self) -> Option<u64> {
        None
    }
    /// Reads a prefix of up to 256 sources in caller order, sharing `maximum_bytes`.
    /// Like `read_fact_window`, validates canonical inputs without preparing execution.
    /// Only records exceeding the fresh window bound may be reported as omissions.
    /// A nonempty request with valid limits returns at least its first result.
    async fn read_history_fact_windows(
        &self,
        requests: Vec<(SessionId, u64)>,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<Vec<Result<StoreHistoryWindow>>> {
        validate_history_window_limits(requests.len(), limit, maximum_bytes)?;
        let mut out = Vec::with_capacity(requests.len());
        let mut remaining = maximum_bytes;
        for (session_id, after_seq) in &requests {
            let entry: Result<StoreHistoryWindow> = self
                .read_fact_window(session_id, *after_seq, limit, maximum_bytes)
                .await
                .map(Into::into);
            if let Ok(window) = &entry {
                if window.encoded_bytes > remaining {
                    break;
                }
                remaining -= window.encoded_bytes;
            }
            out.push(entry);
            if remaining == 0 {
                break;
            }
        }
        Ok(out)
    }
    /// Lists up to `limit` non-blank durable history sources `(Header, durable_fact_seq)` in one snapshot.
    async fn list_history_sources(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<StoreHistorySourcePage> {
        validate_session_read_limit(limit)?;
        let page = self.list_sessions(after, limit).await?;
        page.validate(after, limit)?;
        let last_scanned = page.sessions.last().cloned();
        let mut entries = Vec::with_capacity(page.sessions.len());
        for session_id in page.sessions {
            match self.header(&session_id).await {
                Ok(header) => match self.read_watermarks(&session_id).await {
                    Ok(watermarks) => entries.push((
                        session_id,
                        Ok(StoreHistorySource {
                            header,
                            durable_fact_seq: watermarks.durable_fact_seq,
                        }),
                    )),
                    Err(error) => entries.push((session_id, Err(error))),
                },
                Err(StoreError::NotFound(_)) => {}
                Err(error) => entries.push((session_id, Err(error))),
            }
        }
        Ok(StoreHistorySourcePage {
            last_scanned,
            entries,
            has_more: page.has_more,
        })
    }
    /// Reads one result per distinct requested ID in order, up to 256 in one snapshot.
    async fn history_sources_by_id(
        &self,
        sessions: Vec<SessionId>,
    ) -> Result<Vec<Result<StoreHistorySource>>> {
        validate_access_selection(&sessions)?;
        let mut out = Vec::with_capacity(sessions.len());
        for session_id in &sessions {
            let entry = match self.header(session_id).await {
                Ok(header) => match self.read_watermarks(session_id).await {
                    Ok(watermarks) => Ok(StoreHistorySource {
                        header,
                        durable_fact_seq: watermarks.durable_fact_seq,
                    }),
                    Err(error) => Err(error),
                },
                Err(error) => Err(error),
            };
            out.push(entry);
        }
        Ok(out)
    }
    /// Lists live Sessions with a current domain revision above one, including late introductions.
    async fn list_edited_domain_sessions(
        &self,
        domain: &str,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<StoreSessionPage> {
        validate_session_read_limit(limit)?;
        let mut cursor = after.cloned();
        let mut found = Vec::new();
        loop {
            let page = self.list_sessions(cursor.as_ref(), limit).await?;
            page.validate(cursor.as_ref(), limit)?;
            for session in page.sessions {
                let states = self
                    .read_domain_states(&session, None, Some(domain))
                    .await?;
                if states
                    .states
                    .iter()
                    .any(|state| state.head.revision.get() > 1)
                {
                    if found.len() == limit {
                        return Ok(StoreSessionPage {
                            sessions: found,
                            has_more: true,
                        });
                    }
                    found.push(session.clone());
                }
                cursor = Some(session);
            }
            if !page.has_more {
                return Ok(StoreSessionPage {
                    sessions: found,
                    has_more: false,
                });
            }
        }
    }
    /// Lists at most `limit` sessions after an exclusive creation-time-descending cursor.
    /// Each row's Header, activity and watermarks share one validated read snapshot.
    /// An edited domain selector requires its current head revision to exceed one.
    async fn list_recent_sessions(
        &self,
        locations: &ExecutionLocations,
        after: Option<&StoreRecentSessionCursor>,
        limit: usize,
        edited_domain: Option<&str>,
    ) -> Result<StoreRecentSessionPage>;
    /// Lists at most `limit` sessions containing at least one open turn after
    /// an exclusive lexical cursor.
    async fn list_open_sessions(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<StoreSessionPage>;
    /// Lists unclaimed waking messages for one exact Agent-tree root.
    async fn list_ready_messages(
        &self,
        root_session_id: &SessionId,
        after: Option<&StoreReadyMessageCursor>,
        limit: usize,
    ) -> Result<StoreReadyMessagePage> {
        let _ = (root_session_id, after);
        validate_session_read_limit(limit)?;
        Err(StoreError::Invalid(
            "this Agent Store does not support durable ready messages".into(),
        ))
    }
    /// Captures inbox control metadata without Header, message bodies or tree reads.
    async fn read_inbox_control_state(
        &self,
        session_id: &SessionId,
        include_pending: bool,
    ) -> Result<StoreInboxControlState> {
        let _ = (session_id, include_pending);
        Err(StoreError::Invalid(
            "this Store does not support inbox control reads".into(),
        ))
    }
    /// Reads one atomic Session and subtree inspection without message bodies.
    async fn inspect_session(&self, session_id: &SessionId) -> Result<StoreSessionInspection> {
        let _ = session_id;
        Err(StoreError::Invalid(
            "this Store does not support Session inspection".into(),
        ))
    }
    /// Checks a validated indexed message identity without reading its payload.
    async fn agent_message_exists(&self, session: &SessionId, message: &MessageId) -> Result<bool> {
        let _ = (session, message);
        Err(StoreError::Invalid(
            "this Store does not support message identity probes".into(),
        ))
    }
    /// Reads one exact indexed message without loading the pending mailbox.
    /// Validates the selected entry against the same snapshot's durable control tail.
    async fn read_agent_message(
        &self,
        session_id: &SessionId,
        message_id: &MessageId,
    ) -> Result<Option<StoreAgentMessage>> {
        Ok(self
            .read_mailbox_selection(session_id, MailboxSelection::Exact(message_id.clone()))
            .await?
            .selected)
    }
    /// Reads the requested message and pending identities at one durable cut.
    async fn read_mailbox_selection(
        &self,
        session_id: &SessionId,
        selection: MailboxSelection,
    ) -> Result<StoreMailboxSelection> {
        let _ = (session_id, selection);
        Err(StoreError::Invalid(
            "this Store does not support mailbox selection".into(),
        ))
    }
    /// Reads a byte-bounded pending payload page at one durable cut.
    async fn read_agent_mailbox(
        &self,
        session_id: &SessionId,
        query: MailboxRead,
    ) -> Result<StoreAgentMailbox> {
        let _ = (session_id, query);
        Err(StoreError::Invalid(
            "this Agent Store does not support indexed mailbox reads".into(),
        ))
    }
    /// Reads indexed pending metadata and exact durable tails atomically, without bodies.
    async fn read_agent_mailbox_summary(
        &self,
        session_id: &SessionId,
    ) -> Result<StoreAgentMailboxSummary> {
        let _ = session_id;
        Err(StoreError::Invalid(
            "this Agent Store does not support mailbox summaries".into(),
        ))
    }
    /// Lists distinct Agent-tree roots which currently contain waking input.
    async fn list_ready_roots(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<StoreSessionPage> {
        let _ = after;
        validate_session_read_limit(limit)?;
        Err(StoreError::Invalid(
            "this Agent Store does not support durable ready-root listing".into(),
        ))
    }
    /// Lists bounded direct children recorded by immutable fork lineage.
    async fn list_agent_children(
        &self,
        parent_session_id: &SessionId,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<StoreAgentChildPage> {
        let _ = (parent_session_id, after);
        validate_session_read_limit(limit)?;
        Err(StoreError::Invalid(
            "this Agent Store does not support durable child listing".into(),
        ))
    }
    /// Atomically returns validated descendant membership and control watermarks.
    /// Verify tree ordering, lineage and activity at the Store boundary, before
    /// the snapshot becomes available to in-process consumers.
    async fn read_agent_subtree_snapshot(
        &self,
        parent_session_id: &SessionId,
    ) -> Result<StoreAgentSubtreeSnapshot> {
        let _ = parent_session_id;
        Err(StoreError::Invalid(
            "this Agent Store does not support descendant control snapshots".into(),
        ))
    }
    /// Reads the single currently active activation projection for one session.
    async fn active_activation(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<StoreActiveActivation>> {
        let _ = session_id;
        Err(StoreError::Invalid(
            "this Agent Store does not support active-activation indexing".into(),
        ))
    }
    /// Counts pending messages and slots reserved for child completions at one cut.
    async fn mailbox_occupancy(&self, session_id: &SessionId) -> Result<usize> {
        let _ = session_id;
        Err(StoreError::Invalid(
            "this Agent Store does not support mailbox occupancy reads".into(),
        ))
    }
    /// Lists sessions whose terminal Turn still waits for descendants.
    async fn list_waiting_activations(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<StoreSessionPage> {
        let _ = after;
        validate_session_read_limit(limit)?;
        Err(StoreError::Invalid(
            "this Agent Store does not support waiting-activation listing".into(),
        ))
    }
    /// Returns the live durable tail for a terminal Turn when the nonempty
    /// suffix after `after_seq` meets either minimum in the same snapshot.
    /// A Store without checkpoint maintenance returns `None`.
    async fn checkpoint_target(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
        after_seq: u64,
        min_facts: u64,
        min_bytes: usize,
    ) -> Result<Option<u64>> {
        let _ = (session_id, turn_id, after_seq, min_facts, min_bytes);
        Ok(None)
    }
    /// Reads one optional opaque Context checkpoint.
    /// The actual worker invokes admission once, after validating the durable
    /// length and before allocating the copied body. Missing caches use no
    /// credit. Capacity refusal is a caller-side resource error, not corruption.
    /// Returned clones and nonempty slices retain the read reservation.
    async fn read_context_checkpoint(
        &self,
        session_id: &SessionId,
        reservation: rsi_api_protocol::ByteAdmission,
    ) -> Result<Option<StoredContextCheckpoint>> {
        let _ = (session_id, reservation);
        Ok(None)
    }
    /// Installs a checkpoint only if the durable tail still matches exactly.
    async fn write_context_checkpoint(&self, write: WriteContextCheckpoint) -> Result<()> {
        write.validate()?;
        Err(StoreError::Invalid(
            "this Agent Store does not support Context checkpoints".into(),
        ))
    }
    /// Consumes the bounded payload for publication and returns its computed identity.
    async fn put_cas(&self, bytes: Vec<u8>) -> Result<PreparedCasObject>;
    /// Checks registry identity and length, retaining ownership without reading bytes.
    /// This lease is not a byte-integrity proof; `read_cas` authenticates new payloads.
    async fn retain_cas(&self, object: &CasObjectRef) -> Result<PreparedCasObject>;
    /// Verifies durable length before worker-owned allocation admission. Returned
    /// clones retain the byte reservation until their last owner is released.
    async fn read_cas(
        &self,
        object: &CasObjectRef,
        admission: rsi_api_protocol::ByteAdmission,
    ) -> Result<rsi_api_protocol::RetainedBytes>;
}

/// Nominal process-local Store contract.
#[derive(Debug)]
pub struct SessionStoreContract;

impl LocalContract for SessionStoreContract {
    const KEY: &'static str = "rsi.agent.store";
    type Service = dyn SessionStore;
}

/// Closed Store failure taxonomy.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum StoreError {
    /// No room remains in the direct independent fork set.
    #[error("independent fork capacity exhausted")]
    Capacity,
    /// A required provider or platform capability is unavailable before Store admission.
    #[error("Agent Store capability unsupported: {0}")]
    Unsupported(String),
    /// Validation or proof retention refused admission; the requested durable mutation
    /// has not been admitted or applied. This is not an uncertain write outcome.
    #[error("Agent Store validation capacity is busy")]
    ValidationBusy,
    /// A message or completion reservation had no free slot. Nothing was committed.
    #[error("Agent mailbox is full")]
    MailboxFull,
    /// Read allocation refused its supplied byte admission before copying.
    /// Only an API Capacity refusal maps here; malformed admission is Invalid.
    #[error("Agent Store read byte capacity exhausted")]
    ReadCapacity,
    /// The first valid record cannot fit this page; no body was materialized.
    #[error("Agent Store read requires {minimum_bytes} encoded bytes")]
    ReadRequiresCapacity {
        /// Exact encoded length of the first record in the requested snapshot.
        minimum_bytes: usize,
    },
    /// A complete domain replacement observed another predecessor revision.
    #[error("domain `{domain}` revision conflict: expected {expected}, actual {actual}")]
    DomainRevisionConflict {
        /// Exact durable domain name.
        domain: String,
        /// Caller-observed predecessor.
        expected: u64,
        /// Current committed predecessor, or zero for absence.
        actual: u64,
    },
    /// A request identity already belongs to a canonical domain commit.
    #[error("domain request identity already committed: {request_id}")]
    DomainRequestConflict {
        /// Exact existing request identity.
        request_id: String,
    },
    /// Malformed or out-of-bounds input.
    #[error("invalid Agent Store input: {0}")]
    Invalid(String),
    /// Session or CAS object is absent.
    #[error("Agent Store object was not found: {0}")]
    NotFound(String),
    /// Turn is absent from an existing session.
    #[error("Agent Store turn `{turn}` was not found in session `{session}`")]
    TurnNotFound {
        /// Exact durable session identity.
        session: String,
        /// Exact durable turn identity.
        turn: String,
    },
    /// Compare-and-append observed a different durable tail.
    #[error("Agent Store conflict: expected sequence {expected}, actual {actual}")]
    Conflict {
        /// Caller-observed sequence.
        expected: u64,
        /// Current durable sequence.
        actual: u64,
    },
    /// Agent-control compare-and-append observed a different durable tail.
    #[error(
        "Agent Store control conflict for session `{session}`: expected sequence {expected}, actual {actual}"
    )]
    ControlConflict {
        /// Exact target session.
        session: String,
        /// Caller-observed control sequence.
        expected: u64,
        /// Current durable control sequence.
        actual: u64,
    },
    /// A required activation no longer owns its session.
    #[error("Agent Store activation guard failed for session `{session}`")]
    ActivationGuardConflict {
        /// Exact guarded session.
        session: String,
    },
    /// A guarded session still has work that prevents settlement.
    #[error("Agent Store session `{session}` is not quiescent")]
    SessionNotQuiescent {
        /// Exact guarded session.
        session: String,
    },
    /// On-disk schema is not the exact supported schema.
    #[error("Agent Store schema mismatch: expected {expected}, actual {actual}")]
    SchemaMismatch {
        /// Exact implementation schema.
        expected: u32,
        /// Observed schema, including zero for an invalid partial layout.
        actual: u32,
    },
    /// Another process holds the Store-root writer lease.
    #[error("Agent Store root already has an active writer")]
    WriterLocked,
    /// Durable bytes violate protocol invariants.
    #[error("Agent Store is corrupt: {0}")]
    Corrupt(String),
    /// Bounded storage I/O failure.
    #[error("Agent Store I/O failed: {0}")]
    Io(String),
}

impl StoreError {
    /// Classifies supplied read admission: only Capacity is a retryable refusal.
    pub fn read_admission(error: rsi_api_protocol::ApiError) -> Self {
        match error {
            rsi_api_protocol::ApiError::Capacity => Self::ReadCapacity,
            error => Self::Invalid(error.to_string()),
        }
    }
}

/// Store result.
pub type Result<T> = std::result::Result<T, StoreError>;

/// Bounded metadata for caller-owned access policy and Session discovery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreSessionAccess {
    /// Exact selected identity.
    pub session_id: SessionId,
    /// Location of the immutable Session workspace.
    pub location: rsi_agent_session_protocol::ExecutionLocation,
    /// Optional caller-interpreted protection scope.
    pub protection: Option<rsi_agent_session_protocol::SessionProtectionScope>,
    /// Whether this Session has yet to start or inherit its first Turn.
    pub before_first_turn: bool,
}
impl StoreSessionAccess {
    /// Derives the access projection from the Header and Fact watermark read together.
    pub fn at(header: &SessionHeader, durable_fact_seq: u64) -> Self {
        Self {
            session_id: header.session_id().clone(),
            location: header.coordinates().location().clone(),
            protection: header.protection().cloned(),
            before_first_turn: header.is_before_first_turn(durable_fact_seq),
        }
    }
}
/// Checks batch selection without changing caller order.
pub fn validate_access_selection(sessions: &[SessionId]) -> Result<()> {
    validate_unique_selection(sessions, "access", MAXIMUM_ACCESS_SESSIONS)
}
/// Maximum number of distinct Sessions in one access read.
pub const MAXIMUM_ACCESS_SESSIONS: usize = 256;

/// Window cursors may repeat a Session. Only the count and window bounds apply.
pub fn validate_history_window_limits(
    count: usize,
    limit: usize,
    maximum_bytes: usize,
) -> Result<()> {
    validate_window_limits(limit, maximum_bytes)?;
    if count > MAXIMUM_ACCESS_SESSIONS {
        return Err(StoreError::Invalid(format!(
            "history window selection must contain at most {MAXIMUM_ACCESS_SESSIONS} Sessions"
        )));
    }
    Ok(())
}

/// Durable activity for one selected Session at the batch's read snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreActivityCut {
    /// Exact selected identity.
    pub session_id: SessionId,
    /// Last durable Fact sequence, including zero for an empty Session.
    pub durable_fact_seq: u64,
    /// Whether any accepted Turn has no durable terminal Fact.
    pub has_open_turn: bool,
}

/// Checks activity-cut admission without changing caller order.
pub fn validate_activity_cut_selection(sessions: &[SessionId]) -> Result<()> {
    validate_unique_selection(sessions, "activity-cut", MAXIMUM_ACTIVITY_SELECTION)
}

fn unique_ids<T: Ord>(ids: impl Iterator<Item = T> + Clone) -> bool {
    if ids.clone().is_sorted_by(|a, b| a < b) {
        return true;
    }
    let mut sorted: Vec<_> = ids.collect();
    sorted.sort_unstable();
    sorted.windows(2).all(|pair| pair[0] != pair[1])
}

fn validate_unique_selection(
    sessions: &[SessionId],
    operation: &str,
    maximum: usize,
) -> Result<()> {
    if sessions.is_empty() || sessions.len() > maximum || !unique_ids(sessions.iter()) {
        return Err(StoreError::Invalid(format!(
            "{operation} selection must contain 1..={maximum} unique Sessions"
        )));
    }
    Ok(())
}

/// Validates one Store read limit.
pub fn validate_read_limit(limit: usize) -> Result<()> {
    if limit == 0 || limit > MAXIMUM_FACTS_PER_READ {
        return Err(StoreError::Invalid(format!(
            "Fact read limit must be within 1..={MAXIMUM_FACTS_PER_READ}"
        )));
    }
    Ok(())
}

/// Selects a Domain read cut within one durable control snapshot.
pub fn select_domain_horizon(tail: u64, horizon: Option<u64>) -> Result<u64> {
    let selected = horizon.unwrap_or(tail);
    if selected > tail {
        return Err(StoreError::Invalid(
            "domain horizon exceeds current control tail".into(),
        ));
    }
    Ok(selected)
}

/// Bounds even full-size Domain snapshots by the Store's control page capacity.
pub fn validate_domain_version_limit(limit: usize) -> Result<()> {
    const MAXIMUM: usize = MAXIMUM_STORE_CONTROL_PAGE_BYTES
        / rsi_agent_session_protocol::MAXIMUM_DOMAIN_BASELINE_BYTES;
    if !(1..=MAXIMUM).contains(&limit) {
        return Err(StoreError::Invalid(format!(
            "domain version count must be within 1..={MAXIMUM}"
        )));
    }
    Ok(())
}

/// Validates ordinary Fact/control page admission before reading durable state.
pub fn validate_page_limits(limit: usize, maximum_bytes: usize) -> Result<()> {
    validate_read_limit(limit)?;
    if maximum_bytes == 0 || maximum_bytes > MAXIMUM_STORE_FACT_PAGE_BYTES {
        return Err(StoreError::Invalid(
            "page byte budget must be within 1..=64 MiB".into(),
        ));
    }
    Ok(())
}

/// Applies the byte limit to a validated record's projected cumulative page size.
/// Returns false for a short page, or `ReadRequiresCapacity` for its first record.
pub fn admit_page_record(projected: usize, maximum: usize, empty: bool) -> Result<bool> {
    if projected <= maximum {
        Ok(true)
    } else if empty {
        Err(StoreError::ReadRequiresCapacity {
            minimum_bytes: projected,
        })
    } else {
        Ok(false)
    }
}

/// Validates one session enumeration limit.
pub fn validate_session_read_limit(limit: usize) -> Result<()> {
    rsi_counters::observe!(Budgets);
    if limit == 0 || limit > MAXIMUM_SESSIONS_PER_READ {
        return Err(StoreError::Invalid(format!(
            "session read limit must be within 1..={MAXIMUM_SESSIONS_PER_READ}"
        )));
    }
    Ok(())
}

/// Mechanical uniqueness coordinate; ordering remains the Kernel's authority.
pub fn store_fact_model_coordinate(
    body: &rsi_agent_session_protocol::SessionFactBody,
) -> Option<(&TurnId, &rsi_agent_session_protocol::EffectId, &'static str)> {
    use rsi_agent_session_protocol::SessionFactBody;
    match body {
        SessionFactBody::ModelIntent {
            turn_id, effect_id, ..
        } => Some((turn_id, effect_id, "model_intent")),
        SessionFactBody::ModelStarted {
            turn_id, effect_id, ..
        } => Some((turn_id, effect_id, "model_started")),
        SessionFactBody::ModelAttemptSettled {
            turn_id, effect_id, ..
        } => Some((turn_id, effect_id, "model_attempt_settled")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    fn page_header(id: super::SessionId) -> super::SessionHeader {
        use rsi_agent_session_protocol::{AgentPresetId, FrozenAgentSettings, SessionHeader};
        SessionHeader::new_local(
            id,
            1,
            "/workspace",
            AgentPresetId::new("test").unwrap(),
            FrozenAgentSettings::new(
                "test",
                "system",
                rsi_ai_protocol::ModelRef::new("test", "test").unwrap(),
                serde_json::from_str(r#""read-only""#).unwrap(),
                false,
            )
            .unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn recent_pages_descend_from_the_requested_cursor_within_the_supplied_limit() {
        use super::{SessionId, StoreRecentSession, StoreRecentSessionPage};
        let row = |id: &str| StoreRecentSession {
            prompt_title: None,
            working_directory: None,
            header: page_header(SessionId::new(id).unwrap()),
            last_activity_ms: 1,
            durable_fact_seq: 0,
            durable_control_seq: 0,
        };
        let mut page = StoreRecentSessionPage {
            sessions: vec![row("b"), row("a")],
            has_more: true,
        };
        let cut = row("c").cursor();
        page.validate(Some(&cut), 2).unwrap();
        assert!(page.validate(Some(&page.sessions[0].cursor()), 2).is_err());
        assert!(page.validate(Some(&cut), 1).is_err());
        page.sessions.reverse();
        assert!(page.validate(None, 2).is_err());
        page.sessions.clear();
        assert!(page.validate(None, 2).is_err());
        page.has_more = false;
        page.validate(Some(&cut), 2).unwrap();
    }

    #[test]
    fn history_scan_advances_across_blanks_and_checks_errors_and_header_identity() {
        use super::{SessionId, StoreError, StoreHistorySource, StoreHistorySourcePage};

        let [a, b, c, d] = ["a", "b", "c", "d"].map(|id| SessionId::new(id).unwrap());
        let mut page = StoreHistorySourcePage {
            last_scanned: None,
            entries: vec![],
            has_more: false,
        };
        page.validate(Some(&a), 2).unwrap();
        page.has_more = true;
        assert!(page.validate(Some(&a), 2).is_err());
        page.last_scanned = Some(c.clone());
        page.validate(Some(&a), 2).unwrap();
        assert!(page.validate(Some(&c), 2).is_err());
        let header = page_header(b.clone());
        page.entries.push((
            b.clone(),
            Ok(StoreHistorySource {
                header,
                durable_fact_seq: 1,
            }),
        ));
        page.validate(Some(&a), 2).unwrap();
        assert!(page.validate(Some(&a), 1).is_err());
        assert!(page.validate(Some(&b), 2).is_err());
        page.entries[0].0 = c.clone();
        assert!(page.validate(Some(&a), 2).is_err());
        page.entries[0].0 = b.clone();
        page.entries
            .push((d, Err(StoreError::Io("unavailable".into()))));
        assert!(page.validate(Some(&a), 3).is_err());
        page.entries[1].0 = b;
        assert!(page.validate(Some(&a), 3).is_err());
        page.entries[1].0 = c;
        page.validate(Some(&a), 2).unwrap();
        assert!(page.validate(Some(&a), 1).is_err());
        page.has_more = false;
        page.last_scanned = None;
        assert!(page.validate(Some(&a), 2).is_err());
    }

    #[test]
    fn session_pages_bind_the_requested_cursor_and_count() {
        use super::{SessionId, StoreSessionPage};
        let [a, b, c] = ["a", "b", "c"].map(|id| SessionId::new(id).unwrap());
        let mut page = StoreSessionPage::from_lookahead(vec![b.clone(), c.clone()], 1);
        page.validate(Some(&a), 1).unwrap();
        assert!(page.has_more);
        assert!(page.validate(Some(&b), 1).is_err());
        page.sessions.push(c);
        assert!(page.validate(Some(&a), 1).is_err());
        page.validate(Some(&a), 2).unwrap();
        page.sessions.reverse();
        assert!(page.validate(None, 2).is_err());
        page.sessions.clear();
        assert!(page.validate(None, 2).is_err());
        page.has_more = false;
        page.validate(Some(&b), 2).unwrap();
    }

    #[test]
    fn ready_page_must_advance_the_requested_cursor_and_each_returned_row() {
        use super::{StoreReadyMessage, StoreReadyMessagePage};
        use rsi_agent_session_protocol::{
            AgentMessageSourceKind, MessageId, MessageTarget, SessionId,
        };

        let message = StoreReadyMessage {
            session_id: SessionId::new("child-b").unwrap(),
            message_id: MessageId::new("notice").unwrap(),
            source_kind: AgentMessageSourceKind::Completion,
            timestamp_ms: 9,
            control_seq: 3,
            target: MessageTarget::NextTurn,
        };
        let mut after = message.cursor();
        let mut page = StoreReadyMessagePage {
            messages: vec![message],
            has_more: false,
        };
        assert!(page.validate(Some(&after)).is_err());
        after.session_id = SessionId::new("child-a").unwrap();
        page.validate(Some(&after)).unwrap();
        page.messages.push(page.messages[0].clone());
        assert!(page.validate(None).is_err());
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "One atomic receipt fixture checks all independently tampered input and digest bindings"
    )]
    fn command_receipt_requires_exact_same_append_inputs_and_digest() {
        use rsi_agent_session_protocol::*;
        let invocation = SessionCommandInvocation {
            command: ContributionId::new("fixture.command").unwrap(),
            request_id: DomainRequestId::new("command-input").unwrap(),
            expected_revision: CommandRevision::Durable { control_seq: 0 },
            arguments: CommandArguments::new(true.into()).unwrap(),
        };
        let source = CommandMessageSource {
            command: invocation.command.clone(),
            request_id: invocation.request_id.clone(),
            invocation_sha256: invocation.digest().unwrap(),
            ordinal: 0,
            attribution: None,
        };
        let input = CommandMessage {
            delivery: MessageDelivery::NextStep,
            message: AgentMessage {
                message_id: source.message_id().unwrap(),
                source: AgentMessageSource::Command { source },
                content: vec![AgentMessageContent::Text {
                    text: "Mode changed".into(),
                }],
                options: MessageOptions::default(),
            }
            .into(),
        };
        let commit = DomainStateCommit::new_with_command_inputs(
            Some(invocation.request_id.clone()),
            DomainMutationSource::Command { invocation },
            vec![
                DomainStateUpdate::new(
                    DomainRevision::new(1),
                    DomainSnapshot::new(
                        DomainIdentity::new("fixture.state", 1).unwrap(),
                        DomainStateValue::new(true.into()).unwrap(),
                    ),
                )
                .unwrap(),
            ],
            vec![input.clone()],
        )
        .unwrap();
        let mut wire = serde_json::to_value(&commit).unwrap();
        wire["command_inputs"][0]["message"]["content"][0]["text"] = "Substituted".into();
        assert!(serde_json::from_value::<DomainStateCommit>(wire).is_err());
        let control = AgentControlRecord::new(
            1,
            1,
            AgentControlRecordBody::DomainStateCommitted { commit },
        )
        .unwrap();
        let accepted = AgentControlRecord::new(
            2,
            1,
            AgentControlRecordBody::MessageAccepted {
                message: (*input.message).clone(),
                delivery: input.delivery,
                bound_turn_id: None,
                root_session_id: SessionId::new("session").unwrap(),
                target: MessageTarget::NextStep,
                wake_required: false,
            },
        )
        .unwrap();
        let mut append = AtomicSessionAppend {
            session_id: SessionId::new("session").unwrap(),
            expected_fact_seq: 0,
            expected_control_seq: 0,
            header: None,
            facts: vec![],
            controls: vec![control.clone(), accepted.clone()],
        };
        append.validate().unwrap();
        append.controls.pop();
        assert!(
            append
                .validate_domain_commits()
                .unwrap_err()
                .to_string()
                .contains("missing")
        );
        append.controls = vec![accepted.clone()];
        assert!(
            append
                .validate_domain_commits()
                .unwrap_err()
                .to_string()
                .contains("same-append")
        );
        let mut message = std::sync::Arc::unwrap_or_clone(input.message);
        message.content = vec![AgentMessageContent::Text {
            text: "Substituted".into(),
        }];
        append.controls = vec![
            control,
            AgentControlRecord::new(
                2,
                1,
                AgentControlRecordBody::MessageAccepted {
                    message,
                    delivery: input.delivery,
                    bound_turn_id: None,
                    root_session_id: SessionId::new("session").unwrap(),
                    target: MessageTarget::NextStep,
                    wake_required: false,
                },
            )
            .unwrap(),
        ];
        assert!(
            append
                .validate_domain_commits()
                .unwrap_err()
                .to_string()
                .contains("differs")
        );
    }

    #[test]
    fn promotion_policy_covers_every_ingress_class_and_bound_steer() {
        use rsi_agent_session_protocol::{AgentMessageSourceKind as Kind, MessageDelivery, TurnId};
        let turn = TurnId::new("active").unwrap();
        for (source, delivery, bound, expected) in [
            (Kind::Human, MessageDelivery::NextTurn, false, false),
            (Kind::Human, MessageDelivery::NextStep, true, false),
            (Kind::Human, MessageDelivery::Steer, false, false),
            (Kind::Human, MessageDelivery::Steer, true, true),
            (Kind::Continuation, MessageDelivery::NextStep, false, false),
            (Kind::Agent, MessageDelivery::NextStep, false, false),
            (Kind::Completion, MessageDelivery::NextStep, false, true),
        ] {
            assert_eq!(
                super::message_permits_promotion(source, delivery, bound.then_some(&turn)),
                expected
            );
        }
    }

    use super::*;
    use rsi_agent_session_protocol::{AgentMessageContent, MessageOptions};

    #[test]
    fn batch_selection_errors_identify_the_operation_and_bound() {
        for (validate, operation, maximum) in [
            (
                validate_access_selection as fn(&[SessionId]) -> Result<()>,
                "access",
                256,
            ),
            (validate_activity_cut_selection, "activity-cut", 64),
        ] {
            let sessions: Vec<_> = (0..=maximum)
                .map(|index| SessionId::new(format!("selection-{index}")).unwrap())
                .collect();
            let duplicate = [sessions[0].clone(), sessions[0].clone()];
            for invalid in [&[][..], &duplicate, &sessions] {
                assert_eq!(
                    validate(invalid),
                    Err(StoreError::Invalid(format!(
                        "{operation} selection must contain 1..={maximum} unique Sessions"
                    )))
                );
            }
            assert_eq!(validate(&sessions[..maximum]), Ok(()));
            let mut ordered = sessions[..maximum].to_vec();
            ordered.sort_unstable();
            assert_eq!(validate(&ordered), Ok(()));
            ordered.reverse();
            assert_eq!(validate(&ordered), Ok(()));
            ordered[0] = ordered[maximum - 1].clone();
            assert!(validate(&ordered).is_err());
        }
    }

    fn cancellation_fact(sequence: u64) -> SessionFact {
        SessionFact::new(
            sequence,
            sequence,
            SessionFactBody::CancelRequested {
                turn_id: TurnId::new("turn-backward-page").unwrap(),
                reason: None,
            },
        )
        .unwrap()
    }

    #[test]
    fn activation_guards_and_mailbox_groups_reject_nonadjacent_duplicates() {
        let guard = |id: &str| AgentActivationGuard {
            session_id: SessionId::new(id).unwrap(),
            activation_id: ActivationId::new("active").unwrap(),
        };
        let mut commit = AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: SessionId::new("a").unwrap(),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                header: None,
                facts: vec![Arc::new(cancellation_fact(1))],
                controls: vec![],
            }],
            required_active_activations: vec![guard("b"), guard("a")],
            quiescent_descendants_of: None,
        };
        commit.validate().unwrap();
        commit.required_active_activations.push(guard("b"));
        assert!(matches!(commit.validate(), Err(StoreError::Invalid(_))));

        let [a, b, c] = ["a", "b", "c"].map(|id| MessageId::new(id).unwrap());
        let mut mailbox = StoreAgentMailboxSummary {
            pending_count: 3,
            pending_promotable_message_ids: vec![c.clone(), a],
            pending_continuation_ids: vec![b],
            ..Default::default()
        };
        mailbox.validate().unwrap();
        mailbox.pending_continuation_ids[0] = c;
        assert!(matches!(mailbox.validate(), Err(StoreError::Corrupt(_))));
    }

    #[test]
    fn append_batch_rejects_an_empty_fact_suffix() {
        let batch = AppendBatch {
            session_id: SessionId::new("session-empty-append").unwrap(),
            expected_seq: 0,
            header: None,
            facts: Vec::new(),
        };

        assert_eq!(
            batch.validate(),
            Err(StoreError::Invalid(format!(
                "Store append must contain 1..={MAXIMUM_STORE_BATCH_FACTS} Facts"
            )))
        );
    }

    #[test]
    fn backward_page_must_end_immediately_before_its_cursor() {
        let skipped_suffix = StoreBackwardFactPage {
            durable_control_seq: 0,
            before_seq: 8,
            facts: vec![cancellation_fact(4), cancellation_fact(5)],
            durable_seq: 8,
            has_more: true,
        };
        assert!(matches!(
            skipped_suffix.validate(),
            Err(StoreError::Corrupt(message)) if message.contains("cursor")
        ));

        let impossible_empty_page = StoreBackwardFactPage {
            durable_control_seq: 0,
            before_seq: 8,
            facts: Vec::new(),
            durable_seq: 8,
            has_more: false,
        };
        assert!(matches!(
            impossible_empty_page.validate(),
            Err(StoreError::Corrupt(message)) if message.contains("cursor")
        ));
    }

    fn terminal_fact() -> Arc<SessionFact> {
        Arc::new(
            SessionFact::new(
                2,
                2,
                SessionFactBody::TurnTerminal {
                    turn_id: TurnId::new("terminal-correlation").unwrap(),
                    outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
                    result: None,
                },
            )
            .unwrap(),
        )
    }

    #[test]
    fn fact_only_terminal_append_is_rejected_before_store_mutation() {
        let append = AppendBatch {
            session_id: SessionId::new("terminal-correlation").unwrap(),
            expected_seq: 1,
            header: None,
            facts: vec![terminal_fact()],
        };
        assert!(
            append.validate().is_err(),
            "Fact-only terminal has no canonical control horizon"
        );
    }

    #[test]
    fn atomic_terminal_without_its_boundary_marker_is_rejected() {
        let commit = AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: SessionId::new("terminal-correlation").unwrap(),
                expected_fact_seq: 1,
                expected_control_seq: 0,
                header: None,
                facts: vec![terminal_fact()],
                controls: Vec::new(),
            }],
            required_active_activations: Vec::new(),
            quiescent_descendants_of: None,
        };
        assert!(
            commit.validate().is_err(),
            "terminal commit has no canonical control horizon"
        );
    }

    #[test]
    fn terminal_correlation_requires_one_exact_final_control_in_the_same_session() {
        use rsi_agent_session_protocol::AgentControlRecordBody;
        let marker = |seq, turn: &str, terminal_fact_seq| {
            AgentControlRecord::new(
                seq,
                2,
                AgentControlRecordBody::TurnBoundaryRecorded {
                    turn_id: TurnId::new(turn).unwrap(),
                    terminal_fact_seq,
                },
            )
            .unwrap()
        };
        let valid = AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: SessionId::new("terminal-correlation").unwrap(),
                expected_fact_seq: 1,
                expected_control_seq: 0,
                header: None,
                facts: vec![terminal_fact()],
                controls: vec![marker(1, "terminal-correlation", 2)],
            }],
            required_active_activations: Vec::new(),
            quiescent_descendants_of: None,
        };
        valid.validate().unwrap();
        for controls in [
            vec![marker(1, "wrong-turn", 2)],
            vec![marker(1, "terminal-correlation", 1)],
            vec![
                marker(1, "terminal-correlation", 2),
                marker(2, "terminal-correlation", 2),
            ],
            vec![
                marker(1, "terminal-correlation", 2),
                AgentControlRecord::new(
                    2,
                    2,
                    AgentControlRecordBody::promoted(MessageId::new("later").unwrap()),
                )
                .unwrap(),
            ],
        ] {
            let mut invalid = valid.clone();
            invalid.sessions[0].controls = controls;
            assert!(matches!(invalid.validate(), Err(StoreError::Invalid(_))));
        }
        let mut orphan = valid.clone();
        orphan.sessions[0].facts.clear();
        assert!(orphan.validate().is_err());
        let mut other_session = valid.clone();
        other_session.sessions[0].controls.clear();
        other_session.sessions.push(AtomicSessionAppend {
            session_id: SessionId::new("other").unwrap(),
            expected_fact_seq: 0,
            expected_control_seq: 0,
            header: None,
            facts: Vec::new(),
            controls: valid.sessions[0].controls.clone(),
        });
        assert!(other_session.validate().is_err());
        let mut two_terminals = valid;
        two_terminals.sessions[0].facts.push(Arc::new(
            SessionFact::new(
                3,
                3,
                SessionFactBody::TurnTerminal {
                    turn_id: TurnId::new("second").unwrap(),
                    outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
                    result: None,
                },
            )
            .unwrap(),
        ));
        assert!(two_terminals.validate().is_err());
    }

    #[test]
    fn inspection_charges_exact_message_bytes_without_the_control_envelope() {
        use rsi_agent_session_protocol::{AgentControlRecordBody, AgentMessageSource};
        let message = AgentMessage {
            message_id: MessageId::new("pending").unwrap(),
            source: AgentMessageSource::Human { attribution: None },
            content: vec![AgentMessageContent::Text {
                text: "猫\\\"\n".into(),
            }],
            options: MessageOptions::default(),
        };
        let bytes = serde_json::to_vec(&message).unwrap().len();
        let acceptance = AgentControlRecord::new(
            1,
            1,
            AgentControlRecordBody::MessageAccepted {
                message,
                root_session_id: SessionId::new("root").unwrap(),
                delivery: MessageDelivery::NextStep,
                bound_turn_id: None,
                target: MessageTarget::NextStep,
                wake_required: false,
            },
        )
        .unwrap();
        let pending = StoreAgentMessage::from_acceptance(acceptance, None).unwrap();
        let mut exact = bytes;
        assert!(pending.take_page_bytes(&mut exact).unwrap());
        assert_eq!(exact, 0);
        let mut short = bytes - 1;
        assert!(!pending.take_page_bytes(&mut short).unwrap());
        assert_eq!(short, 0);
    }

    #[test]
    fn control_page_rejects_an_aggregate_larger_than_the_read_budget() {
        let records = (1_u64..=65)
            .map(|sequence| {
                AgentControlRecord::new(
                    sequence,
                    sequence,
                    rsi_agent_session_protocol::AgentControlRecordBody::MessageAccepted {
                        message: AgentMessage {
                            message_id: MessageId::new(format!("large-control-{sequence}"))
                                .unwrap(),
                            source: rsi_agent_session_protocol::AgentMessageSource::Human {
                                attribution: None,
                            },
                            content: vec![AgentMessageContent::Text {
                                text: "x"
                                    .repeat(rsi_agent_session_protocol::MAXIMUM_TURN_TEXT_BYTES),
                            }],
                            options: MessageOptions::default(),
                        },
                        root_session_id: SessionId::new("large-control-root").unwrap(),
                        delivery: MessageDelivery::NextStep,
                        bound_turn_id: None,
                        target: MessageTarget::NextStep,
                        wake_required: false,
                    },
                )
                .unwrap()
            })
            .collect();
        let page = StoreControlPage {
            after_seq: 0,
            records,
            fact_cursors: vec![0; 65],
            durable_fact_seq: 0,
            durable_seq: 65,
        };

        assert!(matches!(
            page.validate(),
            Err(StoreError::Corrupt(message)) if message.contains("control page exceeds")
        ));
    }
    #[test]
    fn indexed_activation_membership_matches_lineage_at_the_tree_bound() {
        use rsi_agent_session_protocol::ExecutionOwner;
        let status = |name: &str| StoreAgentSessionStatus {
            inbox_paused: false,
            session_id: SessionId::new(name).unwrap(),
            durable_control_seq: 0,
            last_settled_control_seq: 0,
            has_open_turn: false,
            has_active_activation: false,
            has_waking_message: false,
        };
        let mut tree = StoreAgentSubtreeSnapshot {
            session: status("root"),
            descendants: vec![],
        };
        for group in 0..85 {
            let mut parent = tree.session.session_id.clone();
            for depth in 1_usize..=3 {
                let name = format!("node-{:03}", group * 3 + 4 - depth);
                let execution_owner = if (group % 3 == 0 && depth == 2)
                    || (group % 3 == 1 && depth == 1)
                    || (group % 3 == 2 && depth == 3)
                {
                    ExecutionOwner::Plugin {
                        session_id: parent.clone(),
                        plugin: "@example/reviewer".into(),
                        tool: None,
                    }
                } else {
                    ExecutionOwner::TurnActivation {
                        session_id: parent.clone(),
                        turn_id: TurnId::new("turn").unwrap(),
                    }
                };
                let mut path = vec![u16::try_from(group + 1).unwrap()];
                path.resize(depth, 1);
                tree.descendants.push(StoreAgentDescendantStatus {
                    execution_owner,
                    status: status(&name),
                    parent_session_id: parent,
                    path: AgentPath::new(path).unwrap(),
                    task_name: name.clone(),
                });
                parent = SessionId::new(name).unwrap();
            }
        }
        tree.descendants
            .sort_by(|a, b| a.status.session_id.cmp(&b.status.session_id));
        tree.validate().unwrap();
        for child in &tree.descendants {
            let group = usize::from(child.path.segments()[0]) - 1;
            let expected = match group % 3 {
                0 => child.path.depth() == 1,
                1 => false,
                _ => child.path.depth() < 3,
            };
            assert_eq!(
                tree.activation_owns(child),
                expected,
                "{}",
                child.status.session_id
            );
        }
        assert_eq!(tree.status(&tree.session.session_id), Some(&tree.session));
        for child in &tree.descendants {
            assert_eq!(tree.descendant(&child.status.session_id), Some(child));
        }
        // The deepest node sorts before its own ancestors.
        for parent in ["node-001", "node-002", "absent"] {
            let head = &mut tree.descendants[2];
            head.parent_session_id = SessionId::new(parent).unwrap();
            head.execution_owner = ExecutionOwner::TurnActivation {
                session_id: head.parent_session_id.clone(),
                turn_id: TurnId::new("turn").unwrap(),
            };
            let Err(StoreError::Corrupt(message)) = tree.validate() else {
                panic!("invalid lineage accepted")
            };
            assert!(message.contains(if parent == "absent" {
                "missing"
            } else {
                "cycle"
            }));
        }
    }
}
