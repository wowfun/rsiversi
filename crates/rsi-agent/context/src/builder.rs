//! Selected cursor ownership and the builder-independent bounded cache envelope.

use crate::{ContextError, ContextLimits, MAXIMUM_CONTEXT_CHECKPOINT_BYTES, Result};
use rsi_agent_session_protocol::{SessionFact, SessionHeader};
use rsi_ai_protocol::{LanguageProfile, LanguageRequest, LanguageRequestOptions};
use rsi_api_protocol::{ByteReceiver, ByteReservation, RetainedBytes};
use rsi_meta::LocalContract;
use serde::{Deserialize, Serialize};
use std::{fmt, sync::Arc};

const MAGIC: &[u8] = b"rsi-agent-model-context-v8\0";
const MAXIMUM_METADATA_BYTES: usize = 2048;
const RAW_MESSAGE_TARGET: usize = 1024;
const RAW_BYTE_TARGET: usize = 8 * 1024 * 1024;

/// Frozen semantic and configuration identity of one context builder.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContextBuilderIdentity {
    id: String,
    semantic_version: String,
    config_sha256: String,
}

impl<'de> Deserialize<'de> for ContextBuilderIdentity {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            id: String,
            semantic_version: String,
            config_sha256: String,
        }
        let wire = Wire::deserialize(deserializer)?;
        Self::new(wire.id, wire.semantic_version, wire.config_sha256)
            .map_err(serde::de::Error::custom)
    }
}

impl ContextBuilderIdentity {
    /// Creates a bounded ASCII identity with a lowercase SHA-256 configuration digest.
    pub fn new(
        id: impl Into<String>,
        semantic_version: impl Into<String>,
        config_sha256: impl Into<String>,
    ) -> Result<Self> {
        let identity = Self {
            id: id.into(),
            semantic_version: semantic_version.into(),
            config_sha256: config_sha256.into(),
        };
        identity.validate()?;
        Ok(identity)
    }

    fn validate(&self) -> Result<()> {
        for (value, maximum) in [(&self.id, 256), (&self.semantic_version, 64)] {
            if value.is_empty()
                || value.len() > maximum
                || !value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-+".contains(&byte))
            {
                return Err(invalid(
                    "context builder identity is empty, oversized, or malformed",
                ));
            }
        }
        crate::decode_sha256("builder configuration digest", &self.config_sha256)?;
        Ok(())
    }

    /// Returns the implementation identity.
    pub fn id(&self) -> &str {
        &self.id
    }
    /// Returns the semantic version controlling context and payload compatibility.
    pub fn semantic_version(&self) -> &str {
        &self.semantic_version
    }
    /// Returns the digest of the builder's normalized configuration.
    pub fn config_sha256(&self) -> &str {
        &self.config_sha256
    }
}

/// Immutable opening inputs. Checkpoint bytes are borrowed only during `open`.
#[derive(Debug)]
pub struct ContextInit<'a> {
    /// Full selected builder identity, including an outer composing implementation.
    pub identity: &'a ContextBuilderIdentity,
    /// Validated immutable Session Header shared with the owning state.
    pub header: SessionHeader,
    /// Exact retention and model-request limits.
    pub limits: ContextLimits,
    /// Mandatory shared resource admission, inherited from the service.
    pub budget: crate::ContextBudget,
    /// Bounded provider payload from a matching generic envelope, if restoring.
    pub checkpoint: Option<&'a [u8]>,
}

