use crate::AgentContributionCatalog;
use rsi_agent_presets::AgentPresetCatalog;
use sha2::{Digest, Sha256};
use std::{fmt, sync::Arc};

/// A live application's native entries for a preset absent from the filesystem catalog.
#[async_trait::async_trait]
pub trait ApplicationPresetSource: fmt::Debug + Send + Sync + 'static {
    /// Returns the programmatic native portion of an available preset. Application
    /// plugins and their request callbacks remain owned by the provider.
    async fn resolve(
        &self,
        id: &rsi_agent_presets::AgentPresetId,
    ) -> rsi_agent_composition_protocol::Result<Option<rsi_meta_profile::Profile>>;
}

/// Optional source supplied by the active Host composition.
#[derive(Debug)]
pub struct ApplicationPresetSourceContract;
impl rsi_meta::LocalContract for ApplicationPresetSourceContract {
    const KEY: &'static str = "rsi.agent.application-presets";
    type Service = dyn ApplicationPresetSource;
}

/// Immutable compiler/allowlist and executable catalog selected for one build.
#[derive(Clone)]
pub struct AgentCompositionSnapshot {
    pub(crate) seeds: Result<rsi_agent_composition_protocol::AgentGenerationSeed, &'static str>,
    pub(crate) presets: Arc<AgentPresetCatalog>,
    pub(crate) contributions: Arc<AgentContributionCatalog>,
}

impl fmt::Debug for AgentCompositionSnapshot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AgentCompositionSnapshot")
            .field("contributions", &self.contributions)
            .finish_non_exhaustive()
    }
}

impl AgentCompositionSnapshot {
    /// Derives a private source from explicit presets, exact factories and validated inputs.
    /// It preserves the original catalog's Local/Portable isolation declarations.
    ///
    /// # Errors
    /// Rejects repeated replacement identities and the ordinary factory capacity bound.
    pub fn derive_private(
        &self,
        presets: AgentPresetCatalog,
        replacements: impl IntoIterator<Item = rsi_meta::ResolvedFactory>,
        seed: rsi_agent_composition_protocol::AgentGenerationSeed,
    ) -> rsi_meta_profile::Result<Self> {
        Ok(Self {
            presets: Arc::new(presets),
            contributions: Arc::new(self.contributions.replacing(replacements)?),
            seeds: Ok(seed),
        })
    }
    /// Binds discovery to this publication's compiler, executable contributions and seed.
    #[must_use]
    pub fn with_preset_source(&self, catalog: AgentPresetCatalog) -> Self {
        Self {
            presets: Arc::new(catalog.with_compiler_of(&self.presets)),
            contributions: Arc::clone(&self.contributions),
            seeds: self.seeds.clone(),
        }
    }

    /// Borrows the pure preset compiler/catalog without building generations.
    pub fn presets(&self) -> &AgentPresetCatalog {
        &self.presets
    }

    /// Captures a flat redacted manifest without preparing any factory.
    ///
    /// # Errors
    /// Returns an error when the compiled identities exceed manifest bounds.
    pub fn manifest(
        &self,
        snapshot: &rsi_meta_profile::ProfileSnapshot,
    ) -> rsi_agent_composition_protocol::Result<rsi_agent_composition_protocol::CompositionManifest>
    {
        use rsi_agent_composition_protocol::{
            CompositionInstance, CompositionManifest, CompositionOrigin,
        };
        use rsi_meta_profile::ProfileResolver as _;
        fn visit(
            snapshot: &AgentCompositionSnapshot,
            nodes: &[rsi_meta_profile::SnapshotNode],
            parent_enabled: bool,
            rows: &mut Vec<CompositionInstance>,
        ) {
            for node in nodes {
                let enabled = parent_enabled && node.enabled();
                if let Some(plugin) = node.plugin() {
                    let origin = snapshot.contributions.resolve(plugin).map_or(
                        CompositionOrigin::Unresolved,
                        |factory| match factory.identity() {
                            rsi_meta::FactoryIdentity::Linked { .. } => CompositionOrigin::Linked,
                            rsi_meta::FactoryIdentity::Native { .. } => CompositionOrigin::Native,
                        },
                    );
                    rows.push(CompositionInstance {
                        instance: node.id().into(),
                        plugin: plugin.to_string(),
                        enabled,
                        origin,
                    });
                }
                visit(snapshot, node.children(), enabled, rows);
            }
        }
        let mut rows = Vec::new();
        visit(self, snapshot.nodes(), true, &mut rows);
        CompositionManifest::new(rows)
    }
    /// Freezes application-selected preset and contribution authority together.
    pub fn new(presets: AgentPresetCatalog, contributions: AgentContributionCatalog) -> Self {
        Self {
            seeds: Ok(rsi_agent_composition_protocol::AgentGenerationSeed::default()),
            presets: Arc::new(presets),
            contributions: Arc::new(contributions),
        }
    }

