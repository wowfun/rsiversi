//! Standing builders for immutable Agent composition generations.

#![deny(unsafe_code)]
#![warn(missing_docs)]

mod catalog;
mod selection;
mod snapshot;
pub use catalog::AgentContributionCatalog;
pub use snapshot::{
    AgentCompositionSnapshot, AgentCompositionSource, AgentCompositionSourceContract,
    ApplicationPresetSource, ApplicationPresetSourceContract,
};
mod contribution;
mod domain;
mod root;
pub use root::{AgentGenerationRootContract, AgentGenerationRootFactory};

use async_trait::async_trait;
use futures_util::FutureExt;
use rsi_agent_composition_protocol::{
    AgentComposition, AgentCompositionContract, AgentCompositionError, AgentCompositionPin,
    AgentGenerationInputs, AgentGenerationInputsContract, AgentGenerationSeed, AgentPromptScope,
    AgentPromptScopeContract, ContributionCatalog, ContributionRegistrar,
    ContributionRegistrarContract, DomainCatalog, DomainRegistrar, DomainRegistrarContract,
    DomainRegistration, PromptAssembler, PromptAssemblerContract,
};
use rsi_agent_context::{ModelContextBuilder, ModelContextBuilderContract};
use rsi_agent_presets::{AgentPresetCatalog, AgentPresetId, PresetError};
use rsi_meta::{
    ActivationPlan, ConfigValue, Context, FiberState, MetaError, PluginFactory, PreparedActivation,
    ResolvedFactory, UpdateMode,
};
use rsi_meta_profile::{ProfileError, ProfileGenerationPlan, ProfileResolver};
use rsi_meta_scope::{ScopeHandle, ScopeRoot};
use rsi_tools_protocol::{
    ToolCatalogProvider, ToolCatalogProviderContract, ToolCatalogStage, ToolRegistrar,
    ToolRegistrarContract, ToolRuntime,
};
use std::borrow::Cow;
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::{Mutex as AsyncMutex, Notify, OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

/// Maximum Agent-generation builds executing across presets.
pub const MAXIMUM_CONCURRENT_BUILDS: usize = 8;
/// Maximum preset rows retained by one standing composition provider.
pub const MAXIMUM_CURRENT_PRESETS: usize = 256;
/// Maximum explicitly selected Local markers in each Agent catalog lane.
pub const MAXIMUM_CATALOG_MARKERS: usize = 4096;
/// Maximum exact factory identities selected by one Agent catalog.
pub const MAXIMUM_CATALOG_FACTORIES: usize = 4096;
/// Maximum UTF-8 bytes in an explicit Portable generation-isolation key.
pub const MAXIMUM_CATALOG_KEY_BYTES: usize = 256;

const REGISTRAR_FACTORY_ID: &str = "rsi.agent.composition.registrars";

/// Ordinary plugin factory for one standing Agent composition provider.
#[derive(Clone)]
pub struct AgentCompositionFactory {
    source: Option<Arc<dyn AgentCompositionSource>>,
    base_domains: fn(&AgentPresetId) -> &'static [DomainRegistration],
    scopes: ScopeRoot,
}

impl AgentCompositionFactory {
    /// Freezes all application-owned authority needed by the provider.
    pub fn new(
        presets: AgentPresetCatalog,
        contributions: AgentContributionCatalog,
        scopes: ScopeRoot,
    ) -> Self {
        Self::with_source(
            Arc::new(AgentCompositionSnapshot::new(presets, contributions)),
            scopes,
        )
    }

    /// Selects an application-owned immutable snapshot once per admitted build.
    pub fn with_source(source: Arc<dyn AgentCompositionSource>, scopes: ScopeRoot) -> Self {
        Self {
            source: Some(source),
            base_domains: |_| &[],
            scopes,
        }
    }

    /// Select immutable service-owned codecs for each preset at generation sealing.
    #[must_use]
    pub fn with_base_domains(
        mut self,
        domains: fn(&AgentPresetId) -> &'static [DomainRegistration],
    ) -> Self {
        self.base_domains = domains;
        self
    }

    /// Requires an ordinary Local staged-source provider before activation.
    pub fn from_source_contract(scopes: ScopeRoot) -> Self {
        Self {
            source: None,
            base_domains: |_| &[],
            scopes,
        }
    }
}

impl fmt::Debug for AgentCompositionFactory {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AgentCompositionFactory")
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl PluginFactory for AgentCompositionFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() {
            return Err(MetaError::InvalidInput(
                "Agent composition configuration must be null".to_owned(),
            ));
        }
        let prepared = PreparedActivation::unchanged()
            .requiring_local::<ToolCatalogProviderContract>()
            .requiring_local::<AgentGenerationRootContract>();
        Ok(if self.source.is_none() {
            prepared.requiring_local::<AgentCompositionSourceContract>()
        } else {
            prepared
        })
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let tools = plan.local::<ToolCatalogProviderContract>()?;
        let source = match &self.source {
            Some(source) => Arc::clone(source),
            None => plan.local::<AgentCompositionSourceContract>()?,
        };
        let state = Arc::new(CompositionState {
            source,
            scopes: self.scopes.clone(),
            base_domains: self.base_domains,
            // Preserve the containing service's isolation while pins can outlive
            // this provider's admission and delay its deferred cleanup.
            parent: plan
                .local::<AgentGenerationRootContract>()?
                .as_ref()
                .clone(),
            tools,
            build_slots: Arc::new(Semaphore::new(MAXIMUM_CONCURRENT_BUILDS)),
            prepare_slots: Arc::new(Semaphore::new(MAXIMUM_CONCURRENT_BUILDS)),
            shutdown: CancellationToken::new(),
            executor: tokio::runtime::Handle::current(),
            scope_changed: Notify::new(),
            inner: Mutex::new(CompositionInner {
                accepting: true,
                next_scope: 0,
                rows: BTreeMap::new(),
                recent: VecDeque::new(),
                scopes: BTreeMap::new(),
                cleanup_failed: false,
            }),
        });
        let service: Arc<dyn AgentComposition> = Arc::new(CompositionService {
            state: Arc::clone(&state),
        });
        let supply = plan
            .context()
            .provide_local::<AgentCompositionContract>(service)?;
        plan.defer(
            "withdraw Agent composition provider",
            Box::new(move || {
                Box::pin(async move {
                    let result = state.shutdown().await;
                    drop(supply);
                    result
                })
            }),
        )
    }
}

