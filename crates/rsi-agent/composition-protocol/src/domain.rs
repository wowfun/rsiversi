//! Typed definitions and exact frozen-generation proposals. No persistence authority.

use rsi_agent_session_protocol::{
    DomainIdentity, DomainMutationSource, DomainRevision, DomainSnapshot, DomainStateCommit,
    DomainStateUpdate, DomainStateValue, DomainStateView, MAXIMUM_DOMAIN_BASELINE_BYTES,
    MAXIMUM_SESSION_DOMAINS, PLUGIN_RECORDS_DOMAIN, PluginRecords, ReferenceCollector,
    SessionPermission,
};
use serde::{Serialize, de::DeserializeOwned};
use std::{collections::BTreeMap, fmt, marker::PhantomData, sync::Arc};
use thiserror::Error;

/// Domain contract failures before any mutation is admitted.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum DomainError {
    /// State encoding or semantic validation failed.
    #[error("invalid domain {domain} state: {reason}")]
    InvalidState {
        /// Owning domain name.
        domain: String,
        /// Bounded owner-supplied diagnostic.
        reason: String,
    },
    /// The exact state version is unavailable.
    #[error("unsupported domain codec: {0:?}")]
    Unsupported(DomainIdentity),
    /// Execution requires a frozen state for every declared domain.
    #[error("domain baseline is missing required state: {0:?}")]
    MissingState(DomainIdentity),
    /// Draft replacement is initial state, not a mutation of a durable revision.
    #[error("draft baseline proposals require expected revision zero")]
    BaselineRevision,
    /// A definition or proposal came from another frozen generation.
    #[error("domain handle belongs to another generation")]
    WrongGeneration,
    /// Two definitions claim one durable name.
    #[error("duplicate domain definition: {0}")]
    Duplicate(String),
    /// Domain count or aggregate initial-state bytes exceed their bound.
    #[error("domain catalog capacity exceeded")]
    Capacity,
    /// The unpublished stage no longer admits definitions.
    #[error("domain registration stage is closed")]
    Closed,
    /// The exact Runtime generation cannot publish this registration.
    #[error("domain registration ownership is unavailable")]
    RegistrationUnavailable,
}

type Result<T> = std::result::Result<T, DomainError>;

/// Built-in codec for `rsi.plugin-records` so reference maintenance and fork inheritance
/// remain operational even when external plugin hosts are offline or disabled.
///
/// # Errors
/// Returns an error if the initial state fails domain validation.
pub fn plugin_records_domain() -> Result<DomainDefinition<PluginRecords>> {
    DomainDefinition::new(
        PluginRecords::domain_identity(),
        &PluginRecords::default(),
        PluginRecords::validate,
        DomainReferencePolicy::Visit(PluginRecords::references),
    )
    .map(|definition| definition.with_fork_policy(DomainForkPolicy::Inherit))
}

/// Codec shared by the permission editor and previously selected execution policy.
///
/// # Errors
/// Returns an error if the initial state fails domain validation.
#[allow(clippy::missing_panics_doc)]
pub fn session_permission_domain() -> Result<DomainDefinition<Option<SessionPermission>>> {
    DomainDefinition::new(
        DomainIdentity::new(SessionPermission::DOMAIN, SessionPermission::VERSION)
            .expect("static permission identity"),
        &None::<SessionPermission>,
        |state| {
            state.as_ref().map_or(Ok(()), |value| {
                value.validate().map_err(|error| error.to_string())
            })
        },
        DomainReferencePolicy::None,
    )
    .map(|definition| definition.with_fork_policy(DomainForkPolicy::ResetToInitial))
}

/// Initial-state behavior selected by an immutable domain definition.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DomainForkPolicy {
    /// Overlay validated parent state on the target's initial state.
    #[default]
    Inherit,
    /// Retain this definition's initial state independently of parent history.
    ResetToInitial,
    /// A fork contribution must supply a validated target initial state.
    Transform,
}

/// Mandatory immutable reference semantics for a decoded Domain state.
#[derive(Debug)]
pub enum DomainReferencePolicy<T> {
    /// This type contains no Session or Agent-CAS references.
    None,
    /// Pure bounded visitor over typed fields; errors reject maintenance coverage.
    Visit(fn(&T, &mut ReferenceCollector) -> std::result::Result<(), String>),
}
impl<T> Copy for DomainReferencePolicy<T> {}
impl<T> Clone for DomainReferencePolicy<T> {
    fn clone(&self) -> Self {
        *self
    }
}

