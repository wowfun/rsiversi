//! Retrieval provider and credential operations through the actual Configuration grant owner.
use async_trait::async_trait;
use rsi_api_protocol::{ApiError, ApiRegistrarContract, Result, json_handler};
use rsi_configuration_access::ConfigurationAccessContract;
use rsi_configuration_api::{
    RetrievalCredential, RetrievalCredentialReceipt, RetrievalCredentialStatus,
    RetrievalCredentialTarget, RetrievalOperation, RetrievalProviderInfo, RetrievalProviders,
};
use rsi_credentials_protocol::{
    CredentialStoreFailure, CredentialsAdminContract, CredentialsError, CredentialsStatusContract,
    SecretValue,
};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use serde::{Deserialize, Serialize};
#[derive(Serialize)]
enum Never {}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Set {
    provider: RetrievalCredential,
    #[serde(deserialize_with = "secret")]
    secret: SecretValue,
}
fn secret<'de, D: serde::Deserializer<'de>>(
    decoder: D,
) -> std::result::Result<SecretValue, D::Error> {
    SecretValue::new(String::deserialize(decoder)?).map_err(serde::de::Error::custom)
}
fn mutation<T>(
    value: rsi_credentials_protocol::Result<T>,
) -> Result<std::result::Result<T, CredentialStoreFailure>> {
    match value {
        Ok(value) => Ok(Ok(value)),
        Err(CredentialsError::Store(CredentialStoreFailure::LockTimeout)) => {
            Err(ApiError::Capacity)
        }
        Err(CredentialsError::Store(error)) => Ok(Err(error)),
        Err(CredentialsError::InvalidInput(_)) => {
            Err(ApiError::Invalid("Invalid retrieval credential".into()))
        }
        Err(_) => Err(ApiError::OutcomeUnknown),
    }
}
fn providers(service: &rsi_retrieval::RetrievalService) -> RetrievalProviders {
    let (search, fetch) = service.providers();
    let descriptors = |list: &[rsi_retrieval::RetrievalProviderDescriptor]| {
        list.iter()
            .map(|item| RetrievalProviderInfo {
                id: item.id.into(),
                title: item.title.into(),
                description: item.description.into(),
                credential: item.credential,
            })
            .collect()
    };
    RetrievalProviders {
        search: descriptors(search),
        fetch: descriptors(fetch),
    }
}

fn meta(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}
#[derive(Debug, Default)]
pub(crate) struct RetrievalApiFactory;
#[async_trait]
impl PluginFactory for RetrievalApiFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(meta("Retrieval API configuration must be null"));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<ApiRegistrarContract>()
            .requiring_local::<ConfigurationAccessContract>()
            .requiring_local::<CredentialsStatusContract>()
            .requiring_local::<CredentialsAdminContract>()
            .requiring_local::<rsi_retrieval::RetrievalContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let registrar = plan.local::<ApiRegistrarContract>()?;
        let grant = plan.local::<ConfigurationAccessContract>()?;
        let status = plan.local::<CredentialsStatusContract>()?;
        let admin = plan.local::<CredentialsAdminContract>()?;
        let retrieval = plan.local::<rsi_retrieval::RetrievalContract>()?;
        let directory = grant.clone();
        let reader = grant.clone();
        let editor = grant.clone();
        let writer = admin.clone();
        let registrations = [
            registrar
                .register(
                    RetrievalOperation::Providers.spec(),
                    json_handler(move |context, _: Empty| {
                        std::future::ready(
                            directory
                                .admit(&context.origin)
                                .map(|_lease| Ok::<_, Never>(providers(&retrieval))),
                        )
                    }),
                )
                .map_err(meta)?,
            registrar
                .register(
                    RetrievalOperation::Status.spec(),
                    json_handler(move |context, input: RetrievalCredentialTarget| {
                        let status = status.clone();
                        let result = reader.retained(&context.origin, async move {
                            let status = status
                                .status(&input.provider.reference())
                                .await
                                .map_err(|_| ApiError::Unavailable)?;
                            Ok(Ok::<_, Never>(RetrievalCredentialStatus {
                                provider: input.provider,
                                availability: status.availability,
                                editable: status.editable,
                            }))
                        });
                        async move { result?.await }
                    }),
                )
                .map_err(meta)?,
            registrar
                .register(
                    RetrievalOperation::Set.spec(),
                    json_handler(move |context, input: Set| {
                        let admin = writer.clone();
                        let result = editor.retained(&context.origin, async move {
                            mutation(
                                admin
                                    .set(&input.provider.reference(), input.secret)
                                    .await
                                    .map(|()| RetrievalCredentialReceipt { removed: None }),
                            )
                        });
                        async move { result?.await }
                    }),
                )
                .map_err(meta)?,
            registrar
                .register(
                    RetrievalOperation::Unset.spec(),
                    json_handler(move |context, input: RetrievalCredentialTarget| {
                        let admin = admin.clone();
                        let result = grant.retained(&context.origin, async move {
                            mutation(admin.unset(&input.provider.reference()).await.map(
                                |removed| RetrievalCredentialReceipt {
                                    removed: Some(removed),
                                },
                            ))
                        });
                        async move { result?.await }
                    }),
                )
                .map_err(meta)?,
        ];
        plan.defer(
            "close Retrieval API",
            Box::new(move || {
                Box::pin(async move {
                    for registration in registrations {
                        registration.close().await;
                    }
                    Ok(())
                })
            }),
        )
    }
}
