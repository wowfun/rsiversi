use super::{
    ApiClient, ApiError, Arc, Deserialize, Empty, Never, OperationAccess, OperationClass,
    OperationEffect, OperationId, OperationSpec, RequestEncoding, Result, Serialize, call_json,
    revision,
};
use serde_json::Value;

/// A settings snapshot and its credential status request cover this many deployments.
pub const MAXIMUM_PROVIDER_DEPLOYMENTS: usize = 64;

/// Provider families permitted in managed configuration.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum ProviderKind {
    /// `OpenAI` Responses and optional Image capabilities.
    Openai,
    /// Explicit OpenAI-compatible Chat Completions capability.
    OpenaiCompatible,
    /// `DeepSeek` with explicit Responses or Chat Completions configuration.
    Deepseek,
    /// Anthropic Messages.
    Anthropic,
    /// Gemini content generation.
    Gemini,
}
impl ProviderKind {
    /// Existing provider plugin and credential-owner identity.
    pub const fn owner(self) -> &'static str {
        match self {
            Self::Openai => "rsi.ai.provider.openai",
            Self::OpenaiCompatible => "rsi.ai.provider.openai-compatible",
            Self::Deepseek => "rsi.ai.provider.deepseek",
            Self::Anthropic => "rsi.ai.provider.anthropic",
            Self::Gemini => "rsi.ai.provider.gemini",
        }
    }
}
/// One definition, validated by its selected concrete provider before publication.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ManagedProvider {
    /// Closed provider family; it cannot name an arbitrary plugin.
    pub provider: ProviderKind,
    /// The existing factory's closed non-secret configuration document.
    pub config: Value,
}
/// Desired and observed applied managed-provider revisions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProvidersSnapshot {
    /// Durable desired revision as exact decimal text.
    pub desired_revision: String,
    /// Last successfully converged desired revision in this owner generation.
    pub applied_revision: String,
    /// Desired provider configurations, without secrets.
    pub deployments: Arc<Vec<ManagedProvider>>,
    /// Whether the current desired configuration is still converging.
    pub applying: bool,
    /// Bounded diagnostic for failed convergence; absence does not prove connectivity.
    pub diagnostic: Option<String>,
}
fn validate_deployments(deployments: &[ManagedProvider]) -> Result<()> {
    if deployments.len() > MAXIMUM_PROVIDER_DEPLOYMENTS
        || rsi_api_protocol::measure_json(deployments, 1024 * 1024).is_err()
    {
        return Err(ApiError::Invalid(
            "invalid managed provider snapshot".into(),
        ));
    }
    Ok(())
}

impl ProvidersSnapshot {
    fn checked_revision(&self) -> Result<u64> {
        let desired = revision(&self.desired_revision)?;
        if revision(&self.applied_revision)? > desired
            || self
                .diagnostic
                .as_ref()
                .is_some_and(|value| value.len() > 4096)
        {
            return Err(ApiError::Invalid(
                "invalid managed provider snapshot".into(),
            ));
        }
        Ok(desired)
    }

    /// Checks external response bounds and revision consistency.
    pub fn validate(&self) -> Result<()> {
        self.checked_revision()?;
        validate_deployments(&self.deployments)
    }

    fn validate_receipt(&self, next: u64, expected: &[ManagedProvider]) -> Result<()> {
        if self.checked_revision().ok() != Some(next) || self.deployments.as_slice() != expected {
            return Err(ApiError::OutcomeUnknown);
        }
        Ok(())
    }
}

/// Outcome of optional stored-key cleanup after a committed provider removal.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKeyOutcome {
    /// Cleanup was not requested or the address could still be in use.
    Kept,
    /// The stored entry was removed.
    Removed,
    /// The store had no such entry.
    Absent,
    /// The store rejected the cleanup before publication.
    Failed,
    /// The store could not confirm the outcome.
    Unknown,
}

/// Removing one provider cannot be rolled back by a later credential failure.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderRemoval {
    /// Committed desired configuration and actual convergence state.
    pub snapshot: ProvidersSnapshot,
    /// Result for this deployment's stored key only.
    pub credential: ProviderKeyOutcome,
}

