use async_trait::async_trait;
use rsi_host::{
    HostBuilder, HostError, HostLimits, HostPaths, ProfileControlContract, ProfileEntry,
    ProfileFragment,
};
use rsi_meta::{
    ActivationPlan, ConfigValue, Emit, LocalContract, LocalEvent, MetaError, PluginFactory,
    PreparedActivation, UpdateMode,
};
use serde_json::Value;
use std::convert::Infallible;
use std::sync::Arc;

enum LocalA {}

impl LocalContract for LocalA {
    const KEY: &'static str = "test.local.a";
    type Service = usize;
}

enum SameName {}

impl LocalContract for SameName {
    const KEY: &'static str = LocalA::KEY;
    type Service = usize;
}

enum LocalB {}

impl LocalContract for LocalB {
    const KEY: &'static str = "test.local.b";
    type Service = usize;
}

enum EventA {}

impl LocalEvent for EventA {
    const KEY: &'static str = "test.event.a";
    type Value = ();
    type Error = Infallible;
    type Mode = Emit;
}

enum EventWithDuplicateKey {}

impl LocalEvent for EventWithDuplicateKey {
    const KEY: &'static str = EventA::KEY;
    type Value = ();
    type Error = Infallible;
    type Mode = Emit;
}

#[derive(Debug)]
struct Noop;

#[async_trait]
impl PluginFactory for Noop {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(desired.clone()))
    }

    async fn activate(&self, _plan: ActivationPlan) -> rsi_meta::Result<()> {
        Ok(())
    }
}

fn paths() -> HostPaths {
    let root = std::path::Path::new(if cfg!(windows) {
        "C:/rsi-host-fixture"
    } else {
        "/rsi-host-fixture"
    });
    HostPaths::new(
        root.join("config"),
        root.join("data"),
        root.join("state"),
        root.join("cache"),
        root.join("tmp"),
    )
    .unwrap()
}

#[tokio::test]
async fn child_catalog_isolation_uses_the_parent_context_limits_for_both_lanes() {
    use rsi_meta::{LocalIsolationId, Runtime, RuntimeLimits};

    let mut builder = HostBuilder::without_paths("native");
    builder.register_local_contract::<LocalA>().unwrap();
    builder.register_local_event::<EventA>().unwrap();
    let host = builder.build().unwrap();
    let bytes = ProfileControlContract::KEY.len()
        + LocalA::KEY.len()
        + EventA::KEY.len()
        + 3 * std::mem::size_of::<LocalIsolationId>();
    let mut limits = RuntimeLimits::default();
    limits.topology.maximum_context_entries = 3;
    limits.payloads.maximum_context_bytes = bytes;
    let runtime = Runtime::new(limits.clone()).unwrap();
    let (parent, _) = runtime.root().isolate_local_fresh::<LocalA>().unwrap();
    let child = host.isolate_local_context(parent.clone()).unwrap();
    let (child, _) = child.isolate_event_fresh::<EventA>().unwrap();
    assert!(matches!(
        child.isolate_local_fresh::<LocalB>(),
        Err(MetaError::CapacityExhausted {
            resource: "context entries"
        })
    ));
    parent.isolate_local_fresh::<LocalB>().unwrap();
    assert!(runtime.shutdown().await.is_clean());
    assert!(matches!(
        host.isolate_local_context(runtime.root()),
        Err(HostError::Meta(MetaError::RuntimeShuttingDown))
    ));

    limits.payloads.maximum_context_bytes -= 1;
    let limited = Runtime::new(limits).unwrap();
    assert!(matches!(
        host.isolate_local_context(limited.root()),
        Err(HostError::Meta(MetaError::PayloadTooLarge { maximum })) if maximum == bytes - 1
    ));
    assert!(limited.shutdown().await.is_clean());
}

