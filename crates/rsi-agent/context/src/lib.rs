//! Incremental Fact-to-Language projection with complete-turn compaction.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

mod budget;
mod builder;
pub use budget::{ContextBudget, ContextBudgetContract, ContextBudgetFactory, ContextCredit};
mod compaction;
mod outcomes;
mod pruning;
pub use compaction::PlannedCompaction;
mod default_provider;
mod emission;
mod turn_key;
use turn_key::TurnKey;

mod input;
/// Borrowed review evidence from durable Facts.
pub mod review;
mod tool_context;
pub use builder::{
    ContextBuilderIdentity, ContextInit, ContextPage, ContextPreparation, ContextPreparationError,
    ModelContextBuilder, ModelContextBuilderContract, ModelContextCursor, ModelContextState,
    RawContextPressure,
};
pub use default_provider::{DefaultContextBuilder, DefaultContextBuilderFactory};

use rsi_agent_session_protocol::{
    AgentMessageContent, EffectId, InputMessageSource, SessionFact, SessionFactBody, SessionHeader,
    StepPrompt, TurnId,
};
#[cfg(test)]
use rsi_ai_protocol::LanguageRequest;
use rsi_ai_protocol::{
    ContentBlock, LanguageAssemblyError, LanguageRequestOptions, Message, MessageContent,
};
use rsi_media_protocol::{MediaDescriptor, MediaKind};
use rsi_tools_protocol::{ToolContent, ToolResult};
use serde::{Deserialize, Serialize};
use std::borrow::{Borrow, Cow};
use std::collections::BTreeMap;
#[cfg(test)]
use std::sync::Arc;
use thiserror::Error;

/// Default maximum projected Language messages.
pub const DEFAULT_CONTEXT_MESSAGES: usize = 256;
/// Default maximum canonical encoded message bytes.
pub const DEFAULT_CONTEXT_BYTES: usize = 8 * 1024 * 1024;
/// Absolute projected message bound.
pub const MAXIMUM_CONTEXT_MESSAGES: usize = 4_096;
/// Absolute projected byte bound.
pub const MAXIMUM_CONTEXT_BYTES: usize = 32 * 1024 * 1024;
/// Maximum encoded Context-owned checkpoint bytes.
pub const MAXIMUM_CONTEXT_CHECKPOINT_BYTES: usize =
    rsi_agent_session_protocol::MAXIMUM_CONTEXT_CHECKPOINT_BYTES;
const CONTEXT_CHECKPOINT_VERSION: u32 = 28;

/// Explicit compaction limits.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextLimits {
    /// Maximum projected messages including system guidance.
    pub max_messages: usize,
    /// Maximum canonical encoded message bytes.
    pub max_bytes: usize,
}

impl ContextLimits {
    /// Creates bounded nonzero limits.
    pub fn new(max_messages: usize, max_bytes: usize) -> Result<Self> {
        if max_messages == 0
            || max_messages > MAXIMUM_CONTEXT_MESSAGES
            || max_bytes == 0
            || max_bytes > MAXIMUM_CONTEXT_BYTES
        {
            return Err(ContextError::Invalid(
                "context limits are zero or exceed the absolute bounds".into(),
            ));
        }
        Ok(Self {
            max_messages,
            max_bytes,
        })
    }
}

impl Default for ContextLimits {
    fn default() -> Self {
        Self {
            max_messages: DEFAULT_CONTEXT_MESSAGES,
            max_bytes: DEFAULT_CONTEXT_BYTES,
        }
    }
}

/// Complete bounded projection for one model call.
#[derive(Debug)]
#[cfg(test)]
struct ModelContext {
    _credit: Arc<ContextCredit>,
    messages: Vec<Message>,
    /// Highest applied Fact sequence.
    pub through_seq: u64,
}

#[cfg(test)]
struct ProjectedMessages {
    messages: Vec<Message>,
    #[cfg(test)]
    encoded_bytes: usize,
}

#[cfg(test)]
impl PartialEq for ModelContext {
    fn eq(&self, other: &Self) -> bool {
        self.messages == other.messages && self.through_seq == other.through_seq
    }
}

#[cfg(test)]
impl ModelContext {
    /// Borrows provider-neutral ordered messages without separating their admission.
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }
}

#[derive(Debug, Default, PartialEq)]
enum AccountingImpact {
    #[default]
    Turns,
    GlobalOnly,
    Usage,
    Full,
}

/// Incremental fold over one immutable session header and its Facts.
#[derive(Debug)]
struct ContextFold {
    header: SessionHeader,
    budget: ContextBudget,
    credit: ContextCredit,
    header_weight: usize,
    metadata_bytes: usize,
    global_metadata_bytes: usize,
    global_weights: [usize; 3],
    accounting_impact: AccountingImpact,
    semantic: Option<compaction::SemanticState>,
    system_message: Option<Message>,
    system_message_bytes: usize,
    step_prompt: rsi_agent_session_protocol::StepPrompt,
    step_prompt_bytes: usize,
    through_seq: u64,
    seed_through_seq: u64,
    seed_source: Option<(SessionHeader, ContextCredit)>,
    seed_sources: usize,
    checkpointable_prefix: bool,
    retention_limits: ContextLimits,
    turns: Vec<ProjectedTurn>,
    turn_index: BTreeMap<TurnKey, usize>,
    pending_models: BTreeMap<EffectId, PendingModel>,
    warned_routes: std::cell::RefCell<std::collections::BTreeSet<rsi_ai_protocol::ModelRef>>,
    retained_messages: usize,
    retained_message_bytes: usize,
    ingesting_source: Option<rsi_agent_session_protocol::SessionId>,
    #[cfg(test)]
    metadata_recounts: usize,
}

#[derive(Debug, Serialize)]
struct ProjectedTurn {
    id: TurnKey,
    #[serde(skip_serializing_if = "Option::is_none")]
    runtime_context: Option<usize>,
    context_input_times: BTreeMap<rsi_agent_session_protocol::ContributionId, std::num::NonZeroU64>,
    claimed: Vec<SessionFact>,
    #[serde(skip)]
    claimed_bytes: usize,
    #[serde(skip)]
    metadata_bytes: usize,
    messages: Vec<Message>,
    message_bytes: usize,
    terminal: bool,
    batches: outcomes::Batches,
}

#[derive(Clone, Copy, Debug)]
enum SummaryView {
    Ineligible,
    Verified,
    Recheck,
}

#[derive(Debug)]
struct PendingModel {
    binding_bytes: usize,
    purpose: rsi_agent_session_protocol::ModelPurpose,
    summary_view: SummaryView,
    model: rsi_ai_protocol::ModelRef,
    turn_id: Option<TurnId>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ContextCheckpointPayload {
    step_prompt: rsi_agent_session_protocol::StepPrompt,
    version: u32,
    through_seq: u64,
    turns: Vec<CheckpointTurn>,
    semantic: compaction::SemanticState,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckpointTurn {
    id: TurnKey,
    runtime_context: Option<usize>,
    #[serde(default)]
    context_input_times: BTreeMap<rsi_agent_session_protocol::ContributionId, std::num::NonZeroU64>,
    #[serde(default)]
    claimed: Vec<SessionFact>,
    messages: Vec<Message>,
    terminal: bool,
    #[serde(default)]
    batches: outcomes::Batches,
}

#[derive(Debug, Serialize)]
#[serde(deny_unknown_fields)]
struct ContextCheckpointPayloadRef<'a> {
    step_prompt: &'a rsi_agent_session_protocol::StepPrompt,
    version: u32,
    through_seq: u64,
    turns: Vec<CheckpointTurnRef<'a>>,
    semantic: &'a compaction::SemanticState,
}

#[derive(Debug, Serialize)]
#[serde(deny_unknown_fields)]
struct CheckpointTurnRef<'a> {
    id: &'a TurnKey,
    #[serde(skip_serializing_if = "Option::is_none")]
    runtime_context: Option<usize>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    context_input_times:
        &'a BTreeMap<rsi_agent_session_protocol::ContributionId, std::num::NonZeroU64>,
    #[serde(skip_serializing_if = "<[SessionFact]>::is_empty")]
    claimed: &'a [SessionFact],
    messages: &'a [Message],
    terminal: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    batches: &'a outcomes::Batches,
}

fn assembled_system(
    header: &SessionHeader,
    prompt: &rsi_agent_session_protocol::StepPrompt,
) -> Result<(Option<Message>, usize)> {
    let mut instructions = String::new();
    if matches!(
        prompt,
        rsi_agent_session_protocol::StepPrompt::AppendToHeader { .. }
    ) {
        instructions.push_str(header.settings().system_prompt());
        if let Some(persona) = header
            .delegation_policy()
            .and_then(|policy| policy.persona())
        {
            if !instructions.is_empty() {
                instructions.push_str("\n\n");
            }
            instructions.push_str(persona);
        }
    }
    for section in prompt.sections() {
        if !instructions.is_empty() {
            instructions.push_str("\n\n");
        }
        instructions.push_str(&section.text);
    }
    let mut system_message = if instructions.is_empty() {
        None
    } else {
        Some(
            Message::system_text(instructions)
                .map_err(|error| ContextError::Invalid(error.to_string()))?,
        )
    };
    let system_message_bytes = system_message
        .as_mut()
        .map(measure_retained)
        .transpose()?
        .unwrap_or(0);
    Ok((system_message, system_message_bytes))
}

impl ContextFold {
    fn source_session(&self) -> &rsi_agent_session_protocol::SessionId {
        self.ingesting_source
            .as_ref()
            .unwrap_or_else(|| self.header.session_id())
    }

    fn turn_key(&self, turn: &TurnId) -> TurnKey {
        TurnKey::new(self.source_session(), turn)
    }
    /// Starts an empty projection for one immutable session.
    #[cfg(test)]
    fn new(header: SessionHeader, budget: ContextBudget) -> Result<Self> {
        Self::with_limits(header, ContextLimits::default(), budget)
    }

