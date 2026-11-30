use crate::{MediaApi, MediaClient};
use async_trait::async_trait;
use rsi_api_protocol::{ApiClientContract, ApiRegistrarContract, StreamingUploadContract};
use rsi_media_protocol::{FilePublishContract, MediaContract};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use std::sync::Arc;

fn prepare(config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
    if !config.is_null() && !config.as_object().is_some_and(serde_json::Map::is_empty) {
        return Err(MetaError::InvalidInput(
            "Media API configuration must be null or empty".into(),
        ));
    }
    Ok(PreparedActivation::new(ConfigValue::Null))
}
/// Ordinary endpoint plugin over independent Media and API registrar capabilities.
#[derive(Clone, Debug, Default)]
pub struct MediaApiFactory;
#[async_trait]
impl PluginFactory for MediaApiFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(prepare(config)?
            .requiring_local::<MediaContract>()
            .requiring_local::<ApiRegistrarContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let registrar = plan.local::<ApiRegistrarContract>()?;
        let files = plan.context().lookup_local::<FilePublishContract>();
        let api = MediaApi::register_with_files(
            registrar.as_ref(),
            plan.local::<MediaContract>()?,
            files.clone(),
        )
        .map_err(|error| MetaError::Activation(error.to_string()))?;
        let upload_supply = if let Some(files) = files {
            match plan
                .context()
                .provide_local::<StreamingUploadContract>(MediaApi::streaming_upload_handler(files))
            {
                Ok(supply) => Some(supply),
                Err(_) => None,
            }
        } else {
            None
        };
        plan.defer(
            "retire Media API",
            Box::new(move || {
                Box::pin(async move {
                    drop(upload_supply);
                    api.close().await;
                    Ok(())
                })
            }),
        )
    }
}
/// Ordinary client plugin publishing canonical Media without backend authority.
#[derive(Clone, Debug, Default)]
pub struct MediaClientFactory;
#[async_trait]
impl PluginFactory for MediaClientFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(prepare(config)?.requiring_local::<ApiClientContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let client = Arc::new(MediaClient::new(plan.local::<ApiClientContract>()?));
        let supply = plan
            .context()
            .provide_local::<MediaContract>(client.clone())?;
        let file_supply = plan
            .context()
            .provide_local::<FilePublishContract>(client)
            .ok();
        plan.defer(
            "withdraw Media client",
            Box::new(move || {
                Box::pin(async move {
                    drop((file_supply, supply));
                    Ok(())
                })
            }),
        )
    }
}