/// Distinct bounded history inputs supplied by execution or maintenance.
#[derive(Clone, Copy, Debug)]
pub enum ContextPage<'a> {
    /// A contiguous canonical child Fact page, including freshly published Facts.
    Canonical(&'a [Arc<SessionFact>]),
    /// Claim-visible Facts and the complete scan horizon, which may include holes.
    ClaimVisible {
        /// Visible validated Facts in source order.
        facts: &'a [Arc<SessionFact>],
        /// Highest scanned child sequence.
        through_seq: u64,
    },
    /// Begin an authenticated immutable source interval, in ancestor-to-child order.
    ForkSource(&'a SessionHeader),
    /// A contiguous page in the selected source Header's inherited parent interval.
    ForkSeed(&'a [Arc<SessionFact>]),
    /// Validate that the complete inherited interval has arrived.
    FinishSeed,
}

/// Pure synchronous context construction selected by one Agent generation.
pub trait ModelContextBuilder: fmt::Debug + Send + Sync + 'static {
    /// Returns this instance's immutable semantic/configuration identity.
    fn identity(&self) -> &ContextBuilderIdentity;
    /// Opens a cursor without I/O, clock sampling, or external effects.
    /// The cursor's budget covers the shared Header for its lifetime.
    /// Wrappers delegating to an admitted cursor need only cover their own additions.
    fn open(&self, init: ContextInit<'_>) -> Result<Box<dyn ModelContextCursor>>;
}

/// Canonical retained source pressure, before pruning makes the provider view smaller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawContextPressure {
    /// Messages retained for replay and summary provenance.
    pub messages: usize,
    /// Encoded bytes retained for replay and summary provenance.
    pub bytes: usize,
}
impl RawContextPressure {
    /// Starts pressure compaction before the 4096-message/32-MiB hard boundary.
    pub fn requires_compaction(self) -> bool {
        self.messages >= RAW_MESSAGE_TARGET * 2 || self.bytes >= RAW_BYTE_TARGET * 2
    }
    /// Hysteresis target after a raw-pressure compaction series starts.
    pub fn exceeds_target(self) -> bool {
        self.messages > RAW_MESSAGE_TARGET || self.bytes > RAW_BYTE_TARGET
    }
    /// At least 1% progress in a pressured dimension, with no count/byte growth.
    pub fn reduced_from(self, previous: Self) -> bool {
        self.messages <= previous.messages
            && self.bytes <= previous.bytes
            && ((previous.messages > RAW_MESSAGE_TARGET
                && previous.messages - self.messages >= previous.messages.div_ceil(100))
                || (previous.bytes > RAW_BYTE_TARGET
                    && previous.bytes - self.bytes >= previous.bytes.div_ceil(100)))
    }
}

/// One call-local preparation decision over a fixed context prefix.
#[derive(Debug)]
pub enum ContextPreparation {
    /// The ordinary request is ready for execution.
    Request(LanguageRequest),
    /// Execute this summary before preparing the ordinary request again.
    Compaction(Box<crate::PlannedCompaction>),
}

/// The preparation phase that refused an input.
#[derive(Debug, thiserror::Error)]
pub enum ContextPreparationError {
    /// Ordinary request emission failed.
    #[error("{0}")]
    Request(ContextError),
    /// Optional compaction planning failed.
    #[error("{0}")]
    Compaction(ContextError),
}

/// Exclusive incremental context state for one immutable Session Header.
pub trait ModelContextCursor: fmt::Debug + Send + 'static {
    /// Current ordered guidance from canonical Step instruction updates.
    /// Step start/end clears it; an omitted update retains it across request series.
    fn step_prompt(&self) -> &rsi_agent_session_protocol::StepPrompt;
    /// Last retained, entered native runtime snapshot.
    fn runtime_context(&self) -> Option<&str>;
    /// Last entered non-Tool context input from this producer in retained Turns,
    /// reconstructed from canonical Facts and the selected fork history.
    fn previous_context_input_at_ms(
        &self,
        producer: &rsi_agent_session_protocol::ContributionId,
    ) -> Option<u64>;
    /// Original input Facts awaiting the owning Turn's final preparation decision.
    fn claimed_inputs(&self, turn: &rsi_agent_session_protocol::TurnId) -> Result<&[SessionFact]>;
    /// Raw retention pressure, when this builder owns semantic compaction.
    fn raw_pressure(&self) -> Option<RawContextPressure> {
        None
    }

    /// Consumes a framework-supplied bounded page or seed completion marker.
    /// On error, discard the cursor and rebuild from its authoritative Facts.
    fn ingest(&mut self, page: ContextPage<'_>) -> Result<()>;
    /// Builds a request preserving the complete frozen options from the Agent pin.
    fn build(
        &mut self,
        options: LanguageRequestOptions,
        model: &rsi_ai_protocol::ModelRef,
        profile: &LanguageProfile,
    ) -> Result<LanguageRequest>;
    /// Prepares one ordinary attempt, optionally selecting semantic compaction.
    fn prepare(
        &mut self,
        options: LanguageRequestOptions,
        model: &rsi_ai_protocol::ModelRef,
        profile: &LanguageProfile,
    ) -> std::result::Result<ContextPreparation, ContextPreparationError> {
        match self
            .plan_compaction(&options, model, profile, None, false)
            .map_err(ContextPreparationError::Compaction)?
        {
            Some(plan) => Ok(ContextPreparation::Compaction(Box::new(plan))),
            None => self
                .build(options, model, profile)
                .map(ContextPreparation::Request)
                .map_err(ContextPreparationError::Request),
        }
    }
    /// Plans internal compaction from exact cursor inputs; unsupported builders decline.
    fn plan_compaction(
        &self,
        _options: &LanguageRequestOptions,
        _model: &rsi_ai_protocol::ModelRef,
        _profile: &rsi_ai_protocol::LanguageProfile,
        _force: Option<rsi_agent_session_protocol::CompactionTrigger>,
        _shrink: bool,
    ) -> Result<Option<crate::PlannedCompaction>> {
        Ok(None)
    }
    /// Validates a plugin's selected interval and identifies its complete model-visible input.
    fn plugin_region_view(&self, _start: u32, _end: u32) -> Result<String> {
        Err(invalid(
            "selected context builder does not support plugin checkpoints",
        ))
    }
    /// Confirms that a valid summary installed against this exact source view and effect.
    fn summary_installed(&self, _effect: &rsi_agent_session_protocol::EffectId) -> bool {
        false
    }
    /// Whether the projection includes the whole scanned prefix without claim-hidden gaps.
    fn is_exact_prefix(&self) -> bool;
    /// Describes an exact prefix for encoding after frame admission.
    fn checkpoint(&self) -> Result<CheckpointPayload<'_>>;
    /// Returns the current child Fact position.
    fn through_seq(&self) -> u64;
}

type EncodePayload<'a> = dyn FnOnce(&mut ByteReceiver) -> Result<()> + 'a;

/// A cursor's measured payload, borrowed until its one write into the complete frame.
pub struct CheckpointPayload<'a> {
    /// Exact number of bytes appended by the encoder.
    pub size: usize,
    /// Appends only the private payload. A failed write discards the frame.
    pub encode: Box<EncodePayload<'a>>,
}

