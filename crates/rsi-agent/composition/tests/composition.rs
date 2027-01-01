use rsi_agent_composition::{
    AgentCompositionFactory, AgentContributionCatalog, MAXIMUM_CONCURRENT_BUILDS,
    MAXIMUM_CURRENT_PRESETS,
};
use rsi_agent_composition_protocol::{
    AgentComposition, AgentCompositionContract, AgentCompositionError,
};
use rsi_agent_presets::{
    AgentPresetCatalog, AgentPresetCatalogConfig, AgentPresetDefaultStore, AgentPresetId,
    AgentPresetProfileCompiler, AgentPresetRoot, AgentPresetTrust, COMPOSITION_FILE,
};
use rsi_meta::{
    ActivationPlan, ConfigValue, FiberHandle, FiberState, MetaError, PluginFactory,
    PreparedActivation, ResolvedFactory, Runtime, UpdateMode,
};
use rsi_meta_profile::{
    ProfileCompiler, ProfileEnvironment, ProfileError, ProfileLimits, ProfileResolver,
};
use rsi_meta_scope::ScopeRoot;
use rsi_tools::ToolsFactory;
use rsi_tools_protocol::{
    ToolArguments, ToolDefinition, ToolExecution, ToolExecutor, ToolRegistrarContract,
    ToolRegistration, ToolResult,
};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[path = "composition/contributions.rs"]
mod contributions;
#[path = "composition/domains.rs"]
mod domains;
#[path = "composition/prompt.rs"]
mod prompt;
#[path = "composition/recipes.rs"]
mod recipes;
#[path = "composition/seeds.rs"]
mod seeds;
#[path = "composition/snapshots.rs"]
mod snapshots;
#[path = "composition/tool_outputs.rs"]
mod tool_outputs;

#[derive(Debug)]
struct NoopFactory;

struct GenerationLabel;
impl rsi_meta::LocalContract for GenerationLabel {
    const KEY: &'static str = "fixture.generation-label";
    type Service = u64;
}
#[derive(Debug)]
struct LabelFactory;
#[async_trait::async_trait]
impl PluginFactory for LabelFactory {
    fn prepare(&self, _: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(ConfigValue::Null))
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        plan.provide_local::<GenerationLabel>(Arc::new(17))
    }
}

#[async_trait::async_trait]
impl PluginFactory for NoopFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(desired.clone()))
    }

    async fn activate(&self, _plan: ActivationPlan) -> rsi_meta::Result<()> {
        Ok(())
    }
}

#[test]
fn contribution_catalog_resolves_only_exact_allowlisted_factories() {
    use rsi_meta::LocalContract as _;
    struct ConflictingLabel;
    impl rsi_meta::LocalContract for ConflictingLabel {
        const KEY: &'static str = GenerationLabel::KEY;
        type Service = u64;
    }
    let expected = ResolvedFactory::linked(
        "agent.allowed",
        "revision-a",
        UpdateMode::Replayable,
        Arc::new(NoopFactory),
    );
    let mut catalog = AgentContributionCatalog::new([expected.clone()]).unwrap();

    let std::borrow::Cow::Borrowed(resolved) = catalog.resolve(&"agent.allowed".into()).unwrap()
    else {
        panic!("catalog lookup copied a frozen registration");
    };
    assert_eq!(resolved.identity(), expected.identity());
    assert!(matches!(
        catalog.resolve(&"agent.unknown".into()),
        Err(ProfileError::UnknownPlugin { .. })
    ));

    assert!(matches!(
        catalog.local_contract_type(GenerationLabel::KEY),
        Err(ProfileError::UnknownLocalContract { .. })
    ));
    catalog
        .register_local_contract::<GenerationLabel>()
        .unwrap();
    catalog
        .register_local_contract::<GenerationLabel>()
        .unwrap();
    assert_eq!(
        catalog.local_contract_type(GenerationLabel::KEY).unwrap(),
        std::any::TypeId::of::<GenerationLabel>()
    );
    assert!(
        catalog
            .register_local_contract::<ConflictingLabel>()
            .is_err()
    );
    assert!(matches!(
        catalog.local_event_type(GenerationLabel::KEY),
        Err(ProfileError::UnknownLocalEvent { .. })
    ));
}

#[derive(Debug, Default)]
struct Probe {
    activations: AtomicUsize,
    active: Mutex<HashMap<String, usize>>,
    changed: Notify,
}