trait Codec: fmt::Debug + Send + Sync {
    fn identity(&self) -> &DomainIdentity;
    fn references(&self, state: &DomainStateValue) -> Result<ReferenceCollector>;
    fn fork_policy(&self) -> DomainForkPolicy;
    fn initial(&self) -> &DomainSnapshot;
}

struct TypedCodec<T> {
    initial: DomainSnapshot,
    fork_policy: DomainForkPolicy,
    validate: fn(&T) -> std::result::Result<(), String>,
    references: DomainReferencePolicy<T>,
    marker: PhantomData<T>,
}

impl<T> fmt::Debug for TypedCodec<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DomainDefinition")
            .field("identity", self.initial.identity())
            .finish_non_exhaustive()
    }
}

impl<T: DeserializeOwned + Send + Sync> TypedCodec<T> {
    fn decode(&self, state: &DomainStateValue) -> Result<T> {
        let value = T::deserialize(state.value()).map_err(|_| {
            invalid(
                self.initial.identity(),
                "state does not match its typed codec",
            )
        })?;
        (self.validate)(&value).map_err(|reason| invalid(self.initial.identity(), &reason))?;
        Ok(value)
    }
}

impl<T: DeserializeOwned + Send + Sync + 'static> Codec for TypedCodec<T> {
    fn identity(&self) -> &DomainIdentity {
        self.initial.identity()
    }
    fn references(&self, state: &DomainStateValue) -> Result<ReferenceCollector> {
        let value = self.decode(state)?;
        let mut output = ReferenceCollector::default();
        if let DomainReferencePolicy::Visit(visit) = self.references {
            visit(&value, &mut output).map_err(|reason| invalid(self.identity(), &reason))?;
        }
        Ok(output)
    }
    fn fork_policy(&self) -> DomainForkPolicy {
        self.fork_policy
    }
    fn initial(&self) -> &DomainSnapshot {
        &self.initial
    }
}

/// Typed state authority: exact codec identity, validated initial state and pure validator.
pub struct DomainDefinition<T> {
    codec: Arc<TypedCodec<T>>,
}

impl<T> Clone for DomainDefinition<T> {
    fn clone(&self) -> Self {
        Self {
            codec: self.codec.clone(),
        }
    }
}

impl<T> fmt::Debug for DomainDefinition<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.codec.fmt(f)
    }
}

impl<T: Serialize + DeserializeOwned + Send + Sync + 'static> DomainDefinition<T> {
    /// Validates and freezes an initial value with its effect-free semantic validator.
    ///
    /// # Errors
    /// Rejects semantic, serialization, or structural failures as `InvalidState`.
    pub fn new(
        identity: DomainIdentity,
        initial: &T,
        validate: fn(&T) -> std::result::Result<(), String>,
        references: DomainReferencePolicy<T>,
    ) -> Result<Self> {
        let state = encode(&identity, initial)?;
        let mut codec = TypedCodec {
            initial: DomainSnapshot::new(identity, state),
            fork_policy: DomainForkPolicy::Inherit,
            validate,
            references,
            marker: PhantomData,
        };
        // The serialized representation is the state that will actually be committed.
        let references = codec.references(codec.initial.state())?;
        codec.initial = codec.initial.with_references(references);
        Ok(Self {
            codec: Arc::new(codec),
        })
    }
    /// Creates a definition with an explicit generation-frozen fork policy.
    #[must_use]
    pub fn with_fork_policy(self, policy: DomainForkPolicy) -> Self {
        Self {
            codec: Arc::new(TypedCodec {
                initial: self.codec.initial.clone(),
                fork_policy: policy,
                validate: self.codec.validate,
                references: self.codec.references,
                marker: PhantomData,
            }),
        }
    }
    /// Returns the durable codec identity.
    pub fn identity(&self) -> &DomainIdentity {
        self.codec.identity()
    }
    /// Erases only the state type for a frozen heterogeneous catalog.
    pub fn registration(&self) -> DomainRegistration {
        DomainRegistration(self.codec.clone())
    }
    /// Registers under the caller's exact Meta generation and returns its typed handle and lease.
    ///
    /// # Errors
    /// Propagates closed-stage, duplicate, capacity, or lifecycle admission errors.
    pub fn register(
        &self,
        registrar: &dyn DomainRegistrar,
        context: &rsi_meta::RegistrationContext,
    ) -> Result<(DomainHandle<T>, rsi_meta::RegistrationLease)> {
        let (binding, lease) = registrar.register(context, self.registration())?;
        Ok((self.bind(&binding)?, lease))
    }
    /// Recovers a typed handle from this definition's exact staged registration.
    ///
    /// # Errors
    /// Returns `WrongGeneration` when the binding does not own this definition.
    pub fn bind(&self, binding: &DomainBinding) -> Result<DomainHandle<T>> {
        let codec: Arc<dyn Codec> = self.codec.clone();
        if !Arc::ptr_eq(&codec, &binding.entry.codec) {
            return Err(DomainError::WrongGeneration);
        }
        Ok(DomainHandle {
            definition: self.clone(),
            binding: binding.clone(),
        })
    }
}