    /// Borrows current opaque inputs so product source decorators can preserve other owners.
    ///
    /// # Errors
    /// Returns the source owner's static, redacted reason when fresh inputs are unavailable.
    pub fn generation_seed(
        &self,
    ) -> Result<&rsi_agent_composition_protocol::AgentGenerationSeed, &'static str> {
        self.seeds.as_ref().map_err(|reason| *reason)
    }
    /// Captures validated current Domain inputs together with this executable catalog.
    #[must_use]
    pub fn with_generation_seed(
        mut self,
        seed: rsi_agent_composition_protocol::AgentGenerationSeed,
    ) -> Self {
        self.seeds = Ok(seed);
        self
    }

    /// Declares that fresh inputs are unavailable while keeping the executable catalog
    /// available for restoration with a saved seed. This never enables a fresh cache hit.
    #[must_use]
    pub fn with_unavailable_generation_seed(mut self, reason: &'static str) -> Self {
        self.seeds = Err(reason);
        self
    }
}

/// Application-owned selection of the complete next-build catalog snapshot.
///
/// Implementations return a previously staged immutable value without executing
/// plugins or loading artifacts here. Failed refresh/admission must be reported;
/// the composition provider never falls back to its cached generation on error.
/// Existing pins remain valid independently of subsequent source publication.
pub trait AgentCompositionSource: fmt::Debug + Send + Sync + 'static {
    /// Selects an already prepared application-owned private Session generation.
    /// This is synchronous and performs no provider work. The owner validates exact
    /// Header/baseline binding and returns an error for missing private inputs.
    ///
    /// # Errors
    /// Returns a composition failure when private inputs cannot be selected safely.
    fn session_pin(
        &self,
        header: &rsi_agent_session_protocol::SessionHeader,
        seed: Option<&rsi_agent_composition_protocol::AgentGenerationSeed>,
    ) -> rsi_agent_composition_protocol::Result<
        Option<rsi_agent_composition_protocol::AgentCompositionPin>,
    > {
        let _ = (header, seed);
        Ok(None)
    }
    /// Names supplied by live defaults that the executable catalog alone omits.
    /// A source without separate defaults needs only the ordinary snapshot.
    fn live_seed_domains(&self) -> &'static [&'static str] {
        &[]
    }

    /// Captures the same executable authority without consulting live defaults.
    ///
    /// # Errors
    /// Rejects unavailable code or native admission just as a full snapshot does.
    fn catalog_snapshot(&self) -> rsi_meta_profile::Result<Arc<AgentCompositionSnapshot>> {
        self.snapshot()
    }

    /// Captures one compiler/catalog pair and current defaults for the entire build.
    ///
    /// # Errors
    /// Returns an error when selection or native admission is unavailable.
    fn snapshot(&self) -> rsi_meta_profile::Result<Arc<AgentCompositionSnapshot>>;
}

/// Ordinary Local supply of the application-owned staged Agent source.
#[derive(Debug)]
pub struct AgentCompositionSourceContract;
impl rsi_meta::LocalContract for AgentCompositionSourceContract {
    const KEY: &'static str = "rsi.agent.composition-source";
    type Service = dyn AgentCompositionSource;
}

impl AgentCompositionSource for AgentCompositionSnapshot {
    fn snapshot(&self) -> rsi_meta_profile::Result<Arc<AgentCompositionSnapshot>> {
        Ok(Arc::new(self.clone()))
    }
}

#[derive(Debug)]
pub(crate) struct GenerationIdentity {
    pub(crate) manifest: Arc<rsi_agent_composition_protocol::CompositionManifest>,
    pub(crate) selection: rsi_agent_session_protocol::GenerationSelection,
    seed: rsi_agent_composition_protocol::AgentGenerationSeed,
    restoring: bool,
    pub(crate) catalog: Arc<AgentContributionCatalog>,
    pub(crate) effective_digest: Arc<str>,
}

impl GenerationIdentity {
    pub(crate) const fn cache_slot(&self) -> usize {
        self.restoring as usize
    }

    pub(crate) fn same_source(&self, other: &Self) -> bool {
        self.matches_source(&other.catalog, &other.selection)
    }

    pub(crate) fn matches_source(
        &self,
        catalog: &AgentContributionCatalog,
        selection: &rsi_agent_session_protocol::GenerationSelection,
    ) -> bool {
        rsi_counters::observe!(Verification, &self.selection == selection)
            && self.catalog.same_identity(catalog)
    }

    pub(crate) fn new(
        catalog: Arc<AgentContributionCatalog>,
        inputs: &rsi_agent_composition_protocol::AgentGenerationInputs,
        manifest: Arc<rsi_agent_composition_protocol::CompositionManifest>,
        selection: rsi_agent_session_protocol::GenerationSelection,
    ) -> Self {
        rsi_counters::observe!(Fingerprinting);
        let mut digest = rsi_counters::observe!(Hashing, Sha256::new());
        digest.update(b"rsi.agent.generation.v4");
        crate::catalog::hash_field(&mut digest, selection.sha256().as_bytes());
        catalog.hash_nominal_bindings(&mut digest);
        digest.update([u8::from(inputs.restoring)]);
        crate::catalog::hash_field(&mut digest, inputs.seed.sha256());
        Self {
            manifest,
            selection,
            seed: inputs.seed.clone(),
            restoring: inputs.restoring,
            catalog,
            effective_digest: format!("{:x}", digest.finalize()).into(),
        }
    }

    pub(crate) fn matches(
        &self,
        catalog: &AgentContributionCatalog,
        seed: &rsi_agent_composition_protocol::AgentGenerationSeed,
        selection: &rsi_agent_session_protocol::GenerationSelection,
    ) -> bool {
        rsi_counters::observe!(Verification, &self.seed == seed)
            && self.matches_source(catalog, selection)
    }
}