impl fmt::Debug for CheckpointPayload<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CheckpointPayload")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

pub(super) fn encode_checkpoint(
    budget: &crate::ContextBudget,
    size: usize,
    encode: impl FnOnce(&mut ByteReceiver) -> Result<()>,
) -> Result<RetainedBytes> {
    if size > MAXIMUM_CONTEXT_CHECKPOINT_BYTES {
        return Err(invalid(
            "context checkpoint envelope exceeds its byte bound",
        ));
    }
    let credit = budget.reserve(size)?;
    let mut output = ByteReservation::from_retention(size, credit)
        .map_err(|e| invalid(&e.to_string()))?
        .receive();
    encode(&mut output)?;
    let bytes = output.finish();
    if bytes.len() != size {
        return Err(invalid(
            "checkpoint payload length differs from its declaration",
        ));
    }
    Ok(bytes)
}

/// Nominal Local contract for the generation's unique context builder.
#[derive(Debug)]
pub struct ModelContextBuilderContract;
impl LocalContract for ModelContextBuilderContract {
    const KEY: &'static str = "rsi.agent.model-context-builder";
    type Service = dyn ModelContextBuilder;
}

/// Selected builder and cursor with one Context-owned cache boundary.
#[derive(Debug)]
pub struct ModelContextState {
    builder: Arc<dyn ModelContextBuilder>,
    header: SessionHeader,
    limits: ContextLimits,
    budget: crate::ContextBudget,
    cursor: Box<dyn ModelContextCursor>,
    pending: crate::tool_context::Pending,
    inherited_source: Option<rsi_agent_session_protocol::SessionId>,
    ingested_facts: u64,
    ingested_bytes: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Metadata<B, H> {
    builder: B,
    header_fingerprint: H,
    limits: ContextLimits,
    through_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_bytes: Option<std::num::NonZeroUsize>,
}

impl ModelContextState {
    /// Borrows the canonical assembly for unchanged-instruction suppression.
    pub fn step_prompt(&self) -> &rsi_agent_session_protocol::StepPrompt {
        self.cursor.step_prompt()
    }
    /// Borrows the last entered native runtime snapshot from the selected cursor.
    pub fn runtime_context(&self) -> Option<&str> {
        self.cursor.runtime_context()
    }
    /// Borrows derived input timing without another history read or payload copy.
    pub fn previous_context_input_at_ms(
        &self,
        producer: &rsi_agent_session_protocol::ContributionId,
    ) -> Option<u64> {
        self.cursor.previous_context_input_at_ms(producer)
    }
    /// Borrows original claimed inputs without another history read or payload copy.
    pub fn claimed_inputs(
        &self,
        turn: &rsi_agent_session_protocol::TurnId,
    ) -> Result<&[SessionFact]> {
        self.cursor.claimed_inputs(turn)
    }
    /// Immutable identity and interpretation owned by this cursor.
    pub const fn header(&self) -> &SessionHeader {
        &self.header
    }