#[test]
fn catalog_markers_fragments_defines_and_profile_identity_freeze_before_build() {
    let mut builder = HostBuilder::new(paths());
    builder.platform("test-platform").unwrap();
    builder.define("answer", Value::from(42)).unwrap();
    assert!(matches!(
        builder.define("answer", Value::Null),
        Err(HostError::DuplicateDefine { .. })
    ));
    assert!(format!("{builder:?}").contains("answer"));
    builder
        .register_linked("test.noop", "1", UpdateMode::Replayable, Arc::new(Noop))
        .unwrap();
    assert!(matches!(
        builder.register_linked("test.noop", "2", UpdateMode::Replayable, Arc::new(Noop)),
        Err(HostError::DuplicatePlugin { .. })
    ));
    assert!(matches!(
        builder.register_linked(
            "rsi.meta.profile",
            "1",
            UpdateMode::RestartRequired,
            Arc::new(Noop)
        ),
        Err(HostError::DuplicatePlugin { .. })
    ));
    builder.register_local_contract::<LocalA>().unwrap();
    assert!(matches!(
        builder.register_local_contract::<LocalA>(),
        Err(HostError::DuplicateLocalContractType { .. })
    ));
    assert!(!builder.has_local_contract::<SameName>());
    assert!(matches!(
        builder.register_local_contract::<SameName>(),
        Err(HostError::DuplicateLocalContractKey { key }) if key.as_str() == LocalA::KEY
    ));
    builder.register_local_event::<EventA>().unwrap();
    assert!(matches!(
        builder.register_local_event::<EventA>(),
        Err(HostError::DuplicateLocalEventType { .. })
    ));
    assert!(matches!(
        builder.register_local_event::<EventWithDuplicateKey>(),
        Err(HostError::DuplicateLocalEventKey { key }) if key.as_str() == EventA::KEY
    ));
    builder
        .register_fragment(ProfileFragment::new(
            "base",
            [ProfileEntry::new("base", "test.noop", Value::Null)],
        ))
        .unwrap();
    assert!(
        builder
            .register_fragment(ProfileFragment::new("base", []))
            .is_err()
    );

    let host = builder.build().unwrap();
    assert!(host.has_local_contract::<LocalA>());
    assert!(!host.has_local_contract::<LocalB>());
    assert!(!host.has_local_contract::<SameName>());
    assert!(!host.has_local_event::<EventWithDuplicateKey>());
    assert!(host.has_local_contract::<ProfileControlContract>());
    assert!(host.has_local_event::<EventA>());
}

#[test]
fn path_and_collection_bounds_fail_before_runtime_construction() {
    assert!(matches!(
        HostPaths::new("relative", "/data", "/state", "/cache", "/tmp"),
        Err(rsi_host::HostPathError { kind: "config", .. })
    ));
    let limits = HostLimits {
        maximum_factories: 0,
        ..HostLimits::default()
    };
    assert!(matches!(
        HostBuilder::new(paths()).limits(limits).build(),
        Err(HostError::CapacityExceeded {
            resource: "factories",
            maximum: 0
        })
    ));
}

#[test]
fn build_revalidates_registered_inputs_after_limits_are_lowered() {
    let mut builder = HostBuilder::new(paths());
    builder.define("answer", Value::from(42)).unwrap();
    let limits = HostLimits {
        maximum_identifier_bytes: 1,
        ..HostLimits::default()
    };
    assert!(matches!(
        builder.limits(limits).build(),
        Err(HostError::InvalidIdentifier {
            kind: "platform" | "define",
            maximum: 1
        })
    ));

    let mut builder = HostBuilder::new(paths());
    builder
        .register_launch_patch(rsi_host::ProfilePatch::SetEnabled {
            target: "first".into(),
            enabled: false,
        })
        .unwrap();
    builder
        .register_launch_patch(rsi_host::ProfilePatch::SetEnabled {
            target: "second".into(),
            enabled: false,
        })
        .unwrap();
    let mut limits = HostLimits::default();
    limits.profile.maximum_steps = 1;
    assert!(matches!(
        builder.limits(limits).build(),
        Err(HostError::CapacityExceeded {
            resource: "launch patches",
            maximum: 1
        })
    ));
}

#[test]
fn factory_registration_is_independent_of_other_collection_limits() {
    let mut builder = HostBuilder::without_paths("test").limits(HostLimits {
        maximum_local_events: 0,
        ..HostLimits::default()
    });
    builder
        .register_linked("plugin", "1", UpdateMode::Replayable, Arc::new(Noop))
        .unwrap();
    assert!(matches!(
        builder.build(),
        Err(HostError::CapacityExceeded {
            resource: "Local events",
            maximum: 0
        })
    ));
}