    fn for_builder(
        header: SessionHeader,
        limits: ContextLimits,
        budget: ContextBudget,
        identity: &ContextBuilderIdentity,
    ) -> Result<Self> {
        let mut fold = Self::with_semantic(
            header,
            limits,
            budget,
            compaction::SemanticState::new(identity),
        )?;
        fold.reaccount()?;
        Ok(fold)
    }

    fn with_semantic(
        header: SessionHeader,
        limits: ContextLimits,
        budget: ContextBudget,
        semantic: compaction::SemanticState,
    ) -> Result<Self> {
        ContextLimits::new(limits.max_messages, limits.max_bytes)?;
        // Admit the shared Header and room to assemble its system message.
        let header_weight = header.encoded_len();
        let credit = budget.reserve(2 * header_weight)?;
        let (system_message, system_message_bytes) =
            assembled_system(&header, &StepPrompt::default())?;
        let seed_through_seq = header
            .history_origin()
            .map_or(0, |origin| origin.resolved_after_seq);
        Ok(Self {
            header,
            budget,
            credit,
            header_weight,
            metadata_bytes: 0,
            global_metadata_bytes: 0,
            global_weights: [0; 3],
            accounting_impact: AccountingImpact::Turns,
            semantic: Some(semantic),
            system_message,
            system_message_bytes,
            step_prompt: StepPrompt::default(),
            step_prompt_bytes: 0,
            through_seq: 0,
            seed_through_seq,
            seed_source: None,
            seed_sources: 0,
            checkpointable_prefix: true,
            retention_limits: limits,
            turns: Vec::new(),
            turn_index: BTreeMap::new(),
            pending_models: BTreeMap::new(),
            warned_routes: std::cell::RefCell::default(),
            retained_messages: 0,
            retained_message_bytes: 0,
            ingesting_source: None,
            #[cfg(test)]
            metadata_recounts: 0,
        })
    }

    /// Starts the bounded semantic projection.
    #[cfg(test)]
    pub fn with_limits(
        header: SessionHeader,
        limits: ContextLimits,
        budget: ContextBudget,
    ) -> Result<Self> {
        Self::for_builder(
            header,
            limits,
            budget,
            DefaultContextBuilder::default().identity(),
        )
    }

    fn retained_weight(&self) -> Result<usize> {
        // Message canonical sizes are established at their insertion boundary. Counting
        // them again on every Fact would rescan the complete retained text quadratically.
        let mut size = self
            .header_weight
            .checked_add(self.metadata_bytes)
            .and_then(|n| n.checked_add(self.global_metadata_bytes))
            .ok_or(ContextError::Capacity)?
            .checked_add(self.system_message_bytes)
            .and_then(|n| n.checked_add(self.step_prompt_bytes))
            .and_then(|n| n.checked_add(self.retained_message_bytes))
            .ok_or(ContextError::Capacity)?;
        for pending in self.pending_models.values() {
            size = size
                .checked_add(pending.binding_bytes)
                .ok_or(ContextError::Capacity)?;
        }
        Ok(size)
    }
    fn reaccount(&mut self) -> Result<()> {
        self.metadata_bytes = 0;
        self.global_weights = self.semantic().global_weights()?;
        self.global_metadata_bytes = self.global_weight()?;
        #[cfg(test)]
        assert_eq!(
            self.global_metadata_bytes,
            self.semantic().measured_global_weight()?
        );
        for index in 0..self.turns.len() {
            let bytes = self.turn_metadata_weight(index)?;
            self.metadata_bytes = self
                .metadata_bytes
                .checked_add(bytes)
                .ok_or(ContextError::Capacity)?;
            self.turns[index].metadata_bytes = bytes;
        }
        self.credit.resize(self.retained_weight()?)
    }
    fn global_weight(&self) -> Result<usize> {
        // JSON tuple framing: brackets plus two separators.
        self.global_weights.iter().try_fold(4usize, |sum, weight| {
            sum.checked_add(*weight).ok_or(ContextError::Capacity)
        })
    }
    fn turn_metadata_weight(&mut self, index: usize) -> Result<usize> {
        #[cfg(test)]
        {
            self.metadata_recounts += 1;
        }
        let semantic = self.semantic().turn_weight(&self.turns[index].id)?;
        let turn = &mut self.turns[index];
        let identity = 5 * turn.id.encoded_len();
        budget::weight(&(turn.terminal, usize::MAX, &turn.context_input_times))?
            .checked_add(turn.batches.weight()?)
            .and_then(|bytes| bytes.checked_add(turn.claimed_bytes))
            .and_then(|bytes| bytes.checked_add(1))
            .ok_or(ContextError::Capacity)?
            .checked_add(identity)
            .and_then(|n| n.checked_add(semantic))
            .ok_or(ContextError::Capacity)
    }
    pub(crate) fn set_pruning_latch(
        &mut self,
        next: Option<rsi_ai_protocol::ModelRef>,
    ) -> Result<()> {
        if self.semantic().pruning_latch == next {
            return Ok(());
        }
        let prev_w1 = self.global_weights[1];
        let prev_global = self.global_metadata_bytes;
        let prev_latch = std::mem::replace(&mut self.semantic_mut().pruning_latch, next);
        let updated = (|| {
            self.global_weights[1] = self.semantic().usage_weight()?;
            self.global_metadata_bytes = self.global_weight()?;
            #[cfg(test)]
            assert_eq!(
                self.global_metadata_bytes,
                self.semantic().measured_global_weight()?
            );
            self.credit.resize(self.retained_weight()?)
        })();
        if updated.is_err() {
            self.semantic_mut().pruning_latch = prev_latch;
            self.global_weights[1] = prev_w1;
            self.global_metadata_bytes = prev_global;
        }
        updated
    }
    fn reaccount_fact(&mut self, turn: Option<&TurnKey>) -> Result<()> {
        if self.accounting_impact == AccountingImpact::Full {
            return self.reaccount();
        }
        if self.accounting_impact == AccountingImpact::Usage {
            self.global_weights[1] = self.semantic().usage_weight()?;
            self.global_metadata_bytes = self.global_weight()?;
        }
        if self.accounting_impact != AccountingImpact::GlobalOnly
            && let Some(turn) = turn
        {
            self.reaccount_turn(turn)?;
        }
        self.credit.resize(self.retained_weight()?)
    }
    fn reaccount_turn(&mut self, id: &TurnKey) -> Result<()> {
        if let Some(&index) = self.turn_index.get(id) {
            let next = self.turn_metadata_weight(index)?;
            let turn = &mut self.turns[index];
            self.metadata_bytes = self
                .metadata_bytes
                .checked_sub(turn.metadata_bytes)
                .and_then(|bytes| bytes.checked_add(next))
                .ok_or(ContextError::Capacity)?;
            turn.metadata_bytes = next;
        }
        Ok(())
    }
    fn admit_fact(&mut self, fact: &SessionFact) -> Result<()> {
        // Summary installation may retain a replacement alongside the complete old view.
        // Reserve policy headroom for projected/semantic copies and JSON quoting;
        // this encoded-weight multiplier is not an allocator bound.
        let growth = fact
            .encoded_len()
            .checked_mul(8)
            .and_then(|n| n.checked_add(self.credit.bytes().checked_mul(2)?))
            .ok_or(ContextError::Capacity)?;
        self.credit.resize(
            self.credit
                .bytes()
                .checked_add(growth)
                .ok_or(ContextError::Capacity)?,
        )
    }
    fn semantic(&self) -> &compaction::SemanticState {
        self.semantic.as_ref().expect("usable semantic fold")
    }
    fn semantic_mut(&mut self) -> &mut compaction::SemanticState {
        self.semantic.as_mut().expect("usable semantic fold")
    }
    fn ensure_usable(&self) -> Result<()> {
        if self.semantic.is_none() {
            return Err(ContextError::Invalid(
                "Context cursor was invalidated by failed Fact ingestion; rebuild from authoritative Facts".into(),
            ));
        }
        Ok(())
    }
    fn apply_admitted_fact(
        &mut self,
        fact: &SessionFact,
        source: &rsi_agent_session_protocol::SessionId,
    ) -> Result<()> {
        // An existing binding already pays for the largest possible sequence.
        // A visible suffix can also introduce a source, which needs normal admission.
        let progress = match fact.body() {
            SessionFactBody::StepPrepared {
                prompt: None,
                turn_id,
                ..
            }
            | SessionFactBody::CancelRequested { turn_id, .. }
            | SessionFactBody::WorkspaceTouched { turn_id, .. }
            | SessionFactBody::ContextCompactionInstalled { turn_id, .. }
            | SessionFactBody::ModelStarted { turn_id, .. }
            | SessionFactBody::ImageIntent { turn_id, .. }
            | SessionFactBody::ImageStarted { turn_id, .. } => Some((turn_id, false)),
            SessionFactBody::StepStarted { turn_id, .. }
            | SessionFactBody::StepEnded { turn_id, .. }
                if self.step_prompt == StepPrompt::default() =>
            {
                Some((turn_id, true))
            }
            _ => None,
        };
        if let Some((turn_id, step_boundary)) = progress
            && self
                .semantic_mut()
                .advance(&TurnKey::new(source, turn_id), fact.seq())
        {
            if step_boundary {
                self.invalidate_pending_views();
            }
            return Ok(());
        }
        self.admit_fact(fact)?;
        self.ingesting_source = Some(source.clone());
        self.accounting_impact = AccountingImpact::Turns;
        let result = (|| {
            let turn = self.apply_body(fact)?;
            if let Some(key) = &turn {
                self.semantic_mut().record(key, fact.seq())?;
            }
            self.reaccount_fact(turn.as_ref())
        })();
        self.ingesting_source = None;
        if result.is_err() {
            // Mutations can precede a refusal. Drop their ownership before releasing
            // credit rather than pretending that the old prefix was rolled back.
            self.checkpointable_prefix = false;
            self.turns.clear();
            self.turn_index.clear();
            self.pending_models.clear();
            self.semantic = None;
            self.seed_source = None;
            self.system_message = None;
            self.system_message_bytes = 0;
            self.step_prompt = StepPrompt::default();
            self.step_prompt_bytes = 0;
            self.metadata_bytes = 0;
            self.global_metadata_bytes = 0;
            self.retained_messages = 0;
            self.retained_message_bytes = 0;
            self.credit
                .resize(self.header_weight)
                .expect("the immutable Header was already admitted");
        }
        result
    }
    pub(crate) fn projection_credit(&self, additional: usize) -> Result<ContextCredit> {
        self.ensure_usable()?;
        self.budget.reserve(
            self.credit
                .bytes()
                .checked_mul(4)
                .and_then(|n| n.checked_add(additional))
                .ok_or(ContextError::Capacity)?,
        )
    }

