//! Canonical domain positions and bounded mechanical revision projection.

use crate::{Result, StoreError};
use rsi_agent_session_protocol::{
    AgentControlRecord, AgentControlRecordBody, DomainFactSpanBuilder, DomainIdentity,
    DomainMutationSource, DomainRevision, DomainSnapshot, DomainStateCommit, DomainStateUpdate,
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

fn update_at(updates: &[DomainStateUpdate], index: usize) -> Result<&DomainStateUpdate> {
    updates.get(index).ok_or_else(|| {
        StoreError::Corrupt("domain update index exceeds its canonical record".into())
    })
}

impl StoreDomainHead {
    fn from_update(control_seq: u64, update_index: usize, update: &DomainStateUpdate) -> Self {
        Self {
            identity: update.snapshot().identity().clone(),
            revision: update.revision(),
            control_seq,
            update_index,
            snapshot_bytes: update.snapshot().encoded_len(),
        }
    }

    /// Resolves this derived position against its canonical control.
    pub fn snapshot_from<'a>(&self, record: &'a AgentControlRecord) -> Result<&'a DomainSnapshot> {
        Ok(self.update_from(record)?.snapshot())
    }

    /// Returns the canonical replacement, including the registration's predecessor revision.
    pub fn update_from<'a>(&self, record: &'a AgentControlRecord) -> Result<&'a DomainStateUpdate> {
        let AgentControlRecordBody::DomainStateCommitted { commit } = record.body() else {
            return Err(StoreError::Corrupt(
                "domain index points to another control kind".into(),
            ));
        };
        let update = update_at(commit.updates(), self.update_index)?;
        let snapshot = update.snapshot();
        if record.seq() != self.control_seq
            || update.revision() != self.revision
            || snapshot.identity() != &self.identity
            || snapshot.encoded_len() != self.snapshot_bytes
        {
            return Err(StoreError::Corrupt(
                "domain position differs from its canonical snapshot".into(),
            ));
        }
        Ok(update)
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

/// Values shared by state reads at one canonical Domain control.
#[derive(Debug)]
pub struct StoreDomainValues {
    seq: u64,
    selection: Option<rsi_agent_session_protocol::GenerationSelection>,
    updates: Vec<DomainStateUpdate>,
}

impl StoreDomainValues {
    /// Takes the replacements from a decoded Domain control, dropping command data.
    pub fn from_record(record: AgentControlRecord) -> Result<Self> {
        let seq = record.seq();
        let AgentControlRecordBody::DomainStateCommitted { commit } = record.into_body() else {
            return Err(StoreError::Corrupt(
                "domain index points to another control kind".into(),
            ));
        };
        Ok(Self {
            seq,
            selection: commit.source().generation_selection().cloned(),
            updates: commit.into_updates(),
        })
    }

    /// Resolves a canonical update. Compare indexed fields with the returned head.
    pub fn state(&self, update_index: usize) -> Result<StoreDomainState> {
        let update = update_at(&self.updates, update_index)?;
        Ok(StoreDomainState {
            head: StoreDomainHead::from_update(self.seq, update_index, update),
            snapshot: update.snapshot().clone(),
        })
    }

    /// Resolves a generation index pointing at this control.
    pub fn generation(&self) -> Result<StoreGenerationSelection> {
        StoreGenerationSelection::selected(self.seq, self.selection.as_ref())
    }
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
        Self::selected(record.seq(), commit.source().generation_selection())
    }

    fn selected(
        control_seq: u64,
        selection: Option<&rsi_agent_session_protocol::GenerationSelection>,
    ) -> Result<Self> {
        let selection = selection.ok_or_else(|| {
            StoreError::Corrupt("generation index points to an ordinary state mutation".into())
        })?;
        Ok(Self {
            control_seq,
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
        validate_domain_heads(heads.iter(), watermarks.domain_seq)?;
        if watermarks.domain_seq > watermarks.control_seq {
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
    /// Transfers the sorted set to mutation admission.
    pub fn into_heads(self) -> Vec<StoreDomainHead> {
        self.heads
    }
}

/// Selected domain states and executable identity at one Store snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreDomainStatePage {
    /// Whether Fact 1 at this durable watermark is an imported exchange.
    pub has_imported_exchange: bool,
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
    /// Latest change to the executable selection or its Domain inputs.
    pub fn composition_seq(&self) -> u64 {
        self.domain_control_seq
            .max(self.generation.as_ref().map_or(0, |g| g.control_seq))
    }

    /// Checks the cut and complete-set bounds after [`StoreDomainHead::snapshot_from`]
    /// has resolved each canonical snapshot.
    pub fn validate_positions(&self) -> Result<()> {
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
        validate_domain_heads(
            self.states.iter().map(|entry| &entry.head),
            self.domain_control_seq,
        )
    }
}

/// Projects one canonical commit into derived positions according to its mutation source.
/// Store adapters separately validate Turn provenance and request uniqueness in their transaction.
pub fn domain_heads_after(
    mut heads: Vec<StoreDomainHead>,
    control_seq: u64,
    commit: &DomainStateCommit,
) -> Result<Vec<StoreDomainHead>> {
    let predecessor = control_seq.saturating_sub(1);
    validate_domain_heads(heads.iter(), predecessor)?;
    let baseline = commit.source().is_initial();
    let generation = commit.source().is_generation();
    if let DomainMutationSource::Command { invocation }
    | DomainMutationSource::Continuation { invocation, .. } = commit.source()
        && invocation.expected_revision
            != (rsi_agent_session_protocol::CommandRevision::Durable {
                control_seq: predecessor,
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
    for removed in commit.removed() {
        let index = heads
            .binary_search_by(|head| head.identity.id().cmp(removed.id()))
            .map_err(|_| StoreError::Invalid("removed Domain is absent".into()))?;
        if &heads[index].identity != removed {
            return Err(StoreError::Invalid("removed Domain codec differs".into()));
        }
        heads.remove(index);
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
            if !generation && heads[index].identity != *identity {
                return Err(StoreError::Invalid(
                    "ordinary mutation changed domain codec".into(),
                ));
            }
        } else if generation && update.revision().get() != control_seq {
            return Err(StoreError::Invalid(
                "introduced domain revision differs from its generation control sequence".into(),
            ));
        }
        let head = StoreDomainHead::from_update(control_seq, update_index, update);
        match slot {
            Ok(index) => heads[index] = head,
            Err(index) => heads.insert(index, head),
        }
    }
    validate_domain_heads(heads.iter(), control_seq)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    Ok(heads)
}

fn validate_domain_heads<'a>(
    heads: impl ExactSizeIterator<Item = &'a StoreDomainHead>,
    through: u64,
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
            || head.control_seq > through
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