#[test]
fn build_checks_the_final_identifier_limits_even_after_restoring_defaults() {
    let mut builder = HostBuilder::without_paths("test").limits(HostLimits {
        maximum_identifier_bytes: 512,
        ..HostLimits::default()
    });
    builder
        .register_linked(
            "plugin",
            "a".repeat(257),
            UpdateMode::Replayable,
            Arc::new(Noop),
        )
        .unwrap();
    assert!(matches!(
        builder.limits(HostLimits::default()).build(),
        Err(HostError::InvalidIdentifier {
            kind: "revision",
            maximum: 256
        })
    ));

    let mut builder = HostBuilder::without_paths("t");
    builder
        .register_fragment(ProfileFragment::new("linked", []))
        .unwrap();
    let mut limits = HostLimits::default();
    limits.profile.maximum_identifier_bytes = 3;
    assert!(matches!(
        builder.limits(limits).build(),
        Err(HostError::InvalidIdentifier {
            kind: "fragment",
            maximum: 3
        })
    ));
}

#[test]
fn profile_control_marker_is_reserved_for_the_bootstrap() {
    let mut builder = HostBuilder::new(paths());
    assert!(matches!(
        builder.register_local_contract::<ProfileControlContract>(),
        Err(HostError::DuplicateLocalContractType { .. })
    ));
    let _ = MetaError::Cancelled;
}

#[test]
fn composition_digest_tracks_frozen_host_inputs_but_not_top_level_profile_source() {
    fn host(revision: &str, mode: UpdateMode, define: i64) -> rsi_host::Host {
        let mut builder = HostBuilder::new(paths());
        builder.define("answer", Value::from(define)).unwrap();
        builder
            .register_linked("test.noop", revision, mode, Arc::new(Noop))
            .unwrap();
        builder
            .register_fragment(ProfileFragment::new(
                "base",
                [ProfileEntry::new("base", "test.noop", Value::Null)],
            ))
            .unwrap();
        builder.build().unwrap()
    }

    let first = host("1", UpdateMode::Replayable, 42);
    let same = host("1", UpdateMode::Replayable, 42);
    assert_eq!(
        first.composition_digest().unwrap(),
        same.composition_digest().unwrap()
    );
    assert_ne!(
        first.composition_digest().unwrap(),
        host("2", UpdateMode::Replayable, 42)
            .composition_digest()
            .unwrap()
    );
    assert_ne!(
        first.composition_digest().unwrap(),
        host("1", UpdateMode::RestartRequired, 42)
            .composition_digest()
            .unwrap()
    );
    assert_ne!(
        first.composition_digest().unwrap(),
        host("1", UpdateMode::Replayable, 43)
            .composition_digest()
            .unwrap()
    );

    // Previewing different top-level documents does not mutate or select the
    // builder-owned digest.
    let before = first.composition_digest().unwrap();
    first
        .preview(rsi_host::Profile::new([ProfileEntry::new(
            "different",
            "test.noop",
            Value::Bool(true),
        )]))
        .unwrap();
    assert_eq!(first.composition_digest().unwrap(), before);
}

#[test]
fn root_dependent_patch_has_a_root_independent_fingerprint() {
    let make = |enabled| {
        let mut builder = HostBuilder::new(paths());
        builder
            .register_linked("test.noop", "1", UpdateMode::Replayable, Arc::new(Noop))
            .unwrap();
        builder
            .register_launch_patch(rsi_host::ProfilePatch::SetEnabled {
                target: "root-leaf".into(),
                enabled,
            })
            .unwrap();
        builder.build().unwrap()
    };
    let host = make(false);
    let digest = host.composition_digest().unwrap();
    assert_eq!(digest, make(false).composition_digest().unwrap());
    assert_ne!(digest, make(true).composition_digest().unwrap());
    assert!(host.preview(rsi_host::Profile::default()).is_err());
    assert!(
        host.preview(rsi_host::Profile::new([ProfileEntry::new(
            "root-leaf",
            "test.noop",
            Value::Null
        )]))
        .unwrap()
        .leaves
        .is_empty()
    );
    assert_eq!(digest, host.composition_digest().unwrap());
}

