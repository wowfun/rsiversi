//! Mechanically bounded complete domain state; semantic validation belongs to its codec.

use crate::{Result, SessionError, validate_identifier};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use smol_str::SmolStr;

/// Opaque current state with its exact CAS predecessor for the next mutation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DomainStateView {
    /// Current durable revision.
    pub revision: DomainRevision,
    /// Complete state; only its exact codec may perform semantic decode.
    pub snapshot: DomainSnapshot,
}

/// Maximum encoded bytes in one complete domain value.
pub const MAXIMUM_DOMAIN_STATE_BYTES: usize = 256 * 1024;
/// Maximum distinct domains admitted by one Session composition.
pub const MAXIMUM_SESSION_DOMAINS: usize = 64;
/// Maximum encoded bytes in one frozen initial domain set.
pub const MAXIMUM_DOMAIN_BASELINE_BYTES: usize = 1024 * 1024;
/// Maximum complete Domain control record, including command input and provenance.
pub const MAXIMUM_DOMAIN_CONTROL_BYTES: usize = 2 * 1024 * 1024;

/// Exact domain name and semantic state codec version.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DomainIdentity {
    #[cfg_attr(any(test, feature = "schema"), schemars(with = "String"))]
    id: SmolStr,
    version: u32,
}

impl DomainIdentity {
    /// Built-in, append-only response review codec.
    pub const AUTO_REVIEW: Self = Self {
        id: SmolStr::new_static("rsi.auto-review"),
        version: 1,
    };

    /// Built-in plugin journal codec.
    pub const PLUGIN_RECORDS: Self = Self {
        id: SmolStr::new_static(crate::PLUGIN_RECORDS_DOMAIN),
        version: crate::PLUGIN_RECORDS_VERSION,
    };

    /// Exact built-in workspace review codec, shared by admission and composition.
    pub const WORKSPACE_REVIEW: Self = Self {
        id: SmolStr::new_static(crate::WORKSPACE_REVIEW_DOMAIN),
        version: 1,
    };

    /// Validates one name and nonzero version. Versions have no implicit compatibility.
    pub fn new(id: impl Into<SmolStr>, version: u32) -> Result<Self> {
        let id = id.into();
        validate_identifier("domain", &id)?;
        if version == 0 {
            return Err(SessionError::Invalid(
                "domain codec version must be nonzero".into(),
            ));
        }
        Ok(Self { id, version })
    }

    /// Returns the durable domain name.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Returns the exact required state codec version.
    pub const fn version(&self) -> u32 {
        self.version
    }
}

impl<'de> Deserialize<'de> for DomainIdentity {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            id: SmolStr,
            version: u32,
        }
        let wire = Wire::deserialize(deserializer)?;
        Self::new(wire.id, wire.version).map_err(serde::de::Error::custom)
    }
}

/// Checked per-domain revision. Zero denotes absence; initial generation uses one.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct DomainRevision(u64);

impl DomainRevision {
    /// Creates a revision from an exact durable counter or expected value.
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    /// Returns the exact counter.
    pub const fn get(self) -> u64 {
        self.0
    }
    /// Advances once, rejecting overflow before mutation.
    pub fn next(self) -> Result<Self> {
        self.0
            .checked_add(1)
            .map(Self)
            .ok_or_else(|| SessionError::Invalid("domain revision overflow".into()))
    }
}

/// Complete bounded JSON value. Null is a value, never an absent-state sentinel.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[cfg_attr(any(test, feature = "schema"), schemars(with = "serde_json::Value"))]
pub struct DomainStateValue {
    value: std::sync::Arc<serde_json::Value>,
    encoded_len: usize,
}

impl DomainStateValue {
    /// Validates JSON structure and canonical byte size at the durable boundary.
    pub fn new(value: serde_json::Value) -> Result<Self> {
        let encoded_len = Self::validated_len(&value)?;
        Ok(Self {
            value: std::sync::Arc::new(value),
            encoded_len,
        })
    }

    /// Returns the canonical byte length of a parsed value within the Domain structure and size limits.
    pub fn validated_len(value: &serde_json::Value) -> Result<usize> {
        crate::checked_json_len(value, "domain state", MAXIMUM_DOMAIN_STATE_BYTES)
    }

