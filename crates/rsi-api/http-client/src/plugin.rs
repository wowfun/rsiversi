use crate::{HttpClient, HttpClientConfig, HttpClientFactory};
use async_trait::async_trait;
use rsi_api_protocol::ApiClientContract;
use rsi_credentials_protocol::CredentialsResolveContract;
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use serde::Deserialize;
use std::sync::Arc;

impl HttpClientFactory {
    /// Validates an application Profile selection before any secret lookup or I/O.
    pub fn prepare_profile(desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config = HttpClientConfig::deserialize(desired)
            .map_err(|_| MetaError::InvalidInput("invalid API client configuration".into()))?;
        let config =
            Self::try_from(config).map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        let bytes = std::mem::size_of::<Self>()
            + config.origin.as_str().len()
            + config.credential.owner().as_str().len()
            + config.credential.slot().len()
            + config
                .tls_ca
                .as_ref()
                .map_or(0, |path| path.as_os_str().len());
        Ok(
            PreparedActivation::with_state(desired.clone(), config, bytes)
                .requiring_local::<CredentialsResolveContract>(),
        )
    }
}
#[async_trait]
impl PluginFactory for HttpClientFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() {
            return Err(MetaError::InvalidInput(
                "bound HTTP connection requires null configuration".into(),
            ));
        }
        Ok(PreparedActivation::new(ConfigValue::Null)
            .requiring_local::<CredentialsResolveContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let credentials = plan.local::<CredentialsResolveContract>()?;
        let token = credentials.resolve(&self.credential).await.map_err(|_| {
            MetaError::Activation("API device credential could not be resolved".into())
        })?;
        let client = Arc::new(
            HttpClient::open(
                plan.context().runtime().execution().clone(),
                self,
                token.secret,
            )
            .await
            .map_err(|error| MetaError::Activation(error.to_string()))?,
        );
        let cleanup = client.clone();
        plan.defer(
            "close API client",
            Box::new(move || {
                Box::pin(async move {
                    cleanup.close().await;
                    Ok(())
                })
            }),
        )?;
        let supply = plan.context().provide_local::<ApiClientContract>(client)?;
        plan.defer(
            "withdraw API client",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    Ok(())
                })
            }),
        )
    }
}
