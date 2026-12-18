use crate::{SessionFilesClient, SessionFilesContract};
use async_trait::async_trait;
use rsi_api_protocol::ApiClientContract;
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use std::sync::Arc;

pub(crate) fn prepare(config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
    if !config.is_null() {
        return Err(MetaError::InvalidInput(
            "Session Files configuration must be null".into(),
        ));
    }
    Ok(PreparedActivation::unchanged())
}

/// Ordinary shared client plugin; it receives no native filesystem authority.
#[derive(Clone, Debug, Default)]
pub struct SessionFilesClientFactory;
#[async_trait]
impl PluginFactory for SessionFilesClientFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(prepare(config)?.requiring_local::<ApiClientContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let client = SessionFilesClient::new(plan.local::<ApiClientContract>()?);
        let supply = plan
            .context()
            .provide_local::<SessionFilesContract>(Arc::new(client))?;
        plan.defer(
            "withdraw Session Files client",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    Ok(())
                })
            }),
        )
    }
}
