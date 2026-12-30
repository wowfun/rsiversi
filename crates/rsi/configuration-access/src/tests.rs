use super::*;
use rsi_api_protocol::{
    ApiDispatchContract, ApiOutput, ApiRegistrarContract, ByteBudget, DeviceAuthentication,
    EndpointId,
};
use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
use rsi_settings_protocol::{SettingsContract, SettingsMetadata, SettingsSpec, ValidateWith};
use rsi_storage::StorageError;
use rsi_storage_testkit::{BackendFactory, MemoryBackend};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

#[derive(Debug)]
struct TestDomain {
    id: String,
    backend: Arc<MemoryBackend>,
}
impl TestDomain {
    fn new(id: &str) -> Arc<Self> {
        Arc::new(Self {
            id: id.into(),
            backend: Arc::default(),
        })
    }
    async fn open(&self, runtime: &Runtime) -> std::result::Result<Domain, StorageError> {
        if runtime
            .root()
            .lookup_local::<rsi_storage::StorageHubContract>()
            .unwrap()
            .resolve(&self.id)
            .is_err()
        {
            let plugin = runtime
                .root()
                .apply(
                    ResolvedFactory::linked(
                        self.id.as_str(),
                        "test",
                        UpdateMode::Replayable,
                        Arc::new(BackendFactory::new(&self.id, self.backend.clone())),
                    ),
                    Value::Null,
                )
                .await
                .unwrap();
            assert_eq!(plugin.snapshot().state, rsi_meta::FiberState::Active);
        }
        runtime
            .root()
            .lookup_local::<DomainFacilityContract>()
            .unwrap()
            .open(
                DomainSpec {
                    id: self.id.clone(),
                    backend: self.id.clone(),
                    version: STORAGE_VERSION,
                    maximum_records: 1,
                    maximum_bytes: 64 * 1024,
                    ..DomainSpec::default()
                },
                Schema::default().global::<Document>().unwrap(),
            )
            .await
    }
}
async fn settings() -> Runtime {
    let runtime = Runtime::default();
    for (name, factory) in [
        (
            "provider",
            Arc::new(rsi_settings_testkit::MemorySettingsProviderFactory::new(
                json!({}),
            )) as Arc<dyn PluginFactory>,
        ),
        ("settings", Arc::new(rsi_settings::SettingsFactory)),
        ("api", Arc::new(rsi_api::ApiFactory)),
        ("storage", Arc::new(rsi_storage::StorageFactory)),
        ("domains", Arc::new(rsi_storage_domain::DomainFactory)),
    ] {
        runtime
            .root()
            .apply(
                ResolvedFactory::linked(name, "1", UpdateMode::Replayable, factory),
                Value::Null,
            )
            .await
            .unwrap();
    }
    runtime
}
async fn owner(
    domain: Arc<TestDomain>,
    devices: Arc<rsi_api_auth::DeviceRegistry>,
    runtime: &Runtime,
) -> Arc<ConfigurationAccess> {
    ConfigurationAccess::open(
        "fixture-browser",
        Execution::native(tokio::runtime::Handle::current()),
        domain.open(runtime).await.unwrap(),
        devices,
        runtime
            .root()
            .lookup_local::<SettingsAccessContract>()
            .unwrap(),
    )
    .unwrap()
}
async fn devices(runtime: &Runtime) -> Arc<rsi_api_auth::DeviceRegistry> {
    runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "device-storage",
                "test",
                UpdateMode::Replayable,
                Arc::new(BackendFactory::new(
                    "devices",
                    Arc::new(MemoryBackend::default()),
                )),
            ),
            Value::Null,
        )
        .await
        .unwrap();
    Arc::new(
        rsi_api_auth::DeviceRegistry::open(
            Execution::native(tokio::runtime::Handle::current()),
            runtime
                .root()
                .lookup_local::<DomainFacilityContract>()
                .unwrap()
                .as_ref(),
            "devices",
            EndpointId::from_bytes([1; 16]),
        )
        .await
        .unwrap(),
    )
}
#[tokio::test]
async fn revocation_fences_admission_drains_existing_leases_and_survives_restart() {
    let runtime = settings().await;
    let devices = devices(&runtime).await;
    let registered = devices.register("remote").await.unwrap();
    let origin = CallOrigin::Device(devices.authenticate(&registered.token).unwrap());
    let domain = TestDomain::new("rsi.configuration.grants");
    let owner = owner(domain.clone(), devices.clone(), &runtime).await;
    assert!(matches!(owner.admit(&origin), Err(ApiError::Unauthorized)));
    assert!(matches!(
        owner.set_grant(&origin, registered.record.id.clone(), "0", true),
        Err(ApiError::Unauthorized)
    ));
    let first = owner
        .set_grant(&CallOrigin::Local, registered.record.id.clone(), "0", true)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(first.revision, "1");
    let waiting = owner.until_revoked(&origin).unwrap();
    let lease = owner.admit(&origin).unwrap();
    let waiter = owner
        .set_grant(&CallOrigin::Local, registered.record.id.clone(), "1", false)
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), waiting.cancelled())
        .await
        .unwrap();
    assert!(!owner.allowed(&origin).unwrap());
    assert!(matches!(
        owner.until_revoked(&origin),
        Err(ApiError::Unauthorized)
    ));
    assert!(matches!(owner.admit(&origin), Err(ApiError::Unauthorized)));
    assert_eq!(
        owner.snapshot().unwrap().revision,
        "1",
        "revocation must await retained mutations before commit"
    );
    drop(lease);
    assert_eq!(waiter.await.unwrap().revision, "2");
    owner.close().await;
    let reopened = ConfigurationAccess::open(
        "fixture-browser",
        Execution::native(tokio::runtime::Handle::current()),
        domain.open(&runtime).await.unwrap(),
        devices.clone(),
        runtime
            .root()
            .lookup_local::<SettingsAccessContract>()
            .unwrap(),
    )
    .unwrap();
    assert!(!reopened.allowed(&origin).unwrap());
    assert_eq!(reopened.snapshot().unwrap().revision, "2");
    reopened
        .set_grant(&CallOrigin::Local, registered.record.id, "2", true)
        .unwrap()
        .await
        .unwrap();
    assert!(waiting.is_cancelled());
    let next = reopened.until_revoked(&origin).unwrap();
    assert!(!next.is_cancelled());
    reopened.close().await;
    assert!(next.is_cancelled());
    devices.close().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn local_launch_reuses_only_a_live_registered_grant_at_the_observed_revision() {
    let runtime = settings().await;
    let devices = devices(&runtime).await;
    let registered = devices.register("browser").await.unwrap();
    let id = registered.record.id;
    let origin = CallOrigin::Device(devices.authenticate(&registered.token).unwrap());
    let domain = TestDomain::new("rsi.configuration.grants");
    let owner = owner(domain.clone(), devices.clone(), &runtime).await;
    let observed = owner.grant_revision().unwrap();
    owner
        .ensure_local_grant(id.clone(), observed)
        .await
        .unwrap();
    let revision = owner.grant_revision().unwrap();
    assert_eq!(revision, observed + 1);
    let grant = owner.until_revoked(&origin).unwrap();
    domain
        .backend
        .state
        .reject_write
        .store(true, Ordering::SeqCst);
    owner
        .ensure_local_grant(id.clone(), revision)
        .await
        .unwrap();
    assert_eq!(owner.grant_revision().unwrap(), revision);
    assert!(!grant.is_cancelled());
    assert!(matches!(
        owner.ensure_local_grant(id.clone(), observed).await,
        Err(ApiError::Invalid(_))
    ));
    domain
        .backend
        .state
        .reject_write
        .store(false, Ordering::SeqCst);
    let receipt = owner
        .set_grant(&CallOrigin::Local, id.clone(), &revision.to_string(), true)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(receipt.revision, (revision + 1).to_string());
    devices.revoke(&id).await.unwrap();
    assert!(matches!(
        owner.ensure_local_grant(id, revision + 1).await,
        Err(ApiError::Invalid(_))
    ));
    owner.close().await;
    devices.close().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn uncertain_grant_write_keeps_its_writer_and_failed_revoke_stays_closed() {
    let runtime = settings().await;
    let devices = devices(&runtime).await;
    let registered = devices.register("remote").await.unwrap();
    let origin = CallOrigin::Device(devices.authenticate(&registered.token).unwrap());
    let domain = TestDomain::new("rsi.configuration.grants");
    let owner = owner(domain.clone(), devices.clone(), &runtime).await;
    domain
        .backend
        .state
        .pause_write
        .store(true, Ordering::SeqCst);
    let waiter = owner
        .set_grant(&CallOrigin::Local, registered.record.id.clone(), "0", true)
        .unwrap();
    domain.backend.state.entered.notified().await;
    drop(waiter);
    assert!(!owner.allowed(&origin).unwrap());
    assert!(matches!(
        owner
            .ensure_local_grant(registered.record.id.clone(), 0)
            .await,
        Err(ApiError::Capacity)
    ));
    assert!(matches!(
        owner.set_grant(&CallOrigin::Local, registered.record.id.clone(), "0", true),
        Err(ApiError::Capacity)
    ));
    domain
        .backend
        .state
        .pause_write
        .store(false, Ordering::SeqCst);
    domain.backend.state.release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !owner.allowed(&origin).unwrap() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    domain
        .backend
        .state
        .reject_write
        .store(true, Ordering::SeqCst);
    assert!(matches!(
        owner
            .set_grant(&CallOrigin::Local, registered.record.id.clone(), "1", false)
            .unwrap()
            .await,
        Err(ApiError::Unavailable)
    ));
    assert!(!owner.allowed(&origin).unwrap());
    assert_eq!(
        owner.snapshot().unwrap().devices,
        vec![registered.record.id.clone()]
    );
    domain
        .backend
        .state
        .reject_write
        .store(false, Ordering::SeqCst);
    owner
        .ensure_local_grant(registered.record.id.clone(), 1)
        .await
        .unwrap();
    assert_eq!(owner.grant_revision().unwrap(), 2);
    assert!(owner.allowed(&origin).unwrap());
    let leases = (0..8)
        .map(|_| owner.admit(&origin).unwrap())
        .collect::<Vec<_>>();
    assert!(matches!(owner.admit(&origin), Err(ApiError::Capacity)));
    drop(leases);
    owner.close().await;
    devices.close().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "One observable lifecycle with shared setup and assertions"
)]
async fn existing_settings_wire_cannot_bypass_grants_or_change_preset_roots() {
    let runtime = settings().await;
    let devices = devices(&runtime).await;
    let registered = devices.register("remote").await.unwrap();
    let origin = CallOrigin::Device(devices.authenticate(&registered.token).unwrap());
    let owner = owner(
        TestDomain::new("rsi.configuration.grants"),
        devices.clone(),
        &runtime,
    )
    .await;
    let settings = runtime
        .root()
        .lookup_local::<SettingsAccessContract>()
        .unwrap();
    let registry = runtime.root().lookup_local::<SettingsContract>().unwrap();
    let mut scopes = Vec::new();
    for namespace in [
        "rsi.agent",
        "rsi.agent-presets",
        "rsi.auxiliary-models",
        "rsi.mcp",
        "rsi.other",
    ] {
        scopes.push(
            registry
                .register(SettingsSpec {
                    namespace: namespace.into(),
                    defaults: json!({"default":"standard","roots":[]}),
                    base: json!({}),
                    metadata: SettingsMetadata {
                        schema: json!({"type":"object"}),
                        applies: rsi_settings_protocol::SettingsApply::Live,
                        description: "fixture".into(),
                        sensitive_fields: vec![],
                    },
                    validator: Arc::new(ValidateWith(|_: &Value| Ok(()))),
                })
                .unwrap(),
        );
    }
    let api = rsi_settings_api::SettingsApi::register(
        runtime
            .root()
            .lookup_local::<ApiRegistrarContract>()
            .unwrap()
            .as_ref(),
        settings.clone(),
        owner.clone(),
    )
    .unwrap();
    let dispatch = runtime
        .root()
        .lookup_local::<ApiDispatchContract>()
        .unwrap();
    for granted in [false, true] {
        if granted {
            owner
                .set_grant(&CallOrigin::Local, registered.record.id.clone(), "0", true)
                .unwrap()
                .await
                .unwrap();
        }
        for (namespace, name, value, expected_allowed) in [
            ("rsi.agent", "replace", json!({"enabled":true}), granted),
            ("rsi.agent", "clear", Value::Null, granted),
            ("rsi.mcp", "replace", json!({}), false),
            (
                "rsi.auxiliary-models",
                "set_fields",
                json!({"generate_titles":false, "auto_review":{"model":"primary"}}),
                granted,
            ),
            (
                "rsi.auxiliary-models",
                "reset_fields",
                json!(["generate_titles", "auto_review"]),
                granted,
            ),
            (
                "rsi.agent-presets",
                "reset_fields",
                json!(["default", "roots"]),
                false,
            ),
            (
                "rsi.agent-presets",
                "replace",
                json!({"default":"another","roots":[]}),
                granted,
            ),
            (
                "rsi.agent-presets",
                "replace",
                json!({"default":"another","roots":[{"path":"/other"}]}),
                false,
            ),
            ("rsi.agent-presets", "clear", Value::Null, false),
            (
                "rsi.agent-presets",
                "set_fields",
                json!({"default":"another"}),
                granted,
            ),
            (
                "rsi.agent-presets",
                "set_fields",
                json!({"roots":[]}),
                false,
            ),
            ("rsi.agent-presets", "set_fields", json!({"other":1}), false),
            (
                "rsi.agent-presets",
                "grouped_fields",
                json!({"default":"another"}),
                false,
            ),
            ("rsi.other", "replace", json!({}), false),
        ] {
            let before = settings.read(namespace).await.unwrap();
            let mut input = json!({"namespace":namespace,"expected":before.version()});
            if name == "replace" {
                input["value"] = value;
            } else if matches!(name, "set_fields" | "reset_fields") {
                input["fields"] = value;
            } else if name == "grouped_fields" {
                input["parent"] = json!("roots");
                input["fields"] = value;
            }
            let input = ByteBudget::default()
                .encode(&input, 8 * 1024 * 1024)
                .unwrap();
            let result = dispatch
                .admit(
                    &match name {
                        "replace" => rsi_settings_api::Operation::Replace,
                        "clear" => rsi_settings_api::Operation::Clear,
                        "reset_fields" => rsi_settings_api::Operation::ResetFields,
                        "set_fields" | "grouped_fields" => rsi_settings_api::Operation::SetFields,
                        _ => unreachable!(),
                    }
                    .spec()
                    .call(),
                    origin.clone(),
                )
                .unwrap()
                .invoke(input)
                .await;
            if expected_allowed {
                assert!(
                    matches!(result, Ok(ApiOutput::Reply(_))),
                    "{namespace} {name}: {result:?}"
                );
            } else {
                assert!(
                    matches!(result, Err(ApiError::Unauthorized)),
                    "{namespace} {name}: {result:?}"
                );
                assert_eq!(before, settings.read(namespace).await.unwrap());
            }
        }
    }
    api.close().await;
    owner.close().await;
    drop(scopes);
    devices.close().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn device_authentication_revocation_fences_old_origins_but_retains_admitted_work() {
    let runtime = settings().await;
    let devices = devices(&runtime).await;
    let registered = devices.register("remote").await.unwrap();
    let origin = CallOrigin::Device(devices.authenticate(&registered.token).unwrap());
    let owner = owner(
        TestDomain::new("rsi.configuration.grants"),
        devices.clone(),
        &runtime,
    )
    .await;
    owner
        .set_grant(&CallOrigin::Local, registered.record.id.clone(), "0", true)
        .unwrap()
        .await
        .unwrap();
    let admitted = owner.admit(&origin).unwrap();
    devices.revoke(&registered.record.id).await.unwrap();
    assert!(!owner.allowed(&origin).unwrap());
    assert!(matches!(owner.admit(&origin), Err(ApiError::Unauthorized)));
    assert!(devices.authenticate(&registered.token).is_err());
    let closing = owner.close();
    tokio::pin!(closing);
    assert!(futures_util::poll!(&mut closing).is_pending());
    drop(admitted);
    closing.await;
    devices.close().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn grant_capacity_rejects_the_sixty_fifth_device_without_changing_durable_state() {
    let runtime = settings().await;
    let devices = devices(&runtime).await;
    let domain = TestDomain::new("rsi.configuration.grants");
    let owner = owner(domain.clone(), devices.clone(), &runtime).await;
    for index in 0..64 {
        let registered = devices.register(&format!("device-{index}")).await.unwrap();
        owner
            .set_grant(
                &CallOrigin::Local,
                registered.record.id,
                &index.to_string(),
                true,
            )
            .unwrap()
            .await
            .unwrap();
    }
    let before = domain.backend.values(&domain.id);
    let retired = devices.list(None).unwrap()[0].id.clone();
    devices.revoke(&retired).await.unwrap();
    let registered = devices.register("overflow").await.unwrap();
    assert!(matches!(
        owner
            .set_grant(&CallOrigin::Local, registered.record.id.clone(), "64", true)
            .unwrap()
            .await,
        Err(ApiError::Capacity)
    ));
    assert_eq!(domain.backend.values(&domain.id), before);
    assert_eq!(owner.snapshot().unwrap().devices.len(), 64);
    owner.close().await;
    // Reject the same oversized set at the durable-input boundary on restart.
    let mut oversized = before[""].clone();
    oversized["devices"]
        .as_array_mut()
        .unwrap()
        .push(json!(registered.record.id));
    domain.backend.seed(
        &domain.id,
        STORAGE_VERSION,
        rsi_storage::Address::global(),
        &oversized,
    );
    assert!(matches!(
        domain.open(&runtime).await,
        Err(StorageError::Corrupt(_))
    ));
    devices.close().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[derive(Debug)]
struct BlockingCredentials {
    entered: Semaphore,
    release: Semaphore,
    writes: std::sync::atomic::AtomicUsize,
}
#[async_trait]
impl rsi_credentials_protocol::CredentialsStatus for BlockingCredentials {
    async fn status(
        &self,
        _: &rsi_credentials_protocol::CredentialRef,
    ) -> rsi_credentials_protocol::Result<rsi_credentials_protocol::CredentialStatus> {
        unreachable!("mutation fixture")
    }
}
#[async_trait]
impl rsi_credentials_protocol::CredentialsAdmin for BlockingCredentials {
    async fn set(
        &self,
        _: &rsi_credentials_protocol::CredentialRef,
        _: rsi_credentials_protocol::SecretValue,
    ) -> rsi_credentials_protocol::Result<()> {
        self.entered.add_permits(1);
        self.release.acquire().await.unwrap().forget();
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn unset(
        &self,
        _: &rsi_credentials_protocol::CredentialRef,
    ) -> rsi_credentials_protocol::Result<bool> {
        unreachable!("set fixture")
    }
}

#[tokio::test]
async fn credential_write_survives_reply_loss_and_holds_the_revoke_fence() {
    let runtime = settings().await;
    let devices = devices(&runtime).await;
    let registered = devices.register("remote").await.unwrap();
    let origin = CallOrigin::Device(devices.authenticate(&registered.token).unwrap());
    let owner = owner(
        TestDomain::new("rsi.configuration.grants"),
        devices.clone(),
        &runtime,
    )
    .await;
    owner
        .set_grant(&CallOrigin::Local, registered.record.id.clone(), "0", true)
        .unwrap()
        .await
        .unwrap();
    let credentials = Arc::new(BlockingCredentials {
        entered: Semaphore::new(0),
        release: Semaphore::new(0),
        writes: std::sync::atomic::AtomicUsize::new(0),
    });
    let registrations = super::credentials::register(
        runtime
            .root()
            .lookup_local::<ApiRegistrarContract>()
            .unwrap()
            .as_ref(),
        owner.clone(),
        credentials.clone(),
        credentials.clone(),
    )
    .unwrap();
    let dispatch = runtime
        .root()
        .lookup_local::<ApiDispatchContract>()
        .unwrap();
    let spec = rsi_configuration_api::CredentialOperation::Set.spec();
    let input = ByteBudget::default()
        .encode(
            &json!({"provider":"deepseek","slot":"fixture","secret":"isolated-value"}),
            spec.maximum_request_bytes,
        )
        .unwrap();
    let call = dispatch.admit(&spec.call(), origin.clone()).unwrap();
    let waiter = tokio::spawn(async move { call.invoke(input).await });
    credentials.entered.acquire().await.unwrap().forget();
    waiter.abort();
    let _ = waiter.await;
    let revoke = owner
        .set_grant(&CallOrigin::Local, registered.record.id, "1", false)
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while owner.allowed(&origin).unwrap() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(owner.snapshot().unwrap().revision, "1");
    assert_eq!(credentials.writes.load(Ordering::SeqCst), 0);
    credentials.release.add_permits(1);
    assert_eq!(revoke.await.unwrap().revision, "2");
    assert_eq!(credentials.writes.load(Ordering::SeqCst), 1);
    for registration in registrations {
        registration.close().await;
    }
    owner.close().await;
    devices.close().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[derive(Debug)]
struct BlockingPlugins {
    reads: std::sync::atomic::AtomicUsize,
    entered: Semaphore,
    release: Semaphore,
}
#[async_trait::async_trait]
impl rsi_configuration_api::PluginStatusSource for BlockingPlugins {
    async fn plugins(
        &self,
        origin: rsi_api_protocol::CallOrigin,
        request: &rsi_configuration_api::PluginStatusRequest,
    ) -> Result<rsi_configuration_api::PluginStatusPage> {
        use rsi_configuration_api::{PluginHealth, PluginStatusPage, PluginWatcher};
        assert!(
            matches!(origin, CallOrigin::Device(_)),
            "plugin observations borrowed Local authority"
        );
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.entered.add_permits(1);
        drop(self.release.acquire().await.unwrap());
        Ok(PluginStatusPage {
            last_attempt: None,
            context: rsi_configuration_api::PluginStatusContext::default(),
            desired_revision: "4".into(),
            observed_revision: "7".into(),
            health: Some(PluginHealth::RestartRequired),
            watcher: Some(PluginWatcher::Faulted),
            offset: request.offset,
            total: 0,
            next_offset: None,
            plugins: vec![],
        })
    }
}
#[tokio::test]
async fn plugin_read_checks_real_grant_and_holds_revocation_until_observation_finishes() {
    use rsi_configuration_api::ConfigurationOperation;
    let runtime = settings().await;
    let devices = devices(&runtime).await;
    let registered = devices.register("remote").await.unwrap();
    let origin = CallOrigin::Device(devices.authenticate(&registered.token).unwrap());
    let owner = owner(
        TestDomain::new("rsi.configuration.grants"),
        devices.clone(),
        &runtime,
    )
    .await;
    let source = Arc::new(BlockingPlugins {
        reads: std::sync::atomic::AtomicUsize::new(0),
        entered: Semaphore::new(0),
        release: Semaphore::new(0),
    });
    let registration = register_plugin_status(
        runtime
            .root()
            .lookup_local::<ApiRegistrarContract>()
            .unwrap()
            .as_ref(),
        owner.clone(),
        source.clone(),
    )
    .unwrap();
    let dispatch = runtime
        .root()
        .lookup_local::<ApiDispatchContract>()
        .unwrap();
    let spec = ConfigurationOperation::Plugins.spec();
    let page_input = |target: serde_json::Value, limit: usize| {
        ByteBudget::default()
            .encode(
                &json!({"target":target,"offset":0,"limit":limit}),
                spec.maximum_request_bytes,
            )
            .unwrap()
    };
    let call = |body| {
        dispatch
            .admit(&spec.call(), origin.clone())
            .unwrap()
            .invoke(body)
    };
    let input = || page_input(json!({"kind":"host"}), 32);
    assert!(matches!(call(input()).await, Err(ApiError::Unauthorized)));
    assert_eq!(source.reads.load(Ordering::SeqCst), 0);
    owner
        .set_grant(&CallOrigin::Local, registered.record.id.clone(), "0", true)
        .unwrap()
        .await
        .unwrap();
    let closing = owner.until_revoked(&origin).unwrap();
    let waiter = tokio::spawn(call(input()));
    source.entered.acquire().await.unwrap().forget();
    let revoke = owner
        .set_grant(&CallOrigin::Local, registered.record.id.clone(), "1", false)
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), closing.cancelled())
        .await
        .unwrap();
    assert!(!owner.allowed(&origin).unwrap());
    assert_eq!(owner.snapshot().unwrap().revision, "1");
    assert!(matches!(owner.admit(&origin), Err(ApiError::Unauthorized)));
    source.release.add_permits(1);
    let output = waiter.await.unwrap().unwrap();
    let ApiOutput::Reply(message) = output else {
        panic!("finite read")
    };
    let page: rsi_configuration_api::PluginStatusPage =
        serde_json::from_slice(message.json.as_ref()).unwrap();
    assert_eq!(page.observed_revision, "7");
    assert_eq!(revoke.await.unwrap().revision, "2");
    assert!(matches!(call(input()).await, Err(ApiError::Unauthorized)));
    assert_eq!(source.reads.load(Ordering::SeqCst), 1);
    owner
        .set_grant(&CallOrigin::Local, registered.record.id, "2", true)
        .unwrap()
        .await
        .unwrap();
    assert!(matches!(
        call(page_input(json!({"kind":"host"}), 65)).await,
        Err(ApiError::Invalid(_))
    ));
    assert_eq!(source.reads.load(Ordering::SeqCst), 1);
    // This observer always returns a Host page, including for a valid preset request.
    assert!(matches!(
        call(page_input(json!({"kind":"preset","id":"ptc"}), 32)).await,
        Err(ApiError::Unavailable)
    ));
    assert_eq!(source.reads.load(Ordering::SeqCst), 2);
    registration.close().await;
    owner.close().await;
    devices.close().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn backend_failure_in_another_domain_closes_cached_grant_admission() {
    let runtime = settings().await;
    let devices = devices(&runtime).await;
    let domain = TestDomain::new("rsi.configuration.grants");
    let owner = owner(domain.clone(), devices.clone(), &runtime).await;
    assert!(owner.allowed(&CallOrigin::Local).unwrap());
    let registrar = runtime
        .root()
        .lookup_local::<ApiRegistrarContract>()
        .unwrap();
    let registrations = endpoint::register(registrar.as_ref(), owner.clone()).unwrap();
    domain
        .backend
        .state
        .unhealthy
        .store(true, Ordering::Release);
    let dispatch = runtime
        .root()
        .lookup_local::<ApiDispatchContract>()
        .unwrap();
    let spec = rsi_configuration_api::ConfigurationOperation::Status.spec();
    let input = ByteBudget::default()
        .encode(&json!({}), spec.maximum_request_bytes)
        .unwrap();
    assert!(matches!(
        dispatch
            .admit(&spec.call(), CallOrigin::Local)
            .unwrap()
            .invoke(input)
            .await,
        Err(ApiError::Unavailable)
    ));
    assert!(matches!(
        owner.allowed(&CallOrigin::Local),
        Err(ApiError::Unavailable)
    ));
    assert!(matches!(
        owner.admit(&CallOrigin::Local),
        Err(ApiError::Unavailable)
    ));
    assert!(matches!(owner.snapshot(), Err(ApiError::Unavailable)));
    for registration in registrations {
        registration.close().await;
    }
    owner.close().await;
    devices.close().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn live_policy_switches_require_a_grant_and_the_managed_owner() {
    let runtime = settings().await;
    let devices = devices(&runtime).await;
    let browser = devices
        .rotate_managed("fixture-browser", "managed")
        .await
        .unwrap();
    let other = devices.register("other").await.unwrap();
    let owner = owner(
        TestDomain::new("rsi.configuration.grants"),
        devices.clone(),
        &runtime,
    )
    .await;
    for (device, managed) in [(&browser, true), (&other, false)] {
        let origin = CallOrigin::Device(devices.authenticate(&device.token).unwrap());
        assert!(owner.admit(&origin).is_err());
        owner
            .ensure_local_grant(device.record.id.clone(), owner.grant_revision().unwrap())
            .await
            .unwrap();
        for namespace in ["rsi.history", "rsi.auto-review", "rsi.subagent"] {
            let decision = SettingsMutationPolicy::admit(
                &*owner,
                &origin,
                namespace,
                SettingsMutation::Replace(&json!({})),
            )
            .await;
            assert_eq!(decision.is_ok(), managed, "{namespace}");
        }
    }
    owner.close().await;
    assert!(runtime.shutdown().await.is_clean());
}