#[derive(Debug)]
struct CompositionService {
    state: Arc<CompositionState>,
}

#[async_trait]
impl AgentComposition for CompositionService {
    async fn prepare_update(
        &self,
        header: &rsi_agent_session_protocol::SessionHeader,
        current: &AgentCompositionPin,
    ) -> rsi_agent_composition_protocol::Result<
        Option<Box<dyn rsi_agent_composition_protocol::AgentGenerationCandidate>>,
    > {
        if self.state.shutdown.is_cancelled() {
            return Err(AgentCompositionError::ShuttingDown);
        }
        // Explicit Session-bound sources own their private input publication.
        if self.state.source.session_pin(header, None)?.is_some() {
            return Ok(None);
        }
        let local = header.coordinates().location()
            == &rsi_agent_session_protocol::ExecutionLocation::Local;
        let prepared = self.state.prepare(header.agent_preset_id(), local).await?;
        let unchanged = prepared
            .row
            .current
            .lock()
            .expect("composition row poisoned")
            .iter()
            .flatten()
            .any(|generation| {
                generation.pin.same_generation(current)
                    && generation.identity.matches_source(
                        &prepared.program_digest,
                        &prepared.snapshot.contributions,
                        &prepared.selection,
                    )
            });
        if unchanged {
            return Ok(None);
        }
        Ok(Some(Box::new(GenerationCandidate {
            state: Arc::clone(&self.state),
            prepared,
        })))
    }
    async fn pin_session(
        &self,
        header: &rsi_agent_session_protocol::SessionHeader,
        seed: Option<&AgentGenerationSeed>,
    ) -> rsi_agent_composition_protocol::Result<AgentCompositionPin> {
        if self.state.shutdown.is_cancelled() {
            return Err(AgentCompositionError::ShuttingDown);
        }
        let local = header.coordinates().location()
            == &rsi_agent_session_protocol::ExecutionLocation::Local;
        if let Some(pin) = self.state.source.session_pin(header, seed)? {
            if pin.preset_id() != header.agent_preset_id() {
                return Err(AgentCompositionError::InvalidInput(
                    "Session composition preset differs".into(),
                ));
            }
            if !local && pin.requires_local_application() {
                return Err(native_preset_required(header.agent_preset_id()));
            }
            return Ok(pin);
        }
        self.state.pin(header.agent_preset_id(), seed, local).await
    }
    async fn default_preset_id(&self) -> rsi_agent_composition_protocol::Result<AgentPresetId> {
        self.state.default_preset_id().await
    }

    async fn pin(
        &self,
        preset_id: &AgentPresetId,
        seed: Option<&AgentGenerationSeed>,
    ) -> rsi_agent_composition_protocol::Result<AgentCompositionPin> {
        self.state.pin(preset_id, seed, true).await
    }
}

struct CompositionState {
    base_domains: fn(&AgentPresetId) -> &'static [DomainRegistration],
    source: Arc<dyn AgentCompositionSource>,
    scopes: ScopeRoot,
    parent: Context,
    tools: Arc<dyn ToolCatalogProvider>,
    build_slots: Arc<Semaphore>,
    prepare_slots: Arc<Semaphore>,
    shutdown: CancellationToken,
    executor: tokio::runtime::Handle,
    scope_changed: Notify,
    inner: Mutex<CompositionInner>,
}

impl fmt::Debug for CompositionState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = self.inner.lock().expect("composition state poisoned");
        formatter
            .debug_struct("CompositionState")
            .field("accepting", &inner.accepting)
            .field("preset_rows", &inner.rows.len())
            .field("owned_scopes", &inner.scopes.len())
            .finish_non_exhaustive()
    }
}

struct CompositionInner {
    accepting: bool,
    next_scope: u64,
    rows: BTreeMap<AgentPresetId, Arc<PresetRow>>,
    recent: VecDeque<AgentPresetId>,
    scopes: BTreeMap<u64, Weak<ScopeRecord>>,
    cleanup_failed: bool,
}

#[derive(Debug, Default)]
struct PresetRow {
    preparing: Mutex<[Weak<PrepareFlight>; 2]>,
    build: Arc<AsyncMutex<()>>,
    current: Mutex<[Option<Arc<Generation>>; 2]>,
    selection: Mutex<Option<Arc<CompiledSelection>>>,
}

#[derive(Debug)]
struct CompiledSelection {
    application: bool,
    candidate: Arc<rsi_meta_profile::ProfileCandidate>,
    catalog: Arc<AgentContributionCatalog>,
    program_digest: String,
    selection: rsi_agent_session_protocol::GenerationSelection,
}

type PrepareFlight = futures_util::future::Shared<
    futures_util::future::BoxFuture<
        'static,
        rsi_agent_composition_protocol::Result<PreparedGeneration>,
    >,
>;

#[derive(Clone)]
struct PreparedGeneration {
    application: bool,
    preset_id: AgentPresetId,
    row: Arc<PresetRow>,
    snapshot: Arc<AgentCompositionSnapshot>,
    candidate: Arc<rsi_meta_profile::ProfileCandidate>,
    program_digest: String,
    selection: rsi_agent_session_protocol::GenerationSelection,
}

fn native_preset_required(id: &AgentPresetId) -> AgentCompositionError {
    unavailable(
        id,
        "Choose a native preset explicitly for this SSH workspace.",
    )
}

struct GenerationCandidate {
    state: Arc<CompositionState>,
    prepared: PreparedGeneration,
}
impl fmt::Debug for GenerationCandidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("GenerationCandidate")
            .field(&self.prepared.selection)
            .finish()
    }
}
#[async_trait]
impl rsi_agent_composition_protocol::AgentGenerationCandidate for GenerationCandidate {
    fn selection(&self) -> &rsi_agent_session_protocol::GenerationSelection {
        &self.prepared.selection
    }

    async fn build(
        self: Box<Self>,
        seed: &AgentGenerationSeed,
    ) -> rsi_agent_composition_protocol::Result<AgentCompositionPin> {
        let Self { state, prepared } = *self;
        state.build_prepared(prepared, Some(seed)).await
    }
}

