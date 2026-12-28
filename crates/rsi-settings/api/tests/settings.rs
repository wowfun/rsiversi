#![cfg(unix)]

use async_trait::async_trait;
use futures_util::TryStreamExt;
use rsi_api_protocol::{
    ApiClient, ApiClientContract, ApiDispatch, ApiDispatchContract, ApiError, ApiOutput,
    ByteBudget, CallOrigin, ConnectionDescription, EndpointId, HostEpoch, OperationClass,
    OperationSpec, RetainedBytes,
};
use rsi_meta::{
    ActivationPlan, PluginFactory, PreparedActivation, ResolvedFactory, Runtime, UpdateMode,
};
use rsi_settings_api::{SettingsApiFactory, SettingsClientFactory};
use rsi_settings_protocol::*;
use serde_json::{Value, json};
use std::sync::Arc;

fn linked(name: &str, factory: Arc<dyn PluginFactory>) -> ResolvedFactory {
    ResolvedFactory::linked(name, "test", UpdateMode::Replayable, factory)
}
#[derive(Debug)]
struct Connection {
    dispatch: Arc<dyn ApiDispatch>,
    description: ConnectionDescription,
    operations: Vec<OperationSpec>,
    corrupt: Option<Corruption>,
}
#[derive(Clone, Copy, Debug)]
enum Corruption {
    Revision,
    Scope,
    Section,
    DescriptionNamespace,
    DescriptionMetadata,
    DiscoveryOrder,
    DiscoveryCursor,
}
#[async_trait]
impl ApiClient for Connection {
    fn description(&self) -> &ConnectionDescription {
        &self.description
    }
    async fn operations(&self) -> rsi_api_protocol::Result<rsi_api_protocol::OperationCatalog> {
        rsi_api_protocol::OperationCatalog::new(self.operations.clone())
    }
    fn input_budget(&self, _: OperationClass) -> ByteBudget {
        ByteBudget::default()
    }
    async fn call(
        &self,
        operation: &OperationSpec,
        input: RetainedBytes,
    ) -> rsi_api_protocol::Result<ApiOutput> {
        let output = self
            .dispatch
            .admit(&operation.call(), CallOrigin::Local)?
            .invoke(input)
            .await?;
        if let Some(corrupt) = self.corrupt {
            let ApiOutput::Reply(mut message) = output else {
                panic!("finite Settings reply")
            };
            let mut snapshot: Value = serde_json::from_slice(message.json.as_bytes()).unwrap();
            match corrupt {
                Corruption::Revision => {
                    snapshot["revision"] = json!(snapshot["revision"].as_u64().unwrap() + 2);
                }
                Corruption::Scope => {
                    let mut id = snapshot["scope_id"].as_str().unwrap().to_owned();
                    id.replace_range(..1, if id.starts_with('0') { "1" } else { "0" });
                    snapshot["scope_id"] = json!(id);
                }
                Corruption::Section => {
                    snapshot["value"] = json!("x".repeat(MAXIMUM_SETTINGS_SECTION_BYTES + 1));
                }
                Corruption::DescriptionNamespace => snapshot["namespace"] = json!("other"),
                Corruption::DescriptionMetadata => {
                    snapshot["metadata"]["schema"] =
                        json!({"description":"x".repeat(MAXIMUM_SETTINGS_METADATA_BYTES)});
                }
                Corruption::DiscoveryOrder => snapshot["namespaces"] = json!(["ui", "ui"]),
                Corruption::DiscoveryCursor => snapshot["next"] = json!("before"),
            }
            message.json = ByteBudget::default()
                .encode(&snapshot, operation.maximum_response_bytes)
                .unwrap();
            return Ok(ApiOutput::Reply(message));
        }
        Ok(output)
    }
}
#[derive(Debug)]
struct ConnectionFactory(Arc<Connection>);
#[async_trait]
impl PluginFactory for ConnectionFactory {
    fn prepare(&self, _: &Value) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(Value::Null))
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let supply = plan
            .context()
            .provide_local::<ApiClientContract>(self.0.clone())?;
        plan.defer(
            "withdraw fixture connection",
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
        namespace: "ui".into(),
        defaults: json!({"enabled":true}),
        base: json!({}),
        metadata: rsi_settings_protocol::SettingsMetadata {
            schema: serde_json::json!({"type":"object","properties":{"enabled":{"type":"boolean"},"optional":true,"selected":{"type":"object"}}}),
            applies: rsi_settings_protocol::SettingsApply::Live,
            description: "Fixture values apply live".into(),
            sensitive_fields: vec![],
        },
        validator: Arc::new(ValidateWith(|value: &Value| {
            if value.get("enabled").is_some_and(Value::is_boolean) {
                Ok(())
            } else {
                Err(SettingsError::InvalidInput(
                    "enabled must be boolean".into(),
                ))
            }
        })),
    }
}
async fn server(path: &std::path::Path) -> Runtime {
    let runtime = Runtime::default();
    for (name, factory, config) in [
        (
            "local",
            Arc::new(rsi_settings_local::LocalSettingsFactory) as Arc<dyn PluginFactory>,
            json!({"path":path}),
        ),
        (
            "settings",
            Arc::new(rsi_settings::SettingsFactory),
            Value::Null,
        ),
        ("api", Arc::new(rsi_api::ApiFactory), Value::Null),
        (
            "settings-policy",
            Arc::new(rsi_settings_api::LocalSettingsPolicy),
            Value::Null,
        ),
        ("settings-api", Arc::new(SettingsApiFactory), Value::Null),
    ] {
        runtime
            .root()
            .apply(linked(name, factory), config)
            .await
            .unwrap();
    }
    runtime
}

