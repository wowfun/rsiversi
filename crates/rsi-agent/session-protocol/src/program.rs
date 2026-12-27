//! Execution ownership and foreground Tool bounds.
use crate::{EffectId, Result, SessionId, TurnId};
use serde::{Deserialize, Serialize};

/// Maximum in-flight foreground nested calls and native Program RPC requests.
/// Context replay enforces this same durable active-effect bound.
pub const MAXIMUM_PROGRAM_OUTSTANDING_CALLS: usize = 10;
/// Maximum UTF-8 script bytes.
pub const MAXIMUM_PROGRAM_SCRIPT_BYTES: usize = 64 * 1024;
/// Maximum encoded curated result bytes.
pub const MAXIMUM_PROGRAM_RESULT_BYTES: usize = 256 * 1024;
/// Execution ownership is independent of inherited history and tree presentation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[allow(missing_docs)]
pub enum ExecutionOwner {
    /// Normal activation-owned child, with its exact creator Turn.
    TurnActivation {
        session_id: SessionId,
        turn_id: TurnId,
    },
    /// An enabled application plugin acting for its exact live parent.
    Plugin {
        session_id: SessionId,
        plugin: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool: Option<PluginToolOrigin>,
    },
}

/// A plugin delegation performed within this exact started model Tool.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PluginToolOrigin {
    /// Turn that started the tool.
    pub turn_id: TurnId,
    /// Effect identifying the Tool intent and its start.
    pub effect_id: EffectId,
}
impl ExecutionOwner {
    /// Session whose authority the creator exercised.
    pub const fn session_id(&self) -> &SessionId {
        match self {
            Self::TurnActivation { session_id, .. } | Self::Plugin { session_id, .. } => session_id,
        }
    }

    /// Checks the durable creator identity.
    pub fn validate(&self) -> Result<()> {
        if let Self::Plugin { plugin, .. } = self {
            crate::validate_plugin_name(plugin)?;
        }
        Ok(())
    }
}