    /// Tests the immutable inputs and completeness needed for cross-claim reuse.
    pub fn reusable_for(
        &self,
        header: &SessionHeader,
        builder: &ContextBuilderIdentity,
        limits: ContextLimits,
    ) -> bool {
        &self.header == header
            && self.limits == limits
            && self.builder.identity() == builder
            && self.cursor.is_exact_prefix()
    }

    /// Borrows the immutable Header's fingerprint when required for a checkpoint.
    pub fn header_fingerprint(&self) -> &str {
        self.header.fingerprint()
    }
    /// Returns the selected builder's independent raw-retention pressure.
    pub fn raw_pressure(&self) -> Option<RawContextPressure> {
        self.cursor.raw_pressure()
    }

    /// Opens empty state with the selected immutable builder.
    pub fn open(
        builder: Arc<dyn ModelContextBuilder>,
        header: SessionHeader,
        limits: ContextLimits,
        budget: crate::ContextBudget,
    ) -> Result<Self> {
        ContextLimits::new(limits.max_messages, limits.max_bytes)?;
        let cursor = builder.open(ContextInit {
            identity: builder.identity(),
            header: header.clone(),
            limits,
            budget: budget.clone(),
            checkpoint: None,
        })?;
        Ok(Self {
            builder,
            header,
            limits,
            budget,
            cursor,
            pending: crate::tool_context::Pending::default(),
            inherited_source: None,
            ingested_facts: 0,
            ingested_bytes: 0,
        })
    }

    /// Consumes one bounded typed page from the owning execution path.
    pub fn ingest(&mut self, page: ContextPage<'_>) -> Result<()> {
        self.cursor.ingest(page)?;
        let (source, facts, inherited) = match page {
            ContextPage::ForkSource(source) => {
                let origin = source
                    .history_origin()
                    .ok_or_else(|| invalid("missing fork history origin"))?;
                self.inherited_source = Some(origin.parent_session_id.clone());
                return Ok(());
            }
            ContextPage::FinishSeed => {
                self.inherited_source = None;
                return Ok(());
            }
            ContextPage::ForkSeed(facts) => {
                let source = self
                    .inherited_source
                    .as_ref()
                    .ok_or_else(|| invalid("missing tool context fork source"))?;
                (source, facts, true)
            }
            ContextPage::Canonical(facts) | ContextPage::ClaimVisible { facts, .. } => {
                (self.header.session_id(), facts, false)
            }
        };
        rsi_counters::observe!(Budgets);
        self.ingested_facts = self.ingested_facts.saturating_add(facts.len() as u64);
        for fact in facts {
            self.ingested_bytes = self.ingested_bytes.saturating_add(fact.encoded_len());
            self.pending.ingest(source, fact, inherited, &self.budget)?;
        }
        Ok(())
    }

    /// Start the next maintenance interval after this exact prefix was stored.
    pub fn checkpoint_published(&mut self) {
        self.ingested_facts = 0;
        self.ingested_bytes = 0;
    }

    /// True only if the complete suffix since the last checkpoint is below both thresholds.
    pub fn below_checkpoint_minimum(&self, min_facts: u64, min_bytes: usize) -> bool {
        rsi_counters::observe!(
            Budgets,
            self.ingested_facts < min_facts
                && self.ingested_bytes < min_bytes
                && self.cursor.is_exact_prefix()
        )
    }