impl Probe {
    fn active(&self, marker: &str) -> usize {
        self.active
            .lock()
            .expect("probe state poisoned")
            .get(marker)
            .copied()
            .unwrap_or(0)
    }

    async fn wait_active(&self, marker: &str, expected: usize) {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if self.active(marker) == expected {
                    return;
                }
                self.changed.notified().await;
            }
        })
        .await
        .expect("probe active count did not converge");
    }
}

#[derive(Debug)]
struct ProbeFactory {
    probe: Arc<Probe>,
}

#[derive(Debug, Default)]
struct BuildGate {
    entered: AtomicUsize,
    active: AtomicUsize,
    maximum_active: AtomicUsize,
    changed: Notify,
    release: CancellationToken,
}

#[derive(Debug)]
struct ActiveBuild<'a> {
    gate: &'a BuildGate,
}

impl Drop for ActiveBuild<'_> {
    fn drop(&mut self) {
        self.gate.active.fetch_sub(1, Ordering::AcqRel);
        self.gate.changed.notify_waiters();
    }
}

impl BuildGate {
    async fn wait_entered(&self, expected: usize) {
        loop {
            let changed = self.changed.notified();
            if self.entered.load(Ordering::Acquire) >= expected {
                return;
            }
            changed.await;
        }
    }
}

#[derive(Debug)]
struct BlockingFactory {
    gate: Arc<BuildGate>,
}

#[async_trait::async_trait]
impl PluginFactory for BlockingFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(desired.clone())
            .requiring_local::<ToolRegistrarContract>()
            .requiring_local::<GenerationLabel>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let _registrar = plan.local::<ToolRegistrarContract>()?;
        assert_eq!(*plan.local::<GenerationLabel>()?, 17);
        let active = self.gate.active.fetch_add(1, Ordering::AcqRel) + 1;
        let _active = ActiveBuild { gate: &self.gate };
        self.gate.maximum_active.fetch_max(active, Ordering::AcqRel);
        self.gate.entered.fetch_add(1, Ordering::AcqRel);
        self.gate.changed.notify_waiters();
        self.gate.release.cancelled().await;
        Ok(())
    }
}

#[derive(Debug)]
struct ProbeTool;

#[async_trait::async_trait]
impl ToolExecutor for ProbeTool {
    async fn execute(
        &self,
        arguments: ToolArguments,
        _execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        ToolResult::new(arguments.into_value(), vec![], false)
    }
}

#[async_trait::async_trait]
impl PluginFactory for ProbeFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(desired.clone())
            .requiring_local::<ToolRegistrarContract>()
            .requiring_local::<GenerationLabel>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let registrar = plan.local::<ToolRegistrarContract>()?;
        assert_eq!(*plan.local::<GenerationLabel>()?, 17);
        if plan
            .config()
            .get("fail")
            .and_then(ConfigValue::as_bool)
            .unwrap_or(false)
        {
            return Err(MetaError::Activation("requested probe failure".into()));
        }
        let marker = plan
            .config()
            .get("marker")
            .and_then(ConfigValue::as_str)
            .ok_or_else(|| MetaError::InvalidInput("probe marker is required".into()))?
            .to_owned();
        let lease = registrar
            .register(ToolRegistration {
                output: plan
                    .config()
                    .get("output_kind")
                    .and_then(ConfigValue::as_str)
                    .map(|kind| {
                        rsi_tools_protocol::ToolOutputDeclaration::new(
                            "fixture.probe",
                            1,
                            serde_json::json!({"type":kind}),
                        )
                        .unwrap()
                    }),
                definition: ToolDefinition::new(
                    format!("probe-{marker}"),
                    "composition probe",
                    true.into(),
                )
                .map_err(|error| MetaError::Activation(error.to_string()))?,
                run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                    std::time::Duration::from_secs(1),
                ),
                executor: Arc::new(ProbeTool),
            })
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        self.probe.activations.fetch_add(1, Ordering::AcqRel);
        {
            let mut active = self.probe.active.lock().expect("probe state poisoned");
            *active.entry(marker.clone()).or_default() += 1;
        }
        self.probe.changed.notify_waiters();
        let probe = Arc::clone(&self.probe);
        plan.defer(
            "retire composition test probe",
            Box::new(move || {
                Box::pin(async move {
                    drop(lease);
                    let mut active = probe.active.lock().expect("probe state poisoned");
                    let count = active
                        .get_mut(&marker)
                        .expect("active probe marker must exist");
                    *count -= 1;
                    probe.changed.notify_waiters();
                    Ok(())
                })
            }),
        )
    }
}

