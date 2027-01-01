use async_trait::async_trait;
use rsi_meta::{
    ActivationPlan, ConfigValue, FiberState, LocalContract, PluginFactory, PluginId,
    PreparedActivation, ResolvedFactory, Runtime, UpdateMode,
};
use rsi_meta_profile::{
    Profile, ProfileCompiler, ProfileEntry, ProfileEnvironment, ProfileGenerationPlan,
    ProfileInput, ProfileLimits, ProfileProgram, ProfileResolver,
};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct MissingResolver;

impl ProfileResolver for MissingResolver {
    fn resolve(&self, plugin: &PluginId) -> rsi_meta_profile::Result<Cow<'_, ResolvedFactory>> {
        Err(rsi_meta_profile::ProfileError::UnknownPlugin {
            plugin: plugin.clone(),
        })
    }
}

#[derive(Debug)]
struct OneFactoryResolver {
    live: Arc<AtomicUsize>,
}

impl ProfileResolver for OneFactoryResolver {
    fn resolve(&self, plugin: &PluginId) -> rsi_meta_profile::Result<Cow<'_, ResolvedFactory>> {
        if plugin.as_str() != "test.effect" {
            return Err(rsi_meta_profile::ProfileError::UnknownPlugin {
                plugin: plugin.clone(),
            });
        }
        Ok(Cow::Owned(ResolvedFactory::linked(
            plugin.clone(),
            "1",
            UpdateMode::Replayable,
            Arc::new(EffectFactory {
                live: Arc::clone(&self.live),
            }),
        )))
    }
}

#[derive(Debug)]
struct EffectFactory {
    live: Arc<AtomicUsize>,
}

#[async_trait]
impl PluginFactory for EffectFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(desired.clone()))
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        self.live.fetch_add(1, Ordering::SeqCst);
        let live = Arc::clone(&self.live);
        plan.defer(
            "release generation test effect",
            Box::new(move || {
                Box::pin(async move {
                    live.fetch_sub(1, Ordering::SeqCst);
                    Ok(())
                })
            }),
        )
    }
}

#[derive(Debug)]
struct SingleResolver {
    plugin: &'static str,
    factory: Arc<dyn PluginFactory>,
}

impl ProfileResolver for SingleResolver {
    fn resolve(&self, plugin: &PluginId) -> rsi_meta_profile::Result<Cow<'_, ResolvedFactory>> {
        if plugin.as_str() != self.plugin {
            return Err(rsi_meta_profile::ProfileError::UnknownPlugin {
                plugin: plugin.clone(),
            });
        }
        Ok(Cow::Owned(ResolvedFactory::linked(
            plugin.clone(),
            "1",
            UpdateMode::Replayable,
            Arc::clone(&self.factory),
        )))
    }
}

#[derive(Debug)]
struct PrepareFailureFactory {
    calls: Arc<AtomicUsize>,
}

enum MissingContract {}

impl LocalContract for MissingContract {
    const KEY: &'static str = "test.missing";
    type Service = ();
}

#[derive(Debug)]
struct PendingFactory;

#[async_trait]
impl PluginFactory for PendingFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(desired.clone()).requiring_local::<MissingContract>())
    }

    async fn activate(&self, _plan: ActivationPlan) -> rsi_meta::Result<()> {
        unreachable!("a leaf with an unsatisfied requirement cannot activate")
    }
}

#[derive(Debug)]
struct BlockingFactory {
    entered: Arc<Notify>,
    live: Arc<AtomicUsize>,
}

#[async_trait]
impl PluginFactory for BlockingFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(desired.clone()))
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        self.live.fetch_add(1, Ordering::SeqCst);
        let live = Arc::clone(&self.live);
        plan.defer(
            "release blocking generation test effect",
            Box::new(move || {
                Box::pin(async move {
                    live.fetch_sub(1, Ordering::SeqCst);
                    Ok(())
                })
            }),
        )?;
        self.entered.notify_one();
        std::future::pending().await
    }
}

#[derive(Debug)]
struct BlockingPreparationFactory {
    calls: Arc<AtomicUsize>,
    entered: Arc<Notify>,
    release: Arc<(Mutex<bool>, Condvar)>,
}

