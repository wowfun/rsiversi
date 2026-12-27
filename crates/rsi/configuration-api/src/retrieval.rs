use super::{
    ApiClient, ApiError, Arc, Deserialize, DeserializeOwned, Empty, OperationAccess,
    OperationClass, OperationEffect, OperationId, OperationSpec, RequestEncoding, Result,
    Serialize, call_json,
};
use rsi_credentials_protocol::{CredentialAvailability, CredentialStoreFailure, SecretValue};
pub use rsi_retrieval_protocol::RetrievalCredential;

/// Provider discovery and the redacted credential operations require a Configuration grant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RetrievalOperation {
    /// List available Search and Fetch choices without reading credentials.
    Providers,
    /// Inspect one key's availability and edit permission.
    Status,
    /// Save one key independently of provider selection.
    Set,
    /// Remove a stored key without changing other credentials.
    Unset,
}
impl RetrievalOperation {
    /// Finite negotiated wire contract. Only a Set request contains a secret.
    #[expect(
        clippy::missing_panics_doc,
        reason = "Operation IDs use fixed validated constants."
    )]
    pub fn spec(self) -> OperationSpec {
        let (family, name, version, effect) = match self {
            Self::Providers => ("retrieval", "providers", 2, OperationEffect::Read),
            Self::Status => ("retrieval-credential", "status", 1, OperationEffect::Read),
            Self::Set => ("retrieval-credential", "set", 1, OperationEffect::Mutation),
            Self::Unset => (
                "retrieval-credential",
                "unset",
                1,
                OperationEffect::Mutation,
            ),
        };
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            id: OperationId::new(family, name, version).expect("static Retrieval operation"),
            access: OperationAccess::Credential,
            class: OperationClass::Data,
            effect,
            encoding: RequestEncoding::Json,
            maximum_request_bytes: if self == Self::Set { 512 * 1024 } else { 1024 },
            maximum_response_bytes: if self == Self::Providers {
                32 * 1024
            } else {
                8192
            },
        }
    }
}

/// Only Retrieval-owned bindings can be read or removed.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetrievalCredentialTarget {
    /// The Retrieval binding to inspect or remove.
    pub provider: RetrievalCredential,
}

/// Provider availability without any secret or local store path.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetrievalCredentialStatus {
    /// The binding observed by the owner.
    pub provider: RetrievalCredential,
    /// Actual credential source availability.
    pub availability: CredentialAvailability,
    /// Whether the current store permits explicit mutation.
    pub editable: bool,
}
/// Independent credential receipt; no request or settings mutation follows.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetrievalCredentialReceipt {
    /// Present only for removal, indicating whether a value was removed.
    pub removed: Option<bool>,
}
/// One retrieval provider advertised by the Host's active retrieval owner.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetrievalProviderInfo {
    /// Stable provider identifier (e.g. `"exa"`, `"local"`).
    pub id: String,
    /// Human-readable provider title.
    pub title: String,
    /// Short non-executable description of the provider's behavior.
    pub description: String,
    /// Independent Retrieval credential used by this provider, if any.
    pub credential: Option<RetrievalCredential>,
}
impl RetrievalProviderInfo {
    /// Validates bounded provider metadata before client exposure.
    pub fn validate(&self) -> Result<()> {
        if self.id.is_empty()
            || self.id.len() > 64
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
            || self.title.is_empty()
            || self.title.len() > 128
            || self.title.chars().any(char::is_control)
            || self.description.len() > 512
            || self.description.chars().any(char::is_control)
        {
            return Err(ApiError::Invalid(
                "invalid retrieval provider metadata".into(),
            ));
        }
        Ok(())
    }
}
/// Active Search and Fetch providers advertised by the Host.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetrievalProviders {
    /// Registered web search providers.
    pub search: Vec<RetrievalProviderInfo>,
    /// Registered web fetch providers.
    pub fetch: Vec<RetrievalProviderInfo>,
}
impl RetrievalProviders {
    /// Validates bounded provider lists before exposure.
    pub fn validate(&self) -> Result<()> {
        if self.search.len() > 32 || self.fetch.len() > 32 {
            return Err(ApiError::Invalid("too many retrieval providers".into()));
        }
        for provider in self.search.iter().chain(self.fetch.iter()) {
            provider.validate()?;
        }
        Ok(())
    }
}
/// Typed provider and credential management without secret resolution.
#[derive(Clone, Debug)]
pub struct RetrievalClient {
    api: Arc<dyn ApiClient>,
}
impl RetrievalClient {
    /// Creates a typed proxy; availability is resolved when each operation is called.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self { api }
    }
    async fn call<I: Serialize + Sync, O: DeserializeOwned>(
        &self,
        operation: RetrievalOperation,
        input: &I,
    ) -> Result<O> {
        match call_json::<_, _, CredentialStoreFailure>(self.api.as_ref(), &operation.spec(), input)
            .await?
        {
            Ok(value) => Ok(value),
            Err(error) => Err(ApiError::Backend(error.to_string())),
        }
    }
    /// Reads one provider's redacted status.
    pub async fn status(&self, provider: RetrievalCredential) -> Result<RetrievalCredentialStatus> {
        let status: RetrievalCredentialStatus = self
            .call(
                RetrievalOperation::Status,
                &RetrievalCredentialTarget { provider },
            )
            .await?;
        if status.provider != provider {
            return Err(ApiError::Invalid("mismatched retrieval credential".into()));
        }
        Ok(status)
    }
    /// Sends one zeroizing secret and validates the independent write receipt.
    pub async fn set(
        &self,
        provider: RetrievalCredential,
        secret: SecretValue,
    ) -> Result<RetrievalCredentialReceipt> {
        #[derive(Serialize)]
        struct Set<'a> {
            provider: RetrievalCredential,
            secret: &'a str,
        }
        let result: RetrievalCredentialReceipt = self
            .call(
                RetrievalOperation::Set,
                &Set {
                    provider,
                    secret: secret.expose_secret(),
                },
            )
            .await?;
        if result.removed.is_some() {
            return Err(ApiError::OutcomeUnknown);
        }
        Ok(result)
    }
    /// Removes one credential without replay or any follow-up request.
    pub async fn unset(&self, provider: RetrievalCredential) -> Result<RetrievalCredentialReceipt> {
        let result: RetrievalCredentialReceipt = self
            .call(
                RetrievalOperation::Unset,
                &RetrievalCredentialTarget { provider },
            )
            .await?;
        if result.removed.is_none() {
            return Err(ApiError::OutcomeUnknown);
        }
        Ok(result)
    }
    /// Reads active Search and Fetch retrieval provider descriptors from the Host.
    pub async fn providers(&self) -> Result<RetrievalProviders> {
        #[derive(Debug, Deserialize)]
        enum Never {}
        let result = match call_json::<_, RetrievalProviders, Never>(
            self.api.as_ref(),
            &RetrievalOperation::Providers.spec(),
            &Empty {},
        )
        .await?
        {
            Ok(result) => result,
            Err(never) => match never {},
        };
        result.validate()?;
        Ok(result)
    }
}