struct Fixture {
    temporary: TempDir,
    source: std::path::PathBuf,
    id: AgentPresetId,
    probe: Arc<Probe>,
    runtime: Runtime,
    tools_fiber: FiberHandle,
    composition_fiber: FiberHandle,
    service: Arc<dyn AgentComposition>,
}

struct BuildFixture {
    temp: TempDir,
    ids: Vec<AgentPresetId>,
    gate: Arc<BuildGate>,
    runtime: Runtime,
    tools_fiber: FiberHandle,
    composition_fiber: FiberHandle,
    service: Arc<dyn AgentComposition>,
}

async fn activate_composition(
    presets: AgentPresetCatalog,
    contributions: AgentContributionCatalog,
) -> (Runtime, FiberHandle, FiberHandle, Arc<dyn AgentComposition>) {
    activate_composition_factory(AgentCompositionFactory::new(
        presets,
        contributions,
        ScopeRoot::new(128).unwrap(),
    ))
    .await
}

async fn activate_composition_factory(
    factory: AgentCompositionFactory,
) -> (Runtime, FiberHandle, FiberHandle, Arc<dyn AgentComposition>) {
    let runtime = Runtime::default();
    let (parent, _) = runtime
        .root()
        .isolate_local_fresh::<GenerationLabel>()
        .unwrap();
    parent
        .apply(
            ResolvedFactory::linked(
                "fixture.label",
                "v1",
                UpdateMode::RestartRequired,
                Arc::new(LabelFactory),
            ),
            ConfigValue::Null,
        )
        .await
        .unwrap();
    assert!(runtime.root().lookup_local::<GenerationLabel>().is_none());
    parent
        .apply(
            ResolvedFactory::linked(
                "rsi.agent.generation-root",
                "fixture",
                UpdateMode::RestartRequired,
                Arc::new(rsi_agent_composition::AgentGenerationRootFactory),
            ),
            ConfigValue::Null,
        )
        .await
        .unwrap();
    let tools_fiber = parent
        .apply(
            ResolvedFactory::linked(
                "rsi.tools",
                "test-revision",
                UpdateMode::RestartRequired,
                Arc::new(ToolsFactory),
            ),
            ConfigValue::Null,
        )
        .await
        .unwrap();
    assert!(matches!(tools_fiber.snapshot().state, FiberState::Active));
    let composition_fiber = parent
        .apply(
            ResolvedFactory::linked(
                "rsi.agent.composition",
                "test-revision",
                UpdateMode::RestartRequired,
                Arc::new(factory),
            ),
            ConfigValue::Null,
        )
        .await
        .unwrap();
    assert!(matches!(
        composition_fiber.snapshot().state,
        FiberState::Active
    ));
    let service = parent.lookup_local::<AgentCompositionContract>().unwrap();
    (runtime, tools_fiber, composition_fiber, service)
}

fn test_compiler(temp: &TempDir) -> AgentPresetProfileCompiler {
    for directory in ["config", "state", "cache"] {
        fs::create_dir_all(temp.path().join(directory)).unwrap();
    }
    let environment = ProfileEnvironment::new(
        temp.path().join("config"),
        temp.path().join("data"),
        temp.path().join("state"),
        temp.path().join("cache"),
        temp.path().join("tmp"),
        "test",
        BTreeMap::new(),
    )
    .unwrap();
    AgentPresetProfileCompiler::new(
        ProfileCompiler::new(environment, ProfileLimits::default()),
        [
            "test.contribution",
            "test.blocking",
            "test.unknown",
            "test.context",
            "test.domain",
            "test.callbacks",
            "test.prompt",
        ],
    )
}

fn current_resource_usage(runtime: &Runtime) -> [usize; 16] {
    let resources = runtime.resource_snapshot();
    [
        resources.preparations.current,
        resources.fibers.current,
        resources.retained_plugin_bytes.current,
        resources.dependency_edges.current,
        resources.services.current,
        resources.effects.current,
        resources.effect_transactions.current,
        resources.listeners.current,
        resources.capability_entries.current,
        resources.queued_capability_references.current,
        resources.service_calls.current,
        resources.buffered_message_bytes.current,
        resources.pending_message_sends.current,
        resources.reconciliations.current,
        resources.scheduler_workers.current,
        resources.cleanup_runs.current,
    ]
}

