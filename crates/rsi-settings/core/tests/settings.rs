use async_trait::async_trait;
use rsi_meta::{
    ActivationPlan, ConfigValue, PluginFactory, PreparedActivation, ResolvedFactory, Runtime,
    UpdateMode,
};
use rsi_settings::SettingsFactory;
use rsi_settings_protocol::{
    Result as SettingsResult, SettingsContract, SettingsDocument, SettingsError, SettingsProvider,
    SettingsProviderContract, SettingsSection, SettingsSpec, ValidateWith,
};
use rsi_settings_testkit::MemorySettingsProviderFactory;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

#[derive(Debug, Default)]
struct PausingProvider {
    read_only: bool,
    document: Mutex<SettingsDocument>,
    committed: Notify,
    release: Notify,
}

#[async_trait]
impl SettingsProvider for PausingProvider {
    fn writable(&self) -> bool {
        !self.read_only
    }

    async fn load(&self) -> SettingsResult<SettingsDocument> {
        Ok(self.document.lock().unwrap().clone())
    }

    async fn compare_and_set(
        &self,
        namespace: &str,
        expected: Option<SettingsSection>,
        replacement: Option<SettingsSection>,
    ) -> SettingsResult<()> {
        {
            let mut document = self.document.lock().unwrap();
            if document.get(namespace) != expected.as_ref() {
                return Err(SettingsError::ConcurrentDocumentChange);
            }
            match replacement {
                Some(value) => {
                    document.insert(namespace.to_owned(), value);
                }
                None => {
                    document.remove(namespace);
                }
            }
        }
        self.committed.notify_one();
        self.release.notified().await;
        Ok(())
    }
}

#[derive(Debug)]
struct PausingProviderFactory(Arc<PausingProvider>);

#[async_trait]
impl PluginFactory for PausingProviderFactory {
    fn prepare(&self, _desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(Value::Null))
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let provider: Arc<dyn SettingsProvider> = self.0.clone();
        plan.provide_local::<SettingsProviderContract>(provider)
    }
}

#[derive(Debug, Default)]
struct PanickingProvider;

#[async_trait]
impl SettingsProvider for PanickingProvider {
    fn writable(&self) -> bool {
        true
    }

    async fn load(&self) -> SettingsResult<SettingsDocument> {
        Ok(SettingsDocument::new())
    }

    async fn compare_and_set(
        &self,
        _namespace: &str,
        _expected: Option<SettingsSection>,
        _replacement: Option<SettingsSection>,
    ) -> SettingsResult<()> {
        panic!("fixture provider panic")
    }
}

#[derive(Debug)]
struct PanickingProviderFactory;

#[async_trait]
impl PluginFactory for PanickingProviderFactory {
    fn prepare(&self, _desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(Value::Null))
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let provider: Arc<dyn SettingsProvider> = Arc::new(PanickingProvider);
        plan.provide_local::<SettingsProviderContract>(provider)
    }
}

fn spec() -> SettingsSpec {
    SettingsSpec {
        namespace: "agent".into(),
        defaults: json!({"model":"default"}),
        base: json!({}),
        metadata: rsi_settings_protocol::SettingsMetadata {
            schema: serde_json::json!({"type":"object"}),
            applies: rsi_settings_protocol::SettingsApply::Live,
            description: "Fixture values apply live".into(),
            sensitive_fields: vec![],
        },
        validator: Arc::new(ValidateWith(|value: &Value| {
            value
                .get("model")
                .and_then(Value::as_str)
                .map(|_| ())
                .ok_or_else(|| SettingsError::InvalidInput("model is required".into()))
        })),
    }
}

fn linked(id: &str, factory: Arc<dyn rsi_meta::PluginFactory>) -> ResolvedFactory {
    ResolvedFactory::linked(id, "test", UpdateMode::Replayable, factory)
}