async fn client_composition(dispatch: Arc<dyn ApiDispatch>) -> (Runtime, rsi_meta::FiberHandle) {
    let connection = Arc::new(Connection {
        operations: dispatch.operations().unwrap(),
        dispatch: dispatch.clone(),
        corrupt: None,
        description: ConnectionDescription {
            wire_version: rsi_api_protocol::API_WIRE_VERSION,
            endpoint_id: EndpointId::from_bytes([1; 16]),
            host_epoch: HostEpoch::from_bytes([2; 16]),
        },
    });
    let client = Runtime::default();
    client
        .root()
        .apply(
            linked("connection", Arc::new(ConnectionFactory(connection))),
            Value::Null,
        )
        .await
        .unwrap();
    let plugin = client
        .root()
        .apply(
            linked("settings-client", Arc::new(SettingsClientFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    (client, plugin)
}

async fn assert_discovery(access: &dyn SettingsAccess) -> SettingsDescription {
    assert_eq!(access.list(None, 64).await.unwrap().namespaces, ["ui"]);
    assert!(matches!(
        access.describe("hidden").await,
        Err(SettingsError::UnknownNamespace(_))
    ));
    let description = access.describe("ui").await.unwrap();
    assert_eq!(*description.metadata, spec().metadata);
    assert_eq!(description.value, access.read("ui").await.unwrap().value);
    assert!(description.writable);
    description
}

#[tokio::test]
async fn field_assignment_preserves_inheritance_and_replaces_one_user_property() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("settings.json");
    std::fs::write(&path, br#"{"ui":{"keep":true,"selected":{"old":5}}}"#).unwrap();
    let server = server(&path).await;
    let settings = server.root().lookup_local::<SettingsContract>().unwrap();
    let registration = settings.register(spec()).unwrap();
    let dispatch = server.root().lookup_local::<ApiDispatchContract>().unwrap();
    let (client, _plugin) = client_composition(dispatch).await;
    let access = client
        .root()
        .lookup_local::<SettingsAccessContract>()
        .unwrap();
    let version = registration.scope.get().unwrap().version();
    let fields = [
        ("selected".into(), json!({"new":7})),
        ("optional".into(), Value::Null),
    ];
    let updated = access
        .set_fields("ui", &version, None, fields.into_iter().collect())
        .await
        .unwrap();
    assert_eq!(
        *updated.value,
        json!({"enabled":true,"keep":true,"selected":{"new":7},"optional":null})
    );
    assert!(matches!(
        access
            .set_fields("ui", &version, None, serde_json::Map::new())
            .await,
        Err(SettingsError::Conflict { .. })
    ));
    let invalid = [("enabled".into(), json!("yes"))].into_iter().collect();
    assert!(matches!(
        access
            .set_fields("ui", &updated.version(), None, invalid)
            .await,
        Err(SettingsError::InvalidInput(_))
    ));
    let grouped = access
        .set_fields(
            "ui",
            &updated.version(),
            Some("selected"),
            [("another".into(), json!(9))].into_iter().collect(),
        )
        .await
        .unwrap();
    let created = access
        .set_fields(
            "ui",
            &grouped.version(),
            Some("new.group"),
            [("theme".into(), json!("dark"))].into_iter().collect(),
        )
        .await
        .unwrap();
    assert!(matches!(
        access
            .set_fields(
                "ui",
                &created.version(),
                Some("keep"),
                serde_json::Map::new()
            )
            .await,
        Err(SettingsError::InvalidInput(_))
    ));
    assert_eq!(access.read("ui").await.unwrap(), created);
    let durable: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        durable["ui"],
        json!({"keep":true,"selected":{"new":7,"another":9},"optional":null,"new.group":{"theme":"dark"}})
    );
    let description = access.describe("ui").await.unwrap();
    assert_eq!(description.overridden, ["optional", "selected"]);
    assert_eq!(description.version, created.version());
    assert_eq!(description.value, created.value);
    let reset = access
        .reset_fields("ui", &description.version, vec!["optional".into()])
        .await
        .unwrap();
    assert!(reset.value.get("optional").is_none());
    assert_eq!(reset.value["selected"]["another"], 9);
    assert!(matches!(
        access
            .reset_fields("ui", &description.version, vec!["selected".into()])
            .await,
        Err(SettingsError::Conflict { .. })
    ));
    let fields = ["new.group", "selected", "keep"].map(str::to_owned);
    let cleared = access
        .reset_fields("ui", &reset.version(), fields.into())
        .await
        .unwrap();
    assert_eq!(cleared.revision, reset.revision + 1);
    assert_eq!(*cleared.value, json!({"enabled":true}));
    let durable: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert!(durable.get("ui").is_none());
}

#[tokio::test]
async fn related_fields_reset_in_one_validated_commit_without_round_tripping_unrelated_values() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("settings.json");
    let initial = json!({"ui":{"left":true,"right":false,"price":u64::MAX}});
    let bytes = serde_json::to_vec(&initial).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let server = server(&path).await;
    let settings = server.root().lookup_local::<SettingsContract>().unwrap();
    let registration = settings
        .register(SettingsSpec {
            validator: Arc::new(ValidateWith(|value: &Value| {
                if value.get("left").is_some() == value.get("right").is_some() {
                    Ok(())
                } else {
                    Err(SettingsError::InvalidInput("expected a pair".into()))
                }
            })),
            ..spec()
        })
        .unwrap();
    let dispatch = server.root().lookup_local::<ApiDispatchContract>().unwrap();
    let (client, _plugin) = client_composition(dispatch).await;
    let access = client
        .root()
        .lookup_local::<SettingsAccessContract>()
        .unwrap();
    let version = registration.scope.get().unwrap().version();
    for fields in [vec![], vec!["left".into()], vec!["right".into()]] {
        assert!(matches!(
            access.reset_fields("ui", &version, fields).await,
            Err(SettingsError::InvalidInput(_))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
    let reset = access
        .reset_fields(
            "ui",
            &version,
            vec![
                "left".into(),
                "right".into(),
                "left".into(),
                "absent".into(),
            ],
        )
        .await
        .unwrap();
    assert_eq!(reset.revision, version.revision + 1);
    assert_eq!(*reset.value, json!({"enabled":true,"price":u64::MAX}));
    assert!(matches!(
        access
            .reset_fields("ui", &version, vec!["price".into(), "left".into()])
            .await,
        Err(SettingsError::Conflict { .. })
    ));
    assert_eq!(access.read("ui").await.unwrap(), reset);
    let durable: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(durable, json!({"ui":{"price":u64::MAX}}));
}

#[tokio::test]
async fn field_assignment_counts_inherited_properties_toward_the_section_limit() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("settings.json");
    std::fs::write(&path, b"{}").unwrap();
    let server = server(&path).await;
    let registration = server
        .root()
        .lookup_local::<SettingsContract>()
        .unwrap()
        .register(spec())
        .unwrap();
    let access = server
        .root()
        .lookup_local::<SettingsAccessContract>()
        .unwrap();
    let initial = registration.scope.get().unwrap();
    let length = MAXIMUM_SETTINGS_SECTION_BYTES - br#"{"padding":""}"#.len();
    let fields = [("padding".into(), Value::String("a".repeat(length)))]
        .into_iter()
        .collect();
    assert!(matches!(
        access
            .set_fields("ui", &initial.version(), None, fields)
            .await,
        Err(SettingsError::InvalidInput(_))
    ));
    assert_eq!(registration.scope.get().unwrap(), initial);
    assert_eq!(std::fs::read(path).unwrap(), b"{}");
}

async fn assert_raw_access_rejected(dispatch: &dyn ApiDispatch) {
    let operation = dispatch
        .operations()
        .unwrap()
        .into_iter()
        .find(|operation| operation.id.name() == "read")
        .unwrap();
    let invocation = dispatch
        .admit(&operation.call(), CallOrigin::Local)
        .unwrap();
    let input = invocation
        .input_budget()
        .copy(br#"{"namespace":"ui","raw":true}"#)
        .unwrap();
    assert!(matches!(
        invocation.invoke(input).await,
        Err(ApiError::Invalid(_))
    ));
}

#[tokio::test]
async fn native_file_and_namespace_api_preserve_cas_last_good_state_and_scope_identity() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("settings.json");
    std::fs::write(&path, br#"{"hidden":{"private":"retained"}}"#).unwrap();
    let server = server(&path).await;
    let settings = server.root().lookup_local::<SettingsContract>().unwrap();
    let registration = settings.register(spec()).unwrap();
    let dispatch = server.root().lookup_local::<ApiDispatchContract>().unwrap();
    let (client, plugin) = client_composition(dispatch.clone()).await;
    assert!(client.root().lookup_local::<SettingsContract>().is_none());
    assert!(
        client
            .root()
            .lookup_local::<SettingsProviderContract>()
            .is_none()
    );
    let access = client
        .root()
        .lookup_local::<SettingsAccessContract>()
        .unwrap();
    assert!(
        matches!(access.read("hidden").await, Err(SettingsError::UnknownNamespace(namespace)) if namespace == "hidden")
    );
    let description = assert_discovery(access.as_ref()).await;
    let initial = access.read("ui").await.unwrap();
    assert!(matches!(
        access.observe("hidden").await,
        Err(SettingsError::UnknownNamespace(_))
    ));
    let mut observed = access.observe("ui").await.unwrap();
    assert_eq!(observed.try_next().await.unwrap().unwrap(), initial);
    assert_eq!(description.version, initial.version());
    assert_eq!(initial.revision, 0);
    let updated = access
        .replace(
            "ui",
            &initial.version(),
            json!({"enabled":false,"large":u64::MAX}),
        )
        .await
        .unwrap();
    assert_eq!(updated.scope_id, initial.scope_id);
    assert_eq!(updated.revision, 1);
    assert_eq!(updated.value["large"].as_u64(), Some(u64::MAX));
    assert_eq!(observed.try_next().await.unwrap().unwrap(), updated);
    assert!(matches!(
        access.clear("ui", &initial.version()).await,
        Err(SettingsError::Conflict {
            expected: 0,
            actual: 1
        })
    ));
    assert!(matches!(
        access
            .replace("ui", &updated.version(), json!({"enabled":"wrong"}))
            .await,
        Err(SettingsError::InvalidInput(_))
    ));
    assert_eq!(access.read("ui").await.unwrap(), updated);
    let cleared = access.clear("ui", &updated.version()).await.unwrap();
    assert_eq!(*cleared.value, json!({"enabled":true}));
    assert_eq!(cleared.revision, 2);
    assert_eq!(observed.try_next().await.unwrap().unwrap(), cleared);
    drop(registration.lease);
    assert!(matches!(
        access.read("ui").await,
        Err(SettingsError::UnknownNamespace(_))
    ));
    let replacement = settings.register(spec()).unwrap();
    assert!(matches!(
        observed.try_next().await,
        Err(SettingsError::StaleRegistration(_))
    ));
    let fresh = access.read("ui").await.unwrap();
    assert_ne!(fresh.scope_id, initial.scope_id);
    assert_eq!(fresh.revision, 0);
    assert!(matches!(
        access.clear("ui", &initial.version()).await,
        Err(SettingsError::StaleRegistration(_))
    ));
    access
        .replace("ui", &fresh.version(), json!({"enabled":false}))
        .await
        .unwrap();
    let document: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(document["hidden"], json!({"private":"retained"}));
    assert_raw_access_rejected(dispatch.as_ref()).await;
    drop(replacement.lease);
    plugin.dispose().await;
    assert!(
        client
            .root()
            .lookup_local::<SettingsAccessContract>()
            .is_none()
    );
    assert!(client.shutdown().await.is_clean());
    assert!(server.shutdown().await.is_clean());
}

#[tokio::test]
async fn malformed_success_after_real_file_commit_is_unknown_and_the_write_remains_visible() {
    for corrupt in [Corruption::Revision, Corruption::Scope, Corruption::Section] {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("settings.json");
        let server = server(&path).await;
        let settings = server.root().lookup_local::<SettingsContract>().unwrap();
        let registration = settings.register(spec()).unwrap();
        let initial = registration.scope.get().unwrap();
        let dispatch = server.root().lookup_local::<ApiDispatchContract>().unwrap();
        let connection = Arc::new(Connection {
            operations: dispatch.operations().unwrap(),
            dispatch,
            corrupt: Some(corrupt),
            description: ConnectionDescription {
                wire_version: rsi_api_protocol::API_WIRE_VERSION,
                endpoint_id: EndpointId::from_bytes([1; 16]),
                host_epoch: HostEpoch::from_bytes([2; 16]),
            },
        });
        let client = rsi_settings_api::SettingsClient::new(connection);
        assert!(matches!(
            client
                .replace("ui", &initial.version(), json!({"enabled":false}))
                .await,
            Err(SettingsError::Api(ApiError::OutcomeUnknown))
        ));
        let current = registration.scope.get().unwrap();
        assert_eq!(current.revision, 1);
        assert_eq!(*current.value, json!({"enabled":false}));
        let document: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(document["ui"], *current.value);
        drop(registration.lease);
        assert!(server.shutdown().await.is_clean());
    }
}

#[tokio::test]
async fn malformed_discovery_replies_are_rejected_before_client_exposure() {
    let temporary = tempfile::tempdir().unwrap();
    let server = server(&temporary.path().join("settings.json")).await;
    let registry = server.root().lookup_local::<SettingsContract>().unwrap();
    let registration = registry.register(spec()).unwrap();
    let dispatch = server.root().lookup_local::<ApiDispatchContract>().unwrap();
    for corrupt in [
        Corruption::DescriptionNamespace,
        Corruption::DescriptionMetadata,
        Corruption::DiscoveryOrder,
        Corruption::DiscoveryCursor,
    ] {
        let client = rsi_settings_api::SettingsClient::new(Arc::new(Connection {
            operations: dispatch.operations().unwrap(),
            dispatch: dispatch.clone(),
            corrupt: Some(corrupt),
            description: ConnectionDescription {
                wire_version: rsi_api_protocol::API_WIRE_VERSION,
                endpoint_id: EndpointId::from_bytes([1; 16]),
                host_epoch: HostEpoch::from_bytes([2; 16]),
            },
        }));
        let result = if matches!(
            corrupt,
            Corruption::DiscoveryOrder | Corruption::DiscoveryCursor
        ) {
            client.list(None, 64).await.map(|_| ())
        } else {
            client.describe("ui").await.map(|_| ())
        };
        assert!(matches!(
            result,
            Err(SettingsError::Api(ApiError::Invalid(_)))
        ));
    }
    drop(registration);
    assert!(server.shutdown().await.is_clean());
}