#[async_trait]
impl PluginFactory for BlockingPreparationFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.entered.notify_one();
        let (released, ready) = &*self.release;
        let mut released = released.lock().expect("preparation release poisoned");
        while !*released {
            released = ready.wait(released).expect("preparation release poisoned");
        }
        Ok(PreparedActivation::new(desired.clone()))
    }

    async fn activate(&self, _plan: ActivationPlan) -> rsi_meta::Result<()> {
        unreachable!("cancelled preparation cannot activate")
    }
}

#[derive(Debug)]
struct ActivationFailureResolver {
    live: Arc<AtomicUsize>,
}

impl ProfileResolver for ActivationFailureResolver {
    fn resolve(&self, plugin: &PluginId) -> rsi_meta_profile::Result<Cow<'_, ResolvedFactory>> {
        let factory: Arc<dyn PluginFactory> = match plugin.as_str() {
            "test.effect" => Arc::new(EffectFactory {
                live: Arc::clone(&self.live),
            }),
            "test.activate-failure" => Arc::new(ActivationFailureFactory {
                live: Arc::clone(&self.live),
            }),
            _ => {
                return Err(rsi_meta_profile::ProfileError::UnknownPlugin {
                    plugin: plugin.clone(),
                });
            }
        };
        Ok(Cow::Owned(ResolvedFactory::linked(
            plugin.clone(),
            "1",
            UpdateMode::Replayable,
            factory,
        )))
    }
}

#[derive(Debug)]
struct ActivationFailureFactory {
    live: Arc<AtomicUsize>,
}

#[async_trait]
impl PluginFactory for ActivationFailureFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(desired.clone()))
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        self.live.fetch_add(1, Ordering::SeqCst);
        let live = Arc::clone(&self.live);
        plan.defer(
            "release failing generation test effect",
            Box::new(move || {
                Box::pin(async move {
                    live.fetch_sub(1, Ordering::SeqCst);
                    Ok(())
                })
            }),
        )?;
        Err(rsi_meta::MetaError::Activation(
            "activation detail".to_owned(),
        ))
    }
}

#[async_trait]
impl PluginFactory for PrepareFailureFactory {
    fn prepare(&self, _desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(rsi_meta::MetaError::InvalidConfig(
            "preparation detail".to_owned(),
        ))
    }

    async fn activate(&self, _plan: ActivationPlan) -> rsi_meta::Result<()> {
        unreachable!("a rejected preparation cannot activate")
    }
}

fn compiler(root: &std::path::Path) -> ProfileCompiler {
    let environment = ProfileEnvironment::new(
        root.join("config"),
        root.join("data"),
        root.join("state"),
        root.join("cache"),
        root.join("tmp"),
        "test",
        BTreeMap::new(),
    )
    .unwrap();
    ProfileCompiler::new(environment, ProfileLimits::default())
}

#[test]
fn unknown_factory_is_rejected_while_resolving_the_opaque_plan() {
    let temp = tempfile::tempdir().unwrap();
    let candidate = compiler(temp.path())
        .compile(&ProfileProgram::from_profile(Profile::new([
            ProfileEntry::new("missing", "missing.plugin", Value::Null),
        ])))
        .unwrap();

    let error = ProfileGenerationPlan::resolve(Arc::new(candidate), &MissingResolver).unwrap_err();

    assert!(matches!(
        error,
        rsi_meta_profile::ProfileError::UnknownPlugin { plugin }
            if plugin.as_str() == "missing.plugin"
    ));
}

