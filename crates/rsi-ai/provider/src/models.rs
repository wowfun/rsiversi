//! Exact model declarations shared by concrete Language adapters.

use rsi_ai_protocol::{
    AiError, DispatchStatus, ErrorKind, ErrorPhase, LanguageModelLimits, LanguageModelProfiles,
    LanguageRequest, MessageContent, ReasoningEffortId, ReasoningEffortProfile,
};
use std::collections::BTreeMap;

fn invalid_language_profile(message: impl Into<String>) -> AiError {
    AiError::new(
        ErrorKind::InvalidRequest,
        ErrorPhase::Prepare,
        DispatchStatus::NotStarted,
        message,
    )
    .expect("catalog diagnostics are static")
}

/// Per-model translations for semantic effort levels with distinct API spellings.
pub type EffortValues = BTreeMap<String, BTreeMap<ReasoningEffortId, Option<String>>>;

/// Validated model facts for one endpoint generation.
#[derive(Clone, Debug, Default)]
pub struct ModelCatalog {
    profiles: LanguageModelProfiles,
    names: BTreeMap<String, String>,
    efforts: BTreeMap<String, ReasoningEffortProfile>,
    images: BTreeMap<String, bool>,
    values: EffortValues,
}

impl ModelCatalog {
    /// Adopts the configured maps after checking cross-references once.
    pub fn new(
        profiles: BTreeMap<String, LanguageModelLimits>,
        names: BTreeMap<String, String>,
        efforts: BTreeMap<String, ReasoningEffortProfile>,
        images: BTreeMap<String, bool>,
        values: EffortValues,
    ) -> Result<Self, AiError> {
        let profiles = LanguageModelProfiles::try_from(profiles)
            .map_err(|error| invalid_language_profile(error.reason()))?;
        if names
            .keys()
            .chain(efforts.keys())
            .chain(images.keys())
            .any(|id| profiles.get(id).is_none())
        {
            return Err(invalid_language_profile(
                "model settings name an unconfigured model",
            ));
        }
        let mut names = names;
        for name in names.values_mut() {
            let trimmed = name.trim();
            rsi_ai_protocol::validate_model_display_name("model display name", trimmed)
                .map_err(invalid_language_profile)?;
            if trimmed.len() != name.len() {
                *name = trimmed.to_owned();
            }
        }
        for (model, entries) in &values {
            let Some(declaration) = efforts.get(model) else {
                return Err(invalid_language_profile(
                    "an API value needs a declared reasoning level",
                ));
            };
            for (id, value) in entries {
                if !declaration.supported().contains(id) {
                    return Err(invalid_language_profile(
                        "API value names an undeclared reasoning level",
                    ));
                }
                if let Some(value) = value {
                    rsi_ai_protocol::validate_identifier("reasoning API value", value)
                        .map_err(invalid_language_profile)?;
                } else if id.as_str() != "off" {
                    return Err(invalid_language_profile(
                        "only off accepts a null API value",
                    ));
                }
            }
        }
        Ok(Self {
            profiles,
            names,
            efforts,
            images,
            values,
        })
    }

    /// Checks declarations for a protocol that does not accept custom effort spellings.
    pub fn require_fixed_levels(&self, levels: &[&str]) -> Result<(), AiError> {
        if !self.values.is_empty()
            || self.efforts.values().any(|profile| {
                profile
                    .supported()
                    .iter()
                    .any(|level| !levels.contains(&level.as_str()))
            })
        {
            return Err(invalid_language_profile(
                "unexpected reasoning level or custom API value",
            ));
        }
        Ok(())
    }

