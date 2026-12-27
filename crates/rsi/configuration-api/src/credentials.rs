use super::{
    ApiClient, ApiError, Arc, Deserialize, DeserializeOwned, MAXIMUM_PROVIDER_DEPLOYMENTS,
    OperationAccess, OperationClass, OperationEffect, OperationId, OperationSpec, ProviderKind,
    RequestEncoding, Result, Serialize, call_json,
};
use rsi_credentials_protocol::{
    CredentialRef, CredentialStatus, CredentialStoreFailure, SecretValue,
};

/// Wire input to a single provider key write.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderCredentialSet {
    /// Provider owning the credential.
    pub provider: ProviderKind,
    /// Slot inside that provider.
    pub slot: String,
    /// A key ready for use in a provider request.
    #[serde(deserialize_with = "decode_key")]
    pub secret: SecretValue,
}

fn decode_key<'de, D: serde::Deserializer<'de>>(
    decoder: D,
) -> std::result::Result<SecretValue, D::Error> {
    provider_key(String::deserialize(decoder)?).map_err(serde::de::Error::custom)
}

pub(super) fn provider_key(value: String) -> rsi_credentials_protocol::Result<SecretValue> {
    let secret = SecretValue::new(value)?;
    if !secret.expose_secret().bytes().all(|b| b.is_ascii_graphic()) {
        return Err(rsi_credentials_protocol::CredentialsError::InvalidInput(
            "invalid provider API key characters".into(),
        ));
    }
    Ok(secret)
}

/// Closed credential configuration operations; resolution is deliberately absent.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CredentialOperation {
    /// Redacted effective availability and editability in request order.
    Status,
    /// Set one provider-owned slot.
    Set,
    /// Delete one provider-owned slot.
    Unset,
}
impl CredentialOperation {
    /// Exact negotiated credential configuration contract.
    ///
    /// # Panics
    /// Panics if the static operation identities are invalid.
    pub fn spec(self) -> OperationSpec {
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            id: OperationId::new(
                "provider-credentials",
                match self {
                    Self::Status => "status",
                    Self::Set => "set",
                    Self::Unset => "unset",
                },
                3,
            )
            .expect("static credential operation"),
            access: OperationAccess::Credential,
            class: OperationClass::Data,
            effect: if self == Self::Status {
                OperationEffect::Read
            } else {
                OperationEffect::Mutation
            },
            encoding: RequestEncoding::Json,
            maximum_request_bytes: 512 * 1024,
            maximum_response_bytes: if self == Self::Status {
                8192 * MAXIMUM_PROVIDER_DEPLOYMENTS
            } else {
                8192
            },
        }
    }
}
/// Acknowledges exactly one credential operation, independently of provider apply.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialReceipt {
    /// The completed mutation.
    pub operation: CredentialOperation,
    /// For unset, whether an entry existed; absent for set.
    pub removed: Option<bool>,
}
#[derive(Serialize)]
struct Reference<'a> {
    provider: ProviderKind,
    slot: &'a str,
}
/// Credential setup client without access to resolved secret values.
#[derive(Clone, Debug)]
pub struct ProviderCredentialsClient {
    api: Arc<dyn ApiClient>,
}
impl ProviderCredentialsClient {
    /// Creates a typed proxy; availability is resolved when each operation is called.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self { api }
    }
    fn reference(provider: ProviderKind, slot: &str) -> Result<Reference<'_>> {
        CredentialRef::new(provider.owner(), slot)
            .map_err(|_| ApiError::Invalid("invalid credential slot".into()))?;
        Ok(Reference { provider, slot })
    }
    async fn call<I: Serialize + Sync, O: DeserializeOwned>(
        &self,
        operation: CredentialOperation,
        input: &I,
    ) -> Result<O> {
        match call_json::<_, _, CredentialStoreFailure>(self.api.as_ref(), &operation.spec(), input)
            .await?
        {
            Ok(value) => Ok(value),
            Err(failure) => Err(ApiError::Backend(failure.to_string())),
        }
    }
    /// Reads redacted current status; it does not test model connectivity.
    pub async fn status(&self, provider: ProviderKind, slot: &str) -> Result<CredentialStatus> {
        let [status]: [CredentialStatus; 1] = self
            .call(
                CredentialOperation::Status,
                &[Self::reference(provider, slot)?],
            )
            .await?;
        Ok(status)
    }
    /// Sends one explicit secret write, with no replay or coupled configuration action.
    pub async fn set(
        &self,
        provider: ProviderKind,
        slot: &str,
        secret: SecretValue,
    ) -> Result<CredentialReceipt> {
        #[derive(Serialize)]
        struct Set<'a> {
            provider: ProviderKind,
            slot: &'a str,
            secret: &'a str,
        }
        Self::reference(provider, slot)?;
        let receipt: CredentialReceipt = self
            .call(
                CredentialOperation::Set,
                &Set {
                    provider,
                    slot,
                    secret: secret.expose_secret(),
                },
            )
            .await?;
        if receipt.operation != CredentialOperation::Set || receipt.removed.is_some() {
            return Err(ApiError::OutcomeUnknown);
        }
        Ok(receipt)
    }
    /// Sends one explicit deletion, with an independent receipt.
    pub async fn unset(&self, provider: ProviderKind, slot: &str) -> Result<CredentialReceipt> {
        let receipt: CredentialReceipt = self
            .call(
                CredentialOperation::Unset,
                &Self::reference(provider, slot)?,
            )
            .await?;
        if receipt.operation != CredentialOperation::Unset || receipt.removed.is_none() {
            return Err(ApiError::OutcomeUnknown);
        }
        Ok(receipt)
    }
}