    /// Builds JSON directly when the linked producer has already bounded
    /// every field and collection. Use [`Self::encode`] for dynamic output.
    pub fn from_bounded<T: Serialize + ?Sized>(value: &T) -> Result<Self> {
        rsi_counters::observe!(Serialization);
        let value = serde_json::to_value(value)
            .map_err(|error| SessionError::Encoding(error.to_string()))?;
        Self::new(value)
    }

    /// Serializes typed linked state with a bounded output writer before allocating JSON.
    pub fn encode<T: Serialize + ?Sized>(value: &T) -> Result<Self> {
        let mut bytes = Vec::new();
        rsi_counters::observe!(Serialization);
        rsi_counters::observe!(Budgets);
        crate::write_bounded_compact_json(&mut bytes, value, MAXIMUM_DOMAIN_STATE_BYTES)
            .map_err(|error| SessionError::Encoding(error.to_string()))?;
        rsi_counters::observe!(Serialization);
        let value = serde_json::from_slice(&bytes)
            .map_err(|error| SessionError::Encoding(error.to_string()))?;
        Self::new(value)
    }

    /// Borrows the immutable opaque value without requiring a domain codec.
    pub fn value(&self) -> &serde_json::Value {
        &self.value
    }
    /// Returns canonical encoded bytes, excluding the containing control envelope.
    pub const fn encoded_len(&self) -> usize {
        self.encoded_len
    }
}

impl Serialize for DomainStateValue {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        self.value.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for DomainStateValue {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        Self::new(serde_json::Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// Opaque complete state paired with the codec required for typed interpretation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DomainSnapshot {
    identity: DomainIdentity,
    state: DomainStateValue,
    #[cfg_attr(
        any(test, feature = "schema"),
        schemars(with = "crate::ReferenceCollector")
    )]
    references: crate::references::SnapshotReferences,
}

impl DomainSnapshot {
    /// Pairs already bounded values without asserting codec availability or semantic validity.
    pub fn new(identity: DomainIdentity, state: DomainStateValue) -> Self {
        Self {
            identity,
            state,
            references: crate::ReferenceCollector::default().into(),
        }
    }
    /// Attaches canonical references derived by the current owning Domain definition.
    /// This constructor grants no execution or mutation authority.
    #[must_use]
    pub fn with_references(mut self, references: crate::ReferenceCollector) -> Self {
        self.references = references.into();
        self
    }
    /// Canonical references usable without loading the Domain plugin.
    pub fn references(&self) -> &crate::ReferenceCollector {
        self.references.edges()
    }

    /// Returns the required codec identity.
    pub const fn identity(&self) -> &DomainIdentity {
        &self.identity
    }
    /// Returns the opaque state.
    pub const fn state(&self) -> &DomainStateValue {
        &self.state
    }
    /// Exact compact JSON bytes. Names are unescaped ASCII and versions are nonzero.
    pub fn encoded_len(&self) -> usize {
        br#"{"identity":{"id":"","version":},"state":,"references":}"#.len()
            + self.identity.id().len()
            + self.identity.version().ilog10() as usize
            + 1
            + self.state.encoded_len()
            + self.references.encoded_len
    }
    /// Compares exact snapshot bytes without encoding. JSON object order matters here.
    pub fn same_encoding(&self, other: &Self) -> bool {
        self.identity == other.identity
            && self.references == other.references
            && self.state.encoded_len == other.state.encoded_len
            && crate::same_json_encoding(&self.state.value, &other.state.value)
    }

    /// Canonical complete snapshot identity, including the codec name and version.
    pub fn sha256(&self) -> Result<String> {
        payload_digest(b"rsi-domain-snapshot-v2\0", self)
    }
}

