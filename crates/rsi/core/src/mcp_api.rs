//! Grant-held observation of the active MCP owner.
use async_trait::async_trait;
use rsi_api_protocol::{ApiRegistrarContract, json_handler};
use rsi_configuration_access::ConfigurationAccessContract;
use rsi_configuration_api::McpOperation;
use rsi_mcp::McpOwnerContract;
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use serde::{Deserialize, Serialize};

mod management;
mod oauth;
mod scan;
mod servers;

#[derive(Serialize)]
enum Never {}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

fn meta(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}
#[derive(Debug, Default)]
pub(crate) struct McpApiFactory;
#[async_trait]
impl PluginFactory for McpApiFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(meta("MCP API configuration must be null"));
        }
        let prepared = PreparedActivation::unchanged()
            .requiring_local::<McpOwnerContract>()
            .requiring_local::<rsi_api_protocol::DeviceAdministrationContract>()
            .requiring_local::<ConfigurationAccessContract>()
            .requiring_local::<rsi_credentials_protocol::CredentialsStatusContract>()
            .requiring_local::<rsi_credentials_protocol::CredentialsAdminContract>()
            .requiring_local::<ApiRegistrarContract>();
        #[cfg(unix)]
        let prepared = prepared
            .requiring_local::<rsi_storage_domain::DomainFacilityContract>()
            .requiring_local::<crate::profile_management::Contract>()
            .requiring_local::<rsi_execution::ExecutionResolverContract>()
            .requiring_local::<rsi_api_protocol::ConnectionDescriptionContract>();
        Ok(prepared)
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let registrar = plan.local::<ApiRegistrarContract>()?;
        let owner = plan.local::<McpOwnerContract>()?;
        let grant = plan.local::<ConfigurationAccessContract>()?;
        #[cfg(unix)]
        let (ssh, mut registrations) = crate::mcp_ssh::register(
            owner.clone(),
            plan.local::<rsi_storage_domain::DomainFacilityContract>()?,
            plan.local::<crate::profile_management::Contract>()?,
            plan.local::<rsi_execution::ExecutionResolverContract>()?,
            plan.local::<rsi_api_protocol::ConnectionDescriptionContract>()?
                .host_epoch
                .clone(),
            registrar.clone(),
        )
        .await?;
        #[cfg(not(unix))]
        let mut registrations = Vec::new();
        servers::register(
            &plan,
            owner.clone(),
            grant.clone(),
            registrar.as_ref(),
            &mut registrations,
        )?;
        management::register(
            &plan,
            owner.clone(),
            grant.clone(),
            registrar.as_ref(),
            &mut registrations,
        )?;
        let flows = oauth::register(
            owner.clone(),
            grant.clone(),
            plan.local::<rsi_credentials_protocol::CredentialsAdminContract>()?,
            registrar.as_ref(),
            &mut registrations,
        )?;
        let status = registrar
            .register(
                McpOperation::Status.spec(),
                json_handler(move |context, _: Empty| {
                    let owner = owner.clone();
                    let grant = grant.clone();
                    async move {
                        let _lease = grant.admit(&context.origin)?;
                        let status = owner.observation(None);
                        status
                            .validate()
                            .map_err(|_| rsi_api_protocol::ApiError::Unavailable)?;
                        Ok(Ok::<_, Never>(status))
                    }
                }),
            )
            .map_err(meta)?;
        plan.defer(
            "close MCP configuration API",
            Box::new(move || {
                Box::pin(async move {
                    flows.stop.cancel();
                    #[cfg(unix)]
                    ssh.close().await;
                    for registration in registrations {
                        registration.close().await;
                    }
                    flows.tasks.close();
                    flows.tasks.wait().await;
                    status.close().await;
                    Ok(())
                })
            }),
        )
    }
}