/// Opaque validated definition accepted by a generation's composition stage.
#[derive(Clone, Debug)]
pub struct DomainRegistration(Arc<dyn Codec>);

/// Opaque exact staged registration; withdrawal cannot revoke a later replacement.
#[derive(Clone, Debug)]
pub struct DomainBinding {
    generation: Arc<()>,
    entry: Arc<Entry>,
}

impl DomainBinding {
    /// Returns the definition identity; this is not mutation authority.
    pub fn identity(&self) -> &DomainIdentity {
        self.entry.codec.identity()
    }
}

/// Write-only definition admission for one unpublished Agent generation.
pub trait DomainRegistrar: fmt::Debug + Send + Sync + 'static {
    /// Owns registration with an exact lifecycle credential and withdrawable lease.
    ///
    /// # Errors
    /// Rejects closed stages, duplicate names, exhausted capacity or unavailable owners.
    fn register(
        &self,
        context: &rsi_meta::RegistrationContext,
        definition: DomainRegistration,
    ) -> Result<(DomainBinding, rsi_meta::RegistrationLease)>;
}

/// Nominal Local contract for the unpublished domain registrar.
#[derive(Debug)]
pub struct DomainRegistrarContract;
impl rsi_meta_contract::LocalContract for DomainRegistrarContract {
    const KEY: &'static str = "rsi.agent.domain-registrar";
    type Service = dyn DomainRegistrar;
}

#[derive(Debug)]
struct Entry {
    codec: Arc<dyn Codec>,
}

/// Pure unpublished definition set. Its host owns registration lifecycle and sealing.
#[derive(Debug, Default)]
pub struct DomainCatalogBuilder {
    generation: Arc<()>,
    definitions: BTreeMap<String, Arc<Entry>>,
}