    /// Returns the immutable source header.
    #[cfg(test)]
    pub const fn header(&self) -> &SessionHeader {
        &self.header
    }

    /// Returns the highest contiguous Fact already applied.
    pub const fn through_seq(&self) -> u64 {
        self.through_seq
    }

    /// Encodes a versioned checkpoint for an exact prefix without a pending model intent.
    pub fn checkpoint_bytes(&self) -> Result<rsi_api_protocol::RetainedBytes> {
        self.ensure_usable()?;
        if self.through_seq == 0 || !self.checkpointable_prefix {
            return Err(ContextError::Invalid(
                "checkpoint requires a nonempty exact prefix".into(),
            ));
        }
        if !self.pending_models.is_empty() {
            return Err(ContextError::CheckpointPendingModel);
        }
        let mut payload = ContextCheckpointPayloadRef {
            step_prompt: &self.step_prompt,
            version: CONTEXT_CHECKPOINT_VERSION,
            semantic: self.semantic(),
            through_seq: self.through_seq,
            turns: self
                .turns
                .iter()
                .map(|turn| CheckpointTurnRef {
                    runtime_context: turn.runtime_context,
                    id: &turn.id,
                    context_input_times: &turn.context_input_times,
                    claimed: &turn.claimed,
                    messages: &[],
                    terminal: turn.terminal,
                    batches: &turn.batches,
                })
                .collect(),
        };
        // The empty arrays already include the brackets. Admission measured
        // their contents, leaving one comma per additional message.
        let mut size = budget::weight(&payload)? + self.retained_message_bytes;
        for (encoded, turn) in payload.turns.iter_mut().zip(&self.turns) {
            encoded.messages = &turn.messages;
            size += turn.messages.len().saturating_sub(1);
        }
        if size > MAXIMUM_CONTEXT_CHECKPOINT_BYTES {
            return Err(ContextError::Invalid(
                "checkpoint exceeds its absolute byte bound".into(),
            ));
        }
        let credit = self.budget.reserve(size)?;
        let reservation = rsi_api_protocol::ByteReservation::from_retention(size, credit)
            .map_err(|e| ContextError::Invalid(e.to_string()))?;
        let mut bytes = Vec::with_capacity(size);
        rsi_agent_session_protocol::write_bounded_compact_json(&mut bytes, &payload, size)
            .map_err(|error| ContextError::Invalid(error.to_string()))?;
        reservation
            .retain_vec(bytes)
            .map_err(|e| ContextError::Invalid(e.to_string()))
    }

    /// Decodes the default payload after the envelope matched this Header and limits.
    pub fn from_checkpoint(
        header: SessionHeader,
        limits: ContextLimits,
        bytes: &[u8],
        budget: ContextBudget,
    ) -> Result<Self> {
        let _restore = budget.reserve(bytes.len().checked_mul(3).ok_or(ContextError::Capacity)?)?;
        if bytes.is_empty() || bytes.len() > MAXIMUM_CONTEXT_CHECKPOINT_BYTES {
            return Err(ContextError::Invalid(
                "checkpoint bytes are empty or exceed their absolute bound".into(),
            ));
        }
        let checkpoint: ContextCheckpointPayload = serde_json::from_slice(bytes)
            .map_err(|error| ContextError::Invalid(format!("invalid checkpoint: {error}")))?;
        if checkpoint.version != CONTEXT_CHECKPOINT_VERSION || checkpoint.through_seq == 0 {
            return Err(ContextError::Invalid(
                "invalid checkpoint version or cursor".into(),
            ));
        }
        let mut fold = Self::with_semantic(header, limits, budget, checkpoint.semantic)?;
        checkpoint
            .step_prompt
            .validate()
            .map_err(|error| ContextError::Invalid(error.to_string()))?;
        fold.set_step_prompt(&checkpoint.step_prompt)?;
        fold.through_seq = checkpoint.through_seq;
        fold.checkpointable_prefix = true;
        fold.restore_checkpoint_turns(checkpoint.turns)?;
        fold.validate_semantic()?;
        fold.reaccount()?;
        if fold.retained_messages > MAXIMUM_CONTEXT_MESSAGES
            || fold.retained_message_bytes > MAXIMUM_CONTEXT_BYTES
        {
            return Err(ContextError::Invalid(
                "checkpoint retained projection exceeds absolute bounds".into(),
            ));
        }
        Ok(fold)
    }

    fn restore_checkpoint_turns(&mut self, turns: Vec<CheckpointTurn>) -> Result<()> {
        for mut turn in turns {
            if self.turn_index.contains_key(&turn.id)
                || turn
                    .runtime_context
                    .is_some_and(|index| index >= turn.messages.len())
                || turn.terminal && !turn.claimed.is_empty()
                || turn
                    .claimed
                    .windows(2)
                    .any(|pair| pair[0].seq() >= pair[1].seq())
                || turn.claimed.iter().any(|fact| {
                    fact.claimed_input_count() == 0
                        || fact.body().turn_id() != Some(&turn.id.turn)
                        || turn.id.session == *self.header.session_id()
                            && fact.seq() > self.through_seq
                })
            {
                return Err(ContextError::Invalid(
                    "checkpoint contains duplicate, empty, or misaligned turns".into(),
                ));
            }
            outcomes::validate(&turn.batches, &turn.messages)?;
            let mut message_bytes = 0_usize;
            for message in &mut turn.messages {
                message_bytes = message_bytes
                    .checked_add(measure_retained(message)?)
                    .ok_or_else(|| {
                        ContextError::Invalid("checkpoint message bytes overflowed".into())
                    })?;
            }
            self.retained_messages = self
                .retained_messages
                .checked_add(turn.messages.len())
                .ok_or_else(|| ContextError::Invalid("message count overflowed".into()))?;
            self.retained_message_bytes = self
                .retained_message_bytes
                .checked_add(message_bytes)
                .ok_or_else(|| ContextError::Invalid("message bytes overflowed".into()))?;
            self.turn_index.insert(turn.id.clone(), self.turns.len());
            self.turns.push(ProjectedTurn {
                runtime_context: turn.runtime_context,
                id: turn.id,
                context_input_times: turn.context_input_times,
                metadata_bytes: 0,
                claimed_bytes: turn.claimed.iter().try_fold(0usize, |sum, fact| {
                    sum.checked_add(fact.encoded_len())
                        .ok_or(ContextError::Capacity)
                })?,
                claimed: turn.claimed,
                messages: turn.messages,
                message_bytes,
                terminal: turn.terminal,
                batches: turn.batches,
            });
        }
        Ok(())
    }

    /// Applies an exact contiguous suffix once.
    pub fn apply<T>(&mut self, facts: &[T]) -> Result<()>
    where
        T: Borrow<SessionFact>,
    {
        self.ensure_child_facts_may_begin()?;
        let mut expected = self
            .through_seq
            .checked_add(1)
            .ok_or_else(|| ContextError::Invalid("Fact sequence exhausted".into()))?;
        let session = self.header.session_id().clone();
        for fact in facts {
            let fact = fact.borrow();
            if fact.seq() != expected {
                return Err(ContextError::Invalid(format!(
                    "context expected Fact {expected}, got {}",
                    fact.seq()
                )));
            }
            self.apply_admitted_fact(fact, &session)?;
            self.through_seq = fact.seq();
            self.seed_source = None;
            expected = expected
                .checked_add(1)
                .ok_or_else(|| ContextError::Invalid("Fact sequence exhausted".into()))?;
        }
        Ok(())
    }

    /// Begins one authenticated source interval, oldest first. The I/O owner
    /// resolves the chain; this fold checks adjacent bindings and exact coverage.
    pub fn begin_seed_source(&mut self, source: &SessionHeader) -> Result<()> {
        self.ensure_usable()?;
        let origin = source
            .history_origin()
            .ok_or_else(|| ContextError::Invalid("fork source has no inherited interval".into()))?;
        let target = self
            .header
            .history_origin()
            .ok_or_else(|| ContextError::Invalid("fork source requires child lineage".into()))?;
        if self.through_seq != 0
            || self.seed_sources == rsi_agent_session_protocol::MAXIMUM_FORK_HISTORY_DEPTH
        {
            return Err(ContextError::Invalid(
                "fork source is outside the child lineage".into(),
            ));
        }
        if let Some((previous, _)) = &self.seed_source {
            self.validate_source_complete()?;
            if !matches!(
                origin.requested_turns,
                rsi_agent_session_protocol::ForkTurnSelection::All
            ) || origin.parent_session_id != *previous.session_id()
                || origin.parent_header_fingerprint != previous.fingerprint()
            {
                return Err(ContextError::Invalid(
                    "fork source chain changed its parent binding".into(),
                ));
            }
        } else if source != &self.header
            && !matches!(
                target.requested_turns,
                rsi_agent_session_protocol::ForkTurnSelection::All
            )
        {
            return Err(ContextError::Invalid(
                "windowed fork cannot include ancestor history".into(),
            ));
        }
        let credit = self.budget.reserve(budget::weight(source)?)?;
        self.seed_through_seq = origin.resolved_after_seq;
        self.seed_source = Some((source.clone(), credit));
        self.seed_sources += 1;
        Ok(())
    }

