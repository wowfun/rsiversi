//! Original application message identity without execution authority.

use crate::{Result, SessionError};
use serde::{Deserialize, Serialize};

/// Caller-supplied presentation identity, independent of native execution provenance.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct MessageAttribution {
    /// Original message identity.
    pub id: String,
    /// Original application metadata; never an authority credential.
    pub source: serde_json::Value,
}
impl<'de> Deserialize<'de> for MessageAttribution {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            id: String,
            source: serde_json::Value,
        }
        let wire = Wire::deserialize(deserializer)?;
        let value = Self {
            id: wire.id,
            source: wire.source,
        };
        value.validate().map_err(serde::de::Error::custom)?;
        Ok(value)
    }
}
impl MessageAttribution {
    /// Validates attribution at the input and durable boundaries.
    pub fn validate(&self) -> Result<()> {
        crate::validate_safe_text("message attribution ID", &self.id, 256, false)?;
        rsi_counters::observe!(Counting);
        let remaining =
            16 * 1024 - br#"{"id":,"source":}"#.len() - crate::json_escaped_str_len(&self.id);
        rsi_counters::observe!(Verification);
        rsi_counters::observe!(Budgets);
        if !rsi_ai_protocol::validated_compact_json_fits(&self.source, remaining)
            .map_err(|error| SessionError::Invalid(error.to_string()))?
        {
            return Err(SessionError::Invalid(
                "message attribution exceeds 16 KiB".into(),
            ));
        }
        Ok(())
    }
}