/// Exact managed-provider wire operations.
#[derive(Clone, Copy, Debug)]
pub enum ProvidersOperation {
    /// Explicit account status for a saved deployment.
    Quota,
    /// Explicit provider model-list request; no configuration is persisted.
    Discover,
    /// Read current desired/applied state.
    Read,
    /// Preflight and apply one desired replacement against its revision.
    Replace,
    /// Remove one deployment and optionally clean up its exclusive stored key.
    Remove,
}
impl ProvidersOperation {
    /// Returns the registered finite wire contract.
    ///
    /// # Panics
    /// Panics if the static operation identities are invalid.
    pub fn spec(self) -> OperationSpec {
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            id: OperationId::new(
                "providers",
                match self {
                    Self::Quota => "quota",
                    Self::Discover => "discover",
                    Self::Read => "read",
                    Self::Replace => "replace",
                    Self::Remove => "remove",
                },
                if matches!(self, Self::Discover) { 2 } else { 1 },
            )
            .expect("static operation"),
            access: OperationAccess::Credential,
            class: OperationClass::Data,
            effect: match self {
                Self::Read | Self::Discover | Self::Quota => OperationEffect::Read,
                Self::Replace | Self::Remove => OperationEffect::Mutation,
            },
            encoding: RequestEncoding::Json,
            maximum_request_bytes: if matches!(self, Self::Quota | Self::Remove) {
                1024
            } else {
                2 * 1024 * 1024
            },
            maximum_response_bytes: match self {
                Self::Discover => rsi_ai_protocol::MAX_DISCOVERY_BYTES,
                Self::Quota => 32 * 1024,
                _ => 2 * 1024 * 1024,
            },
        }
    }
}
/// Managed provider configuration client; no operation tests a remote model implicitly.
#[derive(Clone, Debug)]
pub struct ManagedProvidersClient {
    pub(crate) api: Arc<dyn ApiClient>,
}
impl ManagedProvidersClient {
    /// Creates a typed proxy; availability is resolved when each operation is called.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self { api }
    }
    async fn call<I: Serialize + Sync>(
        &self,
        operation: ProvidersOperation,
        input: &I,
    ) -> Result<ProvidersSnapshot> {
        match call_json::<_, ProvidersSnapshot, Never>(self.api.as_ref(), &operation.spec(), input)
            .await?
        {
            Ok(value) => Ok(value),
            Err(never) => match never {},
        }
    }
    /// Reads desired configuration and the actual convergence result.
    pub async fn read(&self) -> Result<ProvidersSnapshot> {
        let snapshot = self.call(ProvidersOperation::Read, &Empty {}).await?;
        snapshot.validate()?;
        Ok(snapshot)
    }
    /// Replaces once; desired publication and successful convergence are separate facts.
    pub async fn replace(
        &self,
        expected_revision: &str,
        deployments: Vec<ManagedProvider>,
    ) -> Result<ProvidersSnapshot> {
        #[derive(Serialize)]
        struct Replace<'a> {
            expected_revision: &'a str,
            deployments: &'a [ManagedProvider],
        }
        let next = revision(expected_revision)?
            .checked_add(1)
            .ok_or_else(|| ApiError::Invalid("provider revision exhausted".into()))?;
        validate_deployments(&deployments)?;
        let snapshot = self
            .call(
                ProvidersOperation::Replace,
                &Replace {
                    expected_revision,
                    deployments: &deployments,
                },
            )
            .await?;
        snapshot.validate_receipt(next, &deployments)?;
        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> ProvidersSnapshot {
        ProvidersSnapshot {
            desired_revision: "8".into(),
            applied_revision: "7".into(),
            deployments: vec![ManagedProvider {
                provider: ProviderKind::Deepseek,
                config: Value::String(String::new()),
            }]
            .into(),
            applying: true,
            diagnostic: None,
        }
    }

    #[test]
    fn deployment_limit_includes_json_escaping_and_array_framing() {
        let mut reply = snapshot();
        let remaining = 1024 * 1024 - serde_json::to_vec(&reply.deployments).unwrap().len();
        Arc::make_mut(&mut reply.deployments)[0].config =
            Value::String("\n".repeat(remaining / 2) + &"x".repeat(remaining % 2));
        assert_eq!(
            serde_json::to_vec(&reply.deployments).unwrap().len(),
            1024 * 1024
        );
        reply.validate().unwrap();
        Arc::make_mut(&mut reply.deployments)[0].config = Value::String("x".repeat(remaining + 1));
        assert!(matches!(reply.validate(), Err(ApiError::Invalid(_))));
        let mut reply = snapshot();
        let definitions = Arc::make_mut(&mut reply.deployments);
        definitions.resize(MAXIMUM_PROVIDER_DEPLOYMENTS + 1, definitions[0].clone());
        assert!(matches!(reply.validate(), Err(ApiError::Invalid(_))));
    }

    #[test]
    fn a_replacement_needs_an_exact_echo_and_consistent_convergence() {
        let request = snapshot();
        let verify = |reply: &ProvidersSnapshot| reply.validate_receipt(8, &request.deployments);
        let mut reply = request.clone();
        assert!(Arc::ptr_eq(&request.deployments, &reply.deployments));
        assert!(verify(&reply).is_ok());
        reply.applied_revision = "9".into();
        assert_eq!(verify(&reply), Err(ApiError::OutcomeUnknown));
        reply.applied_revision = "8".into();
        reply.desired_revision = "08".into();
        assert_eq!(verify(&reply), Err(ApiError::OutcomeUnknown));
        reply.desired_revision = "9".into();
        assert_eq!(verify(&reply), Err(ApiError::OutcomeUnknown));
        reply.desired_revision = "8".into();
        reply.diagnostic = Some("x".repeat(4097));
        assert_eq!(verify(&reply), Err(ApiError::OutcomeUnknown));
        reply.diagnostic = None;
        Arc::make_mut(&mut reply.deployments)[0].provider = ProviderKind::Openai;
        assert_eq!(request.deployments[0].provider, ProviderKind::Deepseek);
        assert_eq!(verify(&reply), Err(ApiError::OutcomeUnknown));
    }
}
