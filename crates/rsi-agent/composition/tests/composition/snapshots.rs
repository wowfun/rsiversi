use super::*;
use rsi_agent_composition::{AgentCompositionSnapshot, AgentCompositionSource};

#[derive(Clone, Debug, Default)]
struct LocalApplication(Arc<AtomicUsize>);

#[async_trait::async_trait]
impl rsi_agent_composition::ApplicationPresetSource for LocalApplication {
    async fn resolve(
        &self,
        id: &AgentPresetId,
    ) -> rsi_agent_composition_protocol::Result<Option<rsi_meta_profile::Profile>> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok((id.as_str() == "default").then(|| {
            rsi_meta_profile::Profile::new([rsi_meta_profile::ProfileEntry::new(
                "context",
                "test.context",
                ConfigValue::Null,
            )])
        }))
    }
}

#[async_trait::async_trait]
impl PluginFactory for LocalApplication {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(config.clone()))
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        plan.context()
            .provide_local::<rsi_agent_composition::ApplicationPresetSourceContract>(Arc::new(
                self.clone(),
            ))?;
        Ok(())
    }
}

#[tokio::test]
async fn application_default_is_local_and_an_explicit_native_preset_opens_ssh() {
    use rsi_agent_composition_protocol::AgentSessionDraft;
    use rsi_agent_session_protocol::{
        ExecutionCoordinates, ExecutionLocation, ExecutionTargetId, FrozenAgentSettings,
        SessionHeader, SessionId,
    };
    let fixture = Fixture::new(&profile("native")).await;
    let default_dir = fixture.source.parent().unwrap();
    let native = default_dir.with_file_name("native");
    fs::rename(default_dir, &native).unwrap();
    let source = Arc::new(LocalApplication::default());
    let provider = fixture
        .runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "fixture.application",
                "test",
                UpdateMode::RestartRequired,
                source.clone(),
            ),
            ConfigValue::Null,
        )
        .await
        .unwrap();
    let header = |id: AgentPresetId, location: ExecutionLocation, path: &str| {
        SessionHeader::new(
            SessionId::new("fresh").unwrap(),
            1,
            ExecutionCoordinates::new(location, path).unwrap(),
            id,
            FrozenAgentSettings::new(
                "fixture",
                "system",
                rsi_ai_protocol::ModelRef::new("provider", "model").unwrap(),
                rsi_sandbox::SandboxMode::ReadOnly,
                true,
            )
            .unwrap(),
        )
        .unwrap()
    };
    let default = fixture.service.default_preset_id().await.unwrap();
    let ssh = ExecutionLocation::Ssh {
        target: ExecutionTargetId::parse("a".repeat(32)).unwrap(),
    };
    let rejected = AgentSessionDraft::new(
        header(default.clone(), ssh.clone(), "/project"),
        fixture.service.clone(),
    )
    .await;
    assert!(
        matches!(rejected,Err(AgentCompositionError::Unavailable{reason,..}) if reason.contains("Choose a native preset"))
    );
    let mut remote = AgentSessionDraft::new(
        header(
            AgentPresetId::new("native").unwrap(),
            ssh.clone(),
            "/project",
        ),
        fixture.service.clone(),
    )
    .await
    .unwrap();
    assert!(remote.select_preset(default.clone()).await.is_err());
    assert_eq!(remote.agent_preset_id().as_str(), "native");
    assert_eq!(source.0.load(Ordering::Relaxed), 0);
    assert_eq!(fixture.service.default_preset_id().await.unwrap(), default);
    let local = AgentSessionDraft::new(
        header(
            default.clone(),
            ExecutionLocation::Local,
            native.to_str().unwrap(),
        ),
        fixture.service.clone(),
    )
    .await
    .unwrap();
    assert!(local.composition().requires_local_application());
    assert_eq!(source.0.load(Ordering::Relaxed), 1);
    fs::create_dir(default_dir).unwrap();
    fs::write(&fixture.source, "invalid").unwrap();
    assert!(fixture.service.pin(&default, None).await.is_err());
    fs::write(
        &fixture.source,
        "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"context\"\nplugin = \"test.context\"\n",
    )
    .unwrap();
    let winner = fixture
        .service
        .pin_session(&header(default.clone(), ssh, "/project"), None)
        .await
        .unwrap();
    assert!(!winner.requires_local_application());
    assert_ne!(winner.selection(), local.composition().selection());
    drop((local, remote, winner));
    assert!(provider.dispose().await.is_clean());
    fs::remove_file(&fixture.source).unwrap();
    fs::remove_dir(default_dir).unwrap();
    assert!(fixture.service.pin(&default, None).await.is_err());
    fixture.stop().await;
}

