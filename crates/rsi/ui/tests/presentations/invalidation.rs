use super::*;
use std::sync::Mutex;

#[derive(Debug)]
struct Counter(AtomicUsize, bool);
impl SurfaceRenderer for Counter {
    fn observes_target(&self) -> bool {
        self.1
    }
    fn model(&self, _: Context) -> BoxFuture<'_, Result<UiModel>> {
        Box::pin(async move {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(UiModel::standard(UiView::default()))
        })
    }
}
#[derive(Debug, Default)]
struct Captured {
    targets: Vec<Arc<UiTarget>>,
    target_leases: Vec<Arc<ContributionLease>>,
    contributions: Vec<Arc<ContributionLease>>,
}
#[derive(Debug)]
struct RegistryFixture {
    sources: [Arc<Counter>; 2],
    captured: Arc<Mutex<Captured>>,
}
#[async_trait]
impl PluginFactory for RegistryFixture {
    fn prepare(&self, _: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(ConfigValue::Null).requiring_local::<UiContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let ui = plan.local::<UiContract>()?;
        let mut captured = self.captured.lock().unwrap();
        for source in &self.sources {
            let (target, lease) = ui.register_target(&plan, TargetKind::Application).unwrap();
            captured.targets.push(target);
            captured.target_leases.push(Arc::new(lease));
            let lease = ui
                .register(
                    &plan,
                    Contributions {
                        name: format!("counter-{}", captured.contributions.len()),
                        surfaces: vec![SurfaceContribution {
                            name: "panel".into(),
                            title: "Panel".into(),
                            target: TargetKind::Application,
                            renderer: source.clone(),
                        }],
                        actions: vec![],
                        renderers: vec![],
                    },
                )
                .unwrap();
            captured.contributions.push(Arc::new(lease));
        }
        Ok(())
    }
}
#[tokio::test]
async fn data_invalidation_reaches_only_its_contribution_target_or_presentation() {
    let runtime = Runtime::default();
    apply(&runtime, "ui", UiFactory, ConfigValue::Null).await;
    let sources = [true, false].map(|observe| Arc::new(Counter(AtomicUsize::new(0), observe)));
    let captured = Arc::new(Mutex::new(Captured::default()));
    let _owner = apply(
        &runtime,
        "counters",
        RegistryFixture {
            sources: sources.clone(),
            captured: captured.clone(),
        },
        ConfigValue::Null,
    )
    .await;
    let ui = runtime.root().lookup_local::<UiContract>().unwrap();
    let (targets, target_leases, contributions) = {
        let captured = captured.lock().unwrap();
        (
            captured.targets.clone(),
            captured.target_leases.clone(),
            captured.contributions.clone(),
        )
    };
    let mut presentations = Vec::new();
    for target in &targets {
        for surface in ui.surfaces(target).unwrap() {
            let presentation = ui.present(&surface.reference).unwrap();
            presentation.ready().await.unwrap();
            presentations.push(presentation);
        }
    }
    let counts = || {
        sources
            .each_ref()
            .map(|source| source.0.load(Ordering::SeqCst))
    };
    assert_eq!(counts(), [2, 2]);
    let mut membership = ui.membership_changes();
    target_leases[0].invalidate().unwrap();
    until(|| presentations[0].status().revision == 2).await;
    assert_eq!(counts(), [3, 2]);
    assert_eq!(presentations[1].status().revision, 1);
    assert_eq!(presentations[2].status().revision, 1);
    contributions[1].invalidate().unwrap();
    until(|| presentations[1].status().revision == 2 && presentations[3].status().revision == 2)
        .await;
    assert_eq!(counts(), [3, 4]);
    contributions[0].invalidate().unwrap();
    until(|| presentations[0].status().revision == 3 && presentations[2].status().revision == 2)
        .await;
    assert_eq!(counts(), [5, 4]);
    presentations[0].invalidate().unwrap();
    until(|| presentations[0].status().revision == 4).await;
    assert_eq!(counts(), [6, 4]);
    assert!(
        !membership.has_changed().unwrap(),
        "domain data does not invalidate menus"
    );
    target_leases[0].retire();
    assert!(matches!(ui.surfaces(&targets[0]), Err(UiError::Retired)));
    assert!(membership.has_changed().unwrap());
    membership.mark_unchanged();
    target_leases[0].retire();
    assert!(target_leases[0].dispose().await.is_clean());
    assert!(!membership.has_changed().unwrap());
    assert!(matches!(
        target_leases[0].invalidate(),
        Err(UiError::Retired)
    ));
    assert!(matches!(
        presentations[0].invalidate(),
        Err(UiError::Retired)
    ));
    assert!(matches!(
        presentations[1].invalidate(),
        Err(UiError::Retired)
    ));
    assert!(runtime.shutdown().await.is_clean());
}

#[derive(Debug)]
struct Slots;

#[async_trait]
impl PluginFactory for Slots {
    fn prepare(&self, _: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(ConfigValue::Null).requiring_local::<UiContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let ui = plan.local::<UiContract>()?;
        let target = || ui.register_target(&plan, TargetKind::Application);
        let leases: Vec<_> = (0..MAXIMUM_TARGETS).map(|_| target().unwrap()).collect();
        assert!(target().is_err());
        leases[0].1.retire();
        let (new, _active) = target().expect("a retired target must free its slot");
        assert!(ui.surfaces(&leases[0].0).is_err());
        let renderer = Arc::new(Counter(AtomicUsize::new(0), false));
        let bundle = |count: usize| Contributions {
            name: "bundle".into(),
            surfaces: (0..count)
                .map(|i| SurfaceContribution {
                    name: format!("item-{i}"),
                    title: "Panel".into(),
                    target: TargetKind::Application,
                    renderer: renderer.clone(),
                })
                .collect(),
            ..Contributions::default()
        };
        assert!(
            ui.register(&plan, bundle(MAXIMUM_CONTRIBUTIONS + 1))
                .is_err()
        );
        let mut duplicate = bundle(2);
        duplicate.surfaces[1].name = "item-0".into();
        assert!(ui.register(&plan, duplicate).is_err());
        let full = ui.register(&plan, bundle(MAXIMUM_CONTRIBUTIONS)).unwrap();
        assert_eq!(ui.surfaces(&new).unwrap().len(), MAXIMUM_CONTRIBUTIONS);
        full.retire();
        let _replacement = ui.register(&plan, bundle(1)).unwrap();
        assert_eq!(ui.surfaces(&new).unwrap().len(), 1);
        Ok(())
    }
}

#[tokio::test]
async fn retirement_releases_the_target_slot_and_bundle_name_before_lease_drop() {
    let runtime = Runtime::default();
    apply(&runtime, "ui", UiFactory, ConfigValue::Null).await;
    let slots = apply(&runtime, "slots", Slots, ConfigValue::Null).await;
    assert_eq!(slots.snapshot().state, rsi_meta::FiberState::Active);
    assert!(runtime.shutdown().await.is_clean());
}
