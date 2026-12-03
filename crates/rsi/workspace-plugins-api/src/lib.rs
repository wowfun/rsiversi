//! Portable `v1` wire contract (`rsi-workspace-plugins-api`) for `.rsi/plugins/` discovery,
//! content-hashed approval, single-read delivery verification, and two-phase graduation.
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use rsi_api_protocol::{
    ApiError, OperationAccess, OperationClass, OperationEffect, OperationId, OperationSpec,
    RequestEncoding,
};
use rsi_session_surfaces_api::{
    MAXIMUM_SANDBOX_PROPS_BYTES, SandboxCapability, SurfaceActionSpec, SurfacePayload, SurfaceSlot,
};
use rsi_ui_protocol::{bounded, digest_valid, name_valid};
use rsi_workspace_protocol::WorkspaceId;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Maximum discovered plugins per `.rsi/plugins/` directory scan.
pub const MAXIMUM_DISCOVERED_PLUGINS: usize = 32;
/// Maximum raw `.rsi/plugins/` directory entries visited per scan before reporting `truncated: true`.
pub const MAXIMUM_VISITED_PLUGIN_DENTRIES: usize = 256;
/// Maximum flat depth-1 regular files inside one `<plugin_id>/` directory.
pub const MAXIMUM_FILES_PER_PLUGIN: usize = 8;
/// Maximum bytes for `plugin.json` (`128 KiB` so `64 KiB` `props` + manifest envelope always fit).
pub const MAXIMUM_PLUGIN_JSON_BYTES: usize = 128 * 1024;
/// Maximum bytes for `view.json` (`128 KiB`).
pub const MAXIMUM_PLUGIN_VIEW_BYTES: usize = 128 * 1024;
/// Maximum bytes for `index.js` (`256 KiB`).
pub const MAXIMUM_PLUGIN_MODULE_JS_BYTES: usize = 256 * 1024;
/// Maximum bytes for `style.css` (`64 KiB`).
pub const MAXIMUM_PLUGIN_STYLE_CSS_BYTES: usize = 64 * 1024;
/// Maximum aggregate bytes read across one `workspace-plugins/list/1` scan (`4 MiB`).
pub const MAXIMUM_SCAN_TOTAL_BYTES: usize = 4 * 1024 * 1024;
/// Maximum encoded wire response bytes for `workspace-plugins/list/1` and `observe/1` (`6 MiB`).
pub const MAXIMUM_LIST_RESPONSE_BYTES: usize = 6 * 1024 * 1024;

/// Validation error for workspace plugin manifests or wire requests.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("invalid workspace plugin: {0}")]
pub struct ValidationError(pub String);

/// Validates a portable `plugin_id` (`1..=64` ASCII `[a-z0-9][a-z0-9._-]*`, never dot-prefixed or trailing-dot).
#[must_use]
pub fn plugin_id_valid(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    if bytes.last() == Some(&b'.') {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(*b, b'.' | b'_' | b'-'))
}

/// Execution model of a `.rsi/plugins/<plugin_id>/` package.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspacePluginKind {
    /// Host-rendered `rsi-ui-protocol::UiView` stored in `view.json`.
    Declarative,
    /// Opaque-origin `/plugin-sandbox.html` ES module stored in `index.js` (+ optional `style.css`).
    SandboxEsm,
}

/// On-disk `plugin.json` manifest (`format_version == 1`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspacePluginManifest {
    /// Schema format version (`1`).
    pub format_version: u32,
    /// Exact directory name (`plugin_id`).
    pub id: String,
    /// Human-readable title (`1..=256` UTF-8 bytes).
    pub title: String,
    /// Workbench slot (`right_dock_tab` or `transcript_card`).
    #[serde(default)]
    pub slot: SurfaceSlot,
    /// Surface kind (`declarative` or `sandbox_esm`).
    pub kind: WorkspacePluginKind,
    /// Closed Host actions for `declarative` plugins.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub actions: BTreeMap<String, SurfaceActionSpec>,
    /// Optional stylesheet filename (`"style.css"`) for `sandbox_esm` plugins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    /// Optional bounded JSON props (`<= 64 KiB`) for `sandbox_esm` plugins.
    #[serde(default)]
    pub props: Value,
    /// Declared Host RPC capabilities for `sandbox_esm` plugins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<SandboxCapability>,
}