    /// Applies inherited parent Facts without advancing the child session cursor.
    ///
    /// Seed pages must exactly continue the Header's inherited interval across
    /// page boundaries and may only be applied before any child Fact. Call
    /// [`Self::finish_seed`] after the last page.
    pub fn apply_seed_page<T>(&mut self, facts: &[T]) -> Result<()>
    where
        T: Borrow<SessionFact>,
    {
        self.ensure_usable()?;
        if self.through_seq != 0 {
            return Err(ContextError::Invalid(
                "fork seed cannot follow child session Facts".into(),
            ));
        }
        let origin = self
            .seed_source
            .as_ref()
            .map(|(header, _)| header)
            .ok_or_else(|| ContextError::Invalid("fork source must precede its Facts".into()))?
            .history_origin()
            .ok_or_else(|| ContextError::Invalid("fork seed requires fork lineage".into()))?;
        let terminal_seq = origin.resolved_fact_seq;
        let parent_session = origin.parent_session_id.clone();
        let partial_turn = match &origin.point {
            rsi_agent_session_protocol::ForkPoint::BeforeStep { turn_id, .. }
                if facts
                    .last()
                    .is_some_and(|fact| fact.borrow().seq() == terminal_seq) =>
            {
                Some(turn_id.clone())
            }
            _ => None,
        };
        let mut expected = self
            .seed_through_seq
            .checked_add(1)
            .ok_or_else(|| ContextError::Invalid("parent Fact sequence exhausted".into()))?;
        for fact in facts {
            let fact = fact.borrow();
            if fact.seq() != expected || fact.seq() > terminal_seq {
                return Err(ContextError::Invalid(format!(
                    "fork seed expected parent Fact {expected}, got {} within terminal {terminal_seq}",
                    fact.seq()
                )));
            }
            self.apply_admitted_fact(fact, &parent_session)?;
            self.seed_through_seq = fact.seq();
            expected = expected
                .checked_add(1)
                .ok_or_else(|| ContextError::Invalid("parent Fact sequence exhausted".into()))?;
        }
        if let Some(turn_id) = partial_turn {
            let key = TurnKey::new(&parent_session, &turn_id);
            let index = *self.turn_index.get(&key).ok_or_else(|| {
                ContextError::Invalid("fork prefix lacks its invoking Turn".into())
            })?;
            let turn = &mut self.turns[index];
            if turn.terminal || !turn.claimed.is_empty() {
                return Err(ContextError::Invalid("unbalanced pre-Step history".into()));
            }
            // Validate while still live. Terminal projection may synthesize
            // missing results and would conceal a broken source boundary.
            outcomes::validate_view(&turn.messages, &turn.batches, false)?;
            turn.terminal = true;
            self.pending_models.retain(|_, active| {
                active.turn_id.as_ref() != Some(&turn_id) || !active.purpose.is_region()
            });
            self.set_step_prompt(&rsi_agent_session_protocol::StepPrompt::default())?;
        }
        Ok(())
    }

    /// Closes seed loading after exact interval coverage and balanced history.
    pub fn finish_seed(&self) -> Result<()> {
        self.ensure_usable()?;
        if self.through_seq != 0 {
            return Err(ContextError::Invalid(
                "fork seed cannot follow child session Facts".into(),
            ));
        }
        self.validate_complete_seed()
    }

    fn validate_complete_seed(&self) -> Result<()> {
        if self
            .seed_source
            .as_ref()
            .is_none_or(|(source, _)| source != &self.header)
        {
            return Err(ContextError::Invalid(
                "fork source chain did not reach the child Header".into(),
            ));
        }
        self.validate_source_complete()
    }

    fn validate_source_complete(&self) -> Result<()> {
        let terminal_seq = self
            .seed_source
            .as_ref()
            .map(|(header, _)| header)
            .ok_or_else(|| ContextError::Invalid("fork source is absent".into()))?
            .history_origin()
            .ok_or_else(|| ContextError::Invalid("fork seed requires fork lineage".into()))?
            .resolved_fact_seq;
        if self.seed_through_seq != terminal_seq {
            return Err(ContextError::Invalid(format!(
                "fork seed must cover the complete inherited interval through parent Fact {terminal_seq}"
            )));
        }
        if !self.pending_models.is_empty() || self.turns.iter().any(|turn| !turn.terminal) {
            return Err(ContextError::Invalid(
                "fork seed must contain only balanced completed turns".into(),
            ));
        }
        Ok(())
    }

    fn ensure_child_facts_may_begin(&self) -> Result<()> {
        self.ensure_usable()?;
        if self.through_seq == 0 && self.header.history_origin().is_some() {
            self.validate_complete_seed()?;
        }
        Ok(())
    }

    /// Applies visible Facts while advancing across claim-hidden sequence holes.
    pub fn apply_page<T>(&mut self, facts: &[T], through_seq: u64) -> Result<()>
    where
        T: Borrow<SessionFact>,
    {
        self.ensure_child_facts_may_begin()?;
        if through_seq < self.through_seq {
            return Err(ContextError::Invalid(
                "claim page watermark moved backwards".into(),
            ));
        }
        let mut previous = self.through_seq;
        let session = self.header.session_id().clone();
        for fact in facts {
            let fact = fact.borrow();
            if fact.seq() <= previous || fact.seq() > through_seq {
                return Err(ContextError::Invalid(
                    "claim page Facts are not increasing within its watermark".into(),
                ));
            }
            self.apply_admitted_fact(fact, &session)?;
            if fact.seq() != previous.saturating_add(1) {
                self.checkpointable_prefix = false;
            }
            self.through_seq = fact.seq();
            self.seed_source = None;
            previous = fact.seq();
        }
        if through_seq != previous {
            self.checkpointable_prefix = false;
        }
        self.through_seq = through_seq;
        if through_seq > 0 {
            self.seed_source = None;
        }
        Ok(())
    }

    /// Projects the bounded semantic view.
    #[cfg(test)]
    pub fn project(&self, limits: ContextLimits) -> Result<ModelContext> {
        self.project_view(limits)
    }

    #[cfg(test)]
    fn project_view(&self, limits: ContextLimits) -> Result<ModelContext> {
        let mut credit = self.projection_credit(0)?;
        let projected = self.projected_messages(limits)?;
        credit.resize(projected.encoded_bytes)?;
        Ok(ModelContext {
            _credit: Arc::new(credit),
            messages: projected.messages,
            through_seq: self.through_seq,
        })
    }

    #[cfg(test)]
    fn projected_messages(&self, limits: ContextLimits) -> Result<ProjectedMessages> {
        self.ensure_usable()?;
        // Private callers hold projection credit throughout materialization.
        ContextLimits::new(limits.max_messages, limits.max_bytes)?;
        self.semantic_projection(limits)
    }

    fn admit_message(&mut self, message: &mut Message) -> Result<usize> {
        let bytes = measure_retained(message)?;
        if self.retained_messages >= MAXIMUM_CONTEXT_MESSAGES
            || bytes > MAXIMUM_CONTEXT_BYTES.saturating_sub(self.retained_message_bytes)
        {
            return Err(ContextError::TooLarge);
        }
        self.retained_messages += 1;
        self.retained_message_bytes += bytes;
        Ok(bytes)
    }

    /// Builds one provider-neutral Language request.
    ///
    /// V1 keeps the complete provider-neutral prefix. A provider replay token is
    /// not eligible for prefix elision until the AI seam exposes an exact,
    /// provider-I/O-free route/config/credential identity before request construction.
    #[cfg(test)]
    pub fn request(
        &self,
        limits: ContextLimits,
        options: LanguageRequestOptions,
    ) -> Result<LanguageRequest> {
        let mut credit = self.projection_credit(options.encoded_weight())?;
        let limits = emission_limits(limits, &options);
        let messages = self.projected_messages(limits)?.messages;
        let request = LanguageRequest::new_with_options(messages, options)
            .map_err(|error| ContextError::Invalid(error.to_string()))?;
        credit.resize(request.encoded_weight())?;
        Ok(request.with_retention(credit))
    }

    fn import_exchange(
        &mut self,
        fact: &SessionFact,
        question: &str,
        reply: &rsi_agent_session_protocol::ImportedReply,
    ) -> Result<Option<TurnKey>> {
        let answer = match reply {
            rsi_agent_session_protocol::ImportedReply::Answer { text, .. } => Some(text),
            _ => None,
        };
        let count = usize::from(!question.is_empty()) + usize::from(answer.is_some());
        if count == 0 {
            return Ok(None);
        }
        let mut messages = Vec::with_capacity(count);
        if !question.is_empty() {
            messages.push(
                Message::user_text(question).map_err(|e| ContextError::Invalid(e.to_string()))?,
            );
        }
        if let Some(text) = answer {
            messages.push(
                Message::assistant(vec![MessageContent::Text { text: text.clone() }])
                    .map_err(|e| ContextError::Invalid(e.to_string()))?,
            );
        }
        let key = TurnKey {
            session: self.source_session().clone(),
            turn: TurnId::imported(fact.seq()),
        };
        self.insert_group(key.clone(), messages, true)?;
        if !question.is_empty() {
            self.semantic_mut().record_input(&key, fact.body(), 0);
        }
        Ok(Some(key))
    }