/// Durable provenance assigned by Kernel admission, never by a typed proposal.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum DomainMutationSource {
    /// Frozen complete initial domain set in the fresh Session commit.
    Baseline,
    /// Initial generation bound to one saved registration, with no durable file grants.
    WorkspaceEnvironmentChanged {
        /// Executable selection of the first generation.
        selection: crate::GenerationSelection,
        /// Opaque registration assigned at Session creation.
        workspace_id: crate::WorkspaceId,
    },
    /// Kernel commits one executable selection with changed states and explicit removals.
    Generation {
        /// Diagnostic executable identity retained by this canonical commit.
        selection: crate::GenerationSelection,
        /// Absent for fresh admission; otherwise the settled boundary's owning Turn.
        turn_id: Option<crate::TurnId>,
    },
    /// Current-plugin recovery of an existing Session without replaying a Turn.
    Recovery {
        /// Diagnostic current executable identity.
        selection: crate::GenerationSelection,
    },
    /// Authenticated application command routed by its owning Session service.
    Command {
        /// Exact logical request selected by Kernel dispatch, including CAS and arguments.
        invocation: crate::SessionCommandInvocation,
    },
    /// Host continuation command authenticated against one live or settling lease.
    Continuation {
        /// Exact internal callback invocation and CAS predecessor.
        invocation: crate::SessionCommandInvocation,
        /// Exact owning domain selected by the live lease.
        domain: DomainIdentity,
        /// Logical owner selected by the domain controller.
        owner: crate::DomainRequestId,
        /// Complete local input. Dispatch and settlement carry no local input.
        reservation: Option<crate::ContinuationInput>,
    },
    /// Execution contribution charged to its actual admitted Turn.
    Turn {
        /// Kernel-bound originating Turn, including Hook and Tool contributions.
        turn_id: crate::TurnId,
    },
    /// Settled, read-only observer evidence for a potentially completed Turn.
    WorkspaceChangesRecorded {
        /// Turn observed by the review owner.
        turn_id: crate::TurnId,
    },
    /// Claim-bound response review. Only this source may append an enforcement record.
    AutoReview {
        /// Executing Turn whose response is being reviewed.
        turn_id: crate::TurnId,
    },
    /// Authenticated plugin-owned CAS record append, allowed while idle or active.
    PluginRecords {
        /// Registered producer owning the appended slice.
        producer: crate::PluginProducerId,
        /// Canonical SHA-256 hex digest of the originating append request payload.
        request_sha256: String,
    },
}

impl DomainMutationSource {
    /// Fresh admission, before any Domain state exists.
    pub const fn is_initial(&self) -> bool {
        matches!(
            self,
            Self::Baseline
                | Self::WorkspaceEnvironmentChanged { .. }
                | Self::Generation { turn_id: None, .. }
        )
    }

    fn introduces_sparse_domain(&self) -> bool {
        matches!(self, Self::PluginRecords { .. } | Self::AutoReview { .. })
    }

    /// A generation selection with changed states and explicit removals.
    pub const fn is_generation(&self) -> bool {
        matches!(
            self,
            Self::WorkspaceEnvironmentChanged { .. }
                | Self::Generation { .. }
                | Self::Recovery { .. }
        )
    }

    /// Initial Workspace registration, if this Session follows one.
    pub const fn workspace_environment(&self) -> Option<&crate::WorkspaceId> {
        match self {
            Self::WorkspaceEnvironmentChanged { workspace_id, .. } => Some(workspace_id),
            _ => None,
        }
    }

    /// Diagnostic digest selected by a generation commit.
    pub const fn generation_selection(&self) -> Option<&crate::GenerationSelection> {
        match self {
            Self::WorkspaceEnvironmentChanged { selection, .. }
            | Self::Generation { selection, .. }
            | Self::Recovery { selection } => Some(selection),
            _ => None,
        }
    }

    /// Turn attributed by Kernel admission, if this mutation occurs during execution.
    pub const fn turn_id(&self) -> Option<&crate::TurnId> {
        match self {
            Self::Turn { turn_id }
            | Self::AutoReview { turn_id }
            | Self::Generation {
                turn_id: Some(turn_id),
                ..
            } => Some(turn_id),
            _ => None,
        }
    }

