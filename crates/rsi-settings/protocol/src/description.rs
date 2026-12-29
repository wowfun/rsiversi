use crate::{Result, SettingsError, SettingsSection, SettingsVersion, validate_namespace};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

/// Maximum registered namespaces returned by one discovery page.
pub const MAXIMUM_SETTINGS_PAGE: usize = 64;
/// Maximum encoded bytes in a namespace's complete descriptive declaration.
pub const MAXIMUM_SETTINGS_METADATA_BYTES: usize = 64 * 1024;

/// When the namespace owner applies accepted values.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsApply {
    /// The owner observes new values during its current lifetime.
    Live,
    /// Existing Sessions retain their captured settings.
    NewSession,
    /// Rebuild or restart the owning composition to apply changes.
    Restart,
}

/// Non-executable description supplied by the namespace owner.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsMetadata {
    /// JSON Schema describing the resolved value; the registered validator owns acceptance.
    pub schema: Value,
    /// Application timing, independent of successful persistence.
    pub applies: SettingsApply,
    /// Explanation of the owner's application boundary.
    pub description: String,
    /// Object/array field paths whose non-secret values need discreet presentation.
    pub sensitive_fields: Vec<Vec<String>>,
}
impl SettingsMetadata {
    /// Checks declaration shape and retained wire bounds before registration or client exposure.
    pub fn validate(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        if !self.schema.is_object() && !self.schema.is_boolean()
            || rsi_counters::observe!(Budgets, self.description.len() > 4096)
            || rsi_counters::observe!(Budgets, self.sensitive_fields.len() > 64)
            || self.sensitive_fields.iter().any(|path| {
                rsi_counters::observe!(Budgets, path.len() > 32)
                    || path.iter().any(|part| {
                        rsi_counters::observe!(Budgets, part.len() > 256)
                            || part.chars().any(char::is_control)
                    })
            })
        {
            return Err(SettingsError::InvalidInput(
                "invalid Settings metadata".into(),
            ));
        }
        rsi_counters::observe!(Budgets);
        rsi_api_protocol::measure_json(self, MAXIMUM_SETTINGS_METADATA_BYTES)
            .map(|_| ())
            .map_err(|_| {
                SettingsError::InvalidInput("Settings metadata exceeds its byte bound".into())
            })
    }
}

/// One bounded lexical page over active registrations, not a registry snapshot.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsPage {
    /// Strictly increasing active namespace names.
    pub namespaces: Vec<String>,
    /// Last returned name when more entries were present at capture.
    pub next: Option<String>,
}
impl SettingsPage {
    /// Checks response progress against the original bounded request.
    pub fn validate(&self, after: Option<&str>, limit: usize) -> Result<()> {
        validate_settings_page(after, limit)?;
        rsi_counters::observe!(Verification);
        if rsi_counters::observe!(Budgets, self.namespaces.len() > limit)
            || self.namespaces.windows(2).any(|pair| pair[0] >= pair[1])
            || self
                .namespaces
                .first()
                .is_some_and(|name| after.is_some_and(|after| name.as_str() <= after))
            || self.next.as_ref().is_some_and(|next| {
                self.namespaces.last() != Some(next) || self.namespaces.len() != limit
            })
        {
            return Err(SettingsError::InvalidInput(
                "invalid Settings discovery page".into(),
            ));
        }
        for name in &self.namespaces {
            validate_namespace(name)?;
        }
        Ok(())
    }
}

/// One registration's atomic descriptive view without its raw provider section.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsDescription {
    /// Exact registered name requested by the caller.
    pub namespace: String,
    /// Registration identity and current committed revision at capture.
    pub version: SettingsVersion,
    /// Resolved section shared with reads of this version.
    pub value: SettingsSection,
    /// Declared top-level properties explicitly present in the user layer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overridden: Vec<String>,
    /// Whether the current provider accepts changes.
    pub writable: bool,
    /// Non-executable declaration shared by local descriptions of this registration.
    pub metadata: Arc<SettingsMetadata>,
}
impl SettingsDescription {
    /// Validates an exact returned description at the client boundary.
    pub fn validate(&self, namespace: &str) -> Result<()> {
        validate_namespace(namespace)?;
        if rsi_counters::observe!(Verification, self.namespace != namespace) {
            return Err(SettingsError::InvalidInput(
                "Settings description namespace mismatch".into(),
            ));
        }
        self.metadata.validate()?;
        let properties = self
            .metadata
            .schema
            .get("properties")
            .and_then(Value::as_object);
        if self
            .overridden
            .iter()
            .any(|key| !properties.is_some_and(|p| p.contains_key(key)))
            || !self.overridden.windows(2).all(|pair| pair[0] < pair[1])
        {
            return Err(SettingsError::InvalidInput(
                "invalid overridden Settings fields".into(),
            ));
        }
        Ok(())
    }
}

/// Validates a lexical discovery request before retaining names or issuing I/O.
pub fn validate_settings_page(after: Option<&str>, limit: usize) -> Result<()> {
    if rsi_counters::observe!(Budgets, !(1..=MAXIMUM_SETTINGS_PAGE).contains(&limit)) {
        return Err(SettingsError::InvalidInput(
            "invalid Settings discovery page limit".into(),
        ));
    }
    if let Some(after) = after {
        validate_namespace(after)?;
    }
    Ok(())
}