impl WorkspacePluginManifest {
    /// Validates manifest fields and bounds before reading payload files.
    pub fn validate(&self, expected_dir_id: &str) -> Result<(), ValidationError> {
        if self.format_version != 1 {
            return Err(ValidationError(format!(
                "unsupported plugin.json format_version {}",
                self.format_version
            )));
        }
        if !plugin_id_valid(&self.id) || self.id != expected_dir_id {
            return Err(ValidationError(
                "plugin.json id must match directory name and satisfy [a-z0-9][a-z0-9._-]{0,63}"
                    .into(),
            ));
        }
        if self.title.trim().is_empty() || self.title.len() > 256 {
            return Err(ValidationError("title must be 1..=256 UTF-8 bytes".into()));
        }
        match self.kind {
            WorkspacePluginKind::Declarative => {
                if self.style.is_some() || !self.capabilities.is_empty() || !self.props.is_null() {
                    return Err(ValidationError(
                        "declarative plugin.json cannot declare style, capabilities, or props"
                            .into(),
                    ));
                }
                if self.actions.len() > 32 || self.actions.keys().any(|k| !name_valid(k)) {
                    return Err(ValidationError(
                        "declarative actions exceed 32 or use invalid names".into(),
                    ));
                }
                bounded(&self.actions, 64 * 1024).map_err(|e| ValidationError(e.to_string()))?;
            }
            WorkspacePluginKind::SandboxEsm => {
                if !self.actions.is_empty() {
                    return Err(ValidationError(
                        "sandbox_esm plugin.json cannot declare declarative actions".into(),
                    ));
                }
                if let Some(style_file) = &self.style
                    && style_file != "style.css"
                {
                    return Err(ValidationError(
                        "sandbox_esm style field must be omitted or exactly \"style.css\"".into(),
                    ));
                }
                bounded(&self.props, MAXIMUM_SANDBOX_PROPS_BYTES)
                    .map_err(|e| ValidationError(format!("props exceed 64 KiB: {e}")))?;
                let mut seen = BTreeSet::new();
                for cap in &self.capabilities {
                    if !seen.insert(*cap) {
                        return Err(ValidationError(
                            "duplicate capability in plugin.json".into(),
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Exact sorted set of regular depth-1 filenames permitted in `<plugin_id>/`.
    #[must_use]
    pub fn expected_filenames(&self) -> BTreeSet<&'static str> {
        match self.kind {
            WorkspacePluginKind::Declarative => BTreeSet::from(["plugin.json", "view.json"]),
            WorkspacePluginKind::SandboxEsm => {
                let mut set = BTreeSet::from(["index.js", "plugin.json"]);
                if self.style.as_deref() == Some("style.css") {
                    set.insert("style.css");
                }
                set
            }
        }
    }
}

/// Computes the canonical `ContentSha256` over `(format_version = 1, raw_plugin_json, kind, sorted [(rel_path, exact_bytes)])`.
#[must_use]
pub fn compute_closure_sha256(
    raw_plugin_json: &[u8],
    kind: WorkspacePluginKind,
    sorted_files: &[(&str, &[u8])],
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"rsi-workspace-plugin-closure-v1\0");
    hasher.update(1_u32.to_le_bytes());
    hasher.update((raw_plugin_json.len() as u64).to_le_bytes());
    hasher.update(raw_plugin_json);
    let kind_bytes = match kind {
        WorkspacePluginKind::Declarative => b"declarative".as_slice(),
        WorkspacePluginKind::SandboxEsm => b"sandbox_esm".as_slice(),
    };
    hasher.update((kind_bytes.len() as u64).to_le_bytes());
    hasher.update(kind_bytes);
    hasher.update((sorted_files.len() as u64).to_le_bytes());
    for (rel_path, exact_bytes) in sorted_files {
        hasher.update((rel_path.len() as u64).to_le_bytes());
        hasher.update(rel_path.as_bytes());
        hasher.update((exact_bytes.len() as u64).to_le_bytes());
        hasher.update(exact_bytes);
    }
    hex::encode(hasher.finalize())
}

/// Approval state reported by inert `.rsi/plugins/` discovery.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginApprovalState {
    /// Exact `ContentSha256` and capabilities match Settings and `enabled == true`.
    Approved,
    /// Unapproved or `ContentSha256` / capability set drifted since approval.
    ApprovalRequired,
    /// Explicitly disabled by owner in Settings.
    Disabled,
    /// Malformed manifest, undeclared files, or bounds violation on disk.
    Invalid,
}

/// Summary entry returned by `workspace-plugins/list/1` and `observe/1`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveredWorkspacePlugin {
    /// Directory / manifest identifier.
    pub plugin_id: String,
    /// Human-readable title (falls back to `plugin_id` if invalid).
    pub title: String,
    /// Target workbench slot.
    pub slot: SurfaceSlot,
    /// Surface kind (`declarative` or `sandbox_esm`).
    pub kind: WorkspacePluginKind,
    /// Computed closure SHA-256 when valid on disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_sha256: Option<String>,
    /// Declared Host RPC capabilities.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declared_capabilities: Vec<SandboxCapability>,
    /// Current Settings approval status.
    pub approval_state: PluginApprovalState,
    /// Diagnostic reason when `approval_state == Invalid`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<String>,
    /// Verified payload materialized in the same single-read pass when `approval_state == Approved` (`S2`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loaded: Option<LoadedWorkspacePlugin>,
}

/// Request for `workspace-plugins/list/1` and `workspace-plugins/observe/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListWorkspacePluginsRequest {
    /// Registered `WorkspaceId`.
    pub workspace_id: WorkspaceId,
}

/// Reply for `workspace-plugins/list/1` and stream frame for `workspace-plugins/observe/1`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspacePluginsListReply {
    /// Echoed `WorkspaceId`.
    pub workspace_id: WorkspaceId,
    /// True when `ExecutionLocation::Local` (`false` on SSH workspaces).
    pub supported_location: bool,
    /// True when `.rsi/plugins/` exceeded `32` plugins or `256` raw directory entries (`R36`).
    #[serde(default)]
    pub truncated: bool,
    /// Deterministically sorted discovered entries (`<= 32`).
    pub plugins: Vec<DiscoveredWorkspacePlugin>,
}

/// Request for `workspace-plugins/load/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoadWorkspacePluginRequest {
    /// Registered `WorkspaceId`.
    pub workspace_id: WorkspaceId,
    /// Target `plugin_id`.
    pub plugin_id: String,
}