fn restored_seed<'a>(
    saved: &'a AgentGenerationSeed,
    defaults: Option<&'a AgentGenerationSeed>,
) -> rsi_agent_composition_protocol::Result<Cow<'a, AgentGenerationSeed>> {
    let Some(defaults) = defaults else {
        return Ok(Cow::Borrowed(saved));
    };
    if saved.states().is_empty() {
        return Ok(Cow::Borrowed(defaults));
    }

    // Saved names win even across codec changes. Only a missing name needs a new seed.
    let mut remaining = saved.states();
    let mut merged = Vec::new();
    for default in defaults.states() {
        let name = default.identity().id();
        if let Err(index) = remaining.binary_search_by(|state| state.identity().id().cmp(name)) {
            if merged.is_empty() {
                merged.reserve(remaining.len() + defaults.states().len());
            }
            let (before, after) = remaining.split_at(index);
            merged.extend_from_slice(before);
            merged.push(default.clone());
            remaining = after;
        }
    }
    if merged.is_empty() {
        return Ok(Cow::Borrowed(saved));
    }
    merged.extend_from_slice(remaining);
    AgentGenerationSeed::new(merged).map(Cow::Owned)
}

impl PresetRow {
    fn selection(
        &self,
        snapshot: &AgentCompositionSnapshot,
        candidate: Arc<rsi_meta_profile::ProfileCandidate>,
        application: bool,
    ) -> rsi_agent_composition_protocol::Result<Arc<CompiledSelection>> {
        if let Some(cached) = self
            .selection
            .lock()
            .expect("composition selection cache poisoned")
            .as_ref()
            && Arc::ptr_eq(&cached.candidate, &candidate)
            && cached.application == application
            && cached.catalog.same_identity(&snapshot.contributions)
        {
            return Ok(cached.clone());
        }
        let program_digest = candidate
            .evaluated_digest()
            .map_err(|error| AgentCompositionError::InvalidInput(error.to_string()))?;
        let compiled = Arc::new(CompiledSelection {
            selection: selection::identify(snapshot, &program_digest, application)?,
            application,
            program_digest,
            candidate,
            catalog: snapshot.contributions.clone(),
        });
        *self
            .selection
            .lock()
            .expect("composition selection cache poisoned") = Some(compiled.clone());
        Ok(compiled)
    }

    fn is_evictable(&self) -> bool {
        Arc::strong_count(&self.build) == 1
    }
}

#[derive(Debug)]
struct Generation {
    pin: AgentCompositionPin,
    identity: snapshot::GenerationIdentity,
}

struct ScopeRecord {
    id: u64,
    scope: ScopeHandle,
    _catalog: Arc<AgentContributionCatalog>,
}

impl fmt::Debug for ScopeRecord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ScopeRecord")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

struct GenerationOwner {
    record: Option<Arc<ScopeRecord>>,
    state: Weak<CompositionState>,
    executor: tokio::runtime::Handle,
}

struct UnpublishedGeneration {
    catalog: Arc<AgentContributionCatalog>,
    stage: Option<Box<dyn ToolCatalogStage>>,
    scope: Option<ScopeHandle>,
    tools: Option<Arc<dyn ToolRuntime>>,
    context_builder: Option<Arc<dyn ModelContextBuilder>>,
    prompt: Option<Arc<dyn PromptAssembler>>,
    domain_stage: domain::DomainStage,
    domains: Option<DomainCatalog>,
    contribution_stage: contribution::ContributionStage,
    contributions: Option<ContributionCatalog>,
    singleflight: Option<OwnedMutexGuard<()>>,
    build_slot: Option<OwnedSemaphorePermit>,
    state: Weak<CompositionState>,
    executor: tokio::runtime::Handle,
}

impl fmt::Debug for UnpublishedGeneration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("UnpublishedGeneration")
            .field("has_stage", &self.stage.is_some())
            .field("has_scope", &self.scope.is_some())
            .field("sealed", &self.tools.is_some())
            .finish_non_exhaustive()
    }
}

impl UnpublishedGeneration {
    fn new(
        stage: Box<dyn ToolCatalogStage>,
        scope: ScopeHandle,
        catalog: Arc<AgentContributionCatalog>,
        singleflight: OwnedMutexGuard<()>,
        build_slot: OwnedSemaphorePermit,
        owner_state: Weak<CompositionState>,
        executor: tokio::runtime::Handle,
    ) -> Self {
        let domain_stage = domain::DomainStage::new(scope.context().meta().runtime_identity());
        let contribution_stage =
            contribution::ContributionStage::new(scope.context().meta().runtime_identity());
        Self {
            catalog,
            stage: Some(stage),
            scope: Some(scope),
            tools: None,
            context_builder: None,
            prompt: None,
            domain_stage,
            domains: None,
            contribution_stage,
            contributions: None,
            singleflight: Some(singleflight),
            build_slot: Some(build_slot),
            state: owner_state,
            executor,
        }
    }

    fn registrar(&self) -> Arc<dyn ToolRegistrar> {
        self.stage
            .as_ref()
            .expect("unsealed Agent generation owns its Tool stage")
            .registrar()
    }

    fn scope(&self) -> &ScopeHandle {
        self.scope
            .as_ref()
            .expect("unpublished Agent generation owns its Scope")
    }

    fn seal(
        &mut self,
        context: &Context,
        preset_id: &AgentPresetId,
        base_domains: &[DomainRegistration],
    ) -> rsi_agent_composition_protocol::Result<()> {
        let builder = context
            .lookup_local::<ModelContextBuilderContract>()
            .ok_or_else(|| unavailable(preset_id, "Agent Profile requires one context builder"))?;
        let stage = self
            .stage
            .take()
            .expect("unsealed Agent generation owns its Tool stage");
        let tools = stage
            .seal()
            .map_err(|_| unavailable(preset_id, "Tool catalog sealing failed"))?;
        let declarations = tools.output_declarations();
        self.tools = Some(tools);
        let inputs = context
            .lookup_local::<AgentGenerationInputsContract>()
            .ok_or_else(|| unavailable(preset_id, "Agent generation inputs unavailable"))?;
        // Historical declarations remain interpretable, but do not constrain today's Tools.
        let _saved_outputs =
            rsi_agent_composition_protocol::ToolOutputCatalog::from_baseline(inputs.seed.states())?;
        let output_id = rsi_agent_composition_protocol::ToolOutputCatalog::identity();
        let output_lease = if declarations.is_empty() {
            None
        } else {
            let outputs = rsi_agent_composition_protocol::ToolOutputCatalog::new(declarations)?;
            let definition = rsi_agent_composition_protocol::DomainDefinition::new(
                output_id.clone(),
                &outputs,
                rsi_agent_composition_protocol::DomainValidation::NoReferences(
                    rsi_agent_composition_protocol::ToolOutputCatalog::validate,
                ),
            )?;
            let credential = context.registration_context().map_err(|_| {
                unavailable(preset_id, "Tool output registration owner unavailable")
            })?;
            let (_, lease) =
                definition.register(self.domain_stage.registrar().as_ref(), &credential)?;
            Some(lease)
        };
        let domains = self
            .domain_stage
            .seal(inputs.seed.states(), base_domains)
            .map_err(|_| unavailable(preset_id, "Agent domain catalog sealing failed"))?;
        if output_lease.is_none() && domains.contains(output_id.id()) {
            return Err(rsi_agent_composition_protocol::DomainError::Duplicate(
                output_id.id().into(),
            )
            .into());
        }
        self.domains = Some(domains);
        self.contributions = Some(
            self.contribution_stage
                .seal()
                .map_err(|_| unavailable(preset_id, "Agent execution catalog sealing failed"))?,
        );
        self.context_builder = Some(builder);
        self.prompt = context.lookup_local::<PromptAssemblerContract>();
        Ok(())
    }

