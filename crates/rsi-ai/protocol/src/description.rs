//! Generation-pinned model capability reads without invocation authority.

use crate::{AiContractError, LanguageProfile, ModelRef, PreparedCallSnapshot};
use serde::{Deserialize, Serialize};

/// Committed route identity and its authoritative semantic profile.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Wire")]
pub struct LanguageModelDescription {
    model: ModelRef,
    profile: LanguageProfile,
    config_generation: u64,
    endpoint_fingerprint: String,
    protocol: String,
    transport: String,
    provider_family: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    display_name: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    model: ModelRef,
    profile: LanguageProfile,
    config_generation: u64,
    endpoint_fingerprint: String,
    protocol: String,
    transport: String,
    provider_family: String,
    #[serde(default)]
    display_name: Option<String>,
}
impl TryFrom<Wire> for LanguageModelDescription {
    type Error = AiContractError;
    fn try_from(wire: Wire) -> Result<Self, Self::Error> {
        Self::new(
            wire.model,
            wire.profile,
            wire.config_generation,
            wire.endpoint_fingerprint,
            wire.protocol,
            wire.transport,
            wire.provider_family,
        )?
        .with_display_name(wire.display_name)
    }
}
impl LanguageModelDescription {
    /// Joins one validated profile with its committed registration identity.
    pub fn new(
        model: ModelRef,
        profile: LanguageProfile,
        config_generation: u64,
        endpoint_fingerprint: impl Into<String>,
        protocol: impl Into<String>,
        transport: impl Into<String>,
        provider_family: impl Into<String>,
    ) -> Result<Self, AiContractError> {
        let description = Self {
            model,
            profile,
            config_generation,
            endpoint_fingerprint: endpoint_fingerprint.into(),
            protocol: protocol.into(),
            transport: transport.into(),
            provider_family: provider_family.into(),
            display_name: None,
        };
        description.validate()?;
        Ok(description)
    }
    /// Attaches an optional validated UI display name without affecting execution identity.
    pub fn with_display_name(
        mut self,
        display_name: Option<String>,
    ) -> Result<Self, AiContractError> {
        if let Some(ref name) = display_name {
            crate::validate_model_display_name("display_name", name)
                .map_err(AiContractError::invalid)?;
        }
        self.display_name = display_name;
        Ok(self)
    }
    /// Optional operator-configured UI display name for this model.
    #[must_use]
    pub fn display_name(&self) -> Option<&str> {
        self.display_name.as_deref()
    }
    /// Exact route supplied to description or Prepare.
    pub fn model(&self) -> &ModelRef {
        &self.model
    }
    /// Semantic capabilities from that registration.
    pub fn profile(&self) -> &LanguageProfile {
        &self.profile
    }
    /// Transfers the already validated profile to an invocation planner.
    pub fn into_profile(self) -> LanguageProfile {
        self.profile
    }
    /// Provider Fiber generation; meaningful alongside endpoint/protocol/profile identity.
    pub fn config_generation(&self) -> u64 {
        self.config_generation
    }
    /// Revalidates all externally decoded fields.
    pub fn validate(&self) -> Result<(), AiContractError> {
        self.model.validate()?;
        self.profile
            .validate()
            .map_err(|error| AiContractError::invalid(error.to_string()))?;
        if self.config_generation == 0 {
            return Err(AiContractError::invalid(
                "model description has zero generation",
            ));
        }
        for (name, text) in [
            ("endpoint_fingerprint", &self.endpoint_fingerprint),
            ("protocol", &self.protocol),
            ("transport", &self.transport),
            ("provider_family", &self.provider_family),
        ] {
            crate::validate_identifier(name, text).map_err(AiContractError::invalid)?;
        }
        if let Some(ref name) = self.display_name {
            crate::validate_model_display_name("display_name", name)
                .map_err(AiContractError::invalid)?;
        }
        Ok(())
    }
    /// Recovers the exact described configuration used by an actual Language attempt.
    pub fn from_snapshot(snapshot: &PreparedCallSnapshot) -> Result<Self, AiContractError> {
        let settings = snapshot
            .language_settings
            .as_ref()
            .ok_or_else(|| AiContractError::invalid("prepared call has no Language profile"))?;
        Self::new(
            ModelRef::new(&snapshot.deployment_id, &snapshot.model)?,
            settings.profile.clone(),
            snapshot.config_generation,
            &snapshot.endpoint_fingerprint,
            &snapshot.protocol,
            &snapshot.transport,
            &snapshot.provider_family,
        )
    }
}
