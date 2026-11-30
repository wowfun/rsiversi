//! Canonical domain positions and bounded mechanical revision projection.

use crate::{Result, StoreError};
use rsi_agent_session_protocol::{
    AgentControlRecord, AgentControlRecordBody, DomainFactSpanBuilder, DomainIdentity,
    DomainMutationSource, DomainRevision, DomainSnapshot, DomainStateCommit,
    MAXIMUM_DOMAIN_BASELINE_BYTES, MAXIMUM_SESSION_DOMAINS, SessionFact,
};

/// Streaming check of each Turn-origin receipt against its complete Fact suffix.
#[derive(Debug)]
pub struct StoreDomainFactCheck<'a> {
    requests: Vec<&'a DomainStateCommit>,
    span: Option<DomainFactSpanBuilder>,
}

impl<'a> StoreDomainFactCheck<'a> {
    /// Returns no checker when the append contains no Turn-origin domain receipts.
    #[must_use]
    pub fn new(controls: &'a [AgentControlRecord]) -> Option<Self> {
        let requests: Vec<_> = controls
            .iter()
            .filter_map(|record| match record.body() {
                AgentControlRecordBody::DomainStateCommitted { commit }
                    if matches!(commit.source(), DomainMutationSource::Turn { .. }) =>
                {
                    Some(commit)
                }
                _ => None,
            })
            .collect();
        (!requests.is_empty()).then_some(Self {
            requests,
            span: None,
        })
    }

    /// Adds one logical Fact without cloning the receipt, state or Fact body.
    pub fn push(&mut self, fact: &SessionFact) -> Result<()> {
        for request in &self.requests {
            if !matches!(request.source(), DomainMutationSource::Turn { turn_id } if Some(turn_id) == fact.body().turn_id())
            {
                return Err(StoreError::Invalid(
                    "domain request Facts changed the originating Turn".into(),
                ));
            }
        }
        self.span
            .get_or_insert_with(DomainFactSpanBuilder::default)
            .push(fact)
            .map_err(|error| StoreError::Invalid(error.to_string()))
    }

    /// Compares the bound spans; typed receipts already validate their request digest.
    pub fn finish(self) -> Result<()> {
        let span = self
            .span
            .map(DomainFactSpanBuilder::finish)
            .transpose()
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        if self
            .requests
            .iter()
            .any(|request| request.fact_span() != span.as_ref())
        {
            return Err(StoreError::Invalid(
                "domain request does not bind its complete same-append Fact span".into(),
            ));
        }
        Ok(())
    }
}

/// Derived Turn-attributed control usage at one durable Session snapshot.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StoreTurnDomainUsage {
    /// Fact tail of the selected snapshot.
    pub durable_fact_seq: u64,
    /// Control tail of the selected snapshot.
    pub durable_control_seq: u64,
    /// Number of canonical domain request controls from this Turn.
    pub records: u64,
    /// Complete canonical envelope bytes of those controls.
    pub bytes: u64,
}

/// Derived location of a complete domain state; no duplicate state bytes are indexed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreDomainHead {
    /// Exact domain codec identity copied from the canonical update.
    pub identity: DomainIdentity,
    /// Successor revision represented by that update.
    pub revision: DomainRevision,
    /// Canonical control containing the replacement.
    pub control_seq: u64,
    /// Zero-based update offset inside that control.
    pub update_index: usize,
    /// Canonical encoded snapshot bytes, used only for derived capacity admission.
    pub snapshot_bytes: usize,
}

impl StoreDomainHead {
    /// Resolves this derived position against its canonical control.
    pub fn snapshot_from<'a>(&self, record: &'a AgentControlRecord) -> Result<&'a DomainSnapshot> {
        let AgentControlRecordBody::DomainStateCommitted { commit } = record.body() else {
            return Err(StoreError::Corrupt(
                "domain index points to another control kind".into(),
            ));
        };
        let update = commit.updates().get(self.update_index).ok_or_else(|| {
            StoreError::Corrupt("domain update index exceeds its canonical record".into())
        })?;
        let snapshot = update.snapshot();
        if record.seq() != self.control_seq
            || update.revision() != self.revision
            || snapshot.identity() != &self.identity
            || snapshot
                .encoded_len()
                .map_err(|error| StoreError::Corrupt(error.to_string()))?
                != self.snapshot_bytes
        {
            return Err(StoreError::Corrupt(
                "domain position differs from its canonical snapshot".into(),
            ));
        }
        Ok(snapshot)
    }
}