    /// Settled messages awaiting their next durable Step claim, in source order.
    pub fn pending_tool_inputs(&self) -> Vec<rsi_agent_session_protocol::SettledToolContext> {
        self.pending.messages()
    }
    /// Whether a settled Tool supplied input that still needs a model Step.
    pub fn has_pending_tool_inputs(&self) -> bool {
        !self.pending.is_empty()
    }
    /// Builds the next bounded request preserving the pin's complete frozen options.
    pub fn build(
        &mut self,
        options: LanguageRequestOptions,
        model: &rsi_ai_protocol::ModelRef,
        profile: &LanguageProfile,
    ) -> Result<LanguageRequest> {
        self.cursor.build(options, model, profile)
    }
    /// Prepares an ordinary request or its required summary from one projection.
    pub fn prepare(
        &mut self,
        options: LanguageRequestOptions,
        model: &rsi_ai_protocol::ModelRef,
        profile: &LanguageProfile,
    ) -> std::result::Result<ContextPreparation, ContextPreparationError> {
        self.cursor.prepare(options, model, profile)
    }
    /// Plans a bounded no-Tool summary using the selected pure cursor.
    pub fn plan_compaction(
        &self,
        options: &LanguageRequestOptions,
        model: &rsi_ai_protocol::ModelRef,
        profile: &rsi_ai_protocol::LanguageProfile,
        force: Option<rsi_agent_session_protocol::CompactionTrigger>,
        shrink: bool,
    ) -> Result<Option<crate::PlannedCompaction>> {
        self.cursor
            .plan_compaction(options, model, profile, force, shrink)
    }
    /// Validates plugin-selected positions without requiring a provider or building a request.
    pub fn plugin_region_view(&self, start: u32, end: u32) -> Result<String> {
        self.cursor.plugin_region_view(start, end)
    }
    /// Reports whether this builder installed the supplied effect.
    pub fn summary_installed(&self, effect: &rsi_agent_session_protocol::EffectId) -> bool {
        self.cursor.summary_installed(effect)
    }
    /// Returns the selected cursor's exact child position.
    pub fn through_seq(&self) -> u64 {
        self.cursor.through_seq()
    }

    /// Encodes the generic binding metadata and raw provider payload once.
    pub fn checkpoint(&self) -> Result<RetainedBytes> {
        let through_seq = self.through_seq();
        if through_seq == 0 {
            return Err(invalid("checkpoint requires a nonempty prefix"));
        }
        let payload = self.cursor.checkpoint()?;
        if payload.size == 0 || payload.size > MAXIMUM_CONTEXT_CHECKPOINT_BYTES {
            return Err(invalid("builder checkpoint payload is empty or oversized"));
        }
        let pending_bytes = if self.pending.is_empty() {
            None
        } else {
            std::num::NonZeroUsize::new(crate::budget::weight(&self.pending)?)
        };
        let metadata = serde_json::to_vec(&Metadata {
            builder: self.builder.identity(),
            header_fingerprint: self.header_fingerprint(),
            limits: self.limits,
            through_seq,
            pending_bytes,
        })
        .map_err(|error| invalid(&error.to_string()))?;
        let length = u32::try_from(metadata.len())
            .ok()
            .filter(|&n| n as usize <= MAXIMUM_METADATA_BYTES)
            .ok_or_else(|| invalid("oversized checkpoint metadata"))?
            .to_le_bytes();
        let size = MAGIC.len()
            + length.len()
            + metadata.len()
            + pending_bytes.map_or(0, std::num::NonZeroUsize::get)
            + payload.size;
        encode_checkpoint(&self.budget, size, |output| {
            for part in [MAGIC, &length, &metadata] {
                output.append(part).map_err(|e| invalid(&e.to_string()))?;
            }
            if pending_bytes.is_some() {
                serde_json::to_writer(&mut *output, &self.pending)
                    .map_err(|e| invalid(&e.to_string()))?;
            }
            (payload.encode)(output)
        })
    }

    /// Restores a matching cache; any rejection preserves the current cursor.
    pub fn restore(&mut self, bytes: &[u8]) -> Result<()> {
        self.restore_if(bytes, |_| true)
    }

    /// Checks the envelope position before opening a replacement provider cursor.
    pub fn restore_if(&mut self, bytes: &[u8], accepts: impl FnOnce(u64) -> bool) -> Result<()> {
        let (cursor, pending) = self.checkpoint_cursor(bytes, accepts)?;
        self.cursor = cursor;
        self.pending = pending;
        self.inherited_source = None;
        self.checkpoint_published();
        Ok(())
    }

    /// Opens an independent state at the checkpoint while retaining this cursor.
    pub fn restored(&self, bytes: &[u8]) -> Result<Self> {
        let (cursor, pending) = self.checkpoint_cursor(bytes, |_| true)?;
        Ok(Self {
            builder: self.builder.clone(),
            header: self.header.clone(),
            limits: self.limits,
            budget: self.budget.clone(),
            cursor,
            pending,
            inherited_source: None,
            ingested_facts: 0,
            ingested_bytes: 0,
        })
    }