    fn validate(&self, updates: &[DomainStateUpdate]) -> Result<()> {
        let replaces = |domain: &DomainIdentity| matches!(updates, [update] if update.snapshot().identity() == domain);
        match self {
            Self::AutoReview { .. } if replaces(&DomainIdentity::AUTO_REVIEW) => Ok(()),
            Self::AutoReview { .. } => {
                Err(SessionError::Invalid("invalid review publication".into()))
            }
            _ if updates.iter().any(|update| {
                update.snapshot.identity.id() == DomainIdentity::AUTO_REVIEW.id()
            }) =>
            {
                Err(SessionError::Invalid(
                    "only the review owner may append enforcement records".into(),
                ))
            }
            Self::WorkspaceChangesRecorded { .. }
                if !replaces(&DomainIdentity::WORKSPACE_REVIEW) =>
            {
                Err(SessionError::Invalid(
                    "review publication requires one review head".into(),
                ))
            }
            Self::Baseline
            | Self::WorkspaceChangesRecorded { .. }
            | Self::WorkspaceEnvironmentChanged { .. }
            | Self::Turn { .. }
            | Self::Generation { .. }
            | Self::Recovery { .. } => Ok(()),
            Self::PluginRecords { request_sha256, .. } => {
                crate::validate_sha256("plugin-records request_sha256", request_sha256)?;
                if !replaces(&DomainIdentity::PLUGIN_RECORDS) {
                    return Err(SessionError::Invalid(
                        "plugin-records commit must replace exactly rsi.plugin-records".into(),
                    ));
                }
                Ok(())
            }
            Self::Continuation { domain, .. } if !replaces(domain) => Err(SessionError::Invalid(
                "continuation commit must replace exactly its owning domain".into(),
            )),
            Self::Command { invocation } | Self::Continuation { invocation, .. } => {
                if let Self::Continuation {
                    owner,
                    reservation: Some(input),
                    ..
                } = self
                {
                    input.validate()?;
                    if &input.owner != owner {
                        return Err(SessionError::Invalid(
                            "continuation reservation changed its owner".into(),
                        ));
                    }
                }
                if matches!(
                    invocation.expected_revision,
                    crate::CommandRevision::Draft { .. }
                ) {
                    return Err(SessionError::Invalid(
                        "durable command has a draft revision".into(),
                    ));
                }
                Ok(())
            }
        }
    }
}

/// Complete replacement at one exact predecessor revision.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DomainStateUpdate {
    expected_revision: DomainRevision,
    revision: DomainRevision,
    snapshot: DomainSnapshot,
}

impl DomainStateUpdate {
    /// Freezes a revision-zero draft value for its first publication.
    pub const fn initial(snapshot: DomainSnapshot) -> Self {
        Self {
            expected_revision: DomainRevision::new(0),
            revision: DomainRevision::new(1),
            snapshot,
        }
    }
    /// Creates a replacement whose successor revision is representable.
    pub fn new(expected_revision: DomainRevision, snapshot: DomainSnapshot) -> Result<Self> {
        Ok(Self {
            expected_revision,
            revision: expected_revision.next()?,
            snapshot,
        })
    }
    /// Introduces an absent Domain at its generation's canonical control sequence.
    pub fn introduced(control_seq: u64, snapshot: DomainSnapshot) -> Result<Self> {
        Self::with_revision(
            DomainRevision::new(0),
            DomainRevision::new(control_seq),
            snapshot,
        )
    }
    fn with_revision(
        expected_revision: DomainRevision,
        revision: DomainRevision,
        snapshot: DomainSnapshot,
    ) -> Result<Self> {
        if revision.get() == 0
            || (expected_revision.get() != 0
                && expected_revision.get().checked_add(1) != Some(revision.get()))
        {
            return Err(SessionError::Invalid(
                "invalid domain successor revision".into(),
            ));
        }
        Ok(Self {
            expected_revision,
            revision,
            snapshot,
        })
    }
    /// Returns the exact required predecessor revision.
    pub const fn expected_revision(&self) -> DomainRevision {
        self.expected_revision
    }
    /// Returns the committed successor, checked at construction and decode.
    pub const fn revision(&self) -> DomainRevision {
        self.revision
    }
    /// Returns the full state and its exact codec identity.
    pub const fn snapshot(&self) -> &DomainSnapshot {
        &self.snapshot
    }
}

impl<'de> Deserialize<'de> for DomainStateUpdate {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            expected_revision: DomainRevision,
            revision: DomainRevision,
            snapshot: DomainSnapshot,
        }
        let wire = Wire::deserialize(deserializer)?;
        Self::with_revision(wire.expected_revision, wire.revision, wire.snapshot)
            .map_err(serde::de::Error::custom)
    }
}

/// Exact contiguous canonical Facts belonging to a mixed domain request.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DomainFactSpan {
    first_seq: u64,
    count: u64,
    bodies_sha256: String,
}