/// One opaque state and its exact canonical source position.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreDomainState {
    /// Canonical position and derived revision.
    pub head: StoreDomainHead,
    /// Complete canonical value; semantic decoding requires the owning codec.
    pub snapshot: DomainSnapshot,
}

/// Composition selection digest decoded from a canonical generation control.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreGenerationSelection {
    /// Canonical generation control position.
    pub control_seq: u64,
    /// Selection identity decoded from that control in the same read snapshot.
    pub selection: rsi_agent_session_protocol::GenerationSelection,
}

impl StoreGenerationSelection {
    /// Decodes a derived generation index entry's canonical authority.
    ///
    /// # Errors
    /// Rejects an index pointing to any other control kind.
    pub fn from_record(record: &AgentControlRecord) -> Result<Self> {
        let AgentControlRecordBody::DomainStateCommitted { commit } = record.body() else {
            return Err(StoreError::Corrupt(
                "generation index points to another control kind".into(),
            ));
        };
        let selection = commit.source().generation_selection().ok_or_else(|| {
            StoreError::Corrupt("generation index points to an ordinary state mutation".into())
        })?;
        Ok(Self {
            control_seq: record.seq(),
            selection: selection.clone(),
        })
    }
}

/// Payload-free relevant cuts from one Store snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StoreDomainWatermarks {
    /// Latest durable Fact.
    pub fact_seq: u64,
    /// Latest durable control, for atomic append fencing.
    pub control_seq: u64,
    /// Latest Domain state update or removal, excluding unrelated controls.
    pub domain_seq: u64,
}

/// Complete payload-free state used for current Domain mutation admission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreDomainAdmissionSnapshot {
    watermarks: StoreDomainWatermarks,
    heads: Vec<StoreDomainHead>,
}
impl StoreDomainAdmissionSnapshot {
    /// Validates one provider-owned read snapshot at its materialization boundary.
    pub fn new(watermarks: StoreDomainWatermarks, heads: Vec<StoreDomainHead>) -> Result<Self> {
        validate_domain_heads(heads.iter())?;
        if watermarks.domain_seq > watermarks.control_seq
            || heads
                .iter()
                .any(|head| head.control_seq > watermarks.domain_seq)
        {
            return Err(StoreError::Corrupt(
                "domain heads exceed their read snapshot".into(),
            ));
        }
        Ok(Self { watermarks, heads })
    }
    /// Returns the simultaneous durable stream cuts.
    #[must_use]
    pub const fn watermarks(&self) -> StoreDomainWatermarks {
        self.watermarks
    }
    /// Returns the complete sorted current heads without snapshot payloads.
    #[must_use]
    pub fn heads(&self) -> &[StoreDomainHead] {
        &self.heads
    }
}

/// Selected domain states and executable identity at one Store snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreDomainStatePage {
    /// Durable Fact tail of the same read snapshot.
    pub durable_fact_seq: u64,
    /// Durable control tail of the same read snapshot.
    pub durable_control_seq: u64,
    /// Selected as-of horizon, at most the read-time control tail.
    pub selected_control_seq: u64,
    /// Latest Domain update or removal at this selected horizon.
    pub domain_control_seq: u64,
    /// Canonical position and identity of the last executable selection at this horizon.
    pub generation: Option<StoreGenerationSelection>,
    /// Complete domain states in ascending durable-name order.
    pub states: Vec<StoreDomainState>,
}

impl StoreDomainStatePage {
    /// Validates positions, complete-set bounds and canonical snapshot correspondence.
    pub fn validate(&self) -> Result<()> {
        if self.selected_control_seq > self.durable_control_seq
            || self.domain_control_seq > self.selected_control_seq
        {
            return Err(StoreError::Corrupt(
                "domain horizon exceeds the read snapshot".into(),
            ));
        }
        if self.generation.as_ref().is_some_and(|entry| {
            entry.control_seq == 0 || entry.control_seq > self.selected_control_seq
        }) {
            return Err(StoreError::Corrupt(
                "generation selection exceeds the domain horizon".into(),
            ));
        }
        validate_domain_heads(self.states.iter().map(|entry| &entry.head))?;
        for entry in &self.states {
            if entry.head.control_seq > self.selected_control_seq
                || &entry.head.identity != entry.snapshot.identity()
                || entry.head.snapshot_bytes
                    != entry
                        .snapshot
                        .encoded_len()
                        .map_err(|error| StoreError::Corrupt(error.to_string()))?
            {
                return Err(StoreError::Corrupt(
                    "domain snapshot disagrees with its canonical position".into(),
                ));
            }
        }
        Ok(())
    }
}