    #[allow(clippy::type_complexity)] // One ownership transfer of the sealed generation; only its publisher consumes these parts.
    fn into_published_parts(
        mut self,
    ) -> (
        Arc<dyn ToolRuntime>,
        Arc<dyn ModelContextBuilder>,
        Option<Arc<dyn PromptAssembler>>,
        DomainCatalog,
        ContributionCatalog,
        ScopeHandle,
    ) {
        let tools = self
            .tools
            .take()
            .expect("published Agent generation has a sealed Tool catalog");
        let scope = self
            .scope
            .take()
            .expect("published Agent generation owns its Scope");
        let context_builder = self
            .context_builder
            .take()
            .expect("published Agent generation has a context builder");
        let domains = self
            .domains
            .take()
            .expect("published Agent generation has domain definitions");
        drop(self.singleflight.take());
        drop(self.build_slot.take());
        let contributions = self
            .contributions
            .take()
            .expect("published Agent generation has contributions");
        (
            tools,
            context_builder,
            self.prompt.take(),
            domains,
            contributions,
            scope,
        )
    }

    async fn rollback(mut self) -> bool {
        let report = self
            .scope
            .as_ref()
            .expect("unpublished Agent generation owns its Scope")
            .dispose()
            .await;
        self.record_cleanup(report.is_clean());
        drop(self.scope.take());
        drop(self.tools.take());
        drop(self.stage.take());
        drop(self.singleflight.take());
        drop(self.build_slot.take());
        report.is_clean()
    }

    fn record_cleanup(&self, clean: bool) {
        if !clean && let Some(state) = self.state.upgrade() {
            state
                .inner
                .lock()
                .expect("composition state poisoned")
                .cleanup_failed = true;
        }
    }
}

impl Drop for UnpublishedGeneration {
    fn drop(&mut self) {
        let Some(scope) = self.scope.take() else {
            return;
        };
        let tools = self.tools.take();
        let stage = self.stage.take();
        let catalog = Arc::clone(&self.catalog);
        let singleflight = self.singleflight.take();
        let build_slot = self.build_slot.take();
        let owner_state = self.state.clone();
        self.executor.spawn(async move {
            let report = scope.dispose().await;
            if !report.is_clean()
                && let Some(state) = owner_state.upgrade()
            {
                state
                    .inner
                    .lock()
                    .expect("composition state poisoned")
                    .cleanup_failed = true;
            }
            drop(tools);
            drop(stage);
            drop(catalog);
            drop(singleflight);
            drop(build_slot);
        });
    }
}

#[derive(Debug)]
struct CancelBuildOnDrop {
    cancellation: CancellationToken,
    armed: bool,
}