#[tokio::test]
async fn resolved_native_identity_survives_preview_and_runtime_and_changes_digest() {
    use rsi_meta::{FactoryIdentity, ResolvedFactory};
    let identity = FactoryIdentity::native("test.noop", "a".repeat(64));
    let make = |identity: FactoryIdentity, mode| {
        let mut builder = HostBuilder::without_paths("test");
        builder
            .register_factory(ResolvedFactory::new(identity, mode, Arc::new(Noop)))
            .unwrap();
        builder
            .register_fragment(ProfileFragment::new(
                "base",
                [ProfileEntry::new("base", "test.noop", Value::Null)],
            ))
            .unwrap();
        builder.build().unwrap()
    };
    let host = make(identity.clone(), UpdateMode::Replayable);
    let digest = host.composition_digest().unwrap();
    assert_eq!(
        host.preview(rsi_host::Profile::default()).unwrap().leaves[0].identity,
        identity
    );
    for other in [
        make(
            FactoryIdentity::linked("test.noop", "a".repeat(64)),
            UpdateMode::Replayable,
        ),
        make(
            FactoryIdentity::native("test.noop", "b".repeat(64)),
            UpdateMode::Replayable,
        ),
        make(identity.clone(), UpdateMode::RestartRequired),
    ] {
        assert_ne!(digest, other.composition_digest().unwrap());
    }
    let running = host.start(rsi_host::Profile::default()).await.unwrap();
    let mut after = None;
    let mut found = false;
    loop {
        let page = running
            .inspect(rsi_meta::InspectionRequest {
                after,
                maximum_fibers: 1,
                ..Default::default()
            })
            .unwrap();
        assert!(page.fibers.len() <= 1);
        found |= page.fibers.iter().any(|fiber| {
            fiber.factory == identity && fiber.state == rsi_meta::InspectedFiberState::Active
        });
        after = page.next_after;
        if after.is_none() {
            break;
        }
    }
    assert!(found);
    assert!(running.shutdown().await.is_clean());
    let inspection = running
        .inspect(rsi_meta::InspectionRequest::default())
        .unwrap();
    assert!(inspection.shutting_down);
    assert_eq!(inspection.total_fibers, 0);
    assert!(inspection.fibers.is_empty());
}

#[test]
fn borrowed_factory_identities_follow_the_registration_policy() {
    use rsi_meta::FactoryIdentity;

    let limits = HostLimits::default();
    let valid = FactoryIdentity::native("test.noop", "a".repeat(64));
    let plugin = limits.validate_factory_identity(&valid).unwrap();
    assert_eq!(plugin.as_str(), "test.noop");
    let long = "x".repeat(limits.maximum_identifier_bytes + 1);
    let revision = FactoryIdentity::linked("test.noop", long.as_str());
    assert!(matches!(
        limits.validate_factory_identity(&revision),
        Err(HostError::InvalidIdentifier {
            kind: "revision",
            ..
        })
    ));
    assert!(matches!(
        HostBuilder::without_paths("test").register_linked(
            "test.noop",
            long,
            UpdateMode::Replayable,
            Arc::new(Noop)
        ),
        Err(HostError::InvalidIdentifier {
            kind: "revision",
            ..
        })
    ));
    assert!(matches!(
        limits.validate_factory_identity(&FactoryIdentity::linked("rsi.meta.profile", "1")),
        Err(HostError::DuplicatePlugin { .. })
    ));
}

