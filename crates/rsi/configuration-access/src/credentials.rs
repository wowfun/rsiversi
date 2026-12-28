use super::{ApiError, Arc, ConfigurationAccess, Deserialize, Result, Serialize};
use rsi_api_protocol::{ApiRegistrar, ApiRegistration, json_handler};
use rsi_configuration_api::{
    CredentialOperation, CredentialReceipt, MAXIMUM_PROVIDER_DEPLOYMENTS, ProviderCredentialSet,
    ProviderKind,
};
use rsi_credentials_protocol::{
    CredentialRef, CredentialStoreFailure, CredentialsAdmin, CredentialsError, CredentialsStatus,
};

#[derive(Serialize)]
enum Never {}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    provider: ProviderKind,
    slot: String,
}
impl Reference {
    fn validated(self) -> Result<CredentialRef> {
        CredentialRef::new(self.provider.owner(), self.slot)
            .map_err(|_| ApiError::Invalid("invalid credential reference".into()))
    }
}

/// Serializes a provider credential edit with cleanup of the same address.
#[derive(Debug)]
pub struct ProviderCredentialWrite {
    access: Arc<ConfigurationAccess>,
    reference: CredentialRef,
}
impl ProviderCredentialWrite {
    /// Exact address reserved until this guard is dropped.
    pub fn reference(&self) -> &CredentialRef {
        &self.reference
    }
}
impl Drop for ProviderCredentialWrite {
    fn drop(&mut self) {
        self.access
            .admission
            .lock()
            .expect("configuration admission poisoned")
            .provider_writes
            .remove(&self.reference);
    }
}
impl ConfigurationAccess {
    /// Reserves one address for an already admitted configuration operation.
    ///
    /// # Panics
    /// Panics if an earlier owner panic poisoned admission state.
    pub fn reserve_provider_credential(
        self: &Arc<Self>,
        reference: CredentialRef,
    ) -> Result<ProviderCredentialWrite> {
        let mut admission = self
            .admission
            .lock()
            .expect("configuration admission poisoned");
        if !admission.provider_writes.insert(reference.clone()) {
            return Err(ApiError::Capacity);
        }
        Ok(ProviderCredentialWrite {
            access: self.clone(),
            reference,
        })
    }
}

fn mutation_result<T>(
    result: rsi_credentials_protocol::Result<T>,
) -> Result<std::result::Result<T, CredentialStoreFailure>> {
    match result {
        Ok(value) => Ok(Ok(value)),
        Err(CredentialsError::Store(CredentialStoreFailure::LockTimeout)) => {
            Err(ApiError::Capacity)
        }
        Err(CredentialsError::Store(reason)) => Ok(Err(reason)),
        Err(CredentialsError::InvalidInput(_)) => {
            Err(ApiError::Invalid("invalid credential input".into()))
        }
        Err(_) => Err(ApiError::OutcomeUnknown),
    }
}
pub(super) fn register(
    registrar: &dyn ApiRegistrar,
    owner: Arc<ConfigurationAccess>,
    status: Arc<dyn CredentialsStatus>,
    admin: Arc<dyn CredentialsAdmin>,
) -> Result<Vec<ApiRegistration>> {
    let read = registrar.register(
        CredentialOperation::Status.spec(),
        json_handler(move |_context, references: Vec<Reference>| {
            let status = status.clone();
            async move {
                if !(1..=MAXIMUM_PROVIDER_DEPLOYMENTS).contains(&references.len()) {
                    return Err(ApiError::Invalid(
                        "invalid credential status page size".into(),
                    ));
                }
                let references = references
                    .into_iter()
                    .map(Reference::validated)
                    .collect::<Result<_>>()?;
                status
                    .statuses(references)
                    .await
                    .map(Ok::<_, Never>)
                    .map_err(|_| ApiError::Unavailable)
            }
        }),
    )?;
    let authority = owner.clone();
    let credentials = admin.clone();
    let set = registrar.register(
        CredentialOperation::Set.spec(),
        json_handler(move |context, input: ProviderCredentialSet| {
            let authority = authority.clone();
            let credentials = credentials.clone();
            async move {
                let reference = Reference {
                    provider: input.provider,
                    slot: input.slot,
                }
                .validated()?;
                let writes = authority.clone();
                authority
                    .retained(&context.origin, async move {
                        let write = writes.reserve_provider_credential(reference)?;
                        mutation_result(credentials.set(write.reference(), input.secret).await.map(
                            |()| CredentialReceipt {
                                operation: CredentialOperation::Set,
                                removed: None,
                            },
                        ))
                    })?
                    .await
            }
        }),
    )?;
    let unset = registrar.register(
        CredentialOperation::Unset.spec(),
        json_handler(move |context, input: Reference| {
            let authority = owner.clone();
            let credentials = admin.clone();
            async move {
                let reference = input.validated()?;
                let writes = authority.clone();
                authority
                    .retained(&context.origin, async move {
                        let write = writes.reserve_provider_credential(reference)?;
                        mutation_result(credentials.unset(write.reference()).await.map(|removed| {
                            CredentialReceipt {
                                operation: CredentialOperation::Unset,
                                removed: Some(removed),
                            }
                        }))
                    })?
                    .await
            }
        }),
    )?;
    Ok(vec![read, set, unset])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_failure_classification_preserves_contention_and_unknown_outcomes() {
        assert_eq!(
            mutation_result::<()>(Err(CredentialsError::Store(
                CredentialStoreFailure::LockTimeout
            ))),
            Err(ApiError::Capacity)
        );
        assert_eq!(
            mutation_result::<()>(Err(CredentialsError::Store(
                CredentialStoreFailure::Permissions
            ))),
            Ok(Err(CredentialStoreFailure::Permissions))
        );
        assert_eq!(
            mutation_result::<()>(Err(CredentialsError::OutcomeUnknown)),
            Err(ApiError::OutcomeUnknown)
        );
    }
}