impl DomainCatalogBuilder {
    /// Keeps an explicit file-access selection enforceable when a new preset omits its editor.
    ///
    /// # Errors
    /// Returns an error if registering the retained domain definition fails.
    pub fn retain_permission(&mut self, states: &[DomainSnapshot]) -> Result<()> {
        if !self.definitions.contains_key(SessionPermission::DOMAIN)
            && let Some(snapshot) = states
                .iter()
                .find(|state| state.identity().id() == SessionPermission::DOMAIN)
            && !snapshot.state().value().is_null()
        {
            self.register(session_permission_domain()?.registration())?;
        }
        Ok(())
    }
    /// Keeps existing `rsi.plugin-records` state valid across preset changes and offline forks.
    ///
    /// # Errors
    /// Returns an error if registering the retained domain definition fails.
    pub fn retain_plugin_records(&mut self, states: &[DomainSnapshot]) -> Result<()> {
        if !self.definitions.contains_key(PLUGIN_RECORDS_DOMAIN)
            && states
                .iter()
                .any(|state| state.identity().id() == PLUGIN_RECORDS_DOMAIN)
        {
            self.register(plugin_records_domain()?.registration())?;
        }
        Ok(())
    }
    /// Creates one unique empty generation.
    pub fn new() -> Self {
        Self::default()
    }
    /// Admits one unique definition and returns its exact registration identity.
    ///
    /// # Errors
    /// Returns `Duplicate` or `Capacity` before changing the set.
    pub fn register(&mut self, definition: DomainRegistration) -> Result<DomainBinding> {
        let id = definition.0.identity().id();
        if self.definitions.contains_key(id) {
            return Err(DomainError::Duplicate(id.into()));
        }
        if self.definitions.len() >= MAXIMUM_SESSION_DOMAINS {
            return Err(DomainError::Capacity);
        }
        let id = id.to_owned();
        let entry = Arc::new(Entry {
            codec: definition.0,
        });
        self.definitions.insert(id, entry.clone());
        Ok(DomainBinding {
            generation: self.generation.clone(),
            entry,
        })
    }
    /// Withdraws only the matching live registration in this unpublished set.
    pub fn withdraw(&mut self, binding: &DomainBinding) -> bool {
        let id = binding.entry.codec.identity().id();
        if Arc::ptr_eq(&self.generation, &binding.generation)
            && self
                .definitions
                .get(id)
                .is_some_and(|entry| Arc::ptr_eq(entry, &binding.entry))
        {
            self.definitions.remove(id);
            true
        } else {
            false
        }
    }
    /// Consumes the mutable set and freezes its aggregate-bounded initial states.
    ///
    /// # Errors
    /// Returns `Capacity` when the combined baseline exceeds its encoded byte limit.
    pub fn finish(self) -> Result<DomainCatalog> {
        let mut bytes = 0_usize;
        for entry in self.definitions.values() {
            let size = entry
                .codec
                .initial()
                .encoded_len()
                .map_err(|_| DomainError::Capacity)?;
            bytes = bytes.checked_add(size).ok_or(DomainError::Capacity)?;
            if bytes > MAXIMUM_DOMAIN_BASELINE_BYTES {
                return Err(DomainError::Capacity);
            }
        }
        let baseline = self
            .definitions
            .values()
            .map(|entry| entry.codec.initial().clone())
            .collect();
        Ok(DomainCatalog {
            inner: Arc::new(Catalog {
                generation: self.generation,
                definitions: self.definitions,
                baseline,
            }),
        })
    }
}

/// Unique definitions and their bounded baseline, immutable after construction.
#[derive(Clone, Debug)]
pub struct DomainCatalog {
    inner: Arc<Catalog>,
}

#[derive(Debug)]
struct Catalog {
    generation: Arc<()>,
    definitions: BTreeMap<String, Arc<Entry>>,
    baseline: Arc<[DomainSnapshot]>,
}

impl DomainCatalog {
    /// Freezes unique domain names and validates aggregate initial-state bounds.
    ///
    /// # Errors
    /// Rejects duplicate names, excessive definition count or oversized baselines.
    pub fn new(definitions: impl IntoIterator<Item = DomainRegistration>) -> Result<Self> {
        let mut stage = DomainCatalogBuilder::new();
        for definition in definitions {
            stage.register(definition)?;
        }
        stage.finish()
    }