/// Projects one canonical commit into derived positions according to its mutation source.
/// Store adapters separately validate Turn provenance and request uniqueness in their transaction.
pub fn domain_heads_after(
    heads: &[StoreDomainHead],
    control_seq: u64,
    commit: &DomainStateCommit,
) -> Result<Vec<StoreDomainHead>> {
    validate_domain_heads(heads.iter())?;
    let baseline = commit.source().is_initial();
    let generation = commit.source().is_generation();
    let plugin_records = commit.source().is_plugin_records();
    if let DomainMutationSource::Command { invocation }
    | DomainMutationSource::Continuation { invocation, .. } = commit.source()
        && invocation.expected_revision
            != (rsi_agent_session_protocol::CommandRevision::Durable {
                control_seq: control_seq.saturating_sub(1),
            })
    {
        return Err(StoreError::Invalid(
            "command control revision differs from its canonical predecessor".into(),
        ));
    }
    if control_seq == 0
        || (baseline && (control_seq != 1 || !heads.is_empty()))
        || (generation && !baseline && control_seq == 1)
    {
        return Err(StoreError::Invalid(
            "domain baseline must be the first control of a fresh empty set".into(),
        ));
    }
    let mut next = heads.to_vec();
    for removed in commit.removed() {
        let index = next
            .binary_search_by(|head| head.identity.id().cmp(removed.id()))
            .map_err(|_| StoreError::Invalid("removed Domain is absent".into()))?;
        if &next[index].identity != removed {
            return Err(StoreError::Invalid("removed Domain codec differs".into()));
        }
        next.remove(index);
    }
    for (update_index, update) in commit.updates().iter().enumerate() {
        let identity = update.snapshot().identity();
        let slot = heads.binary_search_by(|head| head.identity.id().cmp(identity.id()));
        let actual = slot
            .as_ref()
            .map_or(DomainRevision::new(0), |index| heads[*index].revision);
        if actual != update.expected_revision() {
            return Err(StoreError::DomainRevisionConflict {
                domain: identity.id().into(),
                expected: update.expected_revision().get(),
                actual: actual.get(),
            });
        }
        if let Ok(index) = slot {
            if (!generation && heads[index].identity != *identity)
                || heads[index].control_seq >= control_seq
            {
                return Err(StoreError::Invalid(
                    "ordinary mutation changed domain codec or canonical order".into(),
                ));
            }
        } else if plugin_records {
            if update.revision().get() != 1 {
                return Err(StoreError::Invalid(
                    "introduced plugin-records revision must start at one".into(),
                ));
            }
        } else if !baseline && !generation {
            return Err(StoreError::Invalid(
                "only a fresh baseline may create a domain".into(),
            ));
        } else if update.revision().get() != control_seq {
            return Err(StoreError::Invalid(
                "introduced domain revision differs from its generation control sequence".into(),
            ));
        }
        let head = StoreDomainHead {
            identity: identity.clone(),
            revision: update.revision(),
            control_seq,
            update_index,
            snapshot_bytes: update
                .snapshot()
                .encoded_len()
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
        };
        match next.binary_search_by(|head| head.identity.id().cmp(identity.id())) {
            Ok(index) => next[index] = head,
            Err(index) => next.insert(index, head),
        }
    }
    validate_domain_heads(next.iter()).map_err(|error| StoreError::Invalid(error.to_string()))?;
    Ok(next)
}

fn validate_domain_heads<'a>(
    heads: impl ExactSizeIterator<Item = &'a StoreDomainHead>,
) -> Result<()> {
    if heads.len() > MAXIMUM_SESSION_DOMAINS {
        return Err(StoreError::Corrupt("too many domain heads".into()));
    }
    let mut previous = None;
    let mut bytes = 0_usize;
    for head in heads {
        let id = head.identity.id();
        if previous.is_some_and(|name| name >= id) {
            return Err(StoreError::Corrupt(
                "domain heads are not in name order".into(),
            ));
        }
        previous = Some(id);
        if head.control_seq == 0
            || head.revision.get() == 0
            || head.update_index >= MAXIMUM_SESSION_DOMAINS
            || head.snapshot_bytes == 0
        {
            return Err(StoreError::Corrupt(
                "invalid domain canonical position".into(),
            ));
        }
        bytes = bytes
            .checked_add(head.snapshot_bytes)
            .ok_or_else(|| StoreError::Corrupt("domain capacity arithmetic overflow".into()))?;
    }
    if bytes > MAXIMUM_DOMAIN_BASELINE_BYTES {
        return Err(StoreError::Corrupt(
            "complete domain state set exceeds its byte capacity".into(),
        ));
    }
    Ok(())
}