    fn apply_body(&mut self, fact: &SessionFact) -> Result<Option<TurnKey>> {
        let body = fact.body();
        let seq = fact.seq();
        let owner = body.turn_id().map(|id| self.turn_key(id));
        match body {
            SessionFactBody::StepPrepared {
                prompt: Some(prompt),
                ..
            } => {
                self.set_step_prompt(prompt)?;
                self.accounting_impact = AccountingImpact::GlobalOnly;
            }
            SessionFactBody::StepStarted { .. } | SessionFactBody::StepEnded { .. } => {
                self.set_step_prompt(&StepPrompt::default())?;
                self.accounting_impact = AccountingImpact::GlobalOnly;
            }
            SessionFactBody::ImportedExchange {
                question, reply, ..
            } => return self.import_exchange(fact, question, reply),
            SessionFactBody::TurnAccepted { turn_id, .. } => {
                self.insert_turn(turn_id, None)?;
                self.claim_input(turn_id, fact)?;
            }
            SessionFactBody::MessageTurnAccepted { turn_id, .. } => {
                self.insert_turn(turn_id, None)?;
            }
            SessionFactBody::InputMessageClaimed { turn_id, .. }
            | SessionFactBody::ToolContextsClaimed { turn_id, .. } => {
                self.claim_input(turn_id, fact)?;
            }
            SessionFactBody::StepInputsPrepared {
                turn_id, decision, ..
            } => {
                self.enter_prepared_inputs(turn_id, decision, seq)?;
            }
            SessionFactBody::ImageRequested {
                turn_id, request, ..
            } => {
                let message = Message::user_text(request.prompt())
                    .map_err(|error| ContextError::Invalid(error.to_string()))?;
                self.insert_turn(turn_id, Some(message))?;
            }
            SessionFactBody::ManualCompaction {
                effect_id, event, ..
            } => {
                return self
                    .apply_manual_compaction(effect_id, event, seq)
                    .map(|()| owner);
            }
            SessionFactBody::ModelIntent {
                turn_id,
                effect_id,
                purpose,
                snapshot,
                ..
            } => {
                self.start_model(Some(turn_id), effect_id, purpose.clone(), snapshot)?;
                self.accounting_impact = AccountingImpact::GlobalOnly;
                return Ok(owner);
            }
            SessionFactBody::ModelAttemptSettled {
                turn_id,
                effect_id,
                attempt,
                purpose,
            } => {
                return self
                    .apply_attempt(Some(turn_id), effect_id, *purpose, seq, attempt)
                    .map(|()| owner);
            }
            SessionFactBody::ToolCallsSuperseded { .. }
            | SessionFactBody::ToolIntent { .. }
            | SessionFactBody::ToolStarted { .. }
            | SessionFactBody::ToolRejected { .. }
            | SessionFactBody::ToolResult { .. } => self.apply_tool_outcome(body)?,
            SessionFactBody::ImageOutput { turn_id, media, .. } => {
                let descriptor = media_descriptor(media)?;
                let message = Message::assistant(vec![MessageContent::Image(descriptor)])
                    .map_err(|error| ContextError::Invalid(error.to_string()))?;
                self.push_turn_message(turn_id, message)?;
                self.accounting_impact = AccountingImpact::GlobalOnly;
            }
            SessionFactBody::TurnTerminal { turn_id, .. } => self.finish_turn(turn_id)?,
            SessionFactBody::PluginContextCompacted {
                effect_id,
                checkpoint,
                view_sha256,
                ..
            } => {
                self.install_plugin_checkpoint(effect_id, seq, checkpoint, view_sha256)?;
            }
            SessionFactBody::StepPrepared { prompt: None, .. }
            | SessionFactBody::CancelRequested { .. }
            | SessionFactBody::WorkspaceTouched { .. }
            | SessionFactBody::ContextCompactionInstalled { .. }
            | SessionFactBody::ModelStarted { .. }
            | SessionFactBody::ImageIntent { .. }
            | SessionFactBody::ImageStarted { .. } => return Ok(owner),
        }
        self.invalidate_pending_views();
        Ok(owner)
    }

    fn finish_turn(&mut self, turn_id: &TurnId) -> Result<()> {
        let turn = self.turn_mut(turn_id)?;
        if turn.terminal {
            return Err(ContextError::Invalid(
                "turn received more than one terminal Fact".into(),
            ));
        }
        turn.terminal = true;
        turn.claimed.clear();
        turn.claimed_bytes = 0;
        // A terminal Turn cannot emit more events. Unfinished effects
        // remain visible as raw Facts but cannot poison the next cursor
        // boundary or install an uncompleted internal summary.
        self.pending_models
            .retain(|_, active| active.turn_id.as_ref() != Some(turn_id));
        Ok(())
    }

    fn invalidate_pending_views(&mut self) {
        for pending in self.pending_models.values_mut() {
            if matches!(pending.summary_view, SummaryView::Verified) {
                pending.summary_view = SummaryView::Recheck;
            }
        }
    }

    fn set_step_prompt(&mut self, prompt: &rsi_agent_session_protocol::StepPrompt) -> Result<()> {
        if &self.step_prompt == prompt {
            return Ok(());
        }
        let (message, bytes) = assembled_system(&self.header, prompt)?;
        self.step_prompt_bytes = budget::weight(prompt)?;
        self.step_prompt = prompt.clone();
        self.system_message = message;
        self.system_message_bytes = bytes;
        Ok(())
    }

    fn start_model(
        &mut self,
        turn_id: Option<&TurnId>,
        effect_id: &EffectId,
        purpose: rsi_agent_session_protocol::ModelPurpose,
        snapshot: &rsi_ai_protocol::PreparedCallSnapshot,
    ) -> Result<()> {
        if let Some(turn) = turn_id {
            self.require_live_turn(turn)?;
        }
        let summary_view = match &purpose {
            rsi_agent_session_protocol::ModelPurpose::ContextCompaction(plan)
                if self.summary_eligible(plan) =>
            {
                SummaryView::Verified
            }
            _ => SummaryView::Ineligible,
        };
        let model =
            rsi_ai_protocol::ModelRef::new(snapshot.deployment_id.clone(), snapshot.model.clone())
                .map_err(|error| ContextError::Invalid(error.to_string()))?;
        if matches!(
            purpose,
            rsi_agent_session_protocol::ModelPurpose::Conversation
        ) {
            self.sync_pruning_latch_at_durable_boundary(&model)?;
        }
        if self
            .pending_models
            .insert(
                effect_id.clone(),
                PendingModel {
                    binding_bytes: budget::weight(&(effect_id, &purpose, &model, turn_id))?,
                    purpose,
                    summary_view,
                    model,
                    turn_id: turn_id.cloned(),
                },
            )
            .is_some()
        {
            return Err(ContextError::Invalid(
                "model effect intent was duplicated".into(),
            ));
        }
        Ok(())
    }

    fn apply_manual_compaction(
        &mut self,
        effect_id: &EffectId,
        event: &rsi_agent_session_protocol::ManualCompactionEvent,
        seq: u64,
    ) -> Result<()> {
        match event {
            rsi_agent_session_protocol::ManualCompactionEvent::Prepared(prepared) => {
                self.pending_models
                    .retain(|_, active| active.turn_id.is_some());
                self.start_model(
                    None,
                    effect_id,
                    rsi_agent_session_protocol::ModelPurpose::ContextCompaction(Box::new(
                        prepared.plan.clone(),
                    )),
                    &prepared.snapshot,
                )?;
            }
            rsi_agent_session_protocol::ManualCompactionEvent::Started
            | rsi_agent_session_protocol::ManualCompactionEvent::Installed => {}
            rsi_agent_session_protocol::ManualCompactionEvent::Settled { attempt } => {
                self.apply_attempt(
                    None,
                    effect_id,
                    rsi_agent_session_protocol::ModelEventPurpose::ContextCompaction,
                    seq,
                    attempt,
                )?;
            }
        }
        Ok(())
    }

    fn apply_attempt(
        &mut self,
        turn_id: Option<&TurnId>,
        effect_id: &EffectId,
        purpose: rsi_agent_session_protocol::ModelEventPurpose,
        seq: u64,
        attempt: &rsi_agent_session_protocol::ModelAttemptLog,
    ) -> Result<()> {
        let active = self.pending_models.remove(effect_id).ok_or_else(|| {
            ContextError::Invalid("model settlement has no matching intent".into())
        })?;
        if active.turn_id.as_ref() != turn_id || active.purpose.event_purpose() != purpose {
            return Err(ContextError::Invalid(
                "model settlement changed its owning turn or purpose".into(),
            ));
        }
        let conversation = purpose == rsi_agent_session_protocol::ModelEventPurpose::Conversation;
        let partial_owner = turn_id.filter(|_| conversation && attempt.retain_context());
        if (!conversation && matches!(active.summary_view, SummaryView::Ineligible))
            || (partial_owner.is_none()
                && matches!(
                    attempt.terminal(),
                    rsi_ai_protocol::LanguageEvent::Failed { .. }
                ))
        {
            return Ok(());
        }
        // This settlement can change the input for other pending summaries.
        self.invalidate_pending_views();
        match attempt.assemble() {
            Ok(output) => {
                if output.finish_reason == rsi_ai_protocol::FinishReason::Cancelled {
                    self.observe_conversation_usage(
                        &active.purpose,
                        active.model,
                        seq,
                        output.usage,
                    )?;
                    if let Some(turn_id) = partial_owner {
                        self.push_partial(turn_id, output.content, "cancelled")?;
                    }
                    return Ok(());
                }

                self.finish_semantic(effect_id, active, seq, &output)?;
                if !conversation {
                    return Ok(());
                }
                let turn_id = turn_id.expect("conversation model effects are turn-owned");
                let message = assistant_message(output.content, output.replay.as_ref())?;
                let turn = self.turn_mut(turn_id)?;
                let index = turn.messages.len();
                let batch = outcomes::prepare_batch(&turn.batches, index, effect_id, &message)?;
                self.push_turn_message_with(turn_id, message, |turn| {
                    if let Some(batch) = batch {
                        turn.batches.insert_prepared(index, batch);
                    }
                })?;
                Ok(())
            }
            Err(LanguageAssemblyError::Incomplete { partial }) => {
                self.observe_conversation_usage(&active.purpose, active.model, seq, partial.usage)?;
                if let Some(turn_id) = partial_owner {
                    self.push_partial(turn_id, partial.content, "max_tokens")?;
                }
                Ok(())
            }
            Err(LanguageAssemblyError::Provider { error, partial }) => {
                if let Some(turn_id) = partial_owner {
                    self.push_partial(turn_id, partial.content, error.kind().code())?;
                }
                Ok(())
            }
            Err(LanguageAssemblyError::Protocol(error)) => {
                Err(ContextError::Invalid(error.to_string()))
            }
        }
    }