#[tokio::test]
async fn nominal_resolution_enters_each_enabled_group_once() {
    use rsi_meta_profile::{IsolationSpec, ProfileGroup, ProfileNode, ProfileStep};
    #[derive(Debug, Default)]
    struct Resolver(AtomicUsize, Arc<AtomicUsize>);
    impl ProfileResolver for Resolver {
        fn resolve(&self, plugin: &PluginId) -> rsi_meta_profile::Result<Cow<'_, ResolvedFactory>> {
            Ok(Cow::Owned(ResolvedFactory::linked(
                plugin.clone(),
                "1",
                UpdateMode::Replayable,
                Arc::new(EffectFactory {
                    live: self.1.clone(),
                }),
            )))
        }
        fn local_contract_type(&self, _: &str) -> rsi_meta_profile::Result<std::any::TypeId> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(std::any::TypeId::of::<MissingContract>())
        }
        fn local_event_type(&self, key: &str) -> rsi_meta_profile::Result<std::any::TypeId> {
            assert_eq!(key, "notice");
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(std::any::TypeId::of::<()>())
        }
    }
    let group = |name, nodes| {
        ProfileGroup::new(name, nodes).isolation(
            IsolationSpec::new([MissingContract::KEY.into()], [], []).with_named(
                rsi_meta_profile::IsolationLane::Event,
                "notice",
                "shared",
            ),
        )
    };
    let leaf = |id| ProfileNode::Plugin(ProfileEntry::new(id, "test", Value::Null));
    let root = group(
        "root",
        vec![
            leaf("first"),
            ProfileNode::Group(group("child", vec![leaf("a"), leaf("b")])),
            ProfileNode::Group(group("disabled", vec![leaf("hidden")]).enabled(false)),
            leaf("last"),
        ],
    );
    let program = ProfileProgram::from_profile(Profile::program([ProfileStep::Node(
        ProfileNode::Group(root),
    )]));
    let candidate = ProfileCompiler::new(
        ProfileEnvironment::without_paths("test", BTreeMap::new()).unwrap(),
        ProfileLimits::default(),
    )
    .compile(&program)
    .unwrap();
    let resolver = Arc::new(Resolver::default());
    let runtime = Runtime::default();
    let plan = ProfileGenerationPlan::resolve(Arc::new(candidate), resolver.as_ref()).unwrap();
    assert_eq!(resolver.0.load(Ordering::SeqCst), 4);
    let wrapper = plan
        .activate(&runtime.root(), &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(resolver.0.load(Ordering::SeqCst), 4);
    assert_eq!(resolver.1.load(Ordering::SeqCst), 4);
    assert!(wrapper.dispose().await.is_clean());

    resolver.0.store(0, Ordering::SeqCst);
    let profile = rsi_meta_profile::ProfileBootstrap::prepare(
        &runtime,
        resolver.clone(),
        program,
        ProfileEnvironment::without_paths("test", BTreeMap::new()).unwrap(),
        ProfileLimits::default(),
    )
    .unwrap();
    assert_eq!(resolver.0.load(Ordering::SeqCst), 4);
    let owner = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.meta.profile",
                "test",
                UpdateMode::RestartRequired,
                profile.factory(),
            ),
            Value::Null,
        )
        .await
        .unwrap();
    assert_eq!(resolver.0.load(Ordering::SeqCst), 4);
    assert_eq!(resolver.1.load(Ordering::SeqCst), 4);
    profile.control().reload().await.unwrap();
    assert_eq!(resolver.0.load(Ordering::SeqCst), 8);
    assert!(owner.dispose().await.is_clean());
    assert_eq!(resolver.1.load(Ordering::SeqCst), 0);
    assert!(runtime.shutdown().await.is_clean());
}

#[test]
fn unknown_fresh_and_named_markers_fail_before_any_factory_prepares() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("profile.toml");
    for lane in ["local", "events"] {
        for named in [false, true] {
            let declaration = if named {
                "{ key = 'unknown', label = 'shared' }"
            } else {
                "'unknown'"
            };
            std::fs::write(&path, format!("format = 1\n[[steps]]\nkind = 'plugin'\nid = 'first'\nplugin = 'test.prepare-failure'\n[[steps]]\nkind = 'group'\nid = 'scope'\n[steps.isolation]\n{lane} = [{declaration}]\n[[steps.nodes]]\nkind = 'plugin'\nid = 'inside'\nplugin = 'test.prepare-failure'\n")).unwrap();
            let candidate = compiler(temp.path())
                .compile(&ProfileProgram::from_file(&path))
                .unwrap();
            let calls = Arc::new(AtomicUsize::new(0));
            let result = ProfileGenerationPlan::resolve(
                Arc::new(candidate),
                &SingleResolver {
                    plugin: "test.prepare-failure",
                    factory: Arc::new(PrepareFailureFactory {
                        calls: calls.clone(),
                    }),
                },
            );
            assert!(matches!(
                result,
                Err(rsi_meta_profile::ProfileError::UnknownLocalContract { .. }
                    | rsi_meta_profile::ProfileError::UnknownLocalEvent { .. })
            ));
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        }
    }
}

