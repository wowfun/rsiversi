use async_trait::async_trait;
use rsi_ai_models_api::{ModelsApiFactory, ModelsClient, ModelsClientFactory};
use rsi_ai_protocol::{
    LanguageCallContract, LanguageModelLimits, LanguageModelPage, LanguageModelProfiles,
    LanguageModels, LanguageModelsContract, LanguageProfile, LanguageRequest, ModelRef,
    ModelsError,
};
use rsi_ai_provider::{
    AdapterFuture, LanguageAdapter, LanguageAdapterStream, LanguageRegistrarContract,
    PrepareContext, Prepared, ProviderRegistration, RegistrationGate,
};
use rsi_api_protocol::{
    ApiClient, ApiClientContract, ApiDispatch, ApiDispatchContract, ApiError, ApiMessage,
    ApiOutput, ByteBudget, CallOrigin, ConnectionDescription, EndpointId, HostEpoch,
    OperationClass, OperationSpec, RetainedBytes,
};
use rsi_meta::{
    ActivationPlan, PluginFactory, PreparedActivation, ResolvedFactory, Runtime, UpdateMode,
};
use serde_json::Value;
use std::sync::Arc;

fn linked(name: &str, factory: Arc<dyn PluginFactory>) -> ResolvedFactory {
    ResolvedFactory::linked(name, "test", UpdateMode::Replayable, factory)
}
#[derive(Debug)]
struct Adapter {
    models: LanguageModelProfiles,
    names: std::collections::BTreeMap<String, String>,
    describe_calls: Arc<std::sync::atomic::AtomicUsize>,
}
impl LanguageAdapter for Adapter {
    fn models(&self) -> &LanguageModelProfiles {
        &self.models
    }
    fn display_name(&self, model: &str) -> Option<&str> {
        self.names.get(model).map(String::as_str)
    }
    fn describe(&self, model: &str) -> Result<LanguageProfile, rsi_ai_protocol::AiError> {
        self.describe_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let limits = self.models.get(model).expect("registered model limits");
        Ok(LanguageProfile::new(
            limits.context_window_tokens(),
            limits.default_output_reserve_tokens(),
            limits.max_output_reserve_tokens(),
            rsi_ai_protocol::ToolDialect::Responses,
            false,
            rsi_ai_protocol::ImageToolResultCapability::No,
            Vec::new(),
        )
        .unwrap())
    }
    fn validate_request(
        &self,
        _: &str,
        _: &LanguageRequest,
    ) -> Result<(), rsi_ai_protocol::AiError> {
        panic!("Models must not validate an invocation")
    }
    fn prepare_admitted(
        &self,
        _: PrepareContext,
        _: rsi_ai_provider::AdmittedLanguageRequest,
    ) -> AdapterFuture<Result<Prepared<LanguageAdapterStream>, rsi_ai_protocol::AiError>> {
        panic!("Models must not prepare or perform provider I/O")
    }
}
#[derive(Debug)]
struct Connection {
    dispatch: Arc<dyn ApiDispatch>,
    description: ConnectionDescription,
    operations: Vec<OperationSpec>,
    response: Option<Vec<u8>>,
}
impl Connection {
    fn new(dispatch: Arc<dyn ApiDispatch>, response: Option<Vec<u8>>) -> Self {
        Self {
            operations: dispatch.operations().unwrap(),
            dispatch,
            description: ConnectionDescription {
                wire_version: rsi_api_protocol::API_WIRE_VERSION,
                endpoint_id: EndpointId::from_bytes([1; 16]),
                host_epoch: HostEpoch::from_bytes([2; 16]),
            },
            response,
        }
    }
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
        if let Some(response) = &self.response {
            return Ok(ApiOutput::Reply(ApiMessage {
                json: ByteBudget::default().copy(response)?,
                binary: None,
            }));
        }
        self.dispatch
            .admit(&operation.call(), CallOrigin::Local)?
            .invoke(input)
            .await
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
async fn server() -> Runtime {
    let runtime = Runtime::default();
    for (name, factory) in [
        (
            "credentials",
            Arc::new(rsi_credentials_testkit::MemoryCredentialsFactory) as Arc<dyn PluginFactory>,
        ),
        ("language", Arc::new(rsi_ai::LanguageRouterFactory)),
        ("api", Arc::new(rsi_api::ApiFactory)),
        ("models-api", Arc::new(ModelsApiFactory)),
    ] {
        runtime
            .root()
            .apply(linked(name, factory), Value::Null)
            .await
            .unwrap();
    }
    runtime
}

#[tokio::test]
async fn real_router_registration_gates_and_pages_cross_the_domain_api_without_invocation() {
    let server = server().await;
    let registrar = server
        .root()
        .lookup_local::<LanguageRegistrarContract>()
        .unwrap();
    let (leases, gates, describe_calls) = providers(registrar.as_ref());
    let dispatch = server.root().lookup_local::<ApiDispatchContract>().unwrap();
    let connection = Arc::new(Connection::new(dispatch.clone(), None));
    let client = Runtime::default();
    client
        .root()
        .apply(
            linked("connection", Arc::new(ConnectionFactory(connection))),
            Value::Null,
        )
        .await
        .unwrap();
    let models_plugin = client
        .root()
        .apply(linked("models", Arc::new(ModelsClientFactory)), Value::Null)
        .await
        .unwrap();
    let models = client
        .root()
        .lookup_local::<LanguageModelsContract>()
        .unwrap();
    assert!(
        client
            .root()
            .lookup_local::<LanguageCallContract>()
            .is_none()
    );
    assert!(
        models
            .list_models(None, 256)
            .await
            .unwrap()
            .models
            .is_empty()
    );
    for gate in &gates {
        gate.commit();
    }
    let first = models.list_models(None, 256).await.unwrap();
    assert!(first.has_more);
    assert_eq!(first.models.len(), 256);
    assert!(first.models.iter().all(|model| model.deployment() == "a"));
    assert_eq!(
        first.display_name(&ModelRef::new("a", "model-000").unwrap()),
        Some("Model a-000")
    );
    assert_eq!(
        first.display_name(&ModelRef::new("a", "model-001").unwrap()),
        None
    );
    assert_eq!(
        describe_calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "list_models must not describe any provider"
    );
    let described = models
        .describe_model(&ModelRef::new("a", "model-000").unwrap())
        .await
        .unwrap();
    assert_eq!(described.display_name(), Some("Model a-000"));
    let unnamed = models
        .describe_model(&ModelRef::new("a", "model-001").unwrap())
        .await
        .unwrap();
    assert_eq!(unnamed.display_name(), None);
    let second = models.list_models(first.models.last(), 256).await.unwrap();
    assert!(!second.has_more);
    assert_eq!(second.models.len(), 256);
    assert!(second.models.iter().all(|model| model.deployment() == "z"));
    for limit in [0, 257] {
        assert!(matches!(
            models.list_models(None, limit).await,
            Err(ModelsError::Invalid(_))
        ));
    }
    let operation = dispatch
        .operations()
        .unwrap()
        .into_iter()
        .find(|operation| operation.id.domain() == "models")
        .unwrap();
    let invocation = dispatch
        .admit(&operation.call(), CallOrigin::Local)
        .unwrap();
    let input = invocation
        .input_budget()
        .copy(br#"{"after":null,"limit":1,"extra":true}"#)
        .unwrap();
    assert!(matches!(
        invocation.invoke(input).await,
        Err(ApiError::Invalid(_))
    ));
    drop(leases);
    assert!(
        models
            .list_models(None, 256)
            .await
            .unwrap()
            .models
            .is_empty()
    );
    models_plugin.dispose().await;
    assert!(
        client
            .root()
            .lookup_local::<LanguageModelsContract>()
            .is_none()
    );
    assert!(client.shutdown().await.is_clean());
    assert!(server.shutdown().await.is_clean());
}

#[tokio::test]
async fn peer_pages_reject_duplicates_count_and_cursor_regression() {
    let server = server().await;
    let dispatch = server.root().lookup_local::<ApiDispatchContract>().unwrap();
    let model = ModelRef::new("a", "model").unwrap();
    for page in [
        LanguageModelPage {
            models: vec![model.clone(), model.clone()],
            has_more: false,
            display_names: Default::default(),
        },
        LanguageModelPage {
            models: vec![],
            has_more: true,
            display_names: Default::default(),
        },
        LanguageModelPage {
            models: vec![model.clone()],
            has_more: false,
            display_names: Default::default(),
        },
        LanguageModelPage {
            models: vec![ModelRef::new("b", "model").unwrap()],
            has_more: false,
            display_names: std::collections::BTreeMap::from([(
                "b".into(),
                std::collections::BTreeMap::from([("other".into(), "Orphan".into())]),
            )]),
        },
        LanguageModelPage {
            models: vec![ModelRef::new("b", "model").unwrap()],
            has_more: false,
            display_names: std::collections::BTreeMap::from([(
                "b".into(),
                std::collections::BTreeMap::from([("model".into(), "   ".into())]),
            )]),
        },
    ] {
        let connection = Arc::new(Connection::new(
            dispatch.clone(),
            Some(serde_json::to_vec(&page).unwrap()),
        ));
        let client = ModelsClient::new(connection);
        assert!(client.list_models(Some(&model), 1).await.is_err());
    }
    assert!(server.shutdown().await.is_clean());
}

fn providers(
    registrar: &dyn rsi_ai_provider::LanguageRegistrar,
) -> (
    Vec<rsi_ai_provider::ProviderLease>,
    Vec<RegistrationGate>,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    let mut leases = Vec::new();
    let mut gates = Vec::new();
    let describe_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for deployment in ["z", "a"] {
        let mut models = LanguageModelProfiles::default();
        for index in 0..256 {
            models
                .insert(
                    format!("model-{index:03}"),
                    LanguageModelLimits::new(8192, 512, 1024).unwrap(),
                )
                .unwrap();
        }
        let names = std::collections::BTreeMap::from([(
            "model-000".to_owned(),
            format!("Model {deployment}-000"),
        )]);
        let provider = Arc::new(
            ProviderRegistration::builder(deployment, "test")
                .unwrap()
                .with_config_generation(1)
                .with_language(Adapter {
                    models,
                    names,
                    describe_calls: Arc::clone(&describe_calls),
                })
                .build()
                .unwrap(),
        );
        let gate = RegistrationGate::new();
        leases.push(registrar.register_language(provider, gate.clone()).unwrap());
        gates.push(gate);
    }
    (leases, gates, describe_calls)
}