#[test]
fn factory_registration_rejects_malformed_native_provenance_and_shared_capacity() {
    use rsi_meta::ResolvedFactory;
    let mut builder = HostBuilder::without_paths("test").limits(HostLimits {
        maximum_factories: 1,
        ..HostLimits::default()
    });
    for digest in [
        String::new(),
        "a".repeat(63),
        "A".repeat(64),
        "g".repeat(64),
    ] {
        assert!(
            builder
                .register_factory(ResolvedFactory::native(
                    "test.noop",
                    digest,
                    UpdateMode::Replayable,
                    Arc::new(Noop),
                ))
                .is_err()
        );
    }
    builder
        .register_factory(ResolvedFactory::native(
            "test.noop",
            "a".repeat(64),
            UpdateMode::Replayable,
            Arc::new(Noop),
        ))
        .unwrap();
    assert!(matches!(
        builder.register_linked("another", "1", UpdateMode::Replayable, Arc::new(Noop)),
        Err(HostError::CapacityExceeded {
            resource: "factories",
            maximum: 1
        })
    ));
    builder.build().unwrap();
}

#[test]
fn accepted_and_rejected_factory_destructors_are_contained() {
    #[derive(Debug)]
    struct PanickingDrop;
    impl Drop for PanickingDrop {
        fn drop(&mut self) {
            panic!("expected factory destructor panic");
        }
    }
    #[async_trait]
    impl PluginFactory for PanickingDrop {
        fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
            Ok(PreparedActivation::new(desired.clone()))
        }
        async fn activate(&self, _plan: ActivationPlan) -> rsi_meta::Result<()> {
            Ok(())
        }
    }
    assert!(
        std::panic::catch_unwind(|| {
            let mut builder = HostBuilder::without_paths("test");
            builder
                .register_factory(rsi_meta::ResolvedFactory::native(
                    "test.noop",
                    "a".repeat(64),
                    UpdateMode::Replayable,
                    Arc::new(PanickingDrop),
                ))
                .unwrap();
            assert!(
                builder
                    .register_linked(
                        "test.noop",
                        "1",
                        UpdateMode::Replayable,
                        Arc::new(PanickingDrop)
                    )
                    .is_err()
            );
            assert!(
                builder
                    .register_factory(rsi_meta::ResolvedFactory::native(
                        "bad",
                        "invalid",
                        UpdateMode::Replayable,
                        Arc::new(PanickingDrop),
                    ))
                    .is_err()
            );
            drop(builder.build().unwrap());
        })
        .is_ok()
    );
}

#[test]
fn edit_preview_keeps_each_requested_include_even_when_destinations_match() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root.toml");
    std::fs::create_dir(dir.path().join("nested")).unwrap();
    std::fs::write(&root, "broken").unwrap();
    std::fs::write(dir.path().join("dep.toml"), "format = 1\n").unwrap();
    // Joining a relative ".." to a verbatim Windows parent normalizes it
    // before the reader sees the request. Supply the alias as an absolute path.
    let alias = dir.path().join("nested").join("..").join("dep.toml");
    let proposed = format!(
        "format=1\n[[steps]]\nkind='include'\npath='dep.toml'\n[[steps]]\nkind='include'\npath='{}'\n",
        alias.display()
    );
    let host = HostBuilder::without_paths("inputs").build().unwrap();
    let preview = host.preview_file_edit(&root, proposed.as_bytes()).unwrap();
    assert!(preview.previous.is_none());
    assert_eq!(preview.sources.len(), 3);
    assert!(
        preview
            .sources
            .iter()
            .any(|source| source.requested == alias)
    );
    assert!(host.edit_includes_unchanged(&root, &preview));
    std::fs::write(&root, "format=1").unwrap();
    assert!(host.edit_includes_unchanged(&root, &preview));
    std::fs::write(dir.path().join("dep.toml"), "format = 1 # changed").unwrap();
    assert!(!host.edit_includes_unchanged(&root, &preview));
}

