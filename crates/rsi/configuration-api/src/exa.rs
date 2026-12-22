use super::{
    ApiClient, ApiError, Arc, Deserialize, DeserializeOwned, Empty, OperationAccess,
    OperationClass, OperationEffect, OperationId, OperationSpec, RequestEncoding, Result,
    Serialize, call_json,
};
use rsi_credentials_protocol::{CredentialAvailability, CredentialStoreFailure, SecretValue};
/// Exact fixed Exa credential operations, each held by a Configuration grant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExaOperation {
    /// Redacted credential availability.
    Status,
    /// One explicit secret write.
    Set,
    /// One explicit secret removal.
    Unset,
}
impl ExaOperation {
    /// Finite negotiated wire contract with no caller-selected credential target.
    #[expect(
        clippy::missing_panics_doc,
        reason = "Only fixed validated constants and infallible JSON flag serialization are unwrapped."
    )]
    pub fn spec(self) -> OperationSpec {
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            id: OperationId::new(
                "exa-credential",
                match self {
                    Self::Status => "status",
                    Self::Set => "set",
                    Self::Unset => "unset",
                },
                1,
            )
            .expect("static Exa operation"),
            access: OperationAccess::Credential,
            class: OperationClass::Data,
            effect: if self == Self::Status {
                OperationEffect::Read
            } else {
                OperationEffect::Mutation
            },
            encoding: RequestEncoding::Json,
            maximum_request_bytes: if self == Self::Set { 512 * 1024 } else { 1024 },
            maximum_response_bytes: 8192,
        }
    }
}
/// Exa availability without any secret or local store path.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExaCredentialStatus {
    /// Actual credential source availability.
    pub availability: CredentialAvailability,
    /// Whether the current store permits explicit mutation.
    pub editable: bool,
}
/// Independent credential receipt; no request or settings mutation follows.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExaCredentialReceipt {
    /// Present only for removal, indicating whether a value was removed.
    pub removed: Option<bool>,
}
/// Configuration-authorized discovery of active retrieval providers on the Host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RetrievalOperation {
    /// Lists active Search and Fetch provider descriptors without external network I/O.
    Providers,
}
impl RetrievalOperation {
    /// Finite negotiated wire contract for dynamic retrieval provider discovery.
    #[expect(
        clippy::missing_panics_doc,
        reason = "Only fixed validated constants are unwrapped."
    )]
    pub fn spec(self) -> OperationSpec {
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            id: OperationId::new("retrieval", "providers", 1).expect("static retrieval operation"),
            access: OperationAccess::Credential,
            class: OperationClass::Data,
            effect: OperationEffect::Read,
            encoding: RequestEncoding::Json,
            maximum_request_bytes: 1024,
            maximum_response_bytes: 32 * 1024,
        }
    }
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
    /// Whether this provider needs an independent Host credential.
    pub requires_credential: bool,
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
/// Typed access to the fixed Exa credential, without secret resolution.
#[derive(Clone, Debug)]
pub struct ExaClient {
    api: Arc<dyn ApiClient>,
}
impl ExaClient {
    /// Creates a typed proxy; availability is resolved when each operation is called.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self { api }
    }
    async fn call<I: Serialize + Sync, O: DeserializeOwned>(
        &self,
        operation: ExaOperation,
        input: &I,
    ) -> Result<O> {
        match call_json::<_, _, CredentialStoreFailure>(self.api.as_ref(), &operation.spec(), input)
            .await?
        {
            Ok(value) => Ok(value),
            Err(error) => Err(ApiError::Backend(error.to_string())),
        }
    }
    /// Reads the fixed Exa credential's redacted status.
    pub async fn status(&self) -> Result<ExaCredentialStatus> {
        self.call(ExaOperation::Status, &Empty {}).await
    }
    /// Sends one zeroizing secret and validates the independent write receipt.
    pub async fn set(&self, secret: SecretValue) -> Result<ExaCredentialReceipt> {
        #[derive(Serialize)]
        struct Set<'a> {
            secret: &'a str,
        }
        let result: ExaCredentialReceipt = self
            .call(
                ExaOperation::Set,
                &Set {
                    secret: secret.expose_secret(),
                },
            )
            .await?;
        if result.removed.is_some() {
            return Err(ApiError::OutcomeUnknown);
        }
        Ok(result)
    }
    /// Removes the fixed credential without replay or any follow-up request.
    pub async fn unset(&self) -> Result<ExaCredentialReceipt> {
        let result: ExaCredentialReceipt = self.call(ExaOperation::Unset, &Empty {}).await?;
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