impl LoadWorkspacePluginRequest {
    /// Checks request syntax before filesystem access.
    pub fn validate(&self) -> rsi_api_protocol::Result<()> {
        if !plugin_id_valid(&self.plugin_id) {
            return Err(ApiError::Invalid("invalid plugin_id".into()));
        }
        Ok(())
    }
}

/// Verified payload returned by `workspace-plugins/load/1` from a single no-follow read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoadedWorkspacePlugin {
    /// Registered `WorkspaceId`.
    pub workspace_id: WorkspaceId,
    /// Target `plugin_id`.
    pub plugin_id: String,
    /// Verified closure SHA-256 matching Settings approval.
    pub content_sha256: String,
    /// Target workbench slot.
    pub slot: SurfaceSlot,
    /// Materialized surface payload constructed from the verified in-memory bytes.
    pub payload: SurfacePayload,
}

/// Owner-only request for `workspace-plugins/set-approval/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetWorkspacePluginApprovalRequest {
    /// Registered `WorkspaceId`.
    pub workspace_id: WorkspaceId,
    /// Target `plugin_id`.
    pub plugin_id: String,
    /// Exact 64-hex `ContentSha256` being approved (required unless `remove == true`).
    #[serde(default)]
    pub expected_content_sha256: String,
    /// Desired enablement state (ignored when `remove == true`).
    #[serde(default)]
    pub enabled: bool,
    /// When `true`, removes the stored approval entry from Settings (`rsi.workspace-plugins`), reclaiming map capacity.
    #[serde(default)]
    pub remove: bool,
}

impl SetWorkspacePluginApprovalRequest {
    /// Validates syntax before Settings mutation.
    pub fn validate(&self) -> rsi_api_protocol::Result<()> {
        if !plugin_id_valid(&self.plugin_id)
            || (!self.remove && !digest_valid(&self.expected_content_sha256))
        {
            return Err(ApiError::Invalid(
                "invalid set-approval plugin_id or expected_content_sha256".into(),
            ));
        }
        Ok(())
    }
}

/// Receipt returned by `workspace-plugins/set-approval/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspacePluginApprovalReceipt {
    /// Registered `WorkspaceId`.
    pub workspace_id: WorkspaceId,
    /// Target `plugin_id`.
    pub plugin_id: String,
    /// Approved `ContentSha256` (empty when `removed == true`).
    pub content_sha256: String,
    /// Committed enablement state (`false` when `removed == true`).
    pub enabled: bool,
    /// True when the approval entry was removed from Settings.
    #[serde(default)]
    pub removed: bool,
}

/// Owner-only request for `workspace-plugins/graduate/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraduateSurfaceRequest {
    /// Active `SessionId` owning the live surface.
    pub session_id: String,
    /// Canonical 64-hex `SessionHeader` fingerprint.
    pub header_key: String,
    /// Live `surface_id` in `SessionSurfaces`.
    pub surface_id: String,
    /// Exact live surface `revision` displayed to the operator (`R5`; mismatch fails with `stale_surface_revision`).
    pub expected_revision: u64,
    /// Destination `<plugin_id>` under `.rsi/plugins/`.
    pub plugin_id: String,
    /// Whether an existing `<plugin_id>` directory may be atomically replaced (`false` by default; `R4`).
    #[serde(default)]
    pub overwrite: bool,
}