async fn memory_runtime(
    document: Value,
) -> (Runtime, rsi_meta::FiberHandle, rsi_meta::FiberHandle) {
    let runtime = Runtime::default();
    let provider = runtime
        .root()
        .apply(
            linked(
                "rsi.settings.memory",
                Arc::new(MemorySettingsProviderFactory::new(document)),
            ),
            Value::Null,
        )
        .await
        .unwrap();
    let service = runtime
        .root()
        .apply(
            linked("rsi.settings", Arc::new(SettingsFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    (runtime, provider, service)
}

async fn assert_user_projection(
    projected: &dyn rsi_settings_protocol::SettingsScope,
    updated: &rsi_settings_protocol::SettingsSnapshot,
) {
    for (field, expected) in [
        (Some("list"), None),
        (Some("model"), Some(json!("next"))),
        (None, Some(json!({"model":"next"}))),
    ] {
        assert_eq!(
            projected.user_value(field).await.unwrap(),
            (updated.version(), expected)
        );
    }
}

#[tokio::test]
async fn empty_object_edits_reuse_inherited_sections_without_skipping_validation() {
    let (runtime, _, _) = memory_runtime(json!({})).await;
    let settings = runtime.root().lookup_local::<SettingsContract>().unwrap();
    for (defaults, base) in [
        (json!({"model":"inherited"}), json!({})),
        (json!({}), json!({"model":"inherited"})),
        (json!(false), json!({"model":"inherited"})),
    ] {
        let registration = settings
            .register(SettingsSpec {
                defaults,
                base,
                ..spec()
            })
            .unwrap();
        let before = registration.scope.get().unwrap();
        let after = registration.scope.replace(0, json!({})).await.unwrap();
        assert_eq!(after.revision, 1);
        assert_eq!(after.value["model"], "inherited");
        assert!(std::ptr::eq(
            &raw const *before.value,
            &raw const *after.value
        ));
        assert!(matches!(
            registration.scope.replace(1, json!([])).await,
            Err(SettingsError::InvalidInput(_))
        ));
        assert_eq!(registration.scope.get().unwrap(), after);
    }
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn a_flag_watch_detects_a_disable_even_when_observers_coalesce_edits() {
    let (runtime, _, _) = memory_runtime(json!({})).await;
    let settings = runtime.root().lookup_local::<SettingsContract>().unwrap();
    let registration = settings.register(spec()).unwrap();
    let scope = &registration.scope;
    let mut first = scope.watch_flag("enabled").unwrap();
    assert!(!*first.borrow());
    scope
        .replace(0, json!({"enabled":true, "other":true}))
        .await
        .unwrap();
    assert!(*first.borrow_and_update());
    let second = settings
        .scope("agent")
        .unwrap()
        .watch_flag("enabled")
        .unwrap();
    let other = scope.watch_flag("other").unwrap();
    assert!(scope.replace(1, json!({"model":0})).await.is_err());
    assert!(scope.clear(0).await.is_err());
    scope.replace(1, json!({"enabled":true})).await.unwrap();
    assert!(!first.has_changed().unwrap() && !second.has_changed().unwrap());
    assert!(other.has_changed().unwrap() && !*other.borrow());
    scope.clear(2).await.unwrap();
    scope.replace(3, json!({"enabled":true})).await.unwrap();
    assert!(first.has_changed().unwrap() && second.has_changed().unwrap());
    assert!(*first.borrow_and_update());
    assert!(!first.has_changed().unwrap());
    drop(registration);
    assert!(first.has_changed().is_err());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn metadata_is_shared_across_edits_and_bound_to_one_registration() {
    let (runtime, _, _) = memory_runtime(json!({})).await;
    let registry = runtime.root().lookup_local::<SettingsContract>().unwrap();
    let access = runtime
        .root()
        .lookup_local::<rsi_settings_protocol::SettingsAccessContract>()
        .unwrap();
    let registration = registry.register(spec()).unwrap();
    let before = access.describe("agent").await.unwrap();
    registration
        .scope
        .replace(0, json!({"model":"new"}))
        .await
        .unwrap();
    let after = access.describe("agent").await.unwrap();
    assert_ne!(before.value, after.value);
    assert!(Arc::ptr_eq(&before.metadata, &after.metadata));
    drop(registration);
    let mut next = spec();
    next.metadata.description = "New declaration".into();
    let _replacement = registry.register(next).unwrap();
    let fresh = access.describe("agent").await.unwrap();
    assert_eq!(fresh.metadata.description, "New declaration");
    assert_eq!(before.metadata.description, "Fixture values apply live");
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn empty_base_replaces_non_object_defaults() {
    let (runtime, _, _) = memory_runtime(json!({})).await;
    let settings = runtime.root().lookup_local::<SettingsContract>().unwrap();
    for defaults in [json!(false), json!([1])] {
        let registration = settings
            .register(SettingsSpec {
                defaults,
                validator: Arc::new(ValidateWith(|_: &Value| Ok(()))),
                ..spec()
            })
            .unwrap();
        assert_eq!(*registration.scope.get().unwrap().value, json!({}));
    }
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn section_limit_applies_to_the_final_merge_after_user_replacements() {
    let (runtime, _, _) = memory_runtime(json!({"agent":{"a":"short"}})).await;
    let settings = runtime.root().lookup_local::<SettingsContract>().unwrap();
    let half = "x".repeat(rsi_settings_protocol::MAXIMUM_SETTINGS_SECTION_BYTES / 2);
    let registration = settings
        .register(SettingsSpec {
            defaults: json!({"model":"inherited","a":half}),
            base: json!({"b":half}),
            ..spec()
        })
        .unwrap();
    let initial = registration.scope.get().unwrap();
    assert_eq!(initial.value["a"], "short");
    assert_eq!(initial.value["b"], half);
    assert!(matches!(
        registration.scope.replace(0, json!({})).await,
        Err(SettingsError::InvalidInput(_))
    ));
    assert_eq!(registration.scope.get().unwrap(), initial);
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn merge_revision_cas_and_lease_staleness_are_one_contract() {
    let (runtime, provider, service) = memory_runtime(json!({
        "agent": {"model":"stored", "nested":{"user":true}}
    }))
    .await;
    let settings = runtime.root().lookup_local::<SettingsContract>().unwrap();
    let registration = settings
        .register(SettingsSpec {
            defaults: json!({"model":"default", "nested":{"default":true}, "list":[1]}),
            base: json!({"nested":{"base":true}, "list":[2]}),
            ..spec()
        })
        .unwrap();
    let before = registration.scope.wait_for_change(None).await.unwrap();
    assert_eq!(
        *before.value,
        json!({
            "model":"stored",
            "nested":{"default":true,"base":true,"user":true},
            "list":[2]
        })
    );
    assert_eq!(before, registration.scope.get().unwrap());
    let mut change = registration.scope.wait_for_change(Some(0));
    tokio::select! { biased;
        result = &mut change => panic!("woke before commit: {result:?}"),
        () = std::future::ready(()) => {}
    }
    let updated = registration
        .scope
        .replace(0, json!({"model":"next"}))
        .await
        .unwrap();
    let projected = settings.scope("agent").unwrap();
    let published = projected.get().unwrap();
    assert!(std::ptr::eq(
        &raw const *updated.value,
        &raw const *published.value
    ));
    assert!(std::ptr::eq(
        before.scope_id.as_str(),
        updated.scope_id.as_str()
    ));
    let mut edited = published.value.into_value();
    edited["model"] = json!("local");
    assert_eq!(updated.value["model"], "next");
    assert_eq!(projected.get().unwrap().value["model"], "next");
    assert_eq!(before.value["model"], "stored");
    assert_eq!(before.revision, 0);
    let observed = change.await.unwrap();
    assert_eq!(observed, updated);
    assert!(std::ptr::eq(
        &raw const *observed.value,
        &raw const *updated.value
    ));
    assert_eq!(projected.wait_for_change(Some(0)).await.unwrap(), updated);
    assert_eq!(projected.get().unwrap(), updated);
    assert_user_projection(projected.as_ref(), &updated).await;
    assert!(settings.scope("unregistered").is_err());
    assert!(settings.scope("bad namespace").is_err());
    assert_eq!(updated.revision, 1);
    assert!(matches!(
        registration.scope.clear(0).await,
        Err(SettingsError::Conflict {
            expected: 0,
            actual: 1
        })
    ));
    let mut retirement = projected.wait_for_change(Some(updated.revision));
    tokio::select! { biased;
        result = &mut retirement => panic!("woke before retirement: {result:?}"),
        () = std::future::ready(()) => {}
    }
    drop(registration.lease);
    assert!(matches!(
        retirement.await,
        Err(SettingsError::StaleRegistration(_))
    ));
    assert!(projected.get().is_err());
    assert!(matches!(
        projected.user_value(Some("model")).await,
        Err(SettingsError::StaleRegistration(_))
    ));
    assert!(settings.scope("agent").is_err());
    assert!(matches!(
        registration.scope.get(),
        Err(SettingsError::StaleRegistration(namespace)) if namespace == "agent"
    ));

    assert!(service.dispose().await.is_clean());
    assert!(provider.dispose().await.is_clean());
    assert!(
        runtime
            .root()
            .lookup_local::<SettingsProviderContract>()
            .is_none()
    );
}

#[tokio::test]
async fn cancelling_a_caller_after_durable_commit_cannot_split_live_and_raw_state() {
    let runtime = Runtime::default();
    let pausing = Arc::new(PausingProvider::default());
    let provider = runtime
        .root()
        .apply(
            linked(
                "rsi.settings.pausing",
                Arc::new(PausingProviderFactory(pausing.clone())),
            ),
            Value::Null,
        )
        .await
        .unwrap();
    let service = runtime
        .root()
        .apply(
            linked("rsi.settings", Arc::new(SettingsFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let settings = runtime.root().lookup_local::<SettingsContract>().unwrap();
    let registration = settings.register(spec()).unwrap();
    let scope = registration.scope.clone();
    let write = tokio::spawn(async move { scope.replace(0, json!({"model":"committed"})).await });
    pausing.committed.notified().await;
    write.abort();
    pausing.release.notify_one();

    tokio::time::timeout(std::time::Duration::from_millis(250), async {
        loop {
            if registration.scope.get().unwrap().revision == 1 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("service-owned commit must publish live state");
    assert_eq!(
        *registration.scope.get().unwrap().value,
        json!({"model":"committed"})
    );

    drop(registration.lease);
    let replacement = settings.register(spec()).unwrap();
    assert_eq!(
        *replacement.scope.get().unwrap().value,
        json!({"model":"committed"})
    );
    drop(replacement);
    assert!(service.dispose().await.is_clean());
    assert!(provider.dispose().await.is_clean());
}

async fn pausing_runtime(read_only: bool) -> (Runtime, Arc<PausingProvider>) {
    let runtime = Runtime::default();
    let provider = Arc::new(PausingProvider {
        read_only,
        ..Default::default()
    });
    runtime
        .root()
        .apply(
            linked(
                "provider",
                Arc::new(PausingProviderFactory(provider.clone())),
            ),
            Value::Null,
        )
        .await
        .unwrap();
    runtime
        .root()
        .apply(linked("settings", Arc::new(SettingsFactory)), Value::Null)
        .await
        .unwrap();
    (runtime, provider)
}

#[test]
fn executor_shutdown_after_provider_commit_requires_reconciliation() {
    let executor = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
    };
    let owner = executor();
    let (runtime, provider) = owner.block_on(pausing_runtime(false));
    let settings = runtime.root().lookup_local::<SettingsContract>().unwrap();
    let registration = settings
        .register(SettingsSpec {
            defaults: json!({"model":"default","enabled":true,"other":true}),
            ..spec()
        })
        .unwrap();
    let mut active = registration.scope.watch_flag("enabled").unwrap();
    // End only the executor that owns the in-flight write, while the provider awaits release.
    executor().block_on(async {
        let mut write = registration.scope.replace(0, json!({"model":"committed"}));
        assert!(futures_util::poll!(&mut write).is_pending());
        provider.committed.notified().await;
    });
    assert!(active.has_changed().unwrap() && !*active.borrow_and_update());
    let late = registration.scope.watch_flag("enabled").unwrap();
    let new_flag = registration.scope.watch_flag("other").unwrap();
    assert!(!*late.borrow() && !*new_flag.borrow());
    assert!(matches!(
        registration.scope.get(),
        Err(SettingsError::RecoveryRequired(_))
    ));
    let access = runtime
        .root()
        .lookup_local::<rsi_settings_protocol::SettingsAccessContract>()
        .unwrap();
    owner.block_on(async {
        let recovered = access.read("agent").await.unwrap();
        assert_eq!(recovered.revision, 1);
        assert_eq!(recovered.value["model"], "committed");
        assert_eq!(registration.scope.get().unwrap(), recovered);
        assert!(active.has_changed().unwrap() && *active.borrow_and_update());
        assert!(late.has_changed().unwrap() && *late.borrow());
        assert!(new_flag.has_changed().unwrap() && *new_flag.borrow());
        provider.release.notify_one();
        registration
            .scope
            .replace(1, json!({"enabled": false}))
            .await
            .unwrap();
        assert!(active.has_changed().unwrap() && !*active.borrow_and_update());
        drop(registration);
        assert!(late.has_changed().is_err() && new_flag.has_changed().is_err());
        assert!(runtime.shutdown().await.is_clean());
    });
}

#[tokio::test]
async fn a_commit_during_retirement_updates_the_next_registrations_cas_source() {
    let (runtime, pausing) = pausing_runtime(false).await;
    let settings = runtime.root().lookup_local::<SettingsContract>().unwrap();
    let registration = settings.register(spec()).unwrap();
    let scope = registration.scope.clone();
    let write = tokio::spawn(async move { scope.replace(0, json!({"model":"committed"})).await });
    pausing.committed.notified().await;
    drop(registration);
    assert!(matches!(
        settings.register(spec()),
        Err(SettingsError::DuplicateNamespace(_))
    ));
    pausing.release.notify_one();
    write.await.unwrap().unwrap();
    let next = settings.register(spec()).unwrap();
    assert_eq!(
        *next.scope.get().unwrap().value,
        json!({"model":"committed"})
    );
    pausing.release.notify_one();
    next.scope
        .replace(0, json!({"model":"next"}))
        .await
        .unwrap();
    assert_eq!(
        pausing.document.lock().unwrap().get("agent").map(|v| &**v),
        Some(&json!({"model":"next"}))
    );
    drop(next);
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn panicking_provider_does_not_strand_retiring_namespace_ownership() {
    let runtime = Runtime::default();
    let provider = runtime
        .root()
        .apply(
            linked("rsi.settings.panicking", Arc::new(PanickingProviderFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let service = runtime
        .root()
        .apply(
            linked("rsi.settings", Arc::new(SettingsFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let settings = runtime.root().lookup_local::<SettingsContract>().unwrap();
    let registration = settings.register(spec()).unwrap();

    assert!(matches!(
        registration
            .scope
            .replace(0, json!({"model":"never-committed"}))
            .await,
        Err(SettingsError::OutcomeUnknown(_))
    ));
    drop(registration);
    assert!(matches!(
        settings.register(spec()),
        Err(SettingsError::RecoveryRequired(_))
    ));
    let access = runtime
        .root()
        .lookup_local::<rsi_settings_protocol::SettingsAccessContract>()
        .unwrap();
    assert!(matches!(
        access.read("agent").await,
        Err(SettingsError::UnknownNamespace(_))
    ));
    let replacement = settings
        .register(spec())
        .expect("provider panic cleanup must release retiring ownership");

    drop(replacement);
    drop(settings);
    assert!(service.dispose().await.is_clean());
    assert!(provider.dispose().await.is_clean());
}

#[tokio::test]
async fn client_projection_fences_recreated_namespaces_even_when_the_revision_repeats() {
    use rsi_settings_protocol::SettingsAccessContract;
    let (runtime, provider, service) = memory_runtime(json!({})).await;
    let registry = runtime.root().lookup_local::<SettingsContract>().unwrap();
    let access = runtime
        .root()
        .lookup_local::<SettingsAccessContract>()
        .unwrap();
    assert!(matches!(
        access.read("client").await,
        Err(SettingsError::UnknownNamespace(_))
    ));
    let first = registry.register(client_spec()).unwrap();
    let before = access.read("client").await.unwrap();
    let updated = access
        .replace("client", &before.version(), json!({"count":2}))
        .await
        .unwrap();
    assert_eq!(updated.scope_id, before.scope_id);
    assert_eq!(updated.revision, 1);
    assert!(matches!(
        access.clear("client", &before.version()).await,
        Err(SettingsError::Conflict {
            expected: 0,
            actual: 1
        })
    ));
    drop(first.lease);
    assert!(matches!(
        access.read("client").await,
        Err(SettingsError::UnknownNamespace(_))
    ));
    let second = registry.register(client_spec()).unwrap();
    let replacement = access.read("client").await.unwrap();
    assert_eq!(replacement.revision, 0);
    assert_ne!(replacement.scope_id, before.scope_id);
    assert!(matches!(
        access
            .replace("client", &before.version(), json!({"count":9}))
            .await,
        Err(SettingsError::StaleRegistration(_))
    ));
    assert_eq!(
        *access.read("client").await.unwrap().value,
        json!({"count":2})
    );
    assert!(
        access
            .replace("client", &replacement.version(), json!({"count":"bad"}))
            .await
            .is_err()
    );
    assert_eq!(access.read("client").await.unwrap(), replacement);
    drop(second.lease);
    assert!(service.dispose().await.is_clean());
    let restarted = runtime
        .root()
        .apply(
            linked("rsi.settings.restarted", Arc::new(SettingsFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let registration = runtime
        .root()
        .lookup_local::<SettingsContract>()
        .unwrap()
        .register(client_spec())
        .unwrap();
    let access = runtime
        .root()
        .lookup_local::<SettingsAccessContract>()
        .unwrap();
    assert_ne!(
        access.read("client").await.unwrap().scope_id,
        replacement.scope_id
    );
    assert!(matches!(
        access.clear("client", &replacement.version()).await,
        Err(SettingsError::StaleRegistration(_))
    ));
    drop(registration.lease);
    assert!(restarted.dispose().await.is_clean());
    assert!(provider.dispose().await.is_clean());
}

fn client_spec() -> SettingsSpec {
    SettingsSpec {
        namespace: "client".into(),
        defaults: json!({"count":1}),
        base: json!({}),
        metadata: rsi_settings_protocol::SettingsMetadata {
            schema: serde_json::json!({"type":"object"}),
            applies: rsi_settings_protocol::SettingsApply::Live,
            description: "Fixture values apply live".into(),
            sensitive_fields: vec![],
        },
        validator: Arc::new(ValidateWith(|value: &Value| {
            if value["count"].is_u64() {
                Ok(())
            } else {
                Err(SettingsError::InvalidInput("count must be unsigned".into()))
            }
        })),
    }
}

#[tokio::test]
async fn discovery_is_bounded_to_active_names_and_registration_metadata() {
    let runtime = Runtime::default();
    runtime
        .root()
        .apply(
            linked(
                "memory",
                Arc::new(MemorySettingsProviderFactory::new(
                    json!({"unregistered":{"not_a_namespace":true}}),
                )),
            ),
            Value::Null,
        )
        .await
        .unwrap();
    runtime
        .root()
        .apply(linked("settings", Arc::new(SettingsFactory)), Value::Null)
        .await
        .unwrap();
    let registry = runtime.root().lookup_local::<SettingsContract>().unwrap();
    let access = runtime
        .root()
        .lookup_local::<rsi_settings_protocol::SettingsAccessContract>()
        .unwrap();
    assert!(access.list(None, 64).await.unwrap().namespaces.is_empty());
    let mut leases = Vec::new();
    for index in (0..70).rev() {
        let mut entry = spec();
        entry.namespace = format!("test-{index:02}");
        leases.push(registry.register(entry).unwrap());
    }
    let mut private = spec();
    private.namespace = "test-63-private".into();
    let _hidden = registry.register_private(private).unwrap();
    let first = access.list(None, 64).await.unwrap();
    assert_eq!(first.namespaces.len(), 64);
    assert_eq!(first.namespaces[0], "test-00");
    assert_eq!(first.next.as_deref(), Some("test-63"));
    let last = access.list(first.next.as_deref(), 64).await.unwrap();
    assert_eq!(
        last.namespaces,
        (64..70)
            .map(|index| format!("test-{index:02}"))
            .collect::<Vec<_>>()
    );
    assert!(last.next.is_none());
    let tail = access.list(Some("test-62"), 7).await.unwrap();
    assert_eq!(tail.namespaces.len(), 7);
    assert!(tail.next.is_none());
    assert_eq!(access.list(Some("test-63-other"), 64).await.unwrap(), last);
    let description = access.describe("test-00").await.unwrap();
    assert_eq!(*description.value, spec().defaults);
    assert_eq!(*description.metadata, spec().metadata);
    assert!(description.writable);
    assert_eq!(description.version.revision, 0);
    drop(leases.pop().unwrap());
    assert!(matches!(
        access.describe("test-00").await,
        Err(SettingsError::UnknownNamespace(_))
    ));
    assert_eq!(access.list(None, 1).await.unwrap().namespaces, ["test-01"]);
    let mut entry = spec();
    entry.namespace = "test-00".into();
    let replacement = registry.register(entry).unwrap();
    assert_ne!(
        access.describe("test-00").await.unwrap().version.scope_id,
        description.version.scope_id
    );
    let mut bad = spec();
    bad.metadata.schema = json!("invalid schema");
    assert!(registry.register(bad).is_err());
    assert!(access.describe("agent").await.is_err());
    assert!(access.describe("unregistered").await.is_err());
    drop(replacement);
    drop(leases);
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn descriptions_report_read_only_and_hide_retiring_registrations() {
    for read_only in [true, false] {
        let (runtime, provider) = pausing_runtime(read_only).await;
        let registry = runtime.root().lookup_local::<SettingsContract>().unwrap();
        let access = runtime
            .root()
            .lookup_local::<rsi_settings_protocol::SettingsAccessContract>()
            .unwrap();
        let registration = registry.register(spec()).unwrap();
        let description = access.describe("agent").await.unwrap();
        assert_eq!(description.writable, !read_only);
        let scope = registration.scope.clone();
        if read_only {
            assert!(matches!(
                scope.replace(0, json!({"model":"changed"})).await,
                Err(SettingsError::ReadOnly)
            ));
            assert!(provider.document.lock().unwrap().is_empty());
            drop(registration);
        } else {
            let write =
                tokio::spawn(async move { scope.replace(0, json!({"model":"changed"})).await });
            provider.committed.notified().await;
            drop(registration);
            assert!(access.list(None, 64).await.unwrap().namespaces.is_empty());
            assert!(matches!(
                access.describe("agent").await,
                Err(SettingsError::UnknownNamespace(_))
            ));
            assert!(matches!(
                registry.register(spec()),
                Err(SettingsError::DuplicateNamespace(_))
            ));
            provider.release.notify_one();
            write.await.unwrap().unwrap();
            let replacement = registry.register(spec()).unwrap();
            assert_ne!(
                access.describe("agent").await.unwrap().version.scope_id,
                description.version.scope_id
            );
            drop(replacement);
        }
        assert!(runtime.shutdown().await.is_clean());
    }
}

#[tokio::test]
async fn private_settings_keep_owner_cas_without_a_second_public_route() {
    let (runtime, _provider, _settings) = memory_runtime(json!({})).await;
    let root = runtime.root();
    let registry = root.lookup_local::<SettingsContract>().unwrap();
    let access = root
        .lookup_local::<rsi_settings_protocol::SettingsAccessContract>()
        .unwrap();
    let registration = registry.register_private(spec()).unwrap();
    let saved = registration
        .scope
        .replace(0, json!({"model":"private"}))
        .await
        .unwrap();
    assert_eq!(registry.scope("agent").unwrap().get().unwrap(), saved);
    assert!(access.list(None, 1).await.unwrap().namespaces.is_empty());
    assert!(matches!(
        access.describe("agent").await,
        Err(SettingsError::UnknownNamespace(_))
    ));
    assert!(matches!(
        access.read("agent").await,
        Err(SettingsError::UnknownNamespace(_))
    ));
    assert!(matches!(
        access.observe("agent").await,
        Err(SettingsError::UnknownNamespace(_))
    ));
    assert!(matches!(
        access.clear("agent", &saved.version()).await,
        Err(SettingsError::UnknownNamespace(_))
    ));
    assert_eq!(registration.scope.get().unwrap(), saved);
}