#[derive(Debug)]
struct BoundSource(rsi_agent_composition_protocol::AgentCompositionPin);
impl AgentCompositionSource for BoundSource {
    fn snapshot(&self) -> rsi_meta_profile::Result<Arc<AgentCompositionSnapshot>> {
        panic!("prepared private selection must not activate or read the global source")
    }
    fn session_pin(
        &self,
        header: &rsi_agent_session_protocol::SessionHeader,
        _: Option<&rsi_agent_composition_protocol::AgentGenerationSeed>,
    ) -> rsi_agent_composition_protocol::Result<
        Option<rsi_agent_composition_protocol::AgentCompositionPin>,
    > {
        if header.session_id().as_str() != "bound" {
            return Err(AgentCompositionError::InvalidInput(
                "private inputs unavailable".into(),
            ));
        }
        Ok(Some(self.0.clone()))
    }
}

#[tokio::test]
async fn private_session_pin_precedes_global_source_and_rejects_missing_or_mismatched_inputs() {
    use rsi_agent_session_protocol::{FrozenAgentSettings, SessionHeader, SessionId};
    let fixture = Fixture::new(&profile("private")).await;
    let pin = fixture.service.pin(&fixture.id, None).await.unwrap();
    let source = Arc::new(BoundSource(pin.clone()));
    let (runtime, tools, composition, service) = activate_composition_factory(
        AgentCompositionFactory::with_source(source.clone(), ScopeRoot::new(128).unwrap()),
    )
    .await;
    let header = |session: &str, preset: &str| {
        SessionHeader::new_local(
            SessionId::new(session).unwrap(),
            1,
            fixture.source.parent().unwrap().to_str().unwrap(),
            AgentPresetId::new(preset).unwrap(),
            FrozenAgentSettings::new(
                "fixture",
                "system",
                rsi_ai_protocol::ModelRef::new("provider", "model").unwrap(),
                rsi_sandbox::SandboxMode::ReadOnly,
                true,
            )
            .unwrap(),
        )
        .unwrap()
    };
    let retained = service
        .pin_session(&header("bound", "default"), None)
        .await
        .unwrap();
    assert!(retained.same_generation(&pin));
    assert!(
        service
            .pin_session(&header("other", "default"), None)
            .await
            .is_err()
    );
    assert!(
        service
            .pin_session(&header("bound", "other"), None)
            .await
            .is_err()
    );
    assert!(composition.dispose().await.is_clean());
    assert!(matches!(
        service.pin_session(&header("bound", "default"), None).await,
        Err(AgentCompositionError::ShuttingDown)
    ));
    drop((service, source, retained, pin));
    assert!(tools.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
    fixture.stop().await;
}

#[derive(Debug)]
struct SourceProvider(Arc<dyn AgentCompositionSource>);
#[async_trait::async_trait]
impl PluginFactory for SourceProvider {
    fn prepare(&self, _: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(ConfigValue::Null))
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        plan.context()
            .provide_local::<rsi_agent_composition::AgentCompositionSourceContract>(
                self.0.clone(),
            )?;
        Ok(())
    }
}