impl BuildFixture {
    async fn new(presets_count: usize) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let preset_root = temp.path().join("presets");
        fs::create_dir(&preset_root).unwrap();
        let mut ids = Vec::new();
        for index in 0..presets_count {
            let id = AgentPresetId::new(format!("preset-{index}")).unwrap();
            let preset = preset_root.join(id.as_str());
            fs::create_dir(&preset).unwrap();
            fs::write(
                preset.join(COMPOSITION_FILE),
                "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"context\"\nplugin = \"test.context\"\n[[steps]]\nkind = \"plugin\"\nid = \"block\"\nplugin = \"test.blocking\"\n",
            )
            .unwrap();
            ids.push(id);
        }
        let root = AgentPresetRoot::new(preset_root, AgentPresetTrust::User).unwrap();
        let compiler = test_compiler(&temp);
        let presets = AgentPresetCatalog::new(
            AgentPresetCatalogConfig::new(ids[0].clone()).with_configured_root(root),
            compiler,
        )
        .unwrap();
        let gate = Arc::new(BuildGate::default());
        let contributions = AgentContributionCatalog::new([
            ResolvedFactory::linked(
                "test.blocking",
                "test-revision",
                UpdateMode::Replayable,
                Arc::new(BlockingFactory {
                    gate: Arc::clone(&gate),
                }),
            ),
            context_factory(),
        ])
        .unwrap();
        let (runtime, tools_fiber, composition_fiber, service) =
            activate_composition(presets, contributions).await;
        Self {
            temp,
            ids,
            gate,
            runtime,
            tools_fiber,
            composition_fiber,
            service,
        }
    }

    async fn stop(self) {
        let cleanup = self.composition_fiber.dispose().await;
        assert!(cleanup.is_clean());
        drop(self.service);
        let cleanup = self.tools_fiber.dispose().await;
        assert!(cleanup.is_clean());
        let _shutdown = self.runtime.shutdown().await;
    }
}

impl Fixture {
    async fn new(source: &str) -> Self {
        Self::with_scope_capacity(source, 128).await
    }
    async fn with_scope_capacity(source: &str, capacity: usize) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let preset_root = temp.path().join("presets");
        let id = AgentPresetId::new("default").unwrap();
        let preset_dir = preset_root.join(id.as_str());
        fs::create_dir_all(&preset_dir).unwrap();
        let source_path = preset_dir.join(COMPOSITION_FILE);
        fs::write(&source_path, source).unwrap();
        let preset_root = AgentPresetRoot::new(preset_root, AgentPresetTrust::User).unwrap();
        let compiler = test_compiler(&temp);
        let presets = AgentPresetCatalog::new(
            AgentPresetCatalogConfig::new(id.clone()).with_configured_root(preset_root),
            compiler,
        )
        .unwrap();
        let probe = Arc::new(Probe::default());
        let contributions = AgentContributionCatalog::new([
            ResolvedFactory::linked(
                "test.contribution",
                "test-revision",
                UpdateMode::Replayable,
                Arc::new(ProbeFactory {
                    probe: Arc::clone(&probe),
                }),
            ),
            context_factory(),
        ])
        .unwrap();
        let (runtime, tools_fiber, composition_fiber, service) = activate_composition_factory(
            AgentCompositionFactory::new(presets, contributions, ScopeRoot::new(capacity).unwrap()),
        )
        .await;
        Self {
            temporary: temp,
            source: source_path,
            id,
            probe,
            runtime,
            tools_fiber,
            composition_fiber,
            service,
        }
    }

    fn replace_source(&self, source: &str) {
        fs::write(&self.source, source).unwrap();
    }

    async fn stop(self) {
        let _cleanup = self.composition_fiber.dispose().await;
        drop(self.service);
        let _cleanup = self.tools_fiber.dispose().await;
        let _shutdown = self.runtime.shutdown().await;
    }
}

fn profile(marker: &str) -> String {
    format!(
        "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"context\"\nplugin = \"test.context\"\n[[steps]]\nkind = \"plugin\"\nid = \"probe\"\nplugin = \"test.contribution\"\nconfig = {{ marker = \"{marker}\" }}\n"
    )
}

fn failing_profile(marker: &str) -> String {
    format!(
        "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"context\"\nplugin = \"test.context\"\n[[steps]]\nkind = \"plugin\"\nid = \"probe\"\nplugin = \"test.contribution\"\nconfig = {{ marker = \"{marker}\", fail = true }}\n"
    )
}

#[derive(Debug, Default)]
struct MutableDefaultStore {
    selected: Mutex<Option<AgentPresetId>>,
}