#[derive(Debug)]
struct MeasuredExecution {
    origin: tokio::time::Instant,
    jobs: AtomicUsize,
}

type Job = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

impl rsi_meta_execution::Backend for MeasuredExecution {
    fn spawn(&self, task: Job) {
        tokio::spawn(task);
    }

    fn prepare(&self, job: Box<dyn FnOnce() + Send>) {
        self.jobs.fetch_add(1, Ordering::Relaxed);
        tokio::task::spawn_blocking(job);
    }

    fn now(&self) -> Duration {
        self.origin.elapsed()
    }

    fn sleep_until(&self, instant: Duration) -> Job {
        Box::pin(tokio::time::sleep_until(self.origin + instant))
    }
}

#[tokio::test]
async fn static_and_controlled_leaves_share_the_compiled_configuration() {
    #[derive(Debug)]
    struct Shared {
        source: ProfileEntry,
        activations: AtomicUsize,
    }

    #[async_trait]
    impl PluginFactory for Shared {
        fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
            assert!(std::ptr::eq(self.source.config(), desired));
            Ok(PreparedActivation::unchanged())
        }

        async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
            assert!(std::ptr::eq(self.source.config(), plan.config().as_ref()));
            self.activations.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }

    let runtime = Runtime::default();
    let env = ProfileEnvironment::without_paths("test", BTreeMap::new()).unwrap();
    let limits = ProfileLimits::default();
    let entry = ProfileEntry::new(
        "shared",
        "test.share",
        serde_json::json!({"value":"x".repeat(4096)}),
    );
    let factory = Arc::new(Shared {
        source: entry.clone(),
        activations: AtomicUsize::new(0),
    });
    let resolver = Arc::new(SingleResolver {
        plugin: "test.share",
        factory: factory.clone(),
    });
    let program = ProfileProgram::from_profile(Profile::new([entry]));
    let candidate = ProfileCompiler::new(env.clone(), limits.clone())
        .compile(&program)
        .unwrap();
    let generation = ProfileGenerationPlan::resolve(Arc::new(candidate), resolver.as_ref())
        .unwrap()
        .activate(&runtime.root(), &CancellationToken::new())
        .await
        .unwrap();
    assert!(generation.dispose().await.is_clean());

    let profile =
        rsi_meta_profile::ProfileBootstrap::prepare(&runtime, resolver, program, env, limits)
            .unwrap();
    let handle = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.meta.profile",
                "test",
                UpdateMode::RestartRequired,
                profile.factory(),
            ),
            Value::Null,
        )
        .await
        .unwrap();
    assert_eq!(factory.activations.load(Ordering::Relaxed), 2);
    assert!(handle.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn activation_is_owned_by_one_disposable_wrapper_fiber() {
    let temp = tempfile::tempdir().unwrap();
    let candidate = compiler(temp.path())
        .compile(&ProfileProgram::from_profile(Profile::new([
            ProfileEntry::new("effect", "test.effect", Value::Null),
            ProfileEntry::new("second", "test.effect", Value::Null),
            ProfileEntry::new("third", "test.effect", Value::Null),
        ])))
        .unwrap();
    let live = Arc::new(AtomicUsize::new(0));
    let plan = ProfileGenerationPlan::resolve(
        Arc::new(candidate),
        &OneFactoryResolver {
            live: Arc::clone(&live),
        },
    )
    .unwrap();
    let execution = Arc::new(MeasuredExecution {
        origin: tokio::time::Instant::now(),
        jobs: AtomicUsize::new(0),
    });
    let runtime = Runtime::with_execution(
        rsi_meta::RuntimeLimits::default(),
        rsi_meta::Execution::new(execution.clone()),
    )
    .unwrap();
    let baseline = runtime.resource_snapshot().fibers.current;

    let generation = plan
        .activate(&runtime.root(), &CancellationToken::new())
        .await
        .unwrap();

    assert!(matches!(generation.snapshot().state, FiberState::Active));
    assert_eq!(live.load(Ordering::SeqCst), 3);
    assert_eq!(runtime.resource_snapshot().fibers.current, baseline + 4);
    let jobs = execution.jobs.load(Ordering::Relaxed);
    assert!(generation.dispose().await.is_clean());
    assert_eq!(live.load(Ordering::SeqCst), 0);
    assert_eq!(runtime.resource_snapshot().fibers.current, baseline);
    assert!(runtime.shutdown().await.is_clean());
    assert_eq!(
        jobs, 1,
        "one ordered job prepares every leaf and its wrapper"
    );
}

#[tokio::test]
async fn returned_wrapper_cannot_reconfigure_into_an_empty_generation() {
    let temp = tempfile::tempdir().unwrap();
    let candidate = compiler(temp.path())
        .compile(&ProfileProgram::from_profile(Profile::new([
            ProfileEntry::new("effect", "test.effect", Value::Null),
        ])))
        .unwrap();
    let live = Arc::new(AtomicUsize::new(0));
    let plan = ProfileGenerationPlan::resolve(
        Arc::new(candidate),
        &OneFactoryResolver {
            live: Arc::clone(&live),
        },
    )
    .unwrap();
    let runtime = Runtime::default();
    let baseline = runtime.resource_snapshot();
    let generation = plan
        .activate(&runtime.root(), &CancellationToken::new())
        .await
        .unwrap();

    let reconfigured = generation.reconfigure(Value::Null).await.unwrap();

    assert!(matches!(reconfigured.state, FiberState::Failed(_)));
    assert_eq!(live.load(Ordering::SeqCst), 0);
    assert!(generation.dispose().await.is_clean());
    assert_eq!(
        runtime.resource_snapshot().fibers.current,
        baseline.fibers.current
    );
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn preparation_failure_retains_cause_before_wrapper_mutation() {
    let temp = tempfile::tempdir().unwrap();
    let candidate = compiler(temp.path())
        .compile(&ProfileProgram::from_profile(Profile::new([
            ProfileEntry::new("rejected", "test.prepare-failure", Value::Null),
        ])))
        .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let factory: Arc<dyn PluginFactory> = Arc::new(PrepareFailureFactory {
        calls: Arc::clone(&calls),
    });
    let plan = ProfileGenerationPlan::resolve(
        Arc::new(candidate),
        &SingleResolver {
            plugin: "test.prepare-failure",
            factory,
        },
    )
    .unwrap();
    let runtime = Runtime::default();
    let baseline = runtime.resource_snapshot();
    let baseline_revision = runtime.snapshot().revision;

    let error = plan
        .activate(&runtime.root(), &CancellationToken::new())
        .await
        .unwrap_err();

    assert!(matches!(
        &error,
        rsi_meta_profile::ProfileError::Preparation { instance, .. }
            if instance.as_str() == "rejected"
    ));
    assert!(error.to_string().contains("preparation detail"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let after = runtime.resource_snapshot();
    assert_eq!(after.fibers.current, baseline.fibers.current);
    assert_eq!(runtime.snapshot().revision, baseline_revision);
    assert_eq!(after.preparations.current, baseline.preparations.current);
    assert_eq!(
        after.retained_plugin_bytes.current,
        baseline.retained_plugin_bytes.current
    );
    assert_eq!(after.effects.current, baseline.effects.current);
    assert!(runtime.shutdown().await.is_clean());
}

#[test]
fn linked_preflight_counts_the_root_once_and_detects_an_include_back_to_it() {
    use rsi_meta_profile::ProfileError;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root.toml");
    let include = "[[steps]]\nkind = \"include\"\npath = \"child.toml\"\n";
    std::fs::write(&root, "format = 1\n").unwrap();
    let preflight = |maximum_source_files| {
        ProfileInput::new(
            Arc::new(MissingResolver),
            ProfileProgram::from_file(&root),
            ProfileEnvironment::without_paths("test", BTreeMap::new()).unwrap(),
            ProfileLimits {
                maximum_source_files,
                ..ProfileLimits::default()
            },
        )
        .preflight_linked(&BTreeSet::new(), |_, _| false)
    };
    preflight(1).unwrap();
    let child = dir.path().join("child.toml");
    std::fs::write(&child, "format = 1\n").unwrap();
    std::fs::write(&root, format!("format = 1\n{include}{include}")).unwrap();
    assert!(matches!(
        preflight(1),
        Err(ProfileError::CapacityExceeded {
            resource: "source files",
            ..
        })
    ));
    preflight(2).unwrap();
    std::fs::write(
        &child,
        "format = 1\n[[steps]]\nkind = \"include\"\npath = \"root.toml\"\n",
    )
    .unwrap();
    assert!(matches!(
        preflight(2),
        Err(ProfileError::IncludeCycle { .. })
    ));
}

#[test]
fn linked_preflight_checks_the_final_tree_before_selecting_enabled_leaves() {
    use rsi_meta_profile::{ProfileError, ProfileGroup, ProfileNode, ProfileStep};

    let leaf = |id, plugin| ProfileNode::Plugin(ProfileEntry::new(id, plugin, Value::Null));
    let calls = Arc::new(AtomicUsize::new(0));
    let input = |maximum_config_bytes| {
        ProfileInput::new(
            Arc::new(SingleResolver {
                plugin: "linked",
                factory: Arc::new(PrepareFailureFactory {
                    calls: calls.clone(),
                }),
            }),
            ProfileProgram::from_profile(Profile::program([
                ProfileStep::Node(ProfileNode::Group(
                    ProfileGroup::new("disabled", [leaf("skip", "missing")]).enabled(false),
                )),
                ProfileStep::Node(ProfileNode::Group(ProfileGroup::new(
                    "enabled",
                    [leaf("first", "linked"), leaf("second", "linked")],
                ))),
            ])),
            ProfileEnvironment::without_paths("test", BTreeMap::new()).unwrap(),
            ProfileLimits {
                maximum_config_bytes,
                ..ProfileLimits::default()
            },
        )
    };
    assert!(matches!(
        input(11).preflight_linked(&BTreeSet::new(), |_, _| true),
        Err(ProfileError::CapacityExceeded {
            resource: "resolved config bytes",
            ..
        })
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let selected = std::cell::RefCell::new(Vec::new());
    let error = input(12)
        .preflight_linked(&BTreeSet::new(), |id, _| {
            selected.borrow_mut().push(id.as_str().to_owned());
            id.as_str() == "second"
        })
        .unwrap_err();
    assert_eq!(selected.into_inner(), ["first", "second"]);
    assert!(
        matches!(error, ProfileError::Preparation { instance, .. } if instance.as_str() == "second")
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn linked_preflight_retains_bounded_unicode_errors_without_configuration_or_panic_payloads() {
    #[derive(Debug)]
    struct PreflightFailure;

    #[async_trait]
    impl PluginFactory for PreflightFailure {
        fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
            assert_ne!(desired["panic"], true, "private panic payload");
            Err(rsi_meta::MetaError::InvalidConfig("目录不可用".repeat(100)))
        }

        async fn activate(&self, _: ActivationPlan) -> rsi_meta::Result<()> {
            unreachable!("preflight never activates")
        }
    }

    for (panic, maximum) in [(false, 4096), (false, 40), (true, 4096)] {
        let input = ProfileInput::new(
            Arc::new(SingleResolver {
                plugin: "test.preflight",
                factory: Arc::new(PreflightFailure),
            }),
            ProfileProgram::from_profile(Profile::new([ProfileEntry::new(
                "rejected",
                "test.preflight",
                serde_json::json!({"panic": panic, "private": "configuration-secret"}),
            )])),
            ProfileEnvironment::without_paths("test", BTreeMap::new()).unwrap(),
            ProfileLimits {
                maximum_diagnostic_bytes: maximum,
                ..ProfileLimits::default()
            },
        );
        input
            .preflight_linked(&BTreeSet::new(), |_, _| false)
            .unwrap();
        let error = input
            .preflight_linked(&BTreeSet::new(), |_, _| true)
            .unwrap_err();
        assert!(!error.to_string().contains("configuration-secret"));
        let rsi_meta_profile::ProfileError::Preparation { instance, reason } = error else {
            panic!("expected a preparation error");
        };
        assert_eq!(instance.as_str(), "rejected");
        assert!(reason.len() <= maximum);
        if panic {
            assert_eq!(reason, "plugin preparation panicked");
        } else {
            assert!(reason.contains("目录"));
            if maximum == 40 {
                assert_eq!(reason, "plugin configuration is invalid: 目录");
            }
        }
    }
}

#[tokio::test]
async fn activation_failure_names_the_exact_leaf_and_rolls_back_earlier_effects() {
    let temp = tempfile::tempdir().unwrap();
    let candidate = compiler(temp.path())
        .compile(&ProfileProgram::from_profile(Profile::new([
            ProfileEntry::new("owned", "test.effect", Value::Null),
            ProfileEntry::new("failing", "test.activate-failure", Value::Null),
        ])))
        .unwrap();
    let live = Arc::new(AtomicUsize::new(0));
    let plan = ProfileGenerationPlan::resolve(
        Arc::new(candidate),
        &ActivationFailureResolver {
            live: Arc::clone(&live),
        },
    )
    .unwrap();
    let runtime = Runtime::default();
    let baseline = runtime.resource_snapshot();

    let error = plan
        .activate(&runtime.root(), &CancellationToken::new())
        .await
        .unwrap_err();

    assert!(matches!(
        &error,
        rsi_meta_profile::ProfileError::Application { instance, .. }
            if instance.as_str() == "failing"
    ));
    assert!(error.to_string().contains("activation detail"));
    assert_eq!(live.load(Ordering::SeqCst), 0);
    let after = runtime.resource_snapshot();
    assert_eq!(after.fibers.current, baseline.fibers.current);
    assert_eq!(after.effects.current, baseline.effects.current);
    assert_eq!(
        after.effect_transactions.current,
        baseline.effect_transactions.current
    );
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn pending_leaf_is_rejected_and_rolls_back_the_wrapper() {
    let temp = tempfile::tempdir().unwrap();
    let candidate = compiler(temp.path())
        .compile(&ProfileProgram::from_profile(Profile::new([
            ProfileEntry::new("waiting", "test.pending", Value::Null),
        ])))
        .unwrap();
    let factory: Arc<dyn PluginFactory> = Arc::new(PendingFactory);
    let plan = ProfileGenerationPlan::resolve(
        Arc::new(candidate),
        &SingleResolver {
            plugin: "test.pending",
            factory,
        },
    )
    .unwrap();
    let runtime = Runtime::default();
    let baseline = runtime.resource_snapshot();

    let error = plan
        .activate(&runtime.root(), &CancellationToken::new())
        .await
        .unwrap_err();

    assert!(matches!(
        error,
        rsi_meta_profile::ProfileError::GenerationPending { instance }
            if instance.as_str() == "waiting"
    ));
    let after = runtime.resource_snapshot();
    assert_eq!(after.fibers.current, baseline.fibers.current);
    assert_eq!(after.preparations.current, baseline.preparations.current);
    assert_eq!(
        after.retained_plugin_bytes.current,
        baseline.retained_plugin_bytes.current
    );
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn cancellation_during_activation_joins_child_rollback_before_returning() {
    let temp = tempfile::tempdir().unwrap();
    let candidate = compiler(temp.path())
        .compile(&ProfileProgram::from_profile(Profile::new([
            ProfileEntry::new("blocking", "test.blocking", Value::Null),
        ])))
        .unwrap();
    let entered = Arc::new(Notify::new());
    let live = Arc::new(AtomicUsize::new(0));
    let factory: Arc<dyn PluginFactory> = Arc::new(BlockingFactory {
        entered: Arc::clone(&entered),
        live: Arc::clone(&live),
    });
    let plan = ProfileGenerationPlan::resolve(
        Arc::new(candidate),
        &SingleResolver {
            plugin: "test.blocking",
            factory,
        },
    )
    .unwrap();
    let runtime = Runtime::default();
    let baseline = runtime.resource_snapshot();
    let cancellation = CancellationToken::new();
    let activation = tokio::spawn({
        let parent = runtime.root();
        let cancellation = cancellation.clone();
        async move { plan.activate(&parent, &cancellation).await }
    });

    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .expect("blocking activation should start");
    assert_eq!(live.load(Ordering::SeqCst), 1);
    cancellation.cancel();
    let error = tokio::time::timeout(Duration::from_secs(2), activation)
        .await
        .expect("cancellation should join generation rollback")
        .expect("activation task should not panic")
        .unwrap_err();

    assert!(matches!(
        error,
        rsi_meta_profile::ProfileError::Meta(rsi_meta::MetaError::Cancelled)
    ));
    assert_eq!(live.load(Ordering::SeqCst), 0);
    let after = runtime.resource_snapshot();
    assert_eq!(after.fibers.current, baseline.fibers.current);
    assert_eq!(after.effects.current, baseline.effects.current);
    assert_eq!(
        after.effect_transactions.current,
        baseline.effect_transactions.current
    );
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn cancellation_waits_for_in_flight_preparation_before_returning() {
    let temp = tempfile::tempdir().unwrap();
    let candidate = compiler(temp.path())
        .compile(&ProfileProgram::from_profile(Profile::new([
            ProfileEntry::new("preparing", "test.blocking-prepare", Value::Null),
            ProfileEntry::new("later", "test.blocking-prepare", Value::Null),
        ])))
        .unwrap();
    let entered = Arc::new(Notify::new());
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let calls = Arc::new(AtomicUsize::new(0));
    let factory: Arc<dyn PluginFactory> = Arc::new(BlockingPreparationFactory {
        calls: calls.clone(),
        entered: Arc::clone(&entered),
        release: Arc::clone(&release),
    });
    let plan = ProfileGenerationPlan::resolve(
        Arc::new(candidate),
        &SingleResolver {
            plugin: "test.blocking-prepare",
            factory,
        },
    )
    .unwrap();
    let runtime = Runtime::default();
    let baseline = runtime.resource_snapshot();
    let baseline_revision = runtime.snapshot().revision;
    let cancellation = CancellationToken::new();
    let mut activation = tokio::spawn({
        let parent = runtime.root();
        let cancellation = cancellation.clone();
        async move { plan.activate(&parent, &cancellation).await }
    });

    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .expect("blocking preparation should start");
    cancellation.cancel();
    let early = tokio::time::timeout(Duration::from_millis(100), &mut activation).await;
    let returned_before_release = early.is_ok();
    {
        let (released, ready) = &*release;
        *released.lock().expect("preparation release poisoned") = true;
        ready.notify_one();
    }
    let task_result = match early {
        Ok(task_result) => task_result,
        Err(_) => tokio::time::timeout(Duration::from_secs(2), activation)
            .await
            .expect("released preparation should finish cancellation"),
    };
    let error = task_result
        .expect("activation task should not panic")
        .unwrap_err();

    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "cancelled before the second leaf"
    );
    assert!(
        !returned_before_release,
        "cancellation returned while admitted preparation was still running"
    );
    assert!(matches!(
        error,
        rsi_meta_profile::ProfileError::Meta(rsi_meta::MetaError::Cancelled)
    ));
    let after = runtime.resource_snapshot();
    assert_eq!(after.fibers.current, baseline.fibers.current);
    assert_eq!(runtime.snapshot().revision, baseline_revision);
    assert_eq!(after.preparations.current, baseline.preparations.current);
    assert_eq!(
        after.retained_plugin_bytes.current,
        baseline.retained_plugin_bytes.current
    );
    assert!(runtime.shutdown().await.is_clean());
}