    /// Binds a typed definition to this exact frozen catalog, without exposing a writer.
    ///
    /// # Errors
    /// Returns `WrongGeneration` unless the exact definition belongs to this catalog.
    pub fn bind<T: Serialize + DeserializeOwned + Send + Sync + 'static>(
        &self,
        definition: &DomainDefinition<T>,
    ) -> Result<DomainHandle<T>> {
        let entry = self
            .inner
            .definitions
            .get(definition.identity().id())
            .ok_or(DomainError::WrongGeneration)?;
        definition.bind(&DomainBinding {
            generation: self.inner.generation.clone(),
            entry: entry.clone(),
        })
    }

    /// Borrows complete initial states in stable domain-name order.
    pub fn baseline(&self) -> &[DomainSnapshot] {
        &self.inner.baseline
    }

    /// Whether this composition has a codec for the named Session domain.
    pub fn contains(&self, domain: &str) -> bool {
        self.inner.definitions.contains_key(domain)
    }

    /// Checks codec availability and semantic state validity for execution admission.
    ///
    /// # Errors
    /// Returns `Unsupported` for missing versions or `InvalidState` for invalid payloads.
    pub fn validate_snapshot(&self, snapshot: &DomainSnapshot) -> Result<()> {
        let identity = snapshot.identity();
        match self.inner.definitions.get(identity.id()) {
            Some(entry) if entry.codec.identity() == identity => {
                let references = entry.codec.references(snapshot.state())?;
                if &references != snapshot.references() {
                    return Err(invalid(
                        identity,
                        "canonical references differ from the owning definition",
                    ));
                }
                Ok(())
            }
            None if identity == &PluginRecords::domain_identity() => {
                PluginRecords::from_snapshot(snapshot)
                    .map(drop)
                    .map_err(|error| invalid(identity, &error.to_string()))
            }
            _ => Err(DomainError::Unsupported(identity.clone())),
        }
    }

    /// Validates a complete set of borrowed snapshots without importing defaults for missing state.
    ///
    /// # Errors
    /// Rejects missing/unsupported codecs, duplicate names, oversized sets or invalid typed values.
    pub fn validate_complete_states<'a>(
        &self,
        states: impl IntoIterator<Item = &'a DomainSnapshot, IntoIter: ExactSizeIterator>,
    ) -> Result<()> {
        let states = states.into_iter();
        if states.len() > MAXIMUM_SESSION_DOMAINS {
            return Err(DomainError::Capacity);
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut bytes = 0_usize;
        for snapshot in states {
            if !seen.insert(snapshot.identity().id()) {
                return Err(DomainError::Duplicate(snapshot.identity().id().into()));
            }
            bytes = bytes
                .checked_add(snapshot.encoded_len().map_err(|_| DomainError::Capacity)?)
                .ok_or(DomainError::Capacity)?;
            if bytes > MAXIMUM_DOMAIN_BASELINE_BYTES {
                return Err(DomainError::Capacity);
            }
            self.validate_snapshot(snapshot)?;
        }
        for (id, entry) in &self.inner.definitions {
            if !seen.contains(id.as_str()) {
                return Err(DomainError::MissingState(entry.codec.identity().clone()));
            }
        }
        Ok(())
    }

    /// Validates the exact process-local issuer; a validated proposal cannot be relabeled.
    ///
    /// # Errors
    /// Returns `WrongGeneration` for another catalog or a withdrawn registration.
    pub fn validate_proposal<'a>(
        &self,
        proposal: &'a ValidatedDomainProposal,
    ) -> Result<&'a DomainStateValue> {
        if !Arc::ptr_eq(&self.inner.generation, &proposal.binding.generation)
            || !self
                .inner
                .definitions
                .get(proposal.snapshot.identity().id())
                .is_some_and(|entry| Arc::ptr_eq(entry, &proposal.binding.entry))
        {
            return Err(DomainError::WrongGeneration);
        }
        Ok(proposal.snapshot.state())
    }
}

impl Default for DomainCatalog {
    fn default() -> Self {
        Self {
            inner: Arc::new(Catalog {
                generation: Arc::new(()),
                definitions: BTreeMap::new(),
                baseline: Arc::from([]),
            }),
        }
    }
}

/// Process-local actual initial state for a draft or fresh admission.
/// Empty means the frozen empty set; a nonempty value supplies the sole baseline control.
#[derive(Clone, Debug)]
pub struct DomainBaseline {
    catalog: DomainCatalog,
    commit: Option<Arc<DomainStateCommit>>,
    retained: BTreeMap<String, Arc<dyn DomainRetention>>,
    sources: Vec<Arc<dyn DomainRetention>>,
}

impl DomainBaseline {
    pub(crate) fn ensure_catalog(&self, catalog: &DomainCatalog) -> Result<()> {
        if Arc::ptr_eq(&self.catalog.inner, &catalog.inner) {
            Ok(())
        } else {
            Err(DomainError::WrongGeneration)
        }
    }
    /// Freezes the defaults of the exact selected catalog.
    ///
    /// # Errors
    /// Rejects a baseline that cannot satisfy the canonical complete-request bounds.
    pub fn new(catalog: DomainCatalog) -> Result<Self> {
        let updates = catalog
            .baseline()
            .iter()
            .cloned()
            .map(DomainStateUpdate::initial)
            .collect();
        let commit = baseline_commit(updates)?.map(Arc::new);
        Ok(Self {
            catalog,
            commit,
            retained: BTreeMap::new(),
            sources: vec![],
        })
    }