impl CancelBuildOnDrop {
    fn new(cancellation: CancellationToken) -> Self {
        Self {
            cancellation,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for CancelBuildOnDrop {
    fn drop(&mut self) {
        if self.armed {
            self.cancellation.cancel();
        }
    }
}

impl fmt::Debug for GenerationOwner {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AgentGenerationOwner")
            .field("scope", &self.record.as_ref().map(|record| record.id))
            .finish_non_exhaustive()
    }
}

impl Drop for GenerationOwner {
    fn drop(&mut self) {
        let Some(record) = self.record.take() else {
            return;
        };
        if let Some(state) = self.state.upgrade() {
            state.schedule_disposal(record);
        } else {
            self.executor.spawn(async move {
                let _report = record.scope.dispose().await;
            });
        }
    }
}

impl CompositionState {
    async fn default_preset_id(&self) -> rsi_agent_composition_protocol::Result<AgentPresetId> {
        if !self
            .inner
            .lock()
            .expect("composition state poisoned")
            .accepting
        {
            return Err(AgentCompositionError::ShuttingDown);
        }
        let snapshot =
            self.source
                .snapshot()
                .map_err(|_| AgentCompositionError::DefaultUnavailable {
                    reason: "Agent catalog snapshot unavailable".into(),
                })?;
        let default = snapshot.presets.default_id().await;
        if self.shutdown.is_cancelled() {
            return Err(AgentCompositionError::ShuttingDown);
        }
        default.map_err(|_| AgentCompositionError::DefaultUnavailable {
            reason: "preset default store could not be read".into(),
        })
    }

    async fn pin(
        self: &Arc<Self>,
        preset_id: &AgentPresetId,
        seed: Option<&AgentGenerationSeed>,
        allow_application: bool,
    ) -> rsi_agent_composition_protocol::Result<AgentCompositionPin> {
        let prepared = self.prepare(preset_id, allow_application).await?;
        self.build_prepared(prepared, seed).await
    }

    async fn prepare(
        self: &Arc<Self>,
        preset_id: &AgentPresetId,
        allow_application: bool,
    ) -> rsi_agent_composition_protocol::Result<PreparedGeneration> {
        let row = self.row(preset_id)?;
        let flight = {
            let mut preparing = row.preparing.lock().expect("preparation flight poisoned");
            let slot = &mut preparing[usize::from(allow_application)];
            if let Some(flight) = slot.upgrade() {
                flight
            } else {
                let state = self.clone();
                let row = row.clone();
                let preset_id = preset_id.clone();
                let flight = Arc::new(
                    async move {
                        state
                            .prepare_source(preset_id, row, allow_application)
                            .await
                    }
                    .boxed()
                    .shared(),
                );
                *slot = Arc::downgrade(&flight);
                flight
            }
        };
        flight.as_ref().clone().await
    }

    async fn prepare_source(
        self: &Arc<Self>,
        preset_id: AgentPresetId,
        row: Arc<PresetRow>,
        allow_application: bool,
    ) -> rsi_agent_composition_protocol::Result<PreparedGeneration> {
        let prepare_slot = tokio::select! {
            () = self.shutdown.cancelled() => return Err(AgentCompositionError::ShuttingDown),
            permit = Arc::clone(&self.prepare_slots).acquire_owned() => {
                permit.map_err(|_| AgentCompositionError::ShuttingDown)?
            },
        };

        let source = Arc::clone(&self.source);
        let compile_row = row.clone();
        let compile_preset_id = preset_id.clone();
        let compilation = blocking_with_admission(
            self.executor.clone(),
            prepare_slot,
            move || -> rsi_agent_composition_protocol::Result<_> {
                let snapshot = source.snapshot().map_err(|_| {
                    unavailable(&compile_preset_id, "Agent catalog snapshot unavailable")
                })?;
                let compiled = snapshot
                    .presets
                    .compile_if_present(&compile_preset_id)
                    .map_err(|error| preset_unavailable(&compile_preset_id, &error))?
                    .map(|candidate| compile_row.selection(&snapshot, candidate, false))
                    .transpose()?;
                Ok((snapshot, compiled))
            },
        );
        let candidate = compilation
            .await
            .map_err(|_| unavailable(&preset_id, "Agent Profile compilation task failed"))?;
        let (snapshot, compiled) = candidate?;
        let compiled = if let Some(compiled) = compiled {
            compiled
        } else if !allow_application {
            return Err(native_preset_required(&preset_id));
        } else {
            let missing = || unavailable(&preset_id, "preset source is missing");
            let provider = self
                .parent
                .lookup_local::<ApplicationPresetSourceContract>()
                .ok_or_else(missing)?;
            let profile = tokio::select! { biased;
                () = self.shutdown.cancelled() => return Err(AgentCompositionError::ShuttingDown),
                reply = provider.resolve(&preset_id) => reply?.ok_or_else(missing)?,
            };
            let candidate = snapshot
                .presets
                .compile_profile(&preset_id, profile)
                .map_err(|error| preset_unavailable(&preset_id, &error))?;
            row.selection(&snapshot, candidate, true)?
        };
        Ok(PreparedGeneration {
            application: compiled.application,
            preset_id,
            row,
            snapshot,
            candidate: compiled.candidate.clone(),
            program_digest: compiled.program_digest.clone(),
            selection: compiled.selection.clone(),
        })
    }

    async fn build_prepared(
        self: &Arc<Self>,
        prepared: PreparedGeneration,
        seed: Option<&AgentGenerationSeed>,
    ) -> rsi_agent_composition_protocol::Result<AgentCompositionPin> {
        let PreparedGeneration {
            application,
            preset_id,
            row,
            snapshot,
            candidate,
            program_digest,
            selection,
        } = prepared;
        let restored = seed
            .map(|saved| restored_seed(saved, snapshot.generation_seed().ok()))
            .transpose()?;
        let singleflight = tokio::select! {
            biased;
            () = self.shutdown.cancelled() => return Err(AgentCompositionError::ShuttingDown),
            guard = Arc::clone(&row.build).lock_owned() => guard,
        };
        let preset_id = &preset_id;
        let restoring = restored.is_some();
        let seed = match restored {
            Some(seed) => seed,
            None => Cow::Borrowed(
                snapshot
                    .generation_seed()
                    .map_err(|reason| unavailable(preset_id, reason))?,
            ),
        };

        let current = {
            let inner = self.inner.lock().expect("composition state poisoned");
            if !inner.accepting {
                return Err(AgentCompositionError::ShuttingDown);
            }
            row.current.lock().expect("composition row poisoned")[usize::from(restoring)]
                .as_ref()
                .filter(|generation| {
                    generation.identity.matches(
                        &program_digest,
                        &snapshot.contributions,
                        &seed,
                        &selection,
                    )
                })
                .cloned()
        };
        if let Some(generation) = current {
            return Ok(generation.pin.clone());
        }

        let build_slot = tokio::select! {
            biased;
            () = self.shutdown.cancelled() => return Err(AgentCompositionError::ShuttingDown),
            permit = Arc::clone(&self.build_slots).acquire_owned() => {
                permit.map_err(|_| AgentCompositionError::ShuttingDown)?
            },
        };
        let inputs = Arc::new(AgentGenerationInputs::new(seed.into_owned(), restoring));
        let manifest = Arc::new(snapshot.manifest(&candidate.snapshot())?);
        let resolver: Arc<dyn ProfileResolver> = snapshot.contributions.clone();
        let generation_plan = ProfileGenerationPlan::resolve((*candidate).clone(), resolver)
            .map_err(|error| profile_unavailable(preset_id, &error))?;
        let identity = snapshot::GenerationIdentity::new(
            &program_digest,
            Arc::clone(&snapshot.contributions),
            &inputs,
            manifest,
            selection,
        );
        let cancellation = self.shutdown.child_token();
        let mut cancel_on_drop = CancelBuildOnDrop::new(cancellation.clone());
        let state = Arc::clone(self);
        let build_preset_id = preset_id.clone();
        let build = self.executor.spawn(async move {
            state
                .build_unpublished_generation(
                    &build_preset_id,
                    generation_plan,
                    snapshot.contributions.clone(),
                    inputs,
                    singleflight,
                    build_slot,
                    cancellation,
                )
                .await
        });
        let unpublished = build
            .await
            .map_err(|_| unavailable(preset_id, "Agent generation build task failed"))??;
        cancel_on_drop.disarm();
        self.publish(
            Arc::clone(&row),
            preset_id.clone(),
            identity,
            unpublished,
            application,
        )
        .await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Both owned admission permits and the cancellation token must cross the staging boundary."
    )]
    #[expect(
        clippy::too_many_lines,
        reason = "Keep ordered generation activation, sealing, and rollback in one lifecycle."
    )]
    async fn build_unpublished_generation(
        self: &Arc<Self>,
        preset_id: &AgentPresetId,
        generation_plan: ProfileGenerationPlan,
        catalog: Arc<AgentContributionCatalog>,
        inputs: Arc<AgentGenerationInputs>,
        singleflight: OwnedMutexGuard<()>,
        build_slot: OwnedSemaphorePermit,
        cancellation: CancellationToken,
    ) -> rsi_agent_composition_protocol::Result<UnpublishedGeneration> {
        let stage = self
            .tools
            .begin_stage()
            .map_err(|_| unavailable(preset_id, "Tool catalog staging failed"))?;
        let scope = self
            .scopes
            .create(&self.parent)
            .await
            .map_err(|_| unavailable(preset_id, "Agent generation Scope creation failed"))?;
        let mut unpublished = UnpublishedGeneration::new(
            stage,
            scope,
            Arc::clone(&catalog),
            singleflight,
            build_slot,
            Arc::downgrade(self),
            self.executor.clone(),
        );
        if cancellation.is_cancelled() {
            let _clean = unpublished.rollback().await;
            return Err(self.cancelled_build_error(preset_id));
        }
        let generation_context = match unpublished
            .scope()
            .context()
            .meta()
            .clone()
            .isolate_local_fresh::<ToolRegistrarContract>()
            .and_then(|(context, _)| context.isolate_local_fresh::<ModelContextBuilderContract>())
            .and_then(|(context, _)| context.isolate_local_fresh::<PromptAssemblerContract>())
            .and_then(|(context, _)| context.isolate_local_fresh::<AgentPromptScopeContract>())
            .and_then(|(context, _)| context.isolate_local_fresh::<DomainRegistrarContract>())
            .and_then(|(context, _)| context.isolate_local_fresh::<ContributionRegistrarContract>())
            .and_then(|(context, _)| context.isolate_local_fresh::<AgentGenerationInputsContract>())
            .and_then(|(context, _)| catalog.isolate(context))
        {
            Ok(context) => context,
            Err(_error) => {
                let _clean = unpublished.rollback().await;
                return Err(unavailable(
                    preset_id,
                    "Agent contribution isolation failed",
                ));
            }
        };

        let registrar_handle = match generation_context
            .apply(
                ResolvedFactory::linked(
                    REGISTRAR_FACTORY_ID,
                    env!("CARGO_PKG_VERSION"),
                    UpdateMode::RestartRequired,
                    Arc::new(AgentRegistrarFactory {
                        inputs: inputs.clone(),
                        prompt_scope: Arc::new(AgentPromptScope {
                            root: self.scopes.clone(),
                            key: unpublished.scope().key().clone(),
                        }),
                        registrar: unpublished.registrar(),
                        domains: unpublished.domain_stage.registrar(),
                        contributions: unpublished.contribution_stage.registrar(),
                    }),
                ),
                ConfigValue::Null,
            )
            .await
        {
            Ok(handle) if matches!(handle.snapshot().state, FiberState::Active) => handle,
            Ok(handle) => {
                let _cleanup = handle.dispose().await;
                let _clean = unpublished.rollback().await;
                return Err(unavailable(preset_id, "Agent registrar activation failed"));
            }
            Err(_error) => {
                let _clean = unpublished.rollback().await;
                return Err(unavailable(preset_id, "Agent registrar activation failed"));
            }
        };
        let _registrar_handle = registrar_handle;

        if let Err(error) = generation_plan
            .activate(&generation_context, &cancellation)
            .await
        {
            let _clean = unpublished.rollback().await;
            if self.shutdown.is_cancelled() {
                return Err(AgentCompositionError::ShuttingDown);
            }
            return Err(inputs
                .seed_codec_error()
                .unwrap_or_else(|| profile_unavailable(preset_id, &error)));
        }
        if cancellation.is_cancelled() {
            let _clean = unpublished.rollback().await;
            return Err(self.cancelled_build_error(preset_id));
        }

        if let Err(error) = inputs.seed_codec_error().map_or_else(
            || {
                unpublished.seal(
                    &generation_context,
                    preset_id,
                    (self.base_domains)(preset_id),
                )
            },
            Err,
        ) {
            let _clean = unpublished.rollback().await;
            return Err(error);
        }
        if cancellation.is_cancelled() {
            let _clean = unpublished.rollback().await;
            return Err(self.cancelled_build_error(preset_id));
        }

        Ok(unpublished)
    }

    fn cancelled_build_error(&self, preset_id: &AgentPresetId) -> AgentCompositionError {
        if self.shutdown.is_cancelled() {
            AgentCompositionError::ShuttingDown
        } else {
            unavailable(preset_id, "Agent generation build was cancelled")
        }
    }

    fn row(
        &self,
        preset_id: &AgentPresetId,
    ) -> rsi_agent_composition_protocol::Result<Arc<PresetRow>> {
        let mut inner = self.inner.lock().expect("composition state poisoned");
        if !inner.accepting {
            return Err(AgentCompositionError::ShuttingDown);
        }
        if let Some(row) = inner.rows.get(preset_id).cloned() {
            inner.recent.retain(|id| id != preset_id);
            inner.recent.push_back(preset_id.clone());
            return Ok(row);
        }
        let mut retired = None;
        if inner.rows.len() >= MAXIMUM_CURRENT_PRESETS {
            let evictable = inner.recent.iter().find_map(|id| {
                let row = &inner.rows[id];
                (Arc::strong_count(row) == 1 && row.is_evictable()).then(|| id.clone())
            });
            if let Some(evictable) = evictable {
                retired = inner.rows.remove(&evictable);
                inner.recent.retain(|id| id != &evictable);
            } else {
                return Err(AgentCompositionError::Capacity);
            }
        }
        let row = Arc::new(PresetRow::default());
        inner.rows.insert(preset_id.clone(), Arc::clone(&row));
        inner.recent.push_back(preset_id.clone());
        drop(inner);
        drop(retired);
        Ok(row)
    }

    async fn publish(
        self: &Arc<Self>,
        row: Arc<PresetRow>,
        preset_id: AgentPresetId,
        identity: snapshot::GenerationIdentity,
        unpublished: UnpublishedGeneration,
        application: bool,
    ) -> rsi_agent_composition_protocol::Result<AgentCompositionPin> {
        let published = {
            let mut inner = self.inner.lock().expect("composition state poisoned");
            let rejection = if !inner.accepting {
                Some(AgentCompositionError::ShuttingDown)
            } else if inner.next_scope == u64::MAX {
                Some(AgentCompositionError::Capacity)
            } else {
                None
            };
            if let Some(error) = rejection {
                Err((error, unpublished))
            } else {
                let (tools, context_builder, prompt, domains, contributions, scope) =
                    unpublished.into_published_parts();
                inner.next_scope += 1;
                let record = Arc::new(ScopeRecord {
                    id: inner.next_scope,
                    scope,
                    _catalog: Arc::clone(&identity.catalog),
                });
                inner.scopes.insert(record.id, Arc::downgrade(&record));
                let owner = Arc::new(GenerationOwner {
                    record: Some(record),
                    state: Arc::downgrade(self),
                    executor: self.executor.clone(),
                });
                let scope_key = owner
                    .record
                    .as_ref()
                    .expect("published generation scope")
                    .scope
                    .key()
                    .clone();
                let pin = AgentCompositionPin::new(
                    preset_id,
                    identity.effective_digest.clone(),
                    tools,
                    context_builder,
                    domains,
                    contributions,
                    owner,
                )
                .expect("internally hashed generation identity is valid SHA-256")
                .with_manifest(identity.manifest.clone())
                .with_selection(identity.selection.clone())
                .with_prompt_assembler(prompt, scope_key);
                let pin = if application {
                    pin.requiring_local_application()
                } else {
                    pin
                };
                let generation = Arc::new(Generation { pin, identity });
                let mut current = row.current.lock().expect("composition row poisoned");
                let mut previous = Vec::new();
                for slot in current.iter_mut() {
                    if slot
                        .as_ref()
                        .is_some_and(|old| !old.identity.same_source(&generation.identity))
                    {
                        previous.extend(slot.take());
                    }
                }
                previous.extend(
                    current[generation.identity.cache_slot()].replace(Arc::clone(&generation)),
                );
                Ok((generation, previous))
            }
        };
        match published {
            Ok((generation, previous)) => {
                drop(previous);
                Ok(generation.pin.clone())
            }
            Err((error, unpublished)) => {
                let _clean = unpublished.rollback().await;
                Err(error)
            }
        }
    }

    fn schedule_disposal(self: &Arc<Self>, record: Arc<ScopeRecord>) {
        let state = Arc::clone(self);
        self.executor.spawn(async move {
            let report = record.scope.dispose().await;
            let mut inner = state.inner.lock().expect("composition state poisoned");
            inner.cleanup_failed |= !report.is_clean();
            inner.scopes.remove(&record.id);
            drop(inner);
            state.scope_changed.notify_waiters();
        });
    }

    async fn shutdown(self: Arc<Self>) -> std::result::Result<(), String> {
        {
            let mut inner = self.inner.lock().expect("composition state poisoned");
            inner.accepting = false;
        }
        self.shutdown.cancel();
        let _preparations = Arc::clone(&self.prepare_slots)
            .acquire_many_owned(u32::try_from(MAXIMUM_CONCURRENT_BUILDS).unwrap())
            .await
            .map_err(|_| "Agent composition preparation admission closed".to_owned())?;
        let all_build_slots = Arc::clone(&self.build_slots)
            .acquire_many_owned(
                u32::try_from(MAXIMUM_CONCURRENT_BUILDS)
                    .expect("Agent composition build limit fits u32"),
            )
            .await
            .map_err(|_| "Agent composition build admission closed".to_owned())?;

        let current = {
            let mut inner = self.inner.lock().expect("composition state poisoned");
            let current = inner
                .rows
                .values()
                .flat_map(|row| {
                    std::mem::take(&mut *row.current.lock().expect("composition row poisoned"))
                })
                .flatten()
                .collect::<Vec<_>>();
            inner.rows.clear();
            inner.recent.clear();
            current
        };
        drop(current);
        loop {
            let changed = self.scope_changed.notified();
            if self
                .inner
                .lock()
                .expect("composition state poisoned")
                .scopes
                .is_empty()
            {
                break;
            }
            changed.await;
        }
        drop(all_build_slots);
        if self
            .inner
            .lock()
            .expect("composition state poisoned")
            .cleanup_failed
        {
            Err("Agent generation Scope cleanup failed".to_owned())
        } else {
            Ok(())
        }
    }
}