    fn checkpoint_cursor(
        &self,
        bytes: &[u8],
        accepts: impl FnOnce(u64) -> bool,
    ) -> Result<(Box<dyn ModelContextCursor>, crate::tool_context::Pending)> {
        if bytes.len() > MAXIMUM_CONTEXT_CHECKPOINT_BYTES {
            return Err(invalid("context checkpoint exceeds its byte bound"));
        }
        let body = bytes
            .strip_prefix(MAGIC)
            .ok_or_else(|| invalid("context checkpoint version mismatch"))?;
        let (length, body) = body
            .split_at_checked(4)
            .ok_or_else(|| invalid("truncated checkpoint metadata length"))?;
        let metadata_length = usize::try_from(u32::from_le_bytes(
            length
                .try_into()
                .map_err(|_| invalid("invalid checkpoint length framing"))?,
        ))
        .map_err(|_| invalid("checkpoint metadata length overflow"))?;
        if metadata_length > MAXIMUM_METADATA_BYTES {
            return Err(invalid("oversized checkpoint metadata"));
        }
        let (metadata, payload) = body
            .split_at_checked(metadata_length)
            .ok_or_else(|| invalid("truncated checkpoint metadata"))?;
        if payload.is_empty() {
            return Err(invalid("empty checkpoint payload"));
        }
        let metadata: Metadata<ContextBuilderIdentity, String> =
            serde_json::from_slice(metadata).map_err(|error| invalid(&error.to_string()))?;
        if &metadata.builder != self.builder.identity()
            || metadata.header_fingerprint != self.header_fingerprint()
            || metadata.limits != self.limits
            || metadata.through_seq == 0
            || !accepts(metadata.through_seq)
        {
            return Err(invalid(
                "context checkpoint builder, header, limits, or position mismatch",
            ));
        }
        let (pending, payload) = payload
            .split_at_checked(
                metadata
                    .pending_bytes
                    .map_or(0, std::num::NonZeroUsize::get),
            )
            .ok_or_else(|| invalid("invalid pending tool context frame"))?;
        let pending = crate::tool_context::Pending::restore(pending, &self.budget)?;
        let cursor = self.builder.open(ContextInit {
            identity: self.builder.identity(),
            header: self.header.clone(),
            limits: self.limits,
            budget: self.budget.clone(),
            checkpoint: Some(payload),
        })?;
        if cursor.through_seq() != metadata.through_seq {
            return Err(invalid("restored cursor differs from checkpoint position"));
        }
        Ok((cursor, pending))
    }
}

fn invalid(message: &str) -> ContextError {
    ContextError::Invalid(message.into())
}

#[cfg(test)]
mod tests {
    use super::RawContextPressure;

    #[test]
    fn short_and_excess_payloads_release_the_entire_frame() {
        let budget = crate::ContextBudget::new(8).unwrap();
        for payload in [b"ab".as_slice(), b"abcdef"] {
            let result = super::encode_checkpoint(&budget, 8, |output| {
                output.append(b"head").unwrap();
                output
                    .append(payload)
                    .map_err(|e| super::invalid(&e.to_string()))
            });
            assert!(matches!(result, Err(crate::ContextError::Invalid(_))));
            assert_eq!(budget.used(), 0);
        }
    }

    #[test]
    fn raw_pressure_requires_material_progress_in_a_pressured_dimension() {
        let before = RawContextPressure {
            messages: 2048,
            bytes: 16 * 1024 * 1024,
        };
        assert!(
            !RawContextPressure {
                messages: 2047,
                ..before
            }
            .reduced_from(before)
        );
        assert!(
            !RawContextPressure {
                bytes: before.bytes - 1,
                ..before
            }
            .reduced_from(before)
        );
        assert!(
            RawContextPressure {
                messages: 2027,
                ..before
            }
            .reduced_from(before)
        );
        assert!(
            RawContextPressure {
                bytes: before.bytes - before.bytes.div_ceil(100),
                ..before
            }
            .reduced_from(before)
        );
        assert!(
            !RawContextPressure {
                messages: 2027,
                bytes: before.bytes + 1
            }
            .reduced_from(before)
        );
        let bytes_only = RawContextPressure {
            messages: 10,
            ..before
        };
        assert!(
            !RawContextPressure {
                messages: 0,
                ..bytes_only
            }
            .reduced_from(bytes_only)
        );
    }
}