    /// Retains captured source resources until this baseline is released.
    pub fn retain<T: fmt::Debug + Send + Sync + 'static>(&mut self, source: Arc<T>) {
        self.sources.push(source);
    }

    /// Revalidates captured values in another generation without replaying callbacks.
    ///
    /// # Errors
    /// Rejects missing, incompatible or invalid codecs and aggregate bounds.
    pub fn rebind(&self, catalog: DomainCatalog) -> Result<Self> {
        if Arc::ptr_eq(&self.catalog.inner, &catalog.inner) {
            return Ok(self.clone());
        }
        for snapshot in self.initial_states() {
            catalog.validate_snapshot(snapshot)?;
        }
        // Keep the original commit until the new catalog introduces a name.
        let mut saved = self.updates();
        let mut merged = Vec::new();
        for initial in catalog.baseline() {
            if let Err(index) = update_index(saved, initial.identity().id()) {
                if merged.is_empty() {
                    merged.reserve(catalog.baseline().len());
                }
                let (before, after) = saved.split_at(index);
                merged.extend_from_slice(before);
                merged.push(DomainStateUpdate::initial(initial.clone()));
                saved = after;
            }
        }
        let commit = if merged.is_empty() {
            self.commit.clone()
        } else {
            merged.extend_from_slice(saved);
            baseline_commit(merged)?.map(Arc::new)
        };
        Ok(Self {
            catalog,
            commit,
            retained: self.retained.clone(),
            sources: self.sources.clone(),
        })
    }

    /// Replaces one typed initial value without creating a durable revision.
    ///
    /// # Errors
    /// Rejects a different generation, nonzero predecessor or aggregate capacity failure.
    /// Failure preserves the entire previous baseline.
    pub fn apply(&mut self, proposal: &ValidatedDomainProposal) -> Result<()> {
        self.apply_batch(std::slice::from_ref(proposal))
    }

    /// Replaces a bounded distinct-domain initial batch atomically.
    ///
    /// # Errors
    /// Rejects duplicate domains, wrong generations, revisions or aggregate bounds.
    /// Failure leaves all previous values and their digest intact.
    pub fn apply_batch(&mut self, proposals: &[ValidatedDomainProposal]) -> Result<()> {
        if proposals.is_empty() {
            return Ok(());
        }
        if proposals.len() > MAXIMUM_SESSION_DOMAINS {
            return Err(DomainError::Capacity);
        }
        let mut updates = self.updates().to_vec();
        self.overlay_proposals(&mut updates, proposals)?;
        self.install_commit(baseline_commit(updates)?, proposals);
        Ok(())
    }

    fn overlay_proposals<'a>(
        &self,
        updates: &mut [DomainStateUpdate],
        proposals: &'a [ValidatedDomainProposal],
    ) -> Result<std::collections::BTreeSet<&'a str>> {
        let mut seen = std::collections::BTreeSet::new();
        for proposal in proposals {
            self.catalog.validate_proposal(proposal)?;
            if proposal.expected_revision().get() != 0 {
                return Err(DomainError::BaselineRevision);
            }
            let id = proposal.snapshot().identity().id();
            if !seen.insert(id) {
                return Err(DomainError::Duplicate(id.into()));
            }
            let index = update_index(updates, id).map_err(|_| DomainError::WrongGeneration)?;
            updates[index] = DomainStateUpdate::initial(proposal.snapshot().clone());
        }
        Ok(seen)
    }

    fn install_commit(
        &mut self,
        next: Option<DomainStateCommit>,
        proposals: &[ValidatedDomainProposal],
    ) {
        for proposal in proposals {
            let id = proposal.snapshot().identity().id();
            if let Some(owner) = &proposal.retained {
                self.retained.insert(id.into(), owner.clone());
            } else {
                self.retained.remove(id);
            }
        }
        match (next, self.commit.as_mut().and_then(Arc::get_mut)) {
            (Some(next), Some(current)) => *current = next,
            (next, _) => self.commit = next.map(Arc::new),
        }
    }

    /// Overlays an exact historical set on this target catalog's defaults for a new fork.
    ///
    /// # Errors
    /// Rejects duplicate names, unsupported/invalid inherited state, or aggregate capacity.
    /// Failure preserves the candidate's prior initial states.
    pub fn inherit(&mut self, inherited: &[DomainSnapshot]) -> Result<()> {
        self.inherit_transformed(inherited, &[])
    }

    /// Atomically inherits a captured cut and applies every required transform.
    /// The standard plugin records domain may also carry a fork publication.
    ///
    /// # Errors
    /// Rejects missing or unsolicited transforms, invalid parents, wrong-generation
    /// proposals, nonzero predecessors and capacity without changing the candidate.
    pub fn inherit_transformed(
        &mut self,
        inherited: &[DomainSnapshot],
        transformed: &[ValidatedDomainProposal],
    ) -> Result<()> {
        if inherited.is_empty() && transformed.is_empty() {
            return Ok(());
        }
        if inherited.len() > MAXIMUM_SESSION_DOMAINS || transformed.len() > MAXIMUM_SESSION_DOMAINS
        {
            return Err(DomainError::Capacity);
        }
        let mut inherited_ids = std::collections::BTreeSet::new();
        let mut required = std::collections::BTreeSet::new();
        let mut updates = self.updates().to_vec();
        for snapshot in inherited {
            let id = snapshot.identity().id();
            if !inherited_ids.insert(id) {
                return Err(DomainError::Duplicate(id.into()));
            }
            self.catalog.validate_snapshot(snapshot)?;
            let policy = self
                .catalog
                .inner
                .definitions
                .get(id)
                .map_or(DomainForkPolicy::Inherit, |def| def.codec.fork_policy());
            match update_index(&updates, id) {
                Ok(index) => match policy {
                    DomainForkPolicy::Inherit => {
                        updates[index] = DomainStateUpdate::initial(snapshot.clone());
                    }
                    DomainForkPolicy::Transform => {
                        required.insert(id);
                    }
                    DomainForkPolicy::ResetToInitial => {}
                },
                Err(index)
                    if id == PLUGIN_RECORDS_DOMAIN
                        && snapshot.identity() == &PluginRecords::domain_identity() =>
                {
                    updates.insert(index, DomainStateUpdate::initial(snapshot.clone()));
                }
                Err(_) => return Err(DomainError::Unsupported(snapshot.identity().clone())),
            }
        }
        let proposed = self.overlay_proposals(&mut updates, transformed)?;
        if !required.is_subset(&proposed)
            || transformed.iter().any(|proposal| {
                let identity = proposal.snapshot().identity();
                !(required.contains(identity.id())
                    || identity.id() == PLUGIN_RECORDS_DOMAIN
                        && identity == &PluginRecords::domain_identity())
            })
        {
            return Err(DomainError::InvalidState {
                domain: "fork".into(),
                reason: "fork requires the exact declared transform set".into(),
            });
        }
        let next = baseline_commit(updates)?;
        self.retained.retain(|id, _| {
            !inherited_ids.contains(id.as_str())
                || self
                    .catalog
                    .inner
                    .definitions
                    .get(id)
                    .is_some_and(|def| def.codec.fork_policy() != DomainForkPolicy::Inherit)
        });
        self.install_commit(next, transformed);
        Ok(())
    }

    /// Returns the canonical initial-state request, or none for the empty set.
    pub fn commit(&self) -> Option<&DomainStateCommit> {
        self.commit.as_deref()
    }

    /// Returns the baseline content identity; sixty-four zeroes denote the empty set.
    pub fn digest(&self) -> &str {
        self.commit().map_or(
            "0000000000000000000000000000000000000000000000000000000000000000",
            DomainStateCommit::request_sha256,
        )
    }

    fn updates(&self) -> &[DomainStateUpdate] {
        self.commit()
            .map(DomainStateCommit::updates)
            .unwrap_or_default()
    }

    /// Borrows the actual initial states in ascending domain-name order.
    pub fn initial_states(&self) -> impl ExactSizeIterator<Item = &DomainSnapshot> {
        self.updates().iter().map(DomainStateUpdate::snapshot)
    }

    /// Captures the revision-zero state views for a draft callback or projection.
    pub fn draft_views(&self) -> Arc<[DomainStateView]> {
        self.initial_states()
            .map(|snapshot| DomainStateView {
                revision: DomainRevision::new(0),
                snapshot: snapshot.clone(),
            })
            .collect()
    }

    /// Borrows one draft domain without materializing the baseline.
    pub fn initial_state(&self, domain: &str) -> Option<&DomainSnapshot> {
        let updates = self.updates();
        let index = update_index(updates, domain).ok()?;
        Some(updates[index].snapshot())
    }

    /// Reads the plugin index at the revision its first publication will establish.
    ///
    /// # Errors
    /// Returns an error for a malformed or unsupported plugin records snapshot.
    pub fn plugin_records(
        &self,
    ) -> rsi_agent_session_protocol::Result<rsi_agent_session_protocol::PluginRecordsView> {
        let snapshot = self.initial_state(PLUGIN_RECORDS_DOMAIN);
        Ok(rsi_agent_session_protocol::PluginRecordsView {
            revision: rsi_agent_session_protocol::DomainRevision::new(u64::from(
                snapshot.is_some(),
            )),
            durable_fact_seq: 0,
            state: snapshot
                .map(PluginRecords::from_snapshot)
                .transpose()?
                .unwrap_or_default(),
        })
    }
}