#[async_trait::async_trait]
impl AgentPresetDefaultStore for MutableDefaultStore {
    async fn load(&self) -> rsi_agent_presets::Result<Option<AgentPresetId>> {
        Ok(self.selected.lock().unwrap().clone())
    }

    async fn replace(&self, selected: Option<AgentPresetId>) -> rsi_agent_presets::Result<()> {
        *self.selected.lock().unwrap() = selected;
        Ok(())
    }

    async fn clear_if_selected(&self, id: &AgentPresetId) -> rsi_agent_presets::Result<()> {
        self.selected
            .lock()
            .unwrap()
            .take_if(|current| current == id);
        Ok(())
    }
}

#[tokio::test]
async fn default_identity_comes_from_the_compositions_settings_backed_catalog() {
    let temp = tempfile::tempdir().unwrap();
    let preset_root = temp.path().join("presets");
    let alpha = AgentPresetId::new("alpha").unwrap();
    let beta = AgentPresetId::new("beta").unwrap();
    for id in [&alpha, &beta] {
        let directory = preset_root.join(id.as_str());
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join(COMPOSITION_FILE), profile(id.as_str())).unwrap();
    }
    let defaults = Arc::new(MutableDefaultStore::default());
    let compiler = test_compiler(&temp);
    let presets = AgentPresetCatalog::with_default_store(
        AgentPresetCatalogConfig::new(alpha.clone()).with_configured_root(
            AgentPresetRoot::new(&preset_root, AgentPresetTrust::User).unwrap(),
        ),
        defaults,
        compiler,
    )
    .unwrap();
    let catalog_authority = presets.clone();
    let contributions =
        AgentContributionCatalog::new(std::iter::empty::<ResolvedFactory>()).unwrap();
    let (runtime, tools_fiber, composition_fiber, service) =
        activate_composition(presets, contributions).await;

    assert_eq!(service.default_preset_id().await.unwrap(), alpha);
    catalog_authority.set_default(&beta).await.unwrap();
    assert_eq!(service.default_preset_id().await.unwrap(), beta);

    assert!(composition_fiber.dispose().await.is_clean());
    drop(service);
    assert!(tools_fiber.dispose().await.is_clean());
    let _shutdown = runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_same_digest_pins_build_one_generation() {
    let fixture = Fixture::new(&profile("a")).await;
    let mut tasks = Vec::new();
    for _ in 0..16 {
        let service = Arc::clone(&fixture.service);
        let id = fixture.id.clone();
        tasks.push(tokio::spawn(async move {
            service.pin(&id, None).await.unwrap()
        }));
    }
    let mut pins = Vec::new();
    for task in tasks {
        pins.push(task.await.unwrap());
    }

    assert_eq!(fixture.probe.activations.load(Ordering::Acquire), 1);
    assert!(
        pins.windows(2)
            .all(|pair| pair[0].source_digest() == pair[1].source_digest())
    );

    drop(pins);
    fixture.stop().await;
}

#[tokio::test]
async fn generation_requires_an_explicit_context_builder() {
    let fixture = Fixture::new("format = 1\n").await;
    fixture
        .runtime
        .root()
        .apply(context_factory(), ConfigValue::Null)
        .await
        .unwrap();
    assert!(
        fixture
            .runtime
            .root()
            .lookup_local::<rsi_agent_context::ModelContextBuilderContract>()
            .is_some()
    );
    let rejected = fixture.service.pin(&fixture.id, None).await.is_err();
    fixture.stop().await;
    assert!(
        rejected,
        "an Agent generation without a context builder became current"
    );
}

#[tokio::test]
async fn duplicate_context_builder_rolls_back_candidate_and_preserves_current_pin() {
    let fixture = Fixture::new(&profile("a")).await;
    let original = fixture.service.pin(&fixture.id, None).await.unwrap();
    fixture.replace_source(&format!(
        "{}\n[[steps]]\nkind = \"plugin\"\nid = \"duplicate-context\"\nplugin = \"test.context\"\n",
        profile("b")
    ));
    assert!(fixture.service.pin(&fixture.id, None).await.is_err());
    assert_eq!(fixture.probe.active("b"), 0);
    assert_eq!(fixture.probe.active("a"), 1);
    assert_eq!(
        original.context_builder().identity().id(),
        "rsi.agent.context.default"
    );
    assert_eq!(original.tools().definitions()[0].name(), "probe-a");
    drop(original);
    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 12)]
