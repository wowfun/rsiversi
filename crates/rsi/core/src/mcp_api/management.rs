use super::{Never, meta};
use rsi_api_protocol::{
    ApiError, ApiRegistrar, ApiRegistration, CallOrigin, DeviceAdministrationContract, Result,
    json_handler,
};
use rsi_configuration_access::ConfigurationAccess;
use rsi_configuration_api::{
    McpCredentialReceipt, McpCredentialStatus, McpCredentialTarget, McpOperation,
    McpRefreshRequest, McpRefreshResult, McpSecret,
};
use rsi_credentials_protocol::{
    CredentialStoreFailure, CredentialsAdminContract, CredentialsError, CredentialsStatusContract,
};
use rsi_mcp::{McpOwner, Refresh, TransportConfig};
use rsi_meta::ActivationPlan;
use serde::Deserialize;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Set {
    target: McpCredentialTarget,
    secret: McpSecret,
}
fn target(owner: &McpOwner, target: &McpCredentialTarget) -> Result<()> {
    target.validate()?;
    let transport = owner
        .http_transport(&target.server)
        .map_err(|_| ApiError::Unavailable)?;
    if !matches!(transport, Some(TransportConfig::StreamableHttp {credential: Some(reference), ..}) if reference == target.reference)
    {
        return Err(ApiError::Unauthorized);
    }
    Ok(())
}
fn mutation<T>(
    value: rsi_credentials_protocol::Result<T>,
) -> Result<std::result::Result<T, CredentialStoreFailure>> {
    match value {
        Ok(value) => Ok(Ok(value)),
        Err(CredentialsError::Store(CredentialStoreFailure::LockTimeout)) => {
            Err(ApiError::Capacity)
        }
        Err(CredentialsError::Store(reason)) => Ok(Err(reason)),
        Err(CredentialsError::InvalidInput(_)) => {
            Err(ApiError::Invalid("Invalid MCP credential input".into()))
        }
        Err(_) => Err(ApiError::OutcomeUnknown),
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "Registers the profile-authorized MCP management operations together."
)]
pub(super) fn register(
    plan: &ActivationPlan,
    owner: Arc<McpOwner>,
    grant: Arc<ConfigurationAccess>,
    registrar: &dyn ApiRegistrar,
    registrations: &mut Vec<ApiRegistration>,
) -> rsi_meta::Result<()> {
    let credentials = plan.local::<CredentialsStatusContract>()?;
    let admin = plan.local::<CredentialsAdminContract>()?;
    let devices = plan.local::<DeviceAdministrationContract>()?;
    let refreshed = owner.clone();
    let authority = grant.clone();
    registrations.push(
        registrar
            .register(
                McpOperation::Refresh.spec(),
                json_handler(move |context, input: McpRefreshRequest| {
                    let owner = refreshed.clone();
                    let devices = devices.clone();
                    let grant = authority.clone();
                    async move {
                        input.validate()?;
                        let local = matches!(context.origin, CallOrigin::Local);
                        if input.expected.is_some()
                            && !devices.owns_managed_slot(
                                crate::application_services::LOCAL_WEB_SLOT,
                                &context.origin,
                            )?
                        {
                            return Err(ApiError::Unauthorized);
                        }
                        if input.server.as_deref().is_some_and(|id| {
                            owner.is_ssh_stdio(id)
                                || (!local && input.expected.is_none() && owner.is_stdio(id))
                        }) {
                            return Err(ApiError::Unauthorized);
                        }
                        grant
                            .retained(&context.origin, async move {
                                let server = input.server.as_deref();
                                let refresh = match &input.expected {
                                    Some(version) => Refresh::Saved { version, server },
                                    None => Refresh::Explicit {
                                        server,
                                        allow_stdio: local,
                                    },
                                };
                                let error =
                                    owner.refresh(refresh, CancellationToken::new()).await.err();
                                let status = owner.observation(input.expected.as_ref());
                                status.validate().map_err(|_| ApiError::Unavailable)?;
                                Ok(Ok::<_, Never>(McpRefreshResult {
                                    server: input.server,
                                    error,
                                    status,
                                }))
                            })?
                            .await
                    }
                }),
            )
            .map_err(meta)?,
    );
    let configured = owner.clone();
    let authority = grant.clone();
    registrations.push(
        registrar
            .register(
                McpOperation::CredentialStatus.spec(),
                json_handler(move |context, input: McpCredentialTarget| {
                    let owner = configured.clone();
                    let grant = authority.clone();
                    let credentials = credentials.clone();
                    async move {
                        grant
                            .retained(&context.origin, async move {
                                target(&owner, &input)?;
                                let status = credentials
                                    .status(&input.reference)
                                    .await
                                    .map_err(|_| ApiError::Unavailable)?;
                                Ok(Ok::<_, Never>(McpCredentialStatus {
                                    target: input,
                                    availability: status.availability,
                                    editable: status.editable,
                                }))
                            })?
                            .await
                    }
                }),
            )
            .map_err(meta)?,
    );
    let configured = owner.clone();
    let authority = grant.clone();
    let writer = admin.clone();
    registrations.push(
        registrar
            .register(
                McpOperation::CredentialSet.spec(),
                json_handler(move |context, input: Set| {
                    let owner = configured.clone();
                    let grant = authority.clone();
                    let admin = writer.clone();
                    async move {
                        grant
                            .retained(&context.origin, async move {
                                target(&owner, &input.target)?;
                                mutation(
                                    admin
                                        .set(&input.target.reference, input.secret.0)
                                        .await
                                        .map(|()| McpCredentialReceipt {
                                            target: input.target,
                                            removed: None,
                                        }),
                                )
                            })?
                            .await
                    }
                }),
            )
            .map_err(meta)?,
    );
    registrations.push(
        registrar
            .register(
                McpOperation::CredentialUnset.spec(),
                json_handler(move |context, input: McpCredentialTarget| {
                    let owner = owner.clone();
                    let grant = grant.clone();
                    let admin = admin.clone();
                    async move {
                        grant
                            .retained(&context.origin, async move {
                                target(&owner, &input)?;
                                mutation(admin.unset(&input.reference).await.map(|removed| {
                                    McpCredentialReceipt {
                                        target: input,
                                        removed: Some(removed),
                                    }
                                }))
                            })?
                            .await
                    }
                }),
            )
            .map_err(meta)?,
    );
    Ok(())
}