fn update_index(updates: &[DomainStateUpdate], id: &str) -> std::result::Result<usize, usize> {
    updates.binary_search_by(|update| update.snapshot().identity().id().cmp(id))
}

fn baseline_commit(updates: Vec<DomainStateUpdate>) -> Result<Option<DomainStateCommit>> {
    if updates.is_empty() {
        return Ok(None);
    }
    DomainStateCommit::new(None, DomainMutationSource::Baseline, updates)
        .map(Some)
        .map_err(|_| DomainError::Capacity)
}

/// Typed proposal/decode handle for one exact frozen generation.
#[derive(Debug)]
pub struct DomainHandle<T> {
    definition: DomainDefinition<T>,
    binding: DomainBinding,
}

impl<T> Clone for DomainHandle<T> {
    fn clone(&self) -> Self {
        Self {
            definition: self.definition.clone(),
            binding: self.binding.clone(),
        }
    }
}

impl<T: Serialize + DeserializeOwned + Send + Sync + 'static> DomainHandle<T> {
    /// Validates a complete replacement and expected revision without choosing mutation provenance.
    ///
    /// # Errors
    /// Rejects semantic, encoding or structural failures as `InvalidState`.
    pub fn propose(
        &self,
        expected_revision: DomainRevision,
        value: &T,
    ) -> Result<ValidatedDomainProposal> {
        let identity = self.definition.identity();
        let state = encode(identity, value)?;
        let references = self.definition.codec.references(&state)?;
        Ok(ValidatedDomainProposal {
            binding: self.binding.clone(),
            expected_revision,
            snapshot: DomainSnapshot::new(identity.clone(), state).with_references(references),
            retained: None,
        })
    }
    /// Decodes only the exact version owned by this typed handle.
    ///
    /// # Errors
    /// Rejects another codec version or invalid typed state.
    pub fn decode(&self, snapshot: &DomainSnapshot) -> Result<T> {
        if snapshot.identity() != self.definition.identity() {
            return Err(DomainError::Unsupported(snapshot.identity().clone()));
        }
        self.definition.codec.decode(snapshot.state())
    }
}