async fn saturated_builds_limit_new_generations_and_allow_reusing_a_published_preset() {
    let fixture = BuildFixture::new(MAXIMUM_CONCURRENT_BUILDS + 2).await;
    let (ready, cold) = fixture.ids.split_first().unwrap();
    fs::write(
        fixture
            .temp
            .path()
            .join("presets")
            .join(ready.as_str())
            .join(COMPOSITION_FILE),
        "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"context\"\nplugin = \"test.context\"\n",
    )
    .unwrap();
    let published = fixture.service.pin(ready, None).await.unwrap();
    let mut tasks = Vec::new();
    for id in cold {
        let service = Arc::clone(&fixture.service);
        let id = id.clone();
        tasks.push(tokio::spawn(async move {
            service.pin(&id, None).await.unwrap()
        }));
    }

    fixture.gate.wait_entered(MAXIMUM_CONCURRENT_BUILDS).await;
    assert!(
        tokio::time::timeout(
            Duration::from_millis(100),
            fixture.gate.wait_entered(MAXIMUM_CONCURRENT_BUILDS + 1),
        )
        .await
        .is_err()
    );
    assert_eq!(
        fixture.gate.maximum_active.load(Ordering::Acquire),
        MAXIMUM_CONCURRENT_BUILDS
    );

    let reused =
        tokio::time::timeout(Duration::from_secs(2), fixture.service.pin(ready, None)).await;
    fixture.gate.release.cancel();
    for task in tasks {
        drop(task.await.unwrap());
    }
    let reused = reused
        .expect("a published generation waited for unrelated builds")
        .unwrap();
    assert!(reused.same_generation(&published));
    drop((reused, published));
    fixture.stop().await;
}

#[tokio::test]
async fn dropping_a_build_future_rolls_back_its_scope_and_profile_fibers() {
    let fixture = BuildFixture::new(1).await;
    let resources = current_resource_usage(&fixture.runtime);
    let baseline_fibers = fixture.runtime.resource_snapshot().fibers.current;
    let service = Arc::clone(&fixture.service);
    let id = fixture.ids[0].clone();
    let build = tokio::spawn(async move { service.pin(&id, None).await });

    fixture.gate.wait_entered(1).await;
    assert!(
        fixture.runtime.resource_snapshot().fibers.current > baseline_fibers,
        "the cancellation point must be after generation Fibers exist"
    );
    build.abort();
    assert!(build.await.unwrap_err().is_cancelled());

    let quiescence = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if fixture.gate.active.load(Ordering::Acquire) == 0
                && current_resource_usage(&fixture.runtime) == resources
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        quiescence.is_ok(),
        "abandoned Agent generation did not return to its resource baseline: active={}, baseline={resources:?}, current={:?}",
        fixture.gate.active.load(Ordering::Acquire),
        current_resource_usage(&fixture.runtime),
    );

    fixture.gate.release.cancel();
    let retry = tokio::time::timeout(
        Duration::from_secs(2),
        fixture.service.pin(&fixture.ids[0], None),
    )
    .await
    .expect("a cancelled build left later admission stuck")
    .expect("a cancelled build poisoned the preset row or Tool stage capacity");
    drop(retry);

    fixture.stop().await;
}

#[tokio::test]
async fn provider_shutdown_cancels_and_joins_an_inflight_generation_build() {
    let fixture = BuildFixture::new(1).await;
    let service = Arc::clone(&fixture.service);
    let id = fixture.ids[0].clone();
    let build = tokio::spawn(async move { service.pin(&id, None).await });
    fixture.gate.wait_entered(1).await;

    let cleanup = tokio::time::timeout(Duration::from_secs(2), fixture.composition_fiber.dispose())
        .await
        .expect("provider shutdown did not join its cancelled build");
    assert!(cleanup.is_clean());
    assert_eq!(
        build.await.unwrap().unwrap_err(),
        AgentCompositionError::ShuttingDown
    );
    assert_eq!(fixture.gate.active.load(Ordering::Acquire), 0);
    assert_eq!(fixture.runtime.resource_snapshot().cleanup_runs.current, 0);

    drop(fixture.service);
    assert!(fixture.tools_fiber.dispose().await.is_clean());
    let shutdown = fixture.runtime.shutdown().await;
    assert!(shutdown.is_clean());
}