async fn blocking_with_admission<T, F>(
    executor: tokio::runtime::Handle,
    permit: OwnedSemaphorePermit,
    operation: F,
) -> std::result::Result<T, tokio::task::JoinError>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    executor
        .spawn_blocking(move || {
            let _permit = permit;
            operation()
        })
        .await
}

#[derive(Debug)]
struct AgentRegistrarFactory {
    inputs: Arc<AgentGenerationInputs>,
    prompt_scope: Arc<AgentPromptScope>,
    registrar: Arc<dyn ToolRegistrar>,
    domains: Arc<dyn DomainRegistrar>,
    contributions: Arc<dyn ContributionRegistrar>,
}

#[async_trait]
impl PluginFactory for AgentRegistrarFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() {
            return Err(MetaError::InvalidInput(
                "Agent registrar configuration must be null".to_owned(),
            ));
        }
        Ok(PreparedActivation::unchanged())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let supply = plan
            .context()
            .provide_local::<ToolRegistrarContract>(Arc::clone(&self.registrar))?;
        let input_supply = plan
            .context()
            .provide_local::<AgentGenerationInputsContract>(self.inputs.clone())?;
        let prompt_scope_supply = plan
            .context()
            .provide_local::<AgentPromptScopeContract>(self.prompt_scope.clone())?;
        let domain_supply = plan
            .context()
            .provide_local::<DomainRegistrarContract>(Arc::clone(&self.domains))?;
        let contribution_supply = plan
            .context()
            .provide_local::<ContributionRegistrarContract>(Arc::clone(&self.contributions))?;
        plan.defer(
            "withdraw Agent registrars",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    drop(domain_supply);
                    drop(contribution_supply);
                    drop(input_supply);
                    drop(prompt_scope_supply);
                    Ok(())
                })
            }),
        )
    }
}

