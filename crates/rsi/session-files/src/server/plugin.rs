use super::{SessionFilesApi, local};
use crate::{SessionFilesContract, plugin::prepare};
use async_trait::async_trait;
use rsi_api_protocol::{ApiDispatchContract, ApiRegistrarContract, ConnectionDescriptionContract};
use rsi_execution::ExecutionResolverContract;
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_session_protocol::SessionReadContract;
use std::sync::Arc;

/// Ordinary authenticated endpoint plugin with exact Session/reader dependencies.
#[derive(Clone, Debug, Default)]
pub struct SessionFilesApiFactory;
#[async_trait]
impl PluginFactory for SessionFilesApiFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(prepare(config)?
            .requiring_local::<ApiRegistrarContract>()
            .requiring_local::<ApiDispatchContract>()
            .requiring_local::<ConnectionDescriptionContract>()
            .requiring_local::<SessionReadContract>()
            .requiring_local::<ExecutionResolverContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let registrar = plan.local::<ApiRegistrarContract>()?;
        let api = SessionFilesApi::register(
            registrar.as_ref(),
            plan.local::<SessionReadContract>()?,
            plan.local::<ExecutionResolverContract>()?,
        )
        .map_err(|error| MetaError::Activation(error.to_string()))?;
        let download = plan
            .context()
            .provide_local::<rsi_api_protocol::StreamingDownloadContract>(
                api.streaming_download(),
            )?;
        plan.defer(
            "retire Session Files API",
            Box::new(move || {
                Box::pin(async move {
                    drop(download);
                    api.close().await;
                    Ok(())
                })
            }),
        )?;
        let client = local::client(
            plan.local::<ApiDispatchContract>()?,
            plan.local::<ConnectionDescriptionContract>()?,
        );
        let supply = plan
            .context()
            .provide_local::<SessionFilesContract>(Arc::new(client))?;
        plan.defer(
            "withdraw local Session Files client",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    Ok(())
                })
            }),
        )
    }
}