#[tokio::test]
async fn failed_idle_preset_rows_cannot_exhaust_healthy_preset_admission() {
    let fixture = Fixture::new(&profile("a")).await;
    for index in 0..MAXIMUM_CURRENT_PRESETS {
        let id = AgentPresetId::new(format!("missing-{index}")).unwrap();
        assert!(matches!(
            fixture.service.pin(&id, None).await,
            Err(AgentCompositionError::Unavailable { .. })
        ));
    }
    let healthy = fixture.service.pin(&fixture.id, None).await.unwrap();
    assert_eq!(healthy.tools().definitions()[0].name(), "probe-a");
    drop(healthy);

    fixture.stop().await;
}

#[tokio::test]
async fn successful_preset_churn_evicts_idle_rows_without_revoking_external_pins() {
    let fixture = Fixture::with_scope_capacity(&profile("held"), 1024).await;
    let held = fixture.service.pin(&fixture.id, None).await.unwrap();
    let root = fixture.temporary.path().join("presets");
    for index in 0..MAXIMUM_CURRENT_PRESETS + 8 {
        let id = AgentPresetId::new(format!("healthy-{index}")).unwrap();
        let directory = root.join(id.as_str());
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join(COMPOSITION_FILE), profile("churn")).unwrap();
        let pin = fixture.service.pin(&id, None).await.unwrap();
        assert_eq!(pin.tools().definitions()[0].name(), "probe-churn");
    }
    assert_eq!(held.tools().definitions()[0].name(), "probe-held");
    assert_eq!(fixture.probe.active("held"), 1);
    let rebuilt = fixture.service.pin(&fixture.id, None).await.unwrap();
    assert!(!held.same_generation(&rebuilt));
    drop(held);
    fixture.probe.wait_active("held", 1).await;
    drop(rebuilt);
    fixture.stop().await;
}

#[tokio::test]
async fn changed_source_publishes_b_while_a_pin_stays_active() {
    let fixture = Fixture::new(&profile("a")).await;
    let a = fixture.service.pin(&fixture.id, None).await.unwrap();
    let repeated = fixture.service.pin(&fixture.id, None).await.unwrap();
    assert!(a.same_generation(&repeated));
    a.validate_tool_catalog().unwrap();
    repeated.validate_tool_catalog().unwrap();
    drop(repeated);
    fixture.replace_source(&profile("b"));
    let b = fixture.service.pin(&fixture.id, None).await.unwrap();

    assert_ne!(a.source_digest(), b.source_digest());
    assert_eq!(a.tools().definitions()[0].name(), "probe-a");
    assert_eq!(b.tools().definitions()[0].name(), "probe-b");
    assert_eq!(fixture.probe.active("a"), 1);
    assert_eq!(fixture.probe.active("b"), 1);

    drop(a);
    fixture.probe.wait_active("a", 0).await;
    drop(b);
    fixture.stop().await;
}

#[tokio::test]
async fn failed_replacement_returns_error_without_replacing_cached_generation() {
    let fixture = Fixture::new(&profile("a")).await;
    let a = fixture.service.pin(&fixture.id, None).await.unwrap();
    fixture.replace_source(&failing_profile("b"));
    assert!(matches!(
        fixture.service.pin(&fixture.id, None).await,
        Err(AgentCompositionError::Unavailable { .. })
    ));
    assert_eq!(fixture.probe.active("a"), 1);
    assert_eq!(fixture.probe.active("b"), 0);

    fixture.replace_source(&profile("a"));
    let restored = fixture.service.pin(&fixture.id, None).await.unwrap();
    assert_eq!(a.source_digest(), restored.source_digest());
    assert_eq!(fixture.probe.activations.load(Ordering::Acquire), 1);

    drop((a, restored));
    fixture.stop().await;
}

#[tokio::test]
async fn deleting_current_source_returns_error_instead_of_falling_back() {
    let fixture = Fixture::new(&profile("a")).await;
    let a = fixture.service.pin(&fixture.id, None).await.unwrap();
    fs::remove_file(&fixture.source).unwrap();

    assert!(matches!(
        fixture.service.pin(&fixture.id, None).await,
        Err(AgentCompositionError::Unavailable { .. })
    ));
    assert_eq!(fixture.probe.active("a"), 1);

    drop(a);
    fixture.stop().await;
}

#[tokio::test]
async fn superseded_generation_is_disposed_after_its_last_pin_drops() {
    let fixture = Fixture::new(&profile("a")).await;
    let a = fixture.service.pin(&fixture.id, None).await.unwrap();
    fixture.replace_source(&profile("b"));
    let b = fixture.service.pin(&fixture.id, None).await.unwrap();

    assert_eq!(fixture.probe.active("a"), 1);
    drop(a);
    fixture.probe.wait_active("a", 0).await;
    assert_eq!(fixture.probe.active("b"), 1);

    drop(b);
    fixture.stop().await;
}

