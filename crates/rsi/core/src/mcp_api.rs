//! Grant-held observation of the active MCP owner.
use async_trait::async_trait;
use rsi_api_protocol::{ApiRegistrarContract, json_handler};
use rsi_configuration_access::ConfigurationAccessContract;
use rsi_configuration_api::McpOperation;
use rsi_mcp::McpOwnerContract;
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use serde::{Deserialize, Serialize};

#[cfg(unix)]
mod management;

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
        let prepared = PreparedActivation::new(ConfigValue::Null)
            .requiring_local::<McpOwnerContract>()
            .requiring_local::<ConfigurationAccessContract>()
            .requiring_local::<ApiRegistrarContract>();
        #[cfg(unix)]
        let prepared = prepared
            .requiring_local::<rsi_storage_domain::DomainFacilityContract>()
            .requiring_local::<crate::profile_management::Contract>()
            .requiring_local::<rsi_execution::ExecutionResolverContract>()
            .requiring_local::<rsi_api_protocol::ConnectionDescriptionContract>()
            .requiring_local::<rsi_credentials_protocol::CredentialsStatusContract>()
            .requiring_local::<rsi_credentials_protocol::CredentialsAdminContract>();
        Ok(prepared)
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let registrar = plan.local::<ApiRegistrarContract>()?;
        let owner = plan.local::<McpOwnerContract>()?;
        let grant = plan.local::<ConfigurationAccessContract>()?;
        #[cfg(unix)]
        let (ssh, registrations) = {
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
            management::register(
                &plan,
                owner.clone(),
                grant.clone(),
                registrar.as_ref(),
                &mut registrations,
            )?;
            (ssh, registrations)
        };
        let status = registrar
            .register(
                McpOperation::Status.spec(),
                json_handler(move |context, _: Empty| {
                    let owner = owner.clone();
                    let grant = grant.clone();
                    async move {
                        let _lease = grant.admit(&context.origin)?;
                        let status = owner.observation();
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
                    #[cfg(unix)]
                    {
                        ssh.close().await;
                        for registration in registrations {
                            registration.close().await;
                        }
                    }
                    status.close().await;
                    Ok(())
                })
            }),
        )
    }
}
