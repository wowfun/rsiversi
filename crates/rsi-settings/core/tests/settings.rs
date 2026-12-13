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
    conflicts: std::sync::atomic::AtomicUsize,
    attempts: std::sync::atomic::AtomicUsize,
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
        use std::sync::atomic::Ordering;
        self.attempts.fetch_add(1, Ordering::SeqCst);
        if self
            .conflicts
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err(SettingsError::ConcurrentDocumentChange);
        }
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
        let supply = plan
            .context()
            .provide_local::<SettingsProviderContract>(provider)?;
        plan.defer(
            "withdraw pausing Settings provider",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    Ok(())
                })
            }),
        )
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
        let supply = plan
            .context()
            .provide_local::<SettingsProviderContract>(provider)?;
        plan.defer(
            "withdraw panicking Settings provider",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    Ok(())
                })
            }),
        )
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

#[tokio::test]
async fn merge_revision_cas_and_lease_staleness_are_one_contract() {
    let runtime = Runtime::default();
    let provider = runtime
        .root()
        .apply(
            linked(
                "rsi.settings.memory",
                Arc::new(MemorySettingsProviderFactory::new(json!({
                    "agent": {"model":"stored", "nested":{"user":true}}
                }))),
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
    let registration = settings
        .register(SettingsSpec {
            namespace: "agent".into(),
            defaults: json!({"model":"default", "nested":{"default":true}, "list":[1]}),
            base: json!({"nested":{"base":true}, "list":[2]}),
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
        })
        .unwrap();
    assert_eq!(
        *registration.scope.get().unwrap().value,
        json!({
            "model":"stored",
            "nested":{"default":true,"base":true,"user":true},
            "list":[2]
        })
    );
    assert_eq!(registration.scope.wait_for_revision(None).await.unwrap(), 0);
    let before = registration.scope.get().unwrap();
    let mut change = registration.scope.wait_for_revision(Some(0));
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
    assert_eq!(change.await.unwrap(), updated.revision);
    assert_eq!(
        projected.wait_for_revision(Some(0)).await.unwrap(),
        updated.revision
    );
    assert_eq!(projected.get().unwrap(), updated);
    assert_eq!(
        projected.user_value(Some("list")).await.unwrap(),
        (updated.version(), None)
    );
    assert_eq!(
        projected.user_value(Some("model")).await.unwrap(),
        (updated.version(), Some(json!("next")))
    );
    assert_eq!(
        projected.user_value(None).await.unwrap(),
        (updated.version(), Some(json!({"model":"next"})))
    );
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
    let mut retirement = projected.wait_for_revision(Some(updated.revision));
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

#[tokio::test]
async fn a_commit_during_retirement_updates_the_next_registrations_cas_source() {
    let runtime = Runtime::default();
    let pausing = Arc::new(PausingProvider::default());
    runtime
        .root()
        .apply(
            linked(
                "provider",
                Arc::new(PausingProviderFactory(pausing.clone())),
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
    let runtime = Runtime::default();
    let provider = runtime
        .root()
        .apply(
            linked(
                "rsi.settings.memory",
                Arc::new(MemorySettingsProviderFactory::new(json!({}))),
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
    let description = access.describe("test-00").await.unwrap();
    assert_eq!(description.defaults, spec().defaults);
    assert_eq!(description.metadata, spec().metadata);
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
async fn migration_reserves_registration_and_converges_after_waiter_loss() {
    let runtime = Runtime::default();
    let provider = Arc::new(PausingProvider::default());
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
    let registry = runtime.root().lookup_local::<SettingsContract>().unwrap();
    let migrating = registry.clone();
    let task = tokio::spawn(async move {
        migrating
            .register_migrating(
                spec(),
                Arc::new(rsi_settings_protocol::MigrateWith(|_: Option<&Value>| {
                    Ok(Some(json!({"model":"migrated"})))
                })),
            )
            .await
    });
    provider.committed.notified().await;
    assert!(matches!(
        registry.register(spec()),
        Err(SettingsError::DuplicateNamespace(_))
    ));
    assert!(matches!(
        registry.scope("agent"),
        Err(SettingsError::UnknownNamespace(_))
    ));
    task.abort();
    let _ = task.await;
    provider.release.notify_one();
    let replacement = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            match registry.register(spec()) {
                Ok(value) => break value,
                Err(SettingsError::DuplicateNamespace(_)) => tokio::task::yield_now().await,
                Err(error) => panic!("{error}"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(replacement.scope.get().unwrap().value["model"], "migrated");
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn migration_reloads_competing_host_values_without_overwriting_unrelated_scopes() {
    for already_migrated in [false, true] {
        let runtime = Runtime::default();
        let provider = Arc::new(PausingProvider::default());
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
        let registry = runtime.root().lookup_local::<SettingsContract>().unwrap();
        let mut other = spec();
        other.namespace = "other".into();
        let other = registry.register(other).unwrap();
        let before = other.scope.get().unwrap();
        // Another Host writes after this registry's activation-time load.
        provider.document.lock().unwrap().insert(
            "agent".into(),
            json!({"model":"external","migrated":already_migrated})
                .try_into()
                .unwrap(),
        );
        provider.document.lock().unwrap().insert(
            "other".into(),
            json!({"model":"foreign"}).try_into().unwrap(),
        );
        provider.release.notify_one();
        let validated = Arc::new(Mutex::new(Vec::new()));
        let mut migration_spec = spec();
        let owner_validator = migration_spec.validator;
        let seen = validated.clone();
        migration_spec.validator = Arc::new(ValidateWith(move |value: &Value| {
            seen.lock().unwrap().push(value["model"].clone());
            owner_validator.validate(value)
        }));
        let registration = registry
            .register_migrating(
                migration_spec,
                Arc::new(rsi_settings_protocol::MigrateWith(|raw: Option<&Value>| {
                    let mut value = raw.cloned().unwrap_or_else(|| json!({"model":"default"}));
                    value["migrated"] = json!(true);
                    Ok(Some(value))
                })),
            )
            .await
            .unwrap();
        assert_eq!(
            *registration.scope.get().unwrap().value,
            json!({"model":"external","migrated":true})
        );
        assert_eq!(other.scope.get().unwrap(), before);
        assert_eq!(
            *validated.lock().unwrap(),
            [json!("default"), json!("external")]
        );
        assert_eq!(
            provider.document.lock().unwrap()["other"],
            json!({"model":"foreign"}).try_into().unwrap()
        );
        assert_eq!(
            provider.attempts.load(std::sync::atomic::Ordering::SeqCst),
            if already_migrated { 1 } else { 2 }
        );
        assert!(runtime.shutdown().await.is_clean());
    }
}

#[tokio::test]
async fn migration_conflict_retry_is_bounded_and_never_publishes_a_partial_namespace() {
    let runtime = Runtime::default();
    let provider = Arc::new(PausingProvider::default());
    provider
        .conflicts
        .store(100, std::sync::atomic::Ordering::SeqCst);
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
    let registry = runtime.root().lookup_local::<SettingsContract>().unwrap();
    let result = registry
        .register_migrating(
            spec(),
            Arc::new(rsi_settings_protocol::MigrateWith(|_: Option<&Value>| {
                Ok(Some(json!({"model":"migrated"})))
            })),
        )
        .await;
    assert!(matches!(
        result,
        Err(SettingsError::ConcurrentDocumentChange)
    ));
    assert_eq!(
        provider.attempts.load(std::sync::atomic::Ordering::SeqCst),
        3
    );
    assert!(matches!(
        registry.scope("agent"),
        Err(SettingsError::UnknownNamespace(_))
    ));
    assert!(provider.document.lock().unwrap().is_empty());
    registry.register(spec()).unwrap();
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn migration_validates_before_write_and_read_only_never_publishes_partial_state() {
    let runtime = Runtime::default();
    let provider = Arc::new(PausingProvider {
        read_only: true,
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
    let registry = runtime.root().lookup_local::<SettingsContract>().unwrap();
    let bad = registry
        .register_migrating(
            spec(),
            Arc::new(rsi_settings_protocol::MigrateWith(|_: Option<&Value>| {
                Ok(Some(json!({"model":false})))
            })),
        )
        .await;
    assert!(matches!(bad, Err(SettingsError::InvalidInput(_))));
    let readonly = registry
        .register_migrating(
            spec(),
            Arc::new(rsi_settings_protocol::MigrateWith(|_: Option<&Value>| {
                Ok(Some(json!({"model":"new"})))
            })),
        )
        .await;
    assert!(matches!(readonly, Err(SettingsError::ReadOnly)));
    assert!(matches!(
        registry.scope("agent"),
        Err(SettingsError::UnknownNamespace(_))
    ));
    assert!(provider.document.lock().unwrap().is_empty());
    let unchanged = registry
        .register_migrating(
            spec(),
            Arc::new(rsi_settings_protocol::MigrateWith(|raw: Option<&Value>| {
                Ok(raw.cloned())
            })),
        )
        .await
        .unwrap();
    assert_eq!(unchanged.scope.get().unwrap().value["model"], "default");
    assert!(runtime.shutdown().await.is_clean());
}