#[tokio::test]
async fn unknown_factory_is_rejected_before_any_runtime_mutation() {
    let fixture = Fixture::new(
        "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"context\"\nplugin = \"test.context\"\n[[steps]]\nkind = \"plugin\"\nid = \"unknown\"\nplugin = \"test.unknown\"\n",
    )
    .await;
    let before = fixture.runtime.snapshot();
    let resources = fixture.runtime.resource_snapshot();

    let error = fixture.service.pin(&fixture.id, None).await.unwrap_err();
    assert_eq!(
        error,
        AgentCompositionError::Unavailable {
            preset_id: fixture.id.clone(),
            reason: "Profile references an unknown Agent contribution".into(),
        }
    );
    assert_eq!(fixture.runtime.snapshot(), before);
    assert_eq!(fixture.runtime.resource_snapshot(), resources);
    assert_eq!(fixture.probe.activations.load(Ordering::Acquire), 0);

    fixture.stop().await;
}

#[tokio::test]
async fn provider_shutdown_waits_for_the_last_external_pin_before_disposing_its_scope() {
    let fixture = Fixture::new(&profile("a")).await;
    let pin = fixture.service.pin(&fixture.id, None).await.unwrap();
    assert_eq!(fixture.probe.active("a"), 1);

    let composition_fiber = fixture.composition_fiber.clone();
    let mut shutdown = tokio::spawn(async move { composition_fiber.dispose().await });
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut shutdown)
            .await
            .is_err(),
        "provider shutdown must wait while an external generation pin exists"
    );
    assert_eq!(fixture.probe.active("a"), 1);
    assert!(matches!(
        fixture.service.pin(&fixture.id, None).await,
        Err(AgentCompositionError::ShuttingDown)
    ));

    drop(pin);
    let cleanup = tokio::time::timeout(Duration::from_secs(2), shutdown)
        .await
        .expect("provider shutdown did not observe the final pin release")
        .unwrap();
    assert!(cleanup.is_clean());
    fixture.probe.wait_active("a", 0).await;
    drop(fixture.service);
    let _cleanup = fixture.tools_fiber.dispose().await;
    let _shutdown = fixture.runtime.shutdown().await;
}

fn context_factory() -> ResolvedFactory {
    ResolvedFactory::linked(
        "test.context",
        "v1",
        UpdateMode::RestartRequired,
        Arc::new(rsi_agent_context::DefaultContextBuilderFactory),
    )
}

#[tokio::test]
async fn creator_fallback_pins_the_effective_generation_without_shadowing_a_user_source() {
    let fixture = Fixture::new(&profile("base")).await;
    let create = |name: &str| {
        let path = fixture.temporary.path().join("presets").join(name);
        fs::create_dir(&path).unwrap();
        fs::write(path.join(COMPOSITION_FILE), profile(name)).unwrap();
        path
    };
    create("standard");
    let creator = AgentPresetId::new("creator").unwrap();
    let standard = AgentPresetId::new("standard").unwrap();
    {
        let alias = fixture.service.pin(&creator, None).await.unwrap();
        assert_eq!(alias.header_preset_id(), &creator);
        assert_eq!(alias.preset_id(), &standard);
        assert_eq!(alias.selection().preset(), Some(&standard));
        let path = create("creator");
        let user = fixture.service.pin(&creator, None).await.unwrap();
        assert_eq!(user.preset_id(), &creator);
        assert_eq!(user.selection().preset(), None);
        assert!(!alias.same_generation(&user));
        let resumed = fixture
            .service
            .pin(alias.selection().preset().unwrap(), None)
            .await
            .unwrap()
            .for_session_preset(&creator);
        assert!(alias.same_generation(&resumed));
        assert_eq!(resumed.selection(), alias.selection());
        fs::write(path.join(COMPOSITION_FILE), "broken").unwrap();
        assert!(fixture.service.pin(&creator, None).await.is_err());
        fs::remove_dir_all(path).unwrap();
        let fallback = fixture.service.pin(&creator, None).await.unwrap();
        assert_eq!(fallback.selection().preset(), Some(&standard));
        assert!(alias.same_generation(&fallback));
    }
    fixture.stop().await;
}