    /// Declares the owned fields in the provider's prepared state. The factory
    /// adds its fixed struct and provider-specific endpoint fields separately.
    pub fn retained_bytes(
        &self,
        deployment: &str,
        credential: &rsi_credentials_protocol::CredentialRef,
        retry: Option<&crate::DeploymentRetryPolicy>,
    ) -> usize {
        // Retry policies admit at most sixteen single-byte failure kinds.
        let mut bytes = deployment.len()
            + credential.owner().as_str().len()
            + credential.slot().len()
            + 16 * size_of::<ErrorKind>();
        if let Some(codes) = retry.and_then(|policy| policy.codes.as_deref()) {
            // One shared slice, including its strong and weak reference counts.
            bytes += 2 * size_of::<usize>()
                + size_of_val(codes)
                + codes.iter().map(String::capacity).sum::<usize>();
        }
        for (model, _) in self.profiles.iter() {
            bytes += size_of::<(String, LanguageModelLimits)>() + model.len();
        }
        for (model, name) in &self.names {
            bytes += size_of::<(String, String)>() + model.len() + name.len();
        }
        for model in self.images.keys() {
            bytes += size_of::<(String, bool)>() + model.len();
        }
        for (model, profile) in &self.efforts {
            bytes += size_of_val(model)
                + model.len()
                + size_of_val(profile)
                + size_of_val(profile.supported());
            for id in profile.supported().iter().chain(profile.default_effort()) {
                bytes += id.as_str().len();
            }
        }
        for (model, entries) in &self.values {
            bytes += size_of_val(model) + model.len() + size_of_val(entries);
            for (id, value) in entries {
                bytes += size_of_val(id)
                    + id.as_str().len()
                    + size_of_val(value)
                    + value.as_ref().map_or(0, String::len);
            }
        }
        bytes
    }

    /// Adds one capacity declaration for a programmatically configured endpoint.
    pub fn insert(
        &mut self,
        model: impl Into<String>,
        limits: LanguageModelLimits,
    ) -> Result<(), AiError> {
        self.profiles
            .insert(model, limits)
            .map_err(|error| invalid_language_profile(error.reason()))
    }

