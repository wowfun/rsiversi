use crate::{RetrievalConfig, RetrievalService, SETTINGS_NAMESPACE};
use async_trait::async_trait;
use rsi_credentials_protocol::CredentialsResolveContract;
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use rsi_settings_protocol::{
    SettingsApply, SettingsContract, SettingsError, SettingsMetadata, SettingsSpec, ValidateWith,
};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::Semaphore;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

/// Local retrieval service; arbitrary URLs never pass into generic Agent code.
#[derive(Debug)]
pub struct RetrievalContract;
impl LocalContract for RetrievalContract {
    const KEY: &'static str = "rsi.retrieval";
    type Service = RetrievalService;
}
/// Default-off Host retrieval owner with typed Settings and Credentials resolve.
#[derive(Debug, Default)]
pub struct RetrievalFactory;
#[async_trait]
impl PluginFactory for RetrievalFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(MetaError::InvalidInput(
                "Retrieval configuration belongs to rsi.retrieval Settings".into(),
            ));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<SettingsContract>()
            .requiring_local::<CredentialsResolveContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let registration = plan.local::<SettingsContract>()?.register(SettingsSpec {
            namespace: SETTINGS_NAMESPACE.into(),
            defaults: json!(RetrievalConfig::default()),
            base:json!({}),
            metadata: SettingsMetadata {
                applies:SettingsApply::Live,
                description:"Select web providers for new Sessions. Changing a provider stops that Tool in existing Sessions.".into(),
                schema:json!({
                    "type":"object",
                    "properties":{
                        "web_fetch":{"type":"string","enum":["disabled","local","deepseek-fetch-api"],
                            "description":"Fetch public pages locally, or send the public URL including its query to the paid DeepSeek Fetch API."},
                        "web_search":{"type":"string","enum":["disabled","exa","deepseek-search-api"],
                            "description":"Send Tool queries to Exa or the paid DeepSeek Search API. Retrieval keys are separate from model login."}
                    },
                    "required":["web_fetch","web_search"],"additionalProperties":false
                }),
                sensitive_fields:vec![],
            },
            validator:Arc::new(ValidateWith(|value: &Value| {
                <RetrievalConfig as serde::Deserialize>::deserialize(value)
                    .map(|_| ())
                    .map_err(|_| SettingsError::InvalidInput("Choose a supported web_fetch and web_search provider".into()))
            })),
        }).map_err(|error| MetaError::Activation(error.to_string()))?;
        let service = Arc::new(RetrievalService {
            dns: Arc::new(crate::PublicDestinationResolver::new()),
            settings: registration.scope.clone(),
            credentials: plan.local::<CredentialsResolveContract>()?,
            permits: Arc::new(Semaphore::new(8)),
            stop: CancellationToken::new(),
            tasks: TaskTracker::new(),
        });
        let cleanup = service.clone();
        plan.defer(
            "retire retrieval work and settings",
            Box::new(move || {
                Box::pin(async move {
                    cleanup.shutdown().await;
                    drop(registration);
                    Ok(())
                })
            }),
        )?;
        plan.context().provide_local::<RetrievalContract>(service)?;
        Ok(())
    }
}