impl DomainFactSpan {
    /// Binds a possibly empty sequence from one Turn without retaining its Facts.
    pub fn for_turn<'a>(
        turn_id: &crate::TurnId,
        facts: impl IntoIterator<Item = &'a crate::SessionFact>,
    ) -> Result<Option<Self>> {
        let mut span = None;
        for fact in facts {
            if fact.body().turn_id() != Some(turn_id) {
                return Err(SessionError::Invalid(
                    "domain request Facts changed the originating Turn".into(),
                ));
            }
            span.get_or_insert_with(DomainFactSpanBuilder::default)
                .push(fact)?;
        }
        span.map(DomainFactSpanBuilder::finish).transpose()
    }
    fn new(first_seq: u64, count: u64, bodies_sha256: String) -> Result<Self> {
        if first_seq == 0
            || count == 0
            || count > crate::MAXIMUM_FACTS_PER_READ as u64
            || first_seq.checked_add(count - 1).is_none()
            || bodies_sha256.len() != 64
            || !bodies_sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(SessionError::Invalid("invalid domain Fact span".into()));
        }
        Ok(Self {
            first_seq,
            count,
            bodies_sha256,
        })
    }
    /// Returns the first bound canonical Fact sequence.
    pub const fn first_seq(&self) -> u64 {
        self.first_seq
    }
    /// Returns the final bound canonical Fact sequence.
    pub const fn last_seq(&self) -> u64 {
        self.first_seq + (self.count - 1)
    }
    /// Returns the number of bound Facts.
    pub const fn count(&self) -> u64 {
        self.count
    }
    /// Returns their source-ordered body digest, excluding sequence and timestamp.
    pub fn bodies_sha256(&self) -> &str {
        &self.bodies_sha256
    }
}

/// Streaming verifier for a mixed request; retains no Fact bodies.
#[derive(Debug, Default)]
pub struct DomainFactSpanBuilder {
    first_seq: Option<u64>,
    count: u64,
    writer: Option<Sha256>,
}

impl DomainFactSpanBuilder {
    /// Adds the next canonical Fact without retaining or copying its body.
    pub fn push(&mut self, fact: &crate::SessionFact) -> Result<()> {
        let first = self.first_seq.unwrap_or(fact.seq());
        if self.count >= crate::MAXIMUM_FACTS_PER_READ as u64
            || first.checked_add(self.count) != Some(fact.seq())
        {
            return Err(SessionError::Invalid(
                "domain Fact span is not bounded and contiguous".into(),
            ));
        }
        let writer = self.writer.get_or_insert_with(|| {
            rsi_counters::observe!(Hashing);
            let mut h = Sha256::new();
            h.update(b"rsi-agent-domain-facts-v1\0[");
            h
        });
        if self.count > 0 {
            writer.update(b",");
        }
        rsi_counters::observe!(Serialization);
        serde_json::to_writer(writer, fact.body())
            .map_err(|error| SessionError::Encoding(error.to_string()))?;
        self.first_seq = Some(first);
        self.count += 1;
        Ok(())
    }
    /// Completes the nonempty source-ordered body digest.
    pub fn finish(self) -> Result<DomainFactSpan> {
        let first = self
            .first_seq
            .ok_or_else(|| SessionError::Invalid("domain Fact span is empty".into()))?;
        let mut writer = self
            .writer
            .ok_or_else(|| SessionError::Invalid("domain Fact span is empty".into()))?;
        writer.update(b"]");
        Ok(DomainFactSpan {
            first_seq: first,
            count: self.count,
            bodies_sha256: hex::encode(writer.finalize()),
        })
    }
}

impl<'de> Deserialize<'de> for DomainFactSpan {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            first_seq: u64,
            count: u64,
            bodies_sha256: String,
        }
        let wire = Wire::deserialize(deserializer)?;
        Self::new(wire.first_seq, wire.count, wire.bodies_sha256).map_err(serde::de::Error::custom)
    }
}

/// One bounded canonical domain request; all replacements and its receipt commit together.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(transparent)]
#[cfg_attr(any(test, feature = "schema"), schemars(with = "DomainRequest"))]
pub struct DomainStateCommit(std::sync::Arc<DomainRequest>);

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct DomainRequest {
    request_id: Option<crate::DomainRequestId>,
    source: DomainMutationSource,
    updates: Vec<DomainStateUpdate>,
    removed: Vec<DomainIdentity>,
    fact_span: Option<DomainFactSpan>,
    command_inputs: Vec<crate::CommandMessage>,
    request_sha256: String,
}