    /// Adds a display name to an existing model without replacing one.
    pub fn declare_display_name(&mut self, model: String, name: String) -> Result<(), AiError> {
        self.limits(&model)?;
        let trimmed = if name.trim().len() == name.len() {
            name
        } else {
            name.trim().to_owned()
        };
        rsi_ai_protocol::validate_model_display_name("model display name", &trimmed)
            .map_err(invalid_language_profile)?;
        match self.names.entry(model) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(trimmed);
                Ok(())
            }
            std::collections::btree_map::Entry::Occupied(_) => Err(invalid_language_profile(
                "duplicate model display name declaration",
            )),
        }
    }

    /// Returns the optional operator-configured UI display name for a model.
    #[must_use]
    pub fn display_name(&self, model: &str) -> Option<&str> {
        self.names.get(model).map(String::as_str)
    }

    /// Adds an effort declaration to an existing model without replacing one.
    pub fn declare_efforts(
        &mut self,
        model: String,
        efforts: ReasoningEffortProfile,
    ) -> Result<(), AiError> {
        self.limits(&model)?;
        match self.efforts.entry(model) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(efforts);
                Ok(())
            }
            std::collections::btree_map::Entry::Occupied(_) => Err(invalid_language_profile(
                "duplicate model effort declaration",
            )),
        }
    }

    /// Enumerates the exact configured model limits.
    pub fn profiles(&self) -> &LanguageModelProfiles {
        &self.profiles
    }

    /// Returns the limits for the requested model.
    pub fn limits(&self, model: &str) -> Result<LanguageModelLimits, AiError> {
        self.profiles.get(model).ok_or_else(|| {
            invalid_language_profile("language model has no configured capacity profile")
        })
    }

    /// Exposes the semantic choices for catalog publication.
    pub fn efforts(&self, model: &str) -> ReasoningEffortProfile {
        self.efforts.get(model).cloned().unwrap_or_default()
    }

    /// Consults the exact input override before the endpoint default.
    pub fn images(&self, model: &str, default: bool) -> bool {
        self.images.get(model).copied().unwrap_or(default)
    }

    /// Checks direct adapter calls without constructing the public model description.
    pub fn validate(
        &self,
        model: &str,
        request: &LanguageRequest,
        default_images: bool,
    ) -> Result<(), AiError> {
        self.limits(model)?;
        let unsupported = |message| {
            AiError::new(
                ErrorKind::Unsupported,
                ErrorPhase::Prepare,
                DispatchStatus::NotStarted,
                message,
            )
            .expect("unsupported features have static diagnostics")
        };
        if let Some(level) = request.settings().reasoning_effort()
            && !self
                .efforts
                .get(model)
                .is_some_and(|profile| profile.supported().contains(level))
        {
            return Err(unsupported(
                "selected model does not declare the requested reasoning effort",
            ));
        }
        if request.unique_media_bytes() != 0
            && !self.images(model, default_images)
            && request.messages().iter().any(|message| {
                message.content().iter().any(|part| match part {
                    MessageContent::Image(_) => true,
                    MessageContent::ToolResult { content, .. } => content
                        .iter()
                        .any(|item| matches!(item, MessageContent::Image(_))),
                    _ => false,
                })
            })
        {
            return Err(unsupported("selected model does not accept image input"));
        }
        Ok(())
    }

    /// Borrows the accepted request choice, or the model's declared default.
    pub fn selected<'a>(
        &'a self,
        model: &str,
        request: &'a LanguageRequest,
    ) -> Option<&'a ReasoningEffortId> {
        request
            .settings()
            .reasoning_effort()
            .or_else(|| self.efforts.get(model)?.default_effort())
    }

    /// Translates an admitted level only while constructing provider JSON.
    pub fn api_value<'a>(&'a self, model: &str, level: &'a ReasoningEffortId) -> Option<&'a str> {
        if let Some(value) = self.values.get(model).and_then(|map| map.get(level)) {
            return value.as_deref();
        }
        Some(level.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_overrides_require_declared_models_and_levels() {
        let model = "small";
        let limits = || {
            BTreeMap::from([(
                model.into(),
                LanguageModelLimits::new(8192, 1024, 2048).unwrap(),
            )])
        };
        let off = ReasoningEffortId::new("off").unwrap();
        let high = ReasoningEffortId::new("high").unwrap();
        let profile =
            || ReasoningEffortProfile::new(vec![off.clone(), high.clone()], None).unwrap();
        assert!(
            ModelCatalog::new(
                limits(),
                BTreeMap::new(),
                BTreeMap::from([("other".into(), profile())]),
                BTreeMap::new(),
                BTreeMap::new()
            )
            .is_err()
        );
        assert!(
            ModelCatalog::new(
                limits(),
                BTreeMap::new(),
                BTreeMap::new(),
                BTreeMap::from([("other".into(), true)]),
                BTreeMap::new()
            )
            .is_err()
        );
        assert!(
            ModelCatalog::new(
                limits(),
                BTreeMap::from([("other".into(), "Other".into())]),
                BTreeMap::new(),
                BTreeMap::new(),
                BTreeMap::new()
            )
            .is_err()
        );
        for invalid in ["", "   ", "bad\nname", &"a".repeat(257)] {
            assert!(
                ModelCatalog::new(
                    limits(),
                    BTreeMap::from([(model.into(), invalid.into())]),
                    BTreeMap::new(),
                    BTreeMap::new(),
                    BTreeMap::new()
                )
                .is_err()
            );
        }
        let named = ModelCatalog::new(
            limits(),
            BTreeMap::from([(model.into(), "DeepSeek 极速版".into())]),
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(named.display_name(model), Some("DeepSeek 极速版"));
        assert_eq!(named.display_name("other"), None);

        let with_value = |level, value: Option<&str>| {
            ModelCatalog::new(
                limits(),
                BTreeMap::new(),
                BTreeMap::from([(model.into(), profile())]),
                BTreeMap::new(),
                BTreeMap::from([(
                    model.into(),
                    BTreeMap::from([(level, value.map(str::to_owned))]),
                )]),
            )
        };
        assert!(with_value(ReasoningEffortId::new("max").unwrap(), Some("x")).is_err());
        assert!(with_value(high.clone(), None).is_err());
        assert!(with_value(off.clone(), Some("")).is_err());
        let omit = with_value(off.clone(), None).unwrap();
        let alias = with_value(off.clone(), Some("disabled")).unwrap();
        assert_eq!(omit.api_value(model, &off), None);
        assert_eq!(alias.api_value(model, &off), Some("disabled"));
        assert_eq!(alias.api_value(model, &high), Some("high"));
        let credential = rsi_credentials_protocol::CredentialRef::new("test", "default").unwrap();
        assert_eq!(
            omit.retained_bytes("local", &credential, None) + "disabled".len(),
            alias.retained_bytes("local", &credential, None)
        );
    }
}