impl GraduateSurfaceRequest {
    /// Checks request bounds before acquiring Session or filesystem handles.
    pub fn validate(&self) -> rsi_api_protocol::Result<()> {
        if self.session_id.is_empty()
            || self.session_id.len() > 128
            || !digest_valid(&self.header_key)
            || !name_valid(&self.surface_id)
            || self.expected_revision == 0
            || !plugin_id_valid(&self.plugin_id)
        {
            return Err(ApiError::Invalid("invalid graduate surface request".into()));
        }
        Ok(())
    }
}

/// Receipt returned by `workspace-plugins/graduate/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraduateSurfaceReceipt {
    /// Resolved `WorkspaceId`.
    pub workspace_id: WorkspaceId,
    /// Graduated `plugin_id`.
    pub plugin_id: String,
    /// Approved `ContentSha256` written to disk and Settings.
    pub content_sha256: String,
    /// Target workbench slot.
    pub slot: SurfaceSlot,
}

/// Structured domain error returned by `workspace-plugins` operations.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspacePluginDomainError {
    /// Machine-readable error code (`approval_required`, `already_exists`, `surface_not_found`, etc.).
    pub code: String,
    /// Human-readable diagnostic.
    pub message: String,
    /// Observed on-disk `ContentSha256`, when available (e.g. on `approval_required` drift).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_sha256: Option<String>,
}

/// Registered wire operations for `rsi-workspace-plugins-api` v1.
pub fn operations() -> [OperationSpec; 5] {
    [
        list_operation(),
        observe_operation(),
        load_operation(),
        set_approval_operation(),
        graduate_operation(),
    ]
}

/// `workspace-plugins/list/1` operation descriptor.
pub fn list_operation() -> OperationSpec {
    OperationSpec {
        protocol: rsi_api_protocol::wire_contract!(),
        id: OperationId::new("workspace-plugins", "list", 1).expect("constant operation"),
        access: OperationAccess::Authenticated,
        class: OperationClass::Data,
        effect: OperationEffect::Read,
        encoding: RequestEncoding::Json,
        maximum_request_bytes: 1024,
        maximum_response_bytes: MAXIMUM_LIST_RESPONSE_BYTES,
    }
}

/// Streaming `workspace-plugins/observe/1` operation descriptor (`R19`).
pub fn observe_operation() -> OperationSpec {
    OperationSpec {
        protocol: rsi_api_protocol::wire_contract!(),
        id: OperationId::new("workspace-plugins", "observe", 1).expect("constant operation"),
        access: OperationAccess::Authenticated,
        class: OperationClass::Subscription,
        effect: OperationEffect::Read,
        encoding: RequestEncoding::Json,
        maximum_request_bytes: 1024,
        maximum_response_bytes: MAXIMUM_LIST_RESPONSE_BYTES,
    }
}

/// `workspace-plugins/load/1` operation descriptor.
pub fn load_operation() -> OperationSpec {
    OperationSpec {
        protocol: rsi_api_protocol::wire_contract!(),
        id: OperationId::new("workspace-plugins", "load", 1).expect("constant operation"),
        access: OperationAccess::Authenticated,
        class: OperationClass::Data,
        effect: OperationEffect::Read,
        encoding: RequestEncoding::Json,
        maximum_request_bytes: 1024,
        maximum_response_bytes: 1024 * 1024,
    }
}

/// Owner-only `workspace-plugins/set-approval/1` operation descriptor.
pub fn set_approval_operation() -> OperationSpec {
    OperationSpec {
        protocol: rsi_api_protocol::wire_contract!(),
        id: OperationId::new("workspace-plugins", "set-approval", 1).expect("constant operation"),
        access: OperationAccess::Credential,
        class: OperationClass::Control,
        effect: OperationEffect::Mutation,
        encoding: RequestEncoding::Json,
        maximum_request_bytes: 4096,
        maximum_response_bytes: 16 * 1024,
    }
}

/// Owner-only `workspace-plugins/graduate/1` operation descriptor.
pub fn graduate_operation() -> OperationSpec {
    OperationSpec {
        protocol: rsi_api_protocol::wire_contract!(),
        id: OperationId::new("workspace-plugins", "graduate", 1).expect("constant operation"),
        access: OperationAccess::Credential,
        class: OperationClass::Data,
        effect: OperationEffect::Mutation,
        encoding: RequestEncoding::Json,
        maximum_request_bytes: 4096,
        maximum_response_bytes: 64 * 1024,
    }
}

/// Generated protocol descriptor for package and connection admission.
pub fn protocol_descriptor() -> rsi_api_protocol::ProtocolDescriptor {
    rsi_api_protocol::wire_contract!()
}
