use super::ConnectionFactory;
use async_trait::async_trait;
use rsi_api_http_client::HttpClientFactory;
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use std::sync::Arc;

#[derive(Debug)]
pub(super) struct HttpFactory(pub(super) Arc<ConnectionFactory>);
#[async_trait]
impl PluginFactory for HttpFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        HttpClientFactory::prepare_profile(config).map_err(|error| self.0.diagnosed(error))
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        self.activate_inner(plan)
            .await
            .map_err(|error| self.0.diagnosed(error))
    }
}
impl HttpFactory {
    async fn activate_inner(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let factory = plan.take_state::<HttpClientFactory>()?;
        let connection = crate::client_composition::start_client(
            &self.0.composition,
            plan.context(),
            crate::client_composition::HTTP_PLUGIN,
            Arc::new(factory),
        )
        .await
        .map_err(activation)?;
        let connection = Arc::new(connection);
        let cleanup = connection.clone();
        plan.defer(
            "close remote application connection",
            Box::new(move || {
                Box::pin(async move {
                    if cleanup.shutdown().await.is_clean() {
                        Ok(())
                    } else {
                        Err("remote application connection cleanup failed".into())
                    }
                })
            }),
        )?;
        self.0
            .composition
            .addons()
            .publish_domains(&mut plan, crate::addon::DomainLookup::Remote(&connection))?;
        macro_rules! facet {
            ($contract:ty) => {{
                let service = connection.lookup_local::<$contract>().ok_or_else(|| {
                    activation(concat!(
                        "remote Profile did not publish ",
                        stringify!($contract)
                    ))
                })?;
                plan.context().provide_local::<$contract>(service)?
            }};
        }
        let supplies = vec![
            facet!(rsi_api_protocol::ApiClientContract),
            facet!(rsi_session_protocol::SessionContract),
            facet!(rsi_acp_protocol::service::ExternalConversationsContract),
            facet!(rsi_session_files::SessionFilesContract),
            facet!(rsi_workspace_protocol::WorkspaceRegistryContract),
            facet!(rsi_ai_protocol::LanguageModelsContract),
            facet!(rsi_spill::SpillReaderContract),
            facet!(rsi_settings_protocol::SettingsAccessContract),
            facet!(rsi_media_protocol::MediaContract),
            plan.context()
                .provide_local::<rsi_client::ConnectionLifetimeContract>(Arc::new(
                    rsi_client::ConnectionLifetime::Remote,
                ))?,
        ];
        plan.defer(
            "withdraw remote application capabilities",
            Box::new(move || {
                Box::pin(async move {
                    drop(supplies);
                    Ok(())
                })
            }),
        )
    }
}

fn activation(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}