    fn push_partial(
        &mut self,
        turn_id: &TurnId,
        content: Vec<ContentBlock>,
        reason: &str,
    ) -> Result<()> {
        let mut safe: Vec<_> = content
            .into_iter()
            .filter(|block| {
                matches!(
                    block,
                    ContentBlock::Text { .. } | ContentBlock::Reasoning { .. }
                )
            })
            .collect();
        if safe.is_empty() {
            return Ok(());
        }
        safe.push(ContentBlock::Text { text: format!("\n[Interrupted model attempt: {reason}; partial output, no tool execution authorized]") });
        self.push_turn_message(turn_id, assistant_message(safe, None)?)
    }

    fn require_live_turn(&self, turn_id: &TurnId) -> Result<()> {
        let index = self.turn_position(turn_id)?;
        if self.turns[index].terminal {
            return Err(ContextError::Invalid(
                "Fact references a terminal turn".into(),
            ));
        }
        Ok(())
    }

    fn insert_turn(&mut self, turn_id: &TurnId, initial: Option<Message>) -> Result<()> {
        self.insert_group(self.turn_key(turn_id), initial.into_iter().collect(), false)
    }

    fn insert_group(
        &mut self,
        key: TurnKey,
        mut messages: Vec<Message>,
        terminal: bool,
    ) -> Result<()> {
        if self.turn_index.contains_key(&key) {
            return Err(ContextError::Invalid(
                "turn was accepted more than once".into(),
            ));
        }
        let index = self.turns.len();
        let mut message_bytes = 0;
        for message in &mut messages {
            message_bytes += self.admit_message(message)?;
        }
        // A new prompt implies that any prior idle command has released its claim.
        self.pending_models
            .retain(|_, active| active.turn_id.is_some());
        self.turns.push(ProjectedTurn {
            id: key.clone(),
            context_input_times: BTreeMap::new(),
            runtime_context: None,
            claimed: Vec::new(),
            metadata_bytes: 0,
            claimed_bytes: 0,
            messages,
            message_bytes,
            terminal,
            batches: outcomes::Batches::new(),
        });
        self.turn_index.insert(key, index);
        Ok(())
    }

    fn push_turn_message(&mut self, turn_id: &TurnId, message: Message) -> Result<()> {
        self.push_turn_message_with(turn_id, message, |_| {})
    }

    // Validate provenance before entering this helper. Capacity admission may
    // admit the message while keeping the live target and its indices stable.
    fn push_turn_message_with(
        &mut self,
        turn_id: &TurnId,
        mut message: Message,
        commit: impl FnOnce(&mut ProjectedTurn),
    ) -> Result<()> {
        let index = self.turn_position(turn_id)?;
        let bytes = self.admit_message(&mut message)?;
        let turn = &mut self.turns[index];
        turn.message_bytes += bytes;
        turn.messages.push(message);
        commit(turn);
        Ok(())
    }

    fn turn_mut(&mut self, turn_id: &TurnId) -> Result<&mut ProjectedTurn> {
        let index = self.turn_position(turn_id)?;
        Ok(&mut self.turns[index])
    }

    fn turn_position(&self, turn_id: &TurnId) -> Result<usize> {
        self.turn_index
            .get(&self.turn_key(turn_id))
            .copied()
            .ok_or_else(|| ContextError::Invalid("Fact references an unknown turn".into()))
    }
}

fn emission_limits(limits: ContextLimits, options: &LanguageRequestOptions) -> ContextLimits {
    const { assert!(MAXIMUM_CONTEXT_MESSAGES <= rsi_ai_protocol::MAX_MESSAGES) };
    ContextLimits {
        max_bytes: limits.max_bytes.min(options.message_byte_budget()),
        ..limits
    }
}

fn encoded_bytes<T: Serialize + ?Sized>(value: &T) -> Result<usize> {
    #[derive(Default)]
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_add(bytes.len())
                .ok_or_else(|| std::io::Error::other("encoded size overflow"))?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter::default();
    serde_json::to_writer(&mut counter, value)
        .map_err(|error| ContextError::Invalid(error.to_string()))?;
    Ok(counter.0)
}

fn without_unscoped_provider_message(
    message: Cow<'_, Message>,
) -> Result<Option<Cow<'_, Message>>> {
    if message.role() != rsi_ai_protocol::MessageRole::Assistant
        || !message
            .content()
            .iter()
            .any(|block| matches!(block, MessageContent::Reasoning { .. }))
    {
        return Ok(Some(message));
    }
    let content = message
        .content()
        .iter()
        .filter(|block| !matches!(block, MessageContent::Reasoning { .. }))
        .cloned()
        .collect::<Vec<_>>();
    if content.is_empty() {
        return Ok(None);
    }
    Message::assistant(content)
        .map(|message| Some(Cow::Owned(message)))
        .map_err(|error| ContextError::Invalid(error.to_string()))
}

fn decode_sha256(name: &str, encoded: &str) -> Result<[u8; 32]> {
    if encoded.len() != 64
        || !encoded
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    {
        return Err(ContextError::Invalid(format!(
            "{name} must be lowercase SHA-256"
        )));
    }
    let mut digest = [0_u8; 32];
    hex::decode_to_slice(encoded, &mut digest)
        .map_err(|_| ContextError::Invalid(format!("{name} is invalid")))?;
    Ok(digest)
}

fn assistant_message(
    content: Vec<ContentBlock>,
    replay: Option<&rsi_ai_protocol::ProviderExtension>,
) -> Result<Message> {
    let last_reasoning = content
        .iter()
        .rposition(|block| matches!(block, ContentBlock::Reasoning { .. }));
    let content = content
        .into_iter()
        .enumerate()
        .map(|(index, block)| match block {
            ContentBlock::Text { text } => MessageContent::Text { text },
            ContentBlock::Reasoning { text } => MessageContent::Reasoning {
                text,
                evidence: (Some(index) == last_reasoning)
                    .then(|| replay.cloned())
                    .flatten(),
            },
            ContentBlock::ToolCall(call) => MessageContent::ToolCall(call),
        })
        .collect();
    Message::assistant(content).map_err(|error| ContextError::Invalid(error.to_string()))
}

fn rejected_tool_message(
    call_id: &str,
    rejection: &rsi_agent_session_protocol::ToolRejection,
) -> Result<Message> {
    Message::tool_result(
        call_id,
        vec![MessageContent::Text {
            text: rejection.message().into_owned(),
        }],
        true,
    )
    .map_err(|error| ContextError::Invalid(error.to_string()))
}

fn tool_message(call_id: &str, result: &ToolResult) -> Result<Message> {
    let mut content = Vec::new();
    for item in &result.content {
        match item {
            ToolContent::Text { text } => {
                content.push(MessageContent::Text { text: text.clone() });
            }
            ToolContent::Image { media } => {
                content.push(MessageContent::Image(media_descriptor(media)?));
            }
        }
    }
    if content.is_empty() {
        content.push(MessageContent::Text {
            text: serde_json::to_string(&result.value)
                .map_err(|error| ContextError::Invalid(error.to_string()))?,
        });
    }
    Message::tool_result(call_id, content, result.is_error)
        .map_err(|error| ContextError::Invalid(error.to_string()))
}

