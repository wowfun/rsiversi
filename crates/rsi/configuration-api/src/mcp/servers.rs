use super::{Deserialize, McpError, McpStatus, SecretValue, Serialize, ServerStatus};
use rsi_mcp_protocol::ServerConfig;
use rsi_settings_protocol::SettingsVersion;
use std::collections::BTreeMap;

/// The caller's editable server rows plus independent live observations.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McpServers {
    /// Private registration identity and revision, including hidden rows.
    pub version: SettingsVersion,
    /// Whether local process management and file discovery are available.
    pub can_manage_stdio: bool,
    /// Managed entries. Profile and SSH entries are not editable here.
    pub servers: Vec<ServerConfig>,
    /// Redacted actual status including fixed entries.
    pub status: McpStatus,
}

/// Decode-only secret. No request or error formatter can print the value.
#[derive(Debug)]
pub struct McpSecret(pub SecretValue);
impl<'de> Deserialize<'de> for McpSecret {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        SecretValue::new(String::deserialize(input)?)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

/// Conditional connector mutation. A draft cannot supply an origin.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpSave {
    /// Observed version before editing.
    pub expected: SettingsVersion,
    /// One edit or reviewed batch.
    pub change: McpChange,
}

/// Changes permitted through the managed connector owner.
#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum McpChange {
    /// Replace one managed server, retaining unedited credential references.
    Upsert {
        /// Exact non-secret connection definition.
        server: ServerConfig,
        /// Fresh bearer (`bearer`) or named environment values.
        #[serde(default)]
        secrets: BTreeMap<String, McpSecret>,
        /// Confirmation of a new or changed executable, arguments and environment.
        #[serde(default)]
        confirm_stdio: bool,
    },
    /// Delete an existing managed definition.
    Remove {
        /// Exact managed identity.
        id: String,
    },
    /// Add a reviewed batch of disabled servers without credentials.
    Import {
        /// Selected rows from the scan.
        servers: Vec<ServerConfig>,
    },
}

/// A live connection outcome is separate from durable success.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum McpConvergence {
    /// Committed settings have reached the live owner.
    Applied,
    /// The owner was busy or a newer write superseded this one.
    PendingReload,
    /// Connection or retirement failed.
    Failed {
        /// Safe failure category.
        error: McpError,
    },
}

/// Receipt for a committed server change.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McpSaveReceipt {
    /// Saved version, server definitions and current live observation.
    pub saved: McpServers,
    /// What happened after durable publication.
    pub convergence: McpConvergence,
    /// A superseded private secret could not be removed from Credentials.
    pub credentials_retained: bool,
}

/// Explicit test of a saved, enabled server.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McpProbe {
    /// Do not launch a different saved command after an edit.
    pub expected: SettingsVersion,
    /// Exact server identity.
    pub id: String,
}

/// Isolated connection test outcome. A failed probe does not replace current status.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum McpProbeResult {
    /// The isolated server completed discovery and shut down.
    Passed {
        /// Discovered Tool names and readiness.
        server: ServerStatus,
    },
    /// Discovery or cleanup failed.
    Failed {
        /// Closed transport or cleanup failure.
        error: McpError,
    },
}

/// One supported configuration source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum McpSource {
    /// Codex user TOML.
    Codex,
    /// Claude Code global and project server records.
    ClaudeCode,
    /// Kimi Code user JSON.
    KimiCode,
    /// `ZCode` user JSON.
    Zcode,
    /// Antigravity user JSON.
    Antigravity,
}

/// No paths or parser errors cross this boundary.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum McpFileState {
    /// File could be read and parsed.
    Read,
    /// Config file not found.
    Missing,
    /// Access failed or the file was too large.
    Unreadable,
    /// Unsupported or malformed document.
    Invalid,
}

/// Inert review data from one source. A relative executable needs operator resolution before save.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McpCandidate {
    /// Disabled server definition, without authentication or environment entries.
    pub server: ServerConfig,
    /// Project-scoped entries require individual review.
    pub project: bool,
    /// Whether the external configuration had explicitly disabled this server.
    pub disabled: bool,
}

/// Reviewable results for one of the five fixed locations.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McpScan {
    /// Original tool.
    pub source: McpSource,
    /// Outcome of opening and parsing the file.
    pub state: McpFileState,
    /// Whether any entries were ineligible for import.
    pub skipped: bool,
    /// Inert candidate list.
    pub candidates: Vec<McpCandidate>,
}