/// Semantically validated complete state with no caller-selectable authority or charging class.
#[derive(Clone, Debug)]
pub struct ValidatedDomainProposal {
    binding: DomainBinding,
    expected_revision: DomainRevision,
    snapshot: DomainSnapshot,
    retained: Option<Arc<dyn DomainRetention>>,
}

trait DomainRetention: fmt::Debug + Send + Sync {}
impl<T: fmt::Debug + Send + Sync> DomainRetention for T {}

impl ValidatedDomainProposal {
    /// Retains the complete snapshot's unpublished resources through owner admission.
    /// This grants no Store mutation or execution authority.
    #[must_use]
    pub fn with_retained<T: fmt::Debug + Send + Sync + 'static>(mut self, owner: Arc<T>) -> Self {
        self.retained = Some(owner);
        self
    }
    /// Returns the exact required predecessor revision.
    pub const fn expected_revision(&self) -> DomainRevision {
        self.expected_revision
    }
    /// Returns the opaque bounded replacement and its codec identity.
    pub const fn snapshot(&self) -> &DomainSnapshot {
        &self.snapshot
    }
}

fn invalid(identity: &DomainIdentity, reason: &str) -> DomainError {
    let mut end = reason
        .len()
        .min(rsi_agent_session_protocol::MAXIMUM_AGENT_DIAGNOSTIC_BYTES);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    DomainError::InvalidState {
        domain: identity.id().into(),
        reason: reason[..end].into(),
    }
}

fn encode<T: Serialize>(identity: &DomainIdentity, value: &T) -> Result<DomainStateValue> {
    DomainStateValue::encode(value)
        .map_err(|_| invalid(identity, "state serialization or structural bounds failed"))
}