impl DomainStateCommit {
    /// Validates provenance, distinct names, revision classes and aggregate size.
    /// Replacements must already be ordered by durable domain name.
    pub fn new(
        request_id: Option<crate::DomainRequestId>,
        source: DomainMutationSource,
        updates: Vec<DomainStateUpdate>,
    ) -> Result<Self> {
        Self::new_with_command_inputs(request_id, source, updates, vec![])
    }
    /// Seals a replacement generation with its exact removed owners.
    /// An originating Turn selects a live replacement. Recovery has no originating Turn.
    pub fn adopt_generation(
        selection: crate::GenerationSelection,
        turn_id: Option<crate::TurnId>,
        updates: Vec<DomainStateUpdate>,
        removed: Vec<DomainIdentity>,
    ) -> Result<Self> {
        let source = if turn_id.is_some() {
            DomainMutationSource::Generation { selection, turn_id }
        } else {
            DomainMutationSource::Recovery { selection }
        };
        Self::assemble(None, source, updates, removed, None, vec![])
    }

    /// Seals one Turn request with its final updates and accompanying Facts.
    pub fn turn_request<'a>(
        request_id: crate::DomainRequestId,
        turn_id: crate::TurnId,
        updates: Vec<DomainStateUpdate>,
        facts: impl IntoIterator<Item = &'a crate::SessionFact>,
    ) -> Result<Self> {
        let span = DomainFactSpan::for_turn(&turn_id, facts)?;
        Self::assemble(
            Some(request_id),
            DomainMutationSource::Turn { turn_id },
            updates,
            vec![],
            span,
            vec![],
        )
    }
    /// Validates one atomic publication, including commands with inputs only.
    /// Non-generation publications require at least one replacement or input.
    pub fn new_with_command_inputs(
        request_id: Option<crate::DomainRequestId>,
        source: DomainMutationSource,
        updates: Vec<DomainStateUpdate>,
        inputs: Vec<crate::CommandMessage>,
    ) -> Result<Self> {
        Self::assemble(request_id, source, updates, vec![], None, inputs)
    }

    fn assemble(
        request_id: Option<crate::DomainRequestId>,
        source: DomainMutationSource,
        updates: Vec<DomainStateUpdate>,
        removed: Vec<DomainIdentity>,
        fact_span: Option<DomainFactSpan>,
        command_inputs: Vec<crate::CommandMessage>,
    ) -> Result<Self> {
        Self::assemble_with_digest(
            request_id,
            source,
            updates,
            removed,
            fact_span,
            command_inputs,
            None,
        )
    }

    fn assemble_with_digest(
        request_id: Option<crate::DomainRequestId>,
        source: DomainMutationSource,
        updates: Vec<DomainStateUpdate>,
        removed: Vec<DomainIdentity>,
        fact_span: Option<DomainFactSpan>,
        command_inputs: Vec<crate::CommandMessage>,
        trusted_sha256: Option<String>,
    ) -> Result<Self> {
        source.validate(&updates)?;
        let baseline = source.is_initial();
        if !baseline
            && (source.is_generation() || matches!(source, DomainMutationSource::AutoReview { .. }))
                != request_id.is_none()
        {
            return Err(SessionError::Invalid(
                "invalid domain request identity for this source".into(),
            ));
        }
        if let DomainMutationSource::Command { invocation }
        | DomainMutationSource::Continuation { invocation, .. } = &source
            && Some(&invocation.request_id) != request_id.as_ref()
        {
            return Err(SessionError::Invalid(
                "command and domain request identities differ".into(),
            ));
        }
        if updates.len() > MAXIMUM_SESSION_DOMAINS {
            return Err(SessionError::Invalid(
                "domain commit exceeds 64 complete replacements".into(),
            ));
        }
        if updates
            .windows(2)
            .any(|pair| pair[0].snapshot.identity.id() >= pair[1].snapshot.identity.id())
        {
            return Err(SessionError::Invalid(
                "domain replacements must use distinct ascending names".into(),
            ));
        }
        // At most 64 bounded values and 1,024 bounded edges per value fit even on 32-bit hosts.
        let mut bytes = 0_usize;
        let mut edges = 0;
        for update in &updates {
            // A nonzero predecessor already guarantees a single advance.
            if !source.is_generation()
                && update.expected_revision.get() == 0
                && update.revision.get() != 1
            {
                return Err(SessionError::Invalid(
                    "ordinary domain mutation must advance its revision once".into(),
                ));
            }
            if (baseline && update.expected_revision.get() != 0)
                || (!baseline
                    && !source.is_generation()
                    && !source.introduces_sparse_domain()
                    && update.expected_revision.get() == 0)
            {
                return Err(SessionError::Invalid(
                    "domain source cannot introduce an absent domain".into(),
                ));
            }
            bytes += update.snapshot.encoded_len();
            edges += update.snapshot.references().iter().len();
        }
        if edges > crate::MAXIMUM_RECORD_REFERENCES {
            crate::ReferenceCollector::check_union(
                updates.iter().map(|update| update.snapshot.references()),
            )
            .map_err(SessionError::Invalid)?;
        }
        if bytes > MAXIMUM_DOMAIN_BASELINE_BYTES {
            return Err(SessionError::TooLarge {
                kind: "domain replacement set",
                maximum: MAXIMUM_DOMAIN_BASELINE_BYTES,
                actual: bytes,
            });
        }
        let mut commit = DomainRequest {
            request_id,
            source,
            updates,
            removed,
            fact_span,
            command_inputs,
            request_sha256: String::new(),
        };
        commit.validate_command_inputs()?;
        commit.validate_removed()?;
        if commit.fact_span.is_some() && !matches!(commit.source, DomainMutationSource::Turn { .. })
        {
            return Err(SessionError::Invalid(
                "only a Turn domain request binds Facts".into(),
            ));
        }
        commit.request_sha256 = match trusted_sha256 {
            Some(existing) => {
                crate::validate_sha256("domain request", &existing)?;
                existing
            }
            None => commit.request_digest()?,
        };
        Ok(Self(std::sync::Arc::new(commit)))
    }
}