#[tokio::test]
async fn source_contract_blocks_composition_publication_until_its_provider_is_active() {
    let temp = tempfile::tempdir().unwrap();
    let presets = presets(&temp, &profile("managed"));
    let probe = Arc::new(Probe::default());
    let selected = snapshot(&presets, "managed", &probe);
    let runtime = Runtime::default();
    let root = runtime.root();
    for (id, factory) in [
        ("tools", Arc::new(ToolsFactory) as Arc<dyn PluginFactory>),
        (
            "root",
            Arc::new(rsi_agent_composition::AgentGenerationRootFactory),
        ),
        ("label", Arc::new(LabelFactory)),
    ] {
        root.apply(
            ResolvedFactory::linked(id, "fixture", UpdateMode::RestartRequired, factory),
            ConfigValue::Null,
        )
        .await
        .unwrap();
    }
    let composition = root
        .apply(
            ResolvedFactory::linked(
                "composition",
                "fixture",
                UpdateMode::RestartRequired,
                Arc::new(AgentCompositionFactory::from_source_contract(
                    ScopeRoot::new(128).unwrap(),
                )),
            ),
            ConfigValue::Null,
        )
        .await
        .unwrap();
    assert!(!matches!(composition.snapshot().state, FiberState::Active));
    assert!(root.lookup_local::<AgentCompositionContract>().is_none());
    let owner = root
        .apply(
            ResolvedFactory::linked(
                "source",
                "fixture",
                UpdateMode::RestartRequired,
                Arc::new(SourceProvider(selected)),
            ),
            ConfigValue::Null,
        )
        .await
        .unwrap();
    let service = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(service) = root.lookup_local::<AgentCompositionContract>() {
                break service;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let pin = service
        .pin(&AgentPresetId::new("default").unwrap(), None)
        .await
        .unwrap();
    assert_eq!(probe.active("managed"), 1);
    drop(pin);
    assert!(composition.dispose().await.is_clean());
    drop(service);
    assert!(owner.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[derive(Debug)]
struct Source {
    current: Mutex<Option<Arc<AgentCompositionSnapshot>>>,
    reads: AtomicUsize,
}

#[derive(Debug)]
struct SlowSource {
    snapshot: Arc<AgentCompositionSnapshot>,
    reads: AtomicUsize,
    entered: Notify,
    release: (Mutex<bool>, std::sync::Condvar),
}
impl AgentCompositionSource for SlowSource {
    fn snapshot(&self) -> rsi_meta_profile::Result<Arc<AgentCompositionSnapshot>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.entered.notify_one();
        let (released, changed) = &self.release;
        drop(
            changed
                .wait_while(released.lock().unwrap(), |released| !*released)
                .unwrap(),
        );
        Ok(self.snapshot.clone())
    }
}

#[tokio::test]
async fn concurrent_source_probes_share_one_flight_but_later_boundaries_recheck() {
    let temp = tempfile::tempdir().unwrap();
    let presets = presets(&temp, &profile("shared"));
    let source = Arc::new(SlowSource {
        snapshot: snapshot(&presets, "shared", &Arc::new(Probe::default())),
        reads: AtomicUsize::new(0),
        entered: Notify::new(),
        release: (Mutex::new(false), std::sync::Condvar::new()),
    });
    let (runtime, tools, composition, service) = activate_composition_factory(
        AgentCompositionFactory::with_source(source.clone(), ScopeRoot::new(128).unwrap()),
    )
    .await;
    let id = AgentPresetId::new("default").unwrap();
    let requests = tokio::spawn({
        let service = service.clone();
        let id = id.clone();
        async move { futures_util::future::join_all((0..8).map(|_| service.pin(&id, None))).await }
    });
    source.entered.notified().await;
    *source.release.0.lock().unwrap() = true;
    source.release.1.notify_all();
    let pins = tokio::time::timeout(Duration::from_secs(5), requests)
        .await
        .unwrap()
        .unwrap();
    assert!(pins.iter().all(Result::is_ok));
    assert_eq!(source.reads.load(Ordering::SeqCst), 1);
    drop(pins);
    drop(service.pin(&id, None).await.unwrap());
    assert_eq!(source.reads.load(Ordering::SeqCst), 2);
    assert!(composition.dispose().await.is_clean());
    drop(service);
    assert!(tools.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

impl AgentCompositionSource for Source {
    fn snapshot(&self) -> rsi_meta_profile::Result<Arc<AgentCompositionSnapshot>> {
        self.reads.fetch_add(1, Ordering::AcqRel);
        self.current
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| ProfileError::InvalidProgram("fixture source unavailable".into()))
    }
}

fn presets(temp: &TempDir, source: &str) -> AgentPresetCatalog {
    let root = temp.path().join("presets");
    fs::create_dir_all(root.join("default")).unwrap();
    fs::write(root.join("default").join(COMPOSITION_FILE), source).unwrap();
    AgentPresetCatalog::new(
        AgentPresetCatalogConfig::new(AgentPresetId::new("default").unwrap())
            .with_configured_root(AgentPresetRoot::new(root, AgentPresetTrust::User).unwrap()),
        test_compiler(temp),
    )
    .unwrap()
}

fn snapshot(
    presets: &AgentPresetCatalog,
    revision: &str,
    probe: &Arc<Probe>,
) -> Arc<AgentCompositionSnapshot> {
    Arc::new(AgentCompositionSnapshot::new(
        presets.clone(),
        AgentContributionCatalog::new([
            context_factory(),
            ResolvedFactory::linked(
                "test.contribution",
                revision,
                UpdateMode::Replayable,
                Arc::new(ProbeFactory {
                    probe: Arc::clone(probe),
                }),
            ),
        ])
        .unwrap(),
    ))
}

#[test]
fn changing_discovery_preserves_the_publications_seed_authority() {
    let initial = tempfile::tempdir().unwrap();
    let service = tempfile::tempdir().unwrap();
    let first = presets(&initial, &profile("initial"));
    let second = presets(&service, &profile("service"));
    let publication = snapshot(&first, "linked", &Arc::new(Probe::default()));
    let blocked = publication
        .as_ref()
        .clone()
        .with_unavailable_generation_seed("missing inputs");
    assert!(std::ptr::eq(publication.presets(), blocked.presets()));
    let derived = blocked.with_preset_source(second.clone());
    assert!(!std::ptr::eq(derived.presets(), blocked.presets()));
    assert_eq!(
        derived.presets().launch_identity(),
        second.launch_identity()
    );
    assert_eq!(blocked.presets().launch_identity(), first.launch_identity());
    assert_eq!(derived.generation_seed().unwrap_err(), "missing inputs");
}

#[tokio::test]
async fn cold_recovery_selects_current_executable_without_retargeting_old_pins() {
    use rsi_agent_composition_protocol::AgentGenerationSeed;
    let temp = tempfile::tempdir().unwrap();
    let presets = presets(&temp, &profile("stable"));
    let probe = Arc::new(Probe::default());
    let source = Arc::new(Source {
        current: Mutex::new(Some(snapshot(&presets, "old-code", &probe))),
        reads: AtomicUsize::new(0),
    });
    let (runtime, tools, composition, service) = activate_composition_factory(
        AgentCompositionFactory::with_source(source.clone(), ScopeRoot::new(128).unwrap()),
    )
    .await;
    let id = AgentPresetId::new("default").unwrap();
    let first = service.pin(&id, None).await.unwrap();
    let seed = AgentGenerationSeed::new(first.domains().baseline().to_vec()).unwrap();
    *source.current.lock().unwrap() = Some(snapshot(&presets, "new-code", &probe));
    let current = service.pin(&id, None).await.unwrap();
    assert_ne!(first.selection(), current.selection());
    assert!(
        service
            .pin_session(&recipes::header(temp.path()), Some(&seed))
            .await
            .is_ok()
    );
    assert_eq!(first.tools().definitions()[0].name(), "probe-stable");
    assert!(
        service
            .pin(&id, None)
            .await
            .unwrap()
            .same_generation(&current)
    );
    drop((first, current));
    assert!(composition.dispose().await.is_clean());
    drop(service);
    assert!(tools.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn private_derivation_selects_its_exact_factory_and_preserves_base_generation() {
    let base_root = tempfile::tempdir().unwrap();
    let private_root = tempfile::tempdir().unwrap();
    let base_presets = presets(&base_root, &profile("base"));
    let private_presets = presets(&private_root, &profile("private"));
    let base_probe = Arc::new(Probe::default());
    let private_probe = Arc::new(Probe::default());
    let base = snapshot(&base_presets, "base", &base_probe);
    let replacement = ResolvedFactory::linked(
        "test.contribution",
        "private",
        UpdateMode::Replayable,
        Arc::new(ProbeFactory {
            probe: private_probe.clone(),
        }),
    );
    let seed = rsi_agent_composition_protocol::AgentGenerationSeed::new(vec![]).unwrap();
    assert!(
        base.derive_private(
            private_presets.clone(),
            [replacement.clone(), replacement.clone()],
            seed.clone()
        )
        .is_err()
    );
    let private = base
        .derive_private(private_presets, [replacement], seed)
        .unwrap();
    assert_eq!(base_probe.activations.load(Ordering::Acquire), 0);
    assert_eq!(private_probe.activations.load(Ordering::Acquire), 0);
    let base_owner = activate_composition_factory(AgentCompositionFactory::with_source(
        base,
        ScopeRoot::new(128).unwrap(),
    ))
    .await;
    let private_owner = activate_composition_factory(AgentCompositionFactory::with_source(
        Arc::new(private),
        ScopeRoot::new(128).unwrap(),
    ))
    .await;
    let id = AgentPresetId::new("default").unwrap();
    let base_pin = base_owner.3.pin(&id, None).await.unwrap();
    let private_pin = private_owner.3.pin(&id, None).await.unwrap();
    assert!(!base_pin.same_generation(&private_pin));
    assert_eq!(base_probe.active("base"), 1);
    assert_eq!(base_probe.active("private"), 0);
    assert_eq!(private_probe.active("private"), 1);
    assert_eq!(private_probe.active("base"), 0);
    drop(private_pin);
    assert!(private_owner.2.dispose().await.is_clean());
    assert_eq!(base_probe.active("base"), 1);
    drop(base_pin);
    assert!(base_owner.2.dispose().await.is_clean());
    for (runtime, tools, _, service) in [base_owner, private_owner] {
        drop(service);
        assert!(tools.dispose().await.is_clean());
        assert!(runtime.shutdown().await.is_clean());
    }
}

#[tokio::test]
async fn unchanged_profile_rebuilds_for_catalog_and_preserves_old_pin() {
    let temp = tempfile::tempdir().unwrap();
    let presets = presets(&temp, &profile("same"));
    let a_probe = Arc::new(Probe::default());
    let b_probe = Arc::new(Probe::default());
    let a_snapshot = snapshot(&presets, "a", &a_probe);
    let source = Arc::new(Source {
        current: Mutex::new(Some(Arc::clone(&a_snapshot))),
        reads: AtomicUsize::new(0),
    });
    let (runtime, tools, composition, service) = activate_composition_factory(
        AgentCompositionFactory::with_source(source.clone(), ScopeRoot::new(128).unwrap()),
    )
    .await;
    let id = AgentPresetId::new("default").unwrap();
    let a = service.pin(&id, None).await.unwrap();
    let again = service.pin(&id, None).await.unwrap();
    assert_eq!(a.source_digest(), again.source_digest());
    assert_eq!(a_probe.activations.load(Ordering::Acquire), 1);
    *source.current.lock().unwrap() = Some(snapshot(&presets, "b", &b_probe));
    let b = service.pin(&id, None).await.unwrap();
    assert_ne!(a.source_digest(), b.source_digest());
    assert_eq!(a_probe.active("same"), 1);
    assert_eq!(b_probe.active("same"), 1);
    *source.current.lock().unwrap() = None;
    assert!(service.pin(&id, None).await.is_err());
    assert_eq!(b_probe.active("same"), 1);
    assert_eq!(source.reads.load(Ordering::Acquire), 4);
    drop((a, again, a_snapshot));
    a_probe.wait_active("same", 0).await;
    drop(b);
    assert!(composition.dispose().await.is_clean());
    drop(service);
    assert!(tools.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn replacement_during_activation_does_not_mix_catalog_snapshots() {
    let temp = tempfile::tempdir().unwrap();
    let presets = presets(
        &temp,
        "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"context\"\nplugin = \"test.context\"\n[[steps]]\nkind = \"plugin\"\nid = \"block\"\nplugin = \"test.blocking\"\n",
    );
    let gate = Arc::new(BuildGate::default());
    let catalog = AgentContributionCatalog::new([
        context_factory(),
        ResolvedFactory::linked(
            "test.blocking",
            "a",
            UpdateMode::Replayable,
            Arc::new(BlockingFactory {
                gate: Arc::clone(&gate),
            }),
        ),
    ])
    .unwrap();
    let source = Arc::new(Source {
        current: Mutex::new(Some(Arc::new(AgentCompositionSnapshot::new(
            presets.clone(),
            catalog,
        )))),
        reads: AtomicUsize::new(0),
    });
    let (runtime, tools, composition, service) = activate_composition_factory(
        AgentCompositionFactory::with_source(source.clone(), ScopeRoot::new(128).unwrap()),
    )
    .await;
    let id = AgentPresetId::new("default").unwrap();
    let build = tokio::spawn({
        let service = Arc::clone(&service);
        let id = id.clone();
        async move { service.pin(&id, None).await }
    });
    gate.wait_entered(1).await;
    *source.current.lock().unwrap() = Some(Arc::new(AgentCompositionSnapshot::new(
        presets,
        AgentContributionCatalog::new([context_factory()]).unwrap(),
    )));
    gate.release.cancel();
    let old = build.await.unwrap().unwrap();
    assert_eq!(source.reads.load(Ordering::Acquire), 1);
    assert!(service.pin(&id, None).await.is_err());
    assert_eq!(source.reads.load(Ordering::Acquire), 2);
    drop(old);
    assert!(composition.dispose().await.is_clean());
    drop(service);
    assert!(tools.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[derive(Debug)]
struct Endpoint;
#[async_trait::async_trait]
impl rsi_meta::ServiceEndpoint for Endpoint {
    async fn serve(
        &self,
        _: rsi_meta::InvocationContext,
        _: rsi_meta::ProviderChannel<'_>,
    ) -> rsi_meta::Result<()> {
        Ok(())
    }
}

#[derive(Debug)]
struct PortableFactory;
#[async_trait::async_trait]
impl PluginFactory for PortableFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let prepared = PreparedActivation::new(config.clone());
        Ok(if config["role"] == "consumer" {
            prepared.requiring(rsi_meta::Requirement::new(
                "test.portable",
                "test.portable.v1",
                rsi_meta::ContractVersion(1),
            ))
        } else {
            prepared
        })
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        if plan.config()["role"] == "provider" {
            plan.context().provide(
                "test.portable",
                "test.portable.v1",
                rsi_meta::ContractVersion(1),
                Arc::new(Endpoint),
            )?;
        }
        Ok(())
    }
}

fn portable_catalog(revision: &str) -> AgentContributionCatalog {
    let mut catalog = AgentContributionCatalog::new([
        context_factory(),
        ResolvedFactory::linked(
            "test.contribution",
            revision,
            UpdateMode::Replayable,
            Arc::new(PortableFactory),
        ),
    ])
    .unwrap();
    catalog.isolate_portable("test.portable").unwrap();
    catalog
}

#[tokio::test]
async fn portable_bindings_are_private_to_each_overlapping_generation() {
    let temp = tempfile::tempdir().unwrap();
    let presets = presets(
        &temp,
        r#"format = 1
[[steps]]
kind = "plugin"
id = "context"
plugin = "test.context"
[[steps]]
kind = "plugin"
id = "provider"
plugin = "test.contribution"
config = { role = "provider" }
[[steps]]
kind = "plugin"
id = "consumer"
plugin = "test.contribution"
config = { role = "consumer" }
"#,
    );
    let source = Arc::new(Source {
        current: Mutex::new(Some(Arc::new(AgentCompositionSnapshot::new(
            presets.clone(),
            portable_catalog("a"),
        )))),
        reads: AtomicUsize::new(0),
    });
    let (runtime, tools, composition, service) = activate_composition_factory(
        AgentCompositionFactory::with_source(source.clone(), ScopeRoot::new(128).unwrap()),
    )
    .await;
    let id = AgentPresetId::new("default").unwrap();
    let a = service.pin(&id, None).await.unwrap();
    *source.current.lock().unwrap() = Some(Arc::new(AgentCompositionSnapshot::new(
        presets,
        portable_catalog("b"),
    )));
    let b = service.pin(&id, None).await.unwrap();
    let inspected = runtime
        .inspect(rsi_meta::InspectionRequest::default())
        .unwrap();
    let consumers = inspected
        .fibers
        .iter()
        .filter(|fiber| {
            fiber.dependencies.items.iter().any(|dependency| {
                matches!(&dependency.service,
            rsi_meta::InspectedService::Portable { key, .. } if key.as_str() == "test.portable")
            })
        })
        .collect::<Vec<_>>();
    assert_eq!(consumers.len(), 2);
    let mut providers = Vec::new();
    let mut isolations = Vec::new();
    for consumer in consumers {
        let dependency = &consumer.dependencies.items[0];
        let provider = dependency.provider.as_ref().unwrap();
        let provider_fiber = inspected
            .fibers
            .iter()
            .find(|fiber| fiber.id == provider.owner.fiber)
            .unwrap();
        assert_eq!(consumer.parent, provider_fiber.parent);
        assert_eq!(consumer.factory, provider_fiber.factory);
        providers.push(provider.owner.fiber);
        if let rsi_meta::InspectedService::Portable { isolation, .. } = dependency.service {
            isolations.push(isolation);
        }
    }
    assert_ne!(providers[0], providers[1]);
    assert_ne!(isolations[0], isolations[1]);
    drop((a, b));
    assert!(composition.dispose().await.is_clean());
    drop(service);
    assert!(tools.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[test]
fn catalog_admission_is_bounded_and_duplicate_portable_keys_are_idempotent() {
    use rsi_agent_composition::{
        MAXIMUM_CATALOG_FACTORIES, MAXIMUM_CATALOG_KEY_BYTES, MAXIMUM_CATALOG_MARKERS,
    };
    assert!(
        AgentContributionCatalog::new((0..MAXIMUM_CATALOG_FACTORIES).map(|index| {
            ResolvedFactory::linked(
                format!("test.{index}"),
                "v1",
                UpdateMode::Replayable,
                Arc::new(NoopFactory),
            )
        }))
        .is_ok()
    );
    AgentContributionCatalog::new([])
        .unwrap()
        .isolate_portable("x".repeat(MAXIMUM_CATALOG_KEY_BYTES))
        .unwrap();
    assert!(
        AgentContributionCatalog::new((0..=MAXIMUM_CATALOG_FACTORIES).map(|index| {
            ResolvedFactory::linked(
                format!("test.{index}"),
                "v1",
                UpdateMode::Replayable,
                Arc::new(NoopFactory),
            )
        }))
        .is_err()
    );
    let mut catalog = AgentContributionCatalog::new([]).unwrap();
    let at_limit = "界".repeat(MAXIMUM_CATALOG_KEY_BYTES / 3) + "a";
    assert_eq!(at_limit.len(), MAXIMUM_CATALOG_KEY_BYTES);
    AgentContributionCatalog::validate_portable_key(&at_limit).unwrap();
    assert!(AgentContributionCatalog::validate_portable_key("").is_err());
    assert!(AgentContributionCatalog::validate_portable_key(&(at_limit + "a")).is_err());
    assert!(catalog.isolate_portable("").is_err());
    assert!(
        catalog
            .isolate_portable("x".repeat(MAXIMUM_CATALOG_KEY_BYTES + 1))
            .is_err()
    );
    for index in 0..MAXIMUM_CATALOG_MARKERS {
        catalog
            .isolate_portable(format!("service.{index}"))
            .unwrap();
    }
    catalog.isolate_portable("service.0").unwrap();
    assert!(catalog.isolate_portable("extra").is_err());
}

struct MarkerA;
impl rsi_meta::LocalContract for MarkerA {
    const KEY: &'static str = "test.nominal";
    type Service = usize;
}
struct MarkerB;
impl rsi_meta::LocalContract for MarkerB {
    const KEY: &'static str = "test.nominal";
    type Service = usize;
}

fn changed_catalog(probe: &Arc<Probe>, step: usize) -> AgentContributionCatalog {
    let mode = if step >= 4 {
        UpdateMode::RestartRequired
    } else {
        UpdateMode::Replayable
    };
    let mut catalog = AgentContributionCatalog::new([
        context_factory(),
        ResolvedFactory::linked(
            "test.contribution",
            "same-revision",
            mode,
            Arc::new(ProbeFactory {
                probe: Arc::clone(probe),
            }),
        ),
    ])
    .unwrap();
    if step == 1 {
        catalog.register_local_contract::<MarkerA>().unwrap();
    }
    if step >= 2 {
        catalog.register_local_contract::<MarkerB>().unwrap();
    }
    if step >= 3 {
        catalog.isolate_portable("test.unused-portable").unwrap();
    }
    if step >= 5 {
        catalog.isolate_local_contract::<MarkerB>().unwrap();
    }
    catalog
}

#[tokio::test]
async fn cache_identity_includes_nominal_bindings_portable_keys_and_update_mode() {
    let temp = tempfile::tempdir().unwrap();
    let presets = presets(&temp, &profile("same"));
    let probe = Arc::new(Probe::default());
    let source = Arc::new(Source {
        current: Mutex::new(None),
        reads: AtomicUsize::new(0),
    });
    let (runtime, tools, composition, service) = activate_composition_factory(
        AgentCompositionFactory::with_source(source.clone(), ScopeRoot::new(128).unwrap()),
    )
    .await;
    let id = AgentPresetId::new("default").unwrap();
    let mut pins = Vec::new();
    let mut previous = None;
    let header = super::recipes::header(temp.path());
    for step in 0..6 {
        *source.current.lock().unwrap() = Some(Arc::new(AgentCompositionSnapshot::new(
            presets.clone(),
            changed_catalog(&probe, step),
        )));
        if let Some(previous) = &previous {
            assert!(
                service
                    .prepare_update(&header, previous)
                    .await
                    .unwrap()
                    .is_some(),
                "changed nominal catalog must admit a successor at step {step}"
            );
        }
        let pin = service.pin(&id, None).await.unwrap();
        if let Some(previous) = &previous {
            // A nominal change alone is process-local. All other replacements
            // change the ordered catalog seen by a cold selection.
            assert_eq!(previous.selection() == pin.selection(), step == 2);
        }
        for old in &pins {
            assert_ne!(pin.source_digest(), old);
        }
        pins.push(pin.source_digest().to_owned());
        let again = service.pin(&id, None).await.unwrap();
        assert_eq!(again.source_digest(), pin.source_digest());
        assert_eq!(probe.activations.load(Ordering::Acquire), step + 1);
        assert!(
            service
                .prepare_update(&header, &pin)
                .await
                .unwrap()
                .is_none()
        );
        previous = Some(pin);
    }
    drop(previous);
    assert!(composition.dispose().await.is_clean());
    drop(service);
    assert!(tools.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn last_pin_retains_the_entire_selected_catalog_through_scope_cleanup() {
    let temp = tempfile::tempdir().unwrap();
    let presets = presets(&temp, &profile("same"));
    let probe = Arc::new(Probe::default());
    let unused = Arc::new(NoopFactory);
    let unused_weak = Arc::downgrade(&unused);
    let catalog = AgentContributionCatalog::new([
        context_factory(),
        ResolvedFactory::linked(
            "test.contribution",
            "a",
            UpdateMode::Replayable,
            Arc::new(ProbeFactory {
                probe: Arc::clone(&probe),
            }),
        ),
        ResolvedFactory::linked("test.unselected", "a", UpdateMode::Replayable, unused),
    ])
    .unwrap();
    let source = Arc::new(Source {
        current: Mutex::new(Some(Arc::new(AgentCompositionSnapshot::new(
            presets.clone(),
            catalog,
        )))),
        reads: AtomicUsize::new(0),
    });
    let (runtime, tools, composition, service) = activate_composition_factory(
        AgentCompositionFactory::with_source(source.clone(), ScopeRoot::new(128).unwrap()),
    )
    .await;
    let id = AgentPresetId::new("default").unwrap();
    let old = service.pin(&id, None).await.unwrap();
    *source.current.lock().unwrap() = Some(snapshot(&presets, "b", &probe));
    let new = service.pin(&id, None).await.unwrap();
    assert!(unused_weak.upgrade().is_some());
    drop(old);
    tokio::time::timeout(Duration::from_secs(2), async {
        while unused_weak.upgrade().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    drop(new);
    assert!(composition.dispose().await.is_clean());
    drop(service);
    assert!(tools.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn refreshed_compiler_allowlist_is_checked_before_a_possible_cache_hit() {
    let temp = tempfile::tempdir().unwrap();
    let presets = presets(&temp, &profile("same"));
    let probe = Arc::new(Probe::default());
    let healthy = snapshot(&presets, "a", &probe);
    let source = Arc::new(Source {
        current: Mutex::new(Some(Arc::clone(&healthy))),
        reads: AtomicUsize::new(0),
    });
    let (runtime, tools, composition, service) = activate_composition_factory(
        AgentCompositionFactory::with_source(source.clone(), ScopeRoot::new(128).unwrap()),
    )
    .await;
    let id = AgentPresetId::new("default").unwrap();
    let old = service.pin(&id, None).await.unwrap();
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
    let restricted = AgentPresetCatalog::new(
        AgentPresetCatalogConfig::new(id.clone()).with_configured_root(
            AgentPresetRoot::new(temp.path().join("presets"), AgentPresetTrust::User).unwrap(),
        ),
        AgentPresetProfileCompiler::new(
            ProfileCompiler::new(environment, ProfileLimits::default()),
            ["test.context"],
        ),
    )
    .unwrap();
    *source.current.lock().unwrap() = Some(snapshot(&restricted, "a", &probe));
    assert!(service.pin(&id, None).await.is_err());
    assert_eq!(probe.activations.load(Ordering::Acquire), 1);
    *source.current.lock().unwrap() = Some(healthy);
    let restored = service.pin(&id, None).await.unwrap();
    assert_eq!(old.source_digest(), restored.source_digest());
    assert_eq!(probe.activations.load(Ordering::Acquire), 1);
    drop((old, restored));
    assert!(composition.dispose().await.is_clean());
    drop(service);
    assert!(tools.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}