#[test]
fn edit_preview_resolves_the_frozen_catalog_and_can_repair_invalid_source_without_prepare() {
    #[derive(Debug)]
    struct NeverPrepare;
    #[async_trait]
    impl PluginFactory for NeverPrepare {
        fn prepare(&self, _: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
            panic!("pure preview cannot prepare a factory")
        }
        async fn activate(&self, _: ActivationPlan) -> rsi_meta::Result<()> {
            panic!("pure preview cannot activate")
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("root.toml");
    let before = b"format = 1\n";
    let after = b"format = 1\n[[steps]]\nkind = 'plugin'\nid = 'leaf'\nplugin = 'test.preview'\n[steps.config]\nsecret = 'do-not-print'\n";
    std::fs::write(&path, before).unwrap();
    let mut builder = HostBuilder::without_paths("edit-preview");
    builder
        .register_linked(
            "test.preview",
            "exact-revision",
            UpdateMode::Replayable,
            Arc::new(NeverPrepare),
        )
        .unwrap();
    let host = builder.build().unwrap();
    let preview = host.preview_file_edit(&path, after).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let current = host.snapshot_file(&path).unwrap();
    assert_eq!(preview.previous.as_ref(), Some(&current));
    assert!(current.nodes().is_empty());
    assert_eq!(preview.proposed.nodes()[0].id(), "leaf");
    assert_eq!(preview.changes.as_ref().unwrap()[0].id, "leaf");
    assert_eq!(preview.leaves[0].plugin_id, "test.preview");
    assert!(
        matches!(&preview.leaves[0].identity,rsi_meta::FactoryIdentity::Linked { revision, .. } if revision.as_ref() == "exact-revision")
    );
    assert_eq!(preview.sources.len(), 1);
    assert_eq!(preview.sources[0].path, path.canonicalize().unwrap());
    assert!(!format!("{preview:?}").contains("do-not-print"));
    std::fs::write(&path, after).unwrap();
    assert_eq!(
        preview.proposed.source_digest(),
        host.preview_file(&path).unwrap().source_digest
    );
    std::fs::write(&path, "invalid existing source").unwrap();
    let repair = host.preview_file_edit(&path, after).unwrap();
    assert!(repair.previous.is_none() && repair.changes.is_none());
    let unknown = String::from_utf8(after.to_vec())
        .unwrap()
        .replace("test.preview", "unknown");
    assert!(host.preview_file_edit(&path, unknown.as_bytes()).is_err());
    std::fs::write(&path, &unknown).unwrap();
    assert!(host.snapshot_file(&path).is_err());
    std::fs::write(
        &path,
        unknown.replace("id = 'leaf'", "id = 'leaf'\nenabled = false"),
    )
    .unwrap();
    assert!(!host.snapshot_file(&path).unwrap().nodes()[0].enabled());
}

#[tokio::test]
async fn prepared_edit_rejects_plugin_configuration_without_activation_or_source_writes() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Debug)]
    struct Validate(Arc<AtomicUsize>);
    #[async_trait]
    impl PluginFactory for Validate {
        fn prepare(&self, value: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
            self.0.fetch_add(1, Ordering::SeqCst);
            if value.get("valid") != Some(&Value::Bool(true)) {
                return Err(MetaError::InvalidInput(
                    "fixture rejected configuration".into(),
                ));
            }
            Ok(PreparedActivation::new(value.clone()))
        }
        async fn activate(&self, _: ActivationPlan) -> rsi_meta::Result<()> {
            panic!("review must never activate a plugin")
        }
    }
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("root.toml");
    let original = b"format=1\n";
    std::fs::write(&path, original).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut builder = HostBuilder::without_paths("prepared-edit");
    builder
        .register_linked(
            "test.validate",
            "1",
            UpdateMode::Replayable,
            Arc::new(Validate(calls.clone())),
        )
        .unwrap();
    let host = builder.build().unwrap();
    let runtime = rsi_meta::Runtime::new(rsi_meta::RuntimeLimits::default()).unwrap();
    let proposed = "format=1\n[[steps]]\nkind='plugin'\nid='leaf'\nplugin='test.validate'\n[steps.config]\nvalid=true\nsecret='fixture-secret'\n";
    let pure = host.preview_file_edit(&path, proposed.as_bytes()).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let prepared = host
        .prepare_file_edit(&runtime, &path, proposed.as_bytes())
        .unwrap();
    assert_eq!(prepared, pure);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(!format!("{prepared:?}").contains("fixture-secret"));
    let invalid = proposed.replace("valid=true", "valid=false");
    assert!(host.preview_file_edit(&path, invalid.as_bytes()).is_ok());
    assert!(
        host.prepare_file_edit(&runtime, &path, invalid.as_bytes())
            .is_err()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert!(matches!(
        runtime.shutdown().await,
        rsi_meta::ShutdownOutcome::Complete(_)
    ));
}