fn unavailable(preset_id: &AgentPresetId, reason: &'static str) -> AgentCompositionError {
    AgentCompositionError::Unavailable {
        preset_id: preset_id.clone(),
        reason: reason.to_owned(),
    }
}

fn preset_unavailable(preset_id: &AgentPresetId, error: &PresetError) -> AgentCompositionError {
    let reason = match error {
        PresetError::BrokenPreset { reason, .. } => reason.clone(),
        PresetError::PresetNotFound { .. } => "preset source is missing".to_owned(),
        _ => "preset source is unavailable".to_owned(),
    };
    AgentCompositionError::Unavailable {
        preset_id: preset_id.clone(),
        reason,
    }
}

fn profile_unavailable(preset_id: &AgentPresetId, error: &ProfileError) -> AgentCompositionError {
    let reason = match error {
        ProfileError::UnknownPlugin { .. } => "Profile references an unknown Agent contribution",
        ProfileError::UnknownLocalContract { .. } => {
            "Profile references an unavailable Agent Local contract"
        }
        ProfileError::UnknownLocalEvent { .. } => {
            "Profile references an unavailable Agent Local event"
        }
        ProfileError::Preparation { .. } => "preparing an Agent contribution failed",
        ProfileError::Application { .. } => "activating an Agent contribution failed",
        ProfileError::GenerationPending { .. } => "an Agent contribution remained Pending",
        _ => "Agent Profile compilation or activation failed",
    };
    let reason = match error {
        ProfileError::Preparation { instance, .. }
        | ProfileError::Application { instance, .. }
        | ProfileError::GenerationPending { instance } => {
            format!("{reason} (instance `{instance}`)")
        }
        _ => reason.to_owned(),
    };
    AgentCompositionError::Unavailable {
        preset_id: preset_id.clone(),
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    #[test]
    fn restore_reuses_whole_inputs_and_fills_only_missing_names_in_order() {
        use rsi_agent_session_protocol::{DomainIdentity, DomainSnapshot, DomainStateValue};
        let seed = |names: &[&str], version| {
            AgentGenerationSeed::new(
                names
                    .iter()
                    .map(|&name| {
                        DomainSnapshot::new(
                            DomainIdentity::new(name, version).unwrap(),
                            DomainStateValue::new(version.into()).unwrap(),
                        )
                    })
                    .collect(),
            )
            .unwrap()
        };
        let saved = seed(&["b", "d", "e"], 1);
        let covered = seed(&["b", "e"], 2);
        let empty = AgentGenerationSeed::default();
        for defaults in [None, Some(&empty), Some(&covered)] {
            let selected = restored_seed(&saved, defaults).unwrap();
            assert!(matches!(selected, Cow::Borrowed(seed) if seed == &saved));
        }
        let selected = restored_seed(&empty, Some(&covered)).unwrap();
        assert!(matches!(selected, Cow::Borrowed(seed) if seed == &covered));
        let defaults = seed(&["a", "b", "c", "e", "f"], 2);
        let combined = restored_seed(&saved, Some(&defaults)).unwrap();
        let expected = AgentGenerationSeed::new(vec![
            defaults.states()[0].clone(),
            saved.states()[0].clone(),
            defaults.states()[2].clone(),
            saved.states()[1].clone(),
            saved.states()[2].clone(),
            defaults.states()[4].clone(),
        ])
        .unwrap();
        assert_eq!(combined.states(), expected.states());
        assert_eq!(combined.sha256(), expected.sha256());
    }

    #[test]
    fn unchanged_catalog_reuses_selection_and_a_replaced_native_artifact_changes_it() {
        let compiler = rsi_meta_profile::ProfileCompiler::new(
            rsi_meta_profile::ProfileEnvironment::without_paths("test", BTreeMap::new()).unwrap(),
            rsi_meta_profile::ProfileLimits::default(),
        );
        let candidate = Arc::new(
            compiler
                .compile(&rsi_meta_profile::ProfileProgram::from_profile(
                    rsi_meta_profile::Profile::new([]),
                ))
                .unwrap(),
        );
        let presets = AgentPresetCatalog::new(
            rsi_agent_presets::AgentPresetCatalogConfig::new(AgentPresetId::new("test").unwrap()),
            rsi_agent_presets::AgentPresetProfileCompiler::new(
                compiler,
                std::iter::empty::<String>(),
            ),
        )
        .unwrap();
        let snapshot_for = |digest: &str| {
            let factory = ResolvedFactory::native(
                "fixture.builder",
                digest,
                UpdateMode::Replayable,
                Arc::new(rsi_agent_context::DefaultContextBuilderFactory),
            );
            AgentCompositionSnapshot::new(
                presets.clone(),
                AgentContributionCatalog::new([factory]).unwrap(),
            )
        };
        let snapshot = snapshot_for(&"1".repeat(64));
        let row = PresetRow::default();
        let first = row.selection(&snapshot, candidate.clone(), false).unwrap();
        assert!(Arc::ptr_eq(
            &first,
            &row.selection(&snapshot, candidate.clone(), false).unwrap()
        ));
        let application = row.selection(&snapshot, candidate.clone(), true).unwrap();
        assert_ne!(first.selection, application.selection);
        let changed = snapshot_for(&"2".repeat(64));
        let next = row.selection(&changed, candidate, false).unwrap();
        assert_ne!(first.selection, next.selection);
    }

    #[tokio::test]
    async fn preset_row_is_not_evictable_while_its_singleflight_guard_is_held() {
        let row = PresetRow::default();
        assert!(row.is_evictable());

        let guard = Arc::clone(&row.build).lock_owned().await;
        assert!(!row.is_evictable());

        drop(guard);
        assert!(row.is_evictable());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_blocking_work_retains_preparation_admission_until_exit() {
        let build_slots = Arc::new(Semaphore::new(1));
        let build_slot = Arc::clone(&build_slots).acquire_owned().await.unwrap();
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let operation_entered = Arc::clone(&entered);
        let operation_release = Arc::clone(&release);

        let work = tokio::spawn(blocking_with_admission(
            tokio::runtime::Handle::current(),
            build_slot,
            move || {
                operation_entered.store(true, Ordering::Release);
                while !operation_release.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(1));
                }
            },
        ));
        tokio::time::timeout(Duration::from_secs(2), async {
            while !entered.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("blocking operation never started");

        work.abort();
        assert!(work.await.unwrap_err().is_cancelled());
        assert_eq!(build_slots.available_permits(), 0);

        release.store(true, Ordering::Release);
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if build_slots.available_permits() == 1 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("blocking operation did not release build admission after exit");
    }
}