impl DomainRequest {
    fn validate_removed(&self) -> Result<()> {
        let removed = &self.removed;
        if removed.contains(&DomainIdentity::AUTO_REVIEW)
            || (!removed.is_empty() && (!self.source.is_generation() || self.source.is_initial()))
            || removed.len() > MAXIMUM_SESSION_DOMAINS
            || removed.windows(2).any(|pair| pair[0].id() >= pair[1].id())
        {
            return Err(SessionError::Invalid(
                "generation removals must be bounded, sorted and distinct".into(),
            ));
        }
        let mut updates = self.updates.iter().peekable();
        for id in removed {
            while let Some(update) = updates.peek() {
                match update.snapshot().identity().id().cmp(id.id()) {
                    std::cmp::Ordering::Less => {
                        updates.next();
                    }
                    std::cmp::Ordering::Greater => break,
                    std::cmp::Ordering::Equal => {
                        return Err(SessionError::Invalid(
                            "generation removals must be disjoint from updates".into(),
                        ));
                    }
                }
            }
        }
        Ok(())
    }
    fn validate_command_inputs(&self) -> Result<()> {
        let inputs = &self.command_inputs;
        if self.updates.is_empty() && inputs.is_empty() && !self.source.is_generation() {
            return Err(SessionError::Invalid(
                "commit requires a domain replacement or command input".into(),
            ));
        }
        if !(inputs.is_empty()
            || self.source.is_initial()
            || matches!(self.source, DomainMutationSource::Command { .. }))
        {
            return Err(SessionError::Invalid(
                "only initial-state and command commits bind command input".into(),
            ));
        }
        let invocation = match &self.source {
            DomainMutationSource::Command { invocation } => Some(invocation),
            _ => None,
        };
        let starter = self.first_command_source();
        if self.source.is_initial()
            && self.request_id.as_ref() != starter.map(|source| &source.request_id)
        {
            return Err(SessionError::Invalid(
                "initial request identity must match the first command task".into(),
            ));
        }
        crate::CommandMessage::validate_batch(inputs, invocation, starter)
    }