fn input_message(
    source: &InputMessageSource,
    content: &[AgentMessageContent],
    seq: u64,
    local_execution: bool,
) -> Result<Message> {
    let content = input_content(content, seq, 0, local_execution)?;
    match source.input_role() {
        rsi_agent_session_protocol::PreparedInputRole::Developer => {
            let text = content
                .iter()
                .filter_map(|content| match content {
                    MessageContent::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            Message::developer_text(text).map_err(|error| ContextError::Invalid(error.to_string()))
        }
        rsi_agent_session_protocol::PreparedInputRole::User => {
            Message::user(content).map_err(|error| ContextError::Invalid(error.to_string()))
        }
    }
}

fn input_content(
    content: &[AgentMessageContent],
    seq: u64,
    offset: usize,
    local_execution: bool,
) -> Result<Vec<MessageContent>> {
    content
        .iter()
        .enumerate()
        .map(|(index, content)| match content {
            AgentMessageContent::Text { text } => Ok(MessageContent::Text { text: text.clone() }),
            AgentMessageContent::File { file } => Ok(MessageContent::File {
                file: file.clone(),
                local_execution,
            }),
            AgentMessageContent::Image { media, .. } => {
                media_descriptor(media).map(MessageContent::Image)
            }
            AgentMessageContent::Reference { reference } => Ok(MessageContent::Text {
                text: reference.prompt_text(seq, offset + index),
            }),
        })
        .collect()
}

fn media_descriptor(media: &rsi_media_protocol::MediaRef) -> Result<MediaDescriptor> {
    MediaDescriptor::new(
        MediaKind::Image,
        media.mime.clone(),
        media.bytes,
        media.id.as_str(),
    )
    .and_then(|descriptor| descriptor.with_image_dimensions(media.width, media.height))
    .map_err(|error| ContextError::Invalid(error.to_string()))
}

fn measure_retained(message: &mut Message) -> Result<usize> {
    message
        .measure_retained()
        .map_err(|error| ContextError::Invalid(error.to_string()))
}

/// Closed context projection failure taxonomy.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum ContextError {
    /// The exact prefix includes a model intent awaiting settlement.
    #[error("checkpoint deferred until the pending model settles")]
    CheckpointPendingModel,
    /// Shared retained and temporary Context credit is unavailable.
    #[error("shared Agent context capacity is exhausted")]
    Capacity,
    /// Fact history or requested limits are invalid.
    #[error("invalid Agent context: {0}")]
    Invalid(String),
    /// Current nonterminal context cannot fit without splitting an active turn.
    #[error("Agent context exceeds its limits")]
    TooLarge,
}

/// Context result.
pub type Result<T> = std::result::Result<T, ContextError>;

#[cfg(test)]
mod checkpoint_encoding_tests {
    use super::*;

    #[test]
    fn imported_history_only_restores_completed_text_to_the_model() {
        use rsi_agent_session_protocol::ImportedReply;
        let header = accounting_header();
        let limits = ContextLimits::default();
        let mut fold =
            ContextFold::with_limits(header.clone(), limits, ContextBudget::default()).unwrap();
        let exchange = |seq, question: &str, reply| {
            SessionFact::new(
                seq,
                seq,
                SessionFactBody::ImportedExchange {
                    title: None,
                    asked_at_ms: seq,
                    question: question.into(),
                    reply,
                },
            )
            .unwrap()
        };
        fold.apply(&[
            exchange(
                1,
                "one",
                ImportedReply::Answer {
                    text: "two".into(),
                    reasoning: Some("hidden".into()),
                },
            ),
            exchange(2, "three", ImportedReply::Template {}),
            exchange(3, "", ImportedReply::Unfinished {}),
        ])
        .unwrap();
        let bytes = fold.checkpoint_bytes().unwrap();
        let incremental = fold.credit.bytes();
        fold.reaccount().unwrap();
        assert_eq!(
            incremental,
            fold.credit.bytes(),
            "the live fold includes all imported metadata"
        );
        assert_eq!(
            fold.turns.len(),
            2,
            "a notice without text has no model group"
        );
        assert_eq!(fold.through_seq, 3);
        let mut incomplete: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        incomplete["semantic"]["sources"] = serde_json::json!({});
        assert!(
            ContextFold::from_checkpoint(
                header.clone(),
                limits,
                &serde_json::to_vec(&incomplete).unwrap(),
                ContextBudget::default()
            )
            .is_err()
        );
        let restored =
            ContextFold::from_checkpoint(header, limits, &bytes, ContextBudget::default()).unwrap();
        for state in [fold, restored] {
            assert!(state.turns.iter().all(|turn| turn.terminal));
            assert_eq!(
                state.project(limits).unwrap().messages(),
                [
                    Message::user_text("one").unwrap(),
                    Message::assistant(vec![MessageContent::Text { text: "two".into() }]).unwrap(),
                    Message::user_text("three").unwrap()
                ]
            );
        }
    }

    fn accounting_header() -> SessionHeader {
        use rsi_agent_session_protocol::{AgentPresetId, FrozenAgentSettings, SessionId};
        SessionHeader::new_local(
            SessionId::new("instruction-accounting").unwrap(),
            1,
            "/workspace",
            AgentPresetId::new("test").unwrap(),
            FrozenAgentSettings::new(
                "test",
                "",
                rsi_ai_protocol::ModelRef::new("test", "test").unwrap(),
                rsi_sandbox::SandboxMode::ReadOnly,
                false,
            )
            .unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn restore_rejects_integrity_bound_invalid_semantic_state_and_builder_binding() {
        let header = accounting_header();
        let limits = ContextLimits::default();
        let mut fold =
            ContextFold::with_limits(header.clone(), limits, ContextBudget::default()).unwrap();
        fold.validate_builder(DefaultContextBuilder::default().identity())
            .unwrap();
        fold.apply(&[SessionFact::new(
            1,
            1,
            SessionFactBody::TurnAccepted {
                turn_id: TurnId::new("turn").unwrap(),
                text: "task".into(),
                reasoning_effort: None,
                model: None,
                sandbox: rsi_sandbox::SandboxMode::ReadOnly,
                require_approval: false,
            },
        )
        .unwrap()])
            .unwrap();
        let bytes = fold.checkpoint_bytes().unwrap();
        let builder = DefaultContextBuilder::default();
        for mutation in 0..7 {
            let mut payload: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            match mutation {
                0 => payload["semantic"]["last_human"]["missing-turn"] = serde_json::json!(0),
                1 => {
                    payload["semantic"]["instructions"]["turn"] =
                        serde_json::json!({"10":"SkillCatalog"});
                }
                2 => {
                    let mut source = payload["semantic"]["sources"]["turn"].clone();
                    source["turn"] = serde_json::json!("missing-turn");
                    payload["semantic"]["sources"]["missing-turn"] = source;
                }
                3 => {
                    let humans = payload["semantic"]["last_human"].as_object_mut().unwrap();
                    for index in 0..=MAXIMUM_CONTEXT_MESSAGES {
                        humans.insert(format!("extra-{index}"), serde_json::json!(0));
                    }
                }
                4 => payload["semantic"]["identity"]["id"] = "other".into(),
                5 => payload["semantic"]["identity"]["semantic_version"] = "1.0.0".into(),
                _ => payload["semantic"]["identity"]["config_sha256"] = "0".repeat(64).into(),
            }
            let bytes = serde_json::to_vec(&payload).unwrap();
            assert!(
                matches!(
                    builder.open(ContextInit {
                        header: header.clone(),
                        limits,
                        identity: builder.identity(),
                        budget: ContextBudget::default(),
                        checkpoint: Some(&bytes),
                    }),
                    Err(ContextError::Invalid(_))
                ),
                "mutation {mutation} was accepted"
            );
        }
    }

    #[test]
    fn source_progress_needs_no_extra_credit_or_turn_recount() {
        let budget = ContextBudget::new(128 * 1024).unwrap();
        let mut fold = ContextFold::new(accounting_header(), budget.clone()).unwrap();
        let turn_id = TurnId::new("work").unwrap();
        fold.apply(&[SessionFact::new(1, 1, accounting_acceptance(&turn_id, "task")).unwrap()])
            .unwrap();
        let held = budget.reserve(budget.maximum() - budget.used()).unwrap();
        fold.metadata_recounts = 0;
        for step in 1..=4 {
            let step_id = rsi_agent_session_protocol::StepId::new(format!("step-{step}")).unwrap();
            for body in [
                SessionFactBody::StepStarted {
                    turn_id: turn_id.clone(),
                    step_id: step_id.clone(),
                },
                SessionFactBody::StepPrepared {
                    turn_id: turn_id.clone(),
                    step_id: step_id.clone(),
                    names: std::sync::Arc::default(),
                    application: None,
                    prompt: None,
                },
                SessionFactBody::StepEnded {
                    turn_id: turn_id.clone(),
                    step_id,
                    outcome: rsi_agent_session_protocol::StepOutcome::Completed,
                },
            ] {
                accounting_fact(&mut fold, body);
            }
        }
        assert_eq!(fold.through_seq(), 13);
        assert_eq!(fold.metadata_recounts, 0);
        assert_eq!(budget.used(), budget.maximum());
        let end = SessionFact::new(
            14,
            14,
            SessionFactBody::TurnTerminal {
                turn_id,
                outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
                result: None,
            },
        )
        .unwrap();
        assert!(matches!(
            fold.apply(std::slice::from_ref(&end)),
            Err(ContextError::Capacity)
        ));
        assert_eq!(fold.through_seq(), 13);
        drop(held);
        let current = fold.credit.bytes();
        fold.reaccount().unwrap();
        assert_eq!(fold.credit.bytes(), current);
        let payload: serde_json::Value =
            serde_json::from_slice(&fold.checkpoint_bytes().unwrap()).unwrap();
        let source = payload["semantic"]["sources"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap();
        assert_eq!(source["through_seq"], 13);
        fold.apply(&[end]).unwrap();
    }

    #[test]
    fn instruction_replacement_reaccounts_only_changed_turns() {
        use rsi_agent_session_protocol::{
            InputClaimRef, PreparedInput, StepId, StepInputDecision, TurnOutcome,
        };
        let header = accounting_header();
        let mut fold = ContextFold::with_limits(
            header,
            ContextLimits::new(MAXIMUM_CONTEXT_MESSAGES, MAXIMUM_CONTEXT_BYTES).unwrap(),
            ContextBudget::default(),
        )
        .unwrap();
        fold.validate_builder(DefaultContextBuilder::default().identity())
            .unwrap();
        let instructions = [
            InputMessageSource::AgentInstructions {
                source: "workspace".into(),
                sha256: "a".repeat(64),
                replacement: true,
                tombstone: false,
            },
            InputMessageSource::SkillCatalog {
                sha256: "b".repeat(64),
            },
        ];
        let apply = |fold: &mut ContextFold, body| {
            let seq = fold.through_seq() + 1;
            let fact = SessionFact::new(seq, seq, body).unwrap();
            let turn_id = fact
                .body()
                .turn_id()
                .expect("turn-owned fixture fact")
                .clone();
            let count = fact.claimed_input_count();
            fold.apply(&[fact]).unwrap();
            if count != 0 {
                fold.metadata_recounts = 0;
                fold.apply(&[SessionFact::new(
                    seq + 1,
                    seq + 1,
                    SessionFactBody::StepInputsPrepared {
                        turn_id,
                        step_id: StepId::new("fixture-input").unwrap(),
                        decision: StepInputDecision::enter(vec![PreparedInput::Claimed {
                            claim: InputClaimRef::new(seq, 0).unwrap(),
                        }])
                        .unwrap(),
                    },
                )
                .unwrap()])
                    .unwrap();
            }
        };
        let claim =
            |turn_id: &TurnId, source, version: &str| SessionFactBody::InputMessageClaimed {
                turn_id: turn_id.clone(),
                step_id: StepId::new(format!("{version}-step")).unwrap(),
                source,
                content: vec![AgentMessageContent::Text {
                    text: format!("{version} instructions"),
                }],
            };
        for index in 0..128 {
            let turn_id = TurnId::new(format!("turn-{index}")).unwrap();
            apply(&mut fold, accounting_acceptance(&turn_id, "task"));
            if index == 0 {
                for source in &instructions {
                    apply(&mut fold, claim(&turn_id, source.clone(), "old"));
                }
            }
            apply(
                &mut fold,
                SessionFactBody::TurnTerminal {
                    turn_id,
                    outcome: TurnOutcome::Completed,
                    result: None,
                },
            );
        }
        let turn_id = TurnId::new("current").unwrap();
        apply(&mut fold, accounting_acceptance(&turn_id, "task"));
        for source in instructions {
            for (version, changed) in [("new", 2), ("same-turn", 1)] {
                apply(&mut fold, claim(&turn_id, source.clone(), version));
                assert_eq!(fold.metadata_recounts, changed, "only changed Turn owners");
                let retained = fold.credit.bytes();
                fold.reaccount().unwrap();
                assert_eq!(
                    fold.credit.bytes(),
                    retained,
                    "incremental accounting equals full accounting"
                );
            }
        }
    }

    fn accounting_acceptance(turn: &TurnId, text: &str) -> SessionFactBody {
        SessionFactBody::TurnAccepted {
            turn_id: turn.clone(),
            text: text.into(),
            reasoning_effort: None,
            model: None,
            sandbox: rsi_sandbox::SandboxMode::ReadOnly,
            require_approval: false,
        }
    }

    #[test]
    fn pending_claim_weight_survives_checkpoint_and_is_released_on_consumption() {
        use rsi_agent_session_protocol::{StepId, StepInputDecision, TurnOutcome};
        for terminal in [false, true] {
            let header = accounting_header();
            let mut fold = ContextFold::with_limits(
                header.clone(),
                ContextLimits::default(),
                ContextBudget::default(),
            )
            .unwrap();
            let turn_id = TurnId::new("pending").unwrap();
            let mut expected = 0;
            for seq in 1..=32 {
                let body = if seq == 1 {
                    accounting_acceptance(&turn_id, "input")
                } else {
                    SessionFactBody::InputMessageClaimed {
                        turn_id: turn_id.clone(),
                        step_id: StepId::new("step").unwrap(),
                        source: InputMessageSource::Human {
                            message_id: rsi_agent_session_protocol::MessageId::new(format!(
                                "message-{seq}"
                            ))
                            .unwrap(),
                            attribution: None,
                        },
                        content: vec![AgentMessageContent::Text {
                            text: "queued".repeat(usize::try_from(seq).unwrap()),
                        }],
                    }
                };
                let fact = SessionFact::new(seq, seq, body).unwrap();
                expected += fact.encoded_len();
                fold.apply(&[fact]).unwrap();
                assert_eq!(fold.turns[0].claimed_bytes, expected);
            }
            let checkpoint = fold.checkpoint_bytes().unwrap();
            let mut restored = ContextFold::from_checkpoint(
                header,
                ContextLimits::default(),
                &checkpoint,
                ContextBudget::default(),
            )
            .unwrap();
            assert_eq!(restored.turns[0].claimed_bytes, expected);
            assert_eq!(restored.credit.bytes(), fold.credit.bytes());
            let body = if terminal {
                SessionFactBody::TurnTerminal {
                    turn_id,
                    outcome: TurnOutcome::Cancelled,
                    result: None,
                }
            } else {
                SessionFactBody::StepInputsPrepared {
                    turn_id,
                    step_id: StepId::new("step").unwrap(),
                    decision: StepInputDecision::reject(),
                }
            };
            restored
                .apply(&[SessionFact::new(33, 33, body).unwrap()])
                .unwrap();
            assert_eq!(restored.turns[0].claimed_bytes, 0);
            assert!(restored.turns[0].claimed.is_empty());
            let retained = restored.credit.bytes();
            restored.reaccount().unwrap();
            assert_eq!(restored.credit.bytes(), retained);
        }
    }

    #[test]
    fn checkpoint_reserves_exactly_the_encoded_size_across_turns() {
        let budget = ContextBudget::default();
        let mut fold = ContextFold::new(accounting_header(), budget.clone()).unwrap();
        accounting_fact(
            &mut fold,
            SessionFactBody::ImportedExchange {
                title: None,
                asked_at_ms: 1,
                question: "界\\\t\n\"".repeat(4096),
                reply: rsi_agent_session_protocol::ImportedReply::Answer {
                    text: "second".into(),
                    reasoning: None,
                },
            },
        );
        accounting_fact(
            &mut fold,
            accounting_acceptance(&TurnId::new("new").unwrap(), "pending"),
        );
        assert_eq!(fold.turns[0].messages.len(), 2);
        assert!(fold.turns[1].messages.is_empty());
        let baseline = budget.used();
        let bytes = fold.checkpoint_bytes().unwrap();
        let size = bytes.len();
        assert_eq!(bytes.allocation_weight(), size);
        assert_eq!(budget.used(), baseline + size);
        drop(bytes);

        assert_eq!(budget.used(), baseline);
    }

    fn accounting_fact(fold: &mut ContextFold, body: SessionFactBody) {
        let seq = fold.through_seq() + 1;
        fold.apply(&[SessionFact::new(seq, seq, body).unwrap()])
            .unwrap();
    }

    fn settlement_history() -> ContextFold {
        let mut fold = ContextFold::new(accounting_header(), ContextBudget::default()).unwrap();
        fold.validate_builder(DefaultContextBuilder::default().identity())
            .unwrap();
        for n in 0..128 {
            let turn_id = TurnId::new(format!("history-{n}")).unwrap();
            accounting_fact(
                &mut fold,
                SessionFactBody::TurnAccepted {
                    turn_id: turn_id.clone(),
                    text: "hello".into(),
                    model: None,
                    reasoning_effort: None,
                    sandbox: rsi_sandbox::SandboxMode::ReadOnly,
                    require_approval: false,
                },
            );
            if n < 127 {
                accounting_fact(
                    &mut fold,
                    SessionFactBody::TurnTerminal {
                        turn_id,
                        outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
                        result: None,
                    },
                );
            }
        }
        fold
    }

    #[test]
    fn conversation_settlement_recounts_one_turn_and_matches_the_full_oracle() {
        use rsi_agent_session_protocol::{ModelAttemptLog, ModelEventPurpose, ModelPurpose};
        use rsi_ai_protocol::{
            AiCapability, FinishReason, LanguageEvent, PreparedCallSnapshot, RetryPolicy,
            TokenUsage,
        };
        let mut fold = settlement_history();
        let turn_id = TurnId::new("history-127").unwrap();
        let effect_id = EffectId::new("conversation").unwrap();
        let before_intent = fold.retained_weight().unwrap();
        fold.metadata_recounts = 0;
        accounting_fact(
            &mut fold,
            SessionFactBody::ModelIntent {
                turn_id: turn_id.clone(),
                effect_id: effect_id.clone(),
                purpose: ModelPurpose::Conversation,
                price_quote: None,
                evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                    reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
                },
                snapshot: PreparedCallSnapshot {
                    language_settings: None,
                    call_id: "call-model".into(),
                    deployment_id: "deployment".into(),
                    provider_family: "test".into(),
                    capability: AiCapability::Language,
                    model: "model".into(),
                    protocol: "test".into(),
                    transport: "memory".into(),
                    endpoint_fingerprint: "endpoint".into(),
                    config_generation: 1,
                    credential_source: None,
                    retry_policy: RetryPolicy::default(),
                },
            },
        );
        assert_eq!(
            fold.retained_weight().unwrap() - before_intent,
            fold.pending_models[&effect_id].binding_bytes
        );
        assert_eq!(fold.metadata_recounts, 0, "only the model binding changed");
        accounting_fact(
            &mut fold,
            SessionFactBody::ModelAttemptSettled {
                turn_id,
                effect_id,
                purpose: ModelEventPurpose::Conversation,
                attempt: ModelAttemptLog::from_events(
                    [
                        (
                            0,
                            LanguageEvent::ContentStarted {
                                index: 0,
                                content: rsi_ai_protocol::ContentStart::Text,
                            },
                        ),
                        (
                            0,
                            LanguageEvent::ContentDelta {
                                index: 0,
                                delta: rsi_ai_protocol::ContentDelta::Text("answer".into()),
                            },
                        ),
                        (0, LanguageEvent::ContentFinished { index: 0 }),
                        (
                            0,
                            LanguageEvent::Usage {
                                usage: TokenUsage::new(500, 10, None, None, None).unwrap(),
                            },
                        ),
                        (
                            0,
                            LanguageEvent::Finished {
                                reason: FinishReason::Stop,
                                replay: None,
                            },
                        ),
                    ],
                    true,
                )
                .unwrap(),
            },
        );
        assert_eq!(fold.metadata_recounts, 1);
        let retained = fold.credit.bytes();
        fold.reaccount().unwrap();
        assert_eq!(fold.credit.bytes(), retained);
    }
}

#[cfg(test)]
extern crate self as rsi_agent_context;
#[cfg(test)]
#[path = "../tests/projection/mod.rs"]
mod projection;
