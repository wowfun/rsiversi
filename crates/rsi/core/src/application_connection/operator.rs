use super::ConnectionFactory;
use async_trait::async_trait;
use rsi_api_uds_client::UdsClient;
use rsi_meta::{ActivationPlan, ConfigValue, PluginFactory, PreparedActivation};
use std::sync::Arc;

#[derive(Debug)]
pub(super) struct OperatorFactory(pub(super) Arc<ConnectionFactory>);
#[async_trait]
impl PluginFactory for OperatorFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(self
                .0
                .diagnosed("local operator connection configuration must be null"));
        }
        Ok(PreparedActivation::new(ConfigValue::Null))
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let paths = rsi_service_host::ServiceHostPaths::from_host_paths(self.0.composition.paths())
            .map_err(|error| self.0.diagnosed(error))?;
        let owner = paths
            .read_metadata()
            .map_err(|error| self.0.diagnosed(error))?
            .ok_or_else(|| {
                self.0
                    .diagnosed("local operator application requires a running local Service Host")
            })?;
        if !rsi_service_host::owner_process_is_current(&owner)
            .map_err(|error| self.0.diagnosed(error))?
        {
            return Err(self
                .0
                .diagnosed("the recorded Service Host is no longer running"));
        }
        let config = crate::client_composition::configuration(&owner)
            .map_err(|error| self.0.diagnosed(error))?;
        UdsClient::connect(plan.context().runtime().execution().clone(), config)
            .await
            .map_err(|error| self.0.diagnosed(error))?
            .publish(&plan)
            .map_err(|error| self.0.diagnosed(error))
    }
}