    fn request_digest(&self) -> Result<String> {
        #[derive(Serialize)]
        struct Payload<'a> {
            source: &'a DomainMutationSource,
            updates: &'a [DomainStateUpdate],
            removed: &'a [DomainIdentity],
            facts_sha256: Option<&'a str>,
            command_inputs: &'a [crate::CommandMessage],
        }
        rsi_counters::observe!(Fingerprinting);
        payload_digest(
            b"rsi-agent-domain-request-v3\0",
            &Payload {
                source: &self.source,
                updates: &self.updates,
                removed: &self.removed,
                facts_sha256: self.fact_span.as_ref().map(DomainFactSpan::bodies_sha256),
                command_inputs: &self.command_inputs,
            },
        )
    }

    fn first_command_source(&self) -> Option<&crate::CommandMessageSource> {
        let input = self.command_inputs.last()?;
        if self.source.is_initial()
            && input.delivery == crate::MessageDelivery::NextTurn
            && let crate::AgentMessageSource::Command { source } = &input.message.source
        {
            return Some(source);
        }
        None
    }
}

impl DomainStateCommit {
    /// Exact owners removed from the active set by this generation.
    pub fn removed(&self) -> &[DomainIdentity] {
        &self.0.removed
    }
    /// Exact ordered inputs that must be accepted in this same transaction.
    pub fn command_inputs(&self) -> &[crate::CommandMessage] {
        &self.0.command_inputs
    }
    /// Original invocation identity when a command created this Session.
    pub fn first_command_source(&self) -> Option<&crate::CommandMessageSource> {
        self.0.first_command_source()
    }
    /// Returns the exact canonical Fact interval, absent for control-only requests.
    pub fn fact_span(&self) -> Option<&DomainFactSpan> {
        self.0.fact_span.as_ref()
    }
    /// Returns the idempotent request identity; baseline has no client request.
    pub fn request_id(&self) -> Option<&crate::DomainRequestId> {
        self.0.request_id.as_ref()
    }
    /// Returns the admitted provenance.
    pub fn source(&self) -> &DomainMutationSource {
        &self.0.source
    }
    /// Returns the complete ordered replacements.
    pub fn updates(&self) -> &[DomainStateUpdate] {
        &self.0.updates
    }
    /// Returns the content identity independent of control sequence and timestamp.
    pub fn request_sha256(&self) -> &str {
        &self.0.request_sha256
    }
}

std::thread_local! {
    static TRUST_DURABLE_DIGEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Evaluates `operation` trusting already-admitted, checksummed durable domain digests
/// after structural SHA-256 format validation, avoiding redundant re-serialization on reads.
pub fn with_trusted_durable_digest<R>(operation: impl FnOnce() -> R) -> R {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            TRUST_DURABLE_DIGEST.with(|flag| flag.set(self.0));
        }
    }
    let previous = TRUST_DURABLE_DIGEST.with(|flag| flag.replace(true));
    let _reset = Reset(previous);
    operation()
}

pub(crate) fn is_trusted_durable_digest() -> bool {
    TRUST_DURABLE_DIGEST.with(std::cell::Cell::get)
}

impl<'de> Deserialize<'de> for DomainStateCommit {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let wire = DomainRequest::deserialize(deserializer)?;
        let trust = is_trusted_durable_digest();
        if trust {
            return Self::assemble_with_digest(
                wire.request_id,
                wire.source,
                wire.updates,
                wire.removed,
                wire.fact_span,
                wire.command_inputs,
                Some(wire.request_sha256),
            )
            .map_err(serde::de::Error::custom);
        }
        let commit = Self::assemble(
            wire.request_id,
            wire.source,
            wire.updates,
            wire.removed,
            wire.fact_span,
            wire.command_inputs,
        )
        .map_err(serde::de::Error::custom)?;
        if commit.request_sha256() != wire.request_sha256 {
            return Err(serde::de::Error::custom(
                "domain request digest does not match complete provenance and replacements",
            ));
        }
        Ok(commit)
    }
}

fn payload_digest(domain: &[u8], payload: &impl Serialize) -> Result<String> {
    rsi_counters::observe!(Hashing);
    let mut writer = Sha256::new();
    writer.update(domain);
    rsi_counters::observe!(Serialization);
    serde_json::to_writer(&mut writer, payload)
        .map_err(|error| SessionError::Encoding(error.to_string()))?;
    Ok(hex::encode(writer.finalize()))
}
