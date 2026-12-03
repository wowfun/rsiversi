//! Bounded portable wire contract (`rsi-session-surfaces-api` v1) for live Session surfaces.
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use rsi_api_protocol::{
    ApiError, OperationAccess, OperationClass, OperationEffect, OperationId, OperationSpec,
    RequestEncoding,
};
use rsi_ui_protocol::{
    MAXIMUM_INPUT_BYTES, MAXIMUM_MODEL_REFERENCES, MAXIMUM_VIEW_BYTES, UiElement, UiView, bounded,
    digest_valid, name_valid,
};
use rsi_workspace_protocol::WorkspaceId;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Maximum active surfaces per `SessionId`.
pub const MAXIMUM_SURFACES_PER_SESSION: usize = 8;
/// Maximum active surfaces across the entire Host.
pub const MAXIMUM_HOST_SURFACES: usize = 32;
/// Shared Host-wide `ByteBudget` (`8 MiB`) reserved before surface publication.
pub const HOST_SURFACE_BUDGET_BYTES: usize = 8 * 1024 * 1024;
/// Maximum encoded declarative surface envelope (`128 KiB`).
pub const MAXIMUM_DECLARATIVE_SURFACE_BYTES: usize = MAXIMUM_VIEW_BYTES;
/// Maximum action bindings on a declarative surface (`32`).
pub const MAXIMUM_SURFACE_ACTIONS: usize = MAXIMUM_MODEL_REFERENCES;
/// Maximum encoded action bindings map (`64 KiB`).
pub const MAXIMUM_SURFACE_ACTIONS_BYTES: usize = MAXIMUM_INPUT_BYTES;
/// Maximum UTF-8 bytes for `sandbox_esm` `module_js` (`256 KiB`).
pub const MAXIMUM_SANDBOX_MODULE_JS_BYTES: usize = 256 * 1024;
/// Maximum UTF-8 bytes for `sandbox_esm` `style_css` (`64 KiB`).
pub const MAXIMUM_SANDBOX_STYLE_CSS_BYTES: usize = 64 * 1024;
/// Maximum encoded JSON `props` for `sandbox_esm` (`64 KiB`).
pub const MAXIMUM_SANDBOX_PROPS_BYTES: usize = 64 * 1024;
/// Maximum complete `sandbox_esm` surface envelope (`448 KiB`).
pub const MAXIMUM_SANDBOX_SURFACE_BYTES: usize = 448 * 1024;
/// Maximum snapshot response size (`4 MiB`).
pub const MAXIMUM_SNAPSHOT_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// Validation failure for external surface payloads or requests.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("invalid session surface payload: {0}")]
pub struct ValidationError(pub String);

/// Placement target within the workbench shell.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceSlot {
    /// Isolated peer tab in the right inspector dock (`sidebar.right.tab`).
    #[default]
    RightDockTab,
    /// Live Session surface card above the composer.
    TranscriptCard,
}

/// Closed Host-mediated declarative action binding.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SurfaceActionSpec {
    /// Prefills bounded text into the composer prompt without submitting.
    PrefillPrompt {
        /// Prompt text template (`{field}` placeholders expand from `UiElement::Input` values).
        template: String,
    },
    /// Opens the right-dock diff review tab on an optional relative workspace path.
    OpenDiff {
        /// Optional relative workspace path.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// Copies bounded UTF-8 text to the system clipboard.
    CopyText {
        /// Text to copy (`{field}` placeholders expand from `UiElement::Input` values).
        text: String,
    },
}

/// Closed capability set permitted for `sandbox_esm` frames.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxCapability {
    /// May request `prefill_prompt` via Host postMessage RPC.
    PrefillPrompt,
    /// May request `open_diff` via Host postMessage RPC.
    OpenDiff,
    /// May request `copy_text` via Host postMessage RPC.
    CopyText,
    /// May request confined `workspace_read_text` (`<= 64 KiB`, subject to operator confirmation on ephemeral surfaces).
    WorkspaceReadText,
}

/// Closed surface representation shared by `ui_mount` and `SessionSurfacesSnapshot`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SurfacePayload {
    /// Host-rendered declarative `UiView` reusing `rsi-ui-protocol` directly.
    Declarative {
        /// Standard `rsi-ui-protocol` declarative view (`<= 256` elements, `<= 128 KiB`).
        view: UiView,
        /// Closed Host action bindings referenced by `UiElement::Button` elements.
        #[serde(default)]
        actions: BTreeMap<String, SurfaceActionSpec>,
    },
    /// Opaque-origin `/plugin-sandbox.html` ES module surface (`rsi-sandbox-v1`).
    SandboxEsm {
        /// Human-readable surface title (`1..=256` bytes).
        title: String,
        /// ES module source exporting `render(root, api, props)` (`1..=256 KiB`).
        module_js: String,
        /// Optional scoped stylesheet (`<= 64 KiB`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style_css: Option<String>,
        /// Optional JSON props (`<= 64 KiB`).
        #[serde(default)]
        props: Value,
        /// Declared Host capabilities (`<= 4` unique entries).
        #[serde(default)]
        capabilities: Vec<SandboxCapability>,
    },
}

/// Input arguments for `ui_mount`.
/// Note: unknown top-level fields are rejected by the flattened `SurfacePayload`
/// (`#[serde(tag = "kind", deny_unknown_fields)]`) without triggering serde's
/// `#[serde(flatten)]` + outer `deny_unknown_fields` deserializer incompatibility.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MountSurfaceRequest {
    /// Session-unique surface identifier (`1..=128` ASCII `[A-Za-z0-9._-]`).
    pub surface_id: String,
    /// Target workbench outlet.
    #[serde(default)]
    pub slot: SurfaceSlot,
    /// Surface kind and payload.
    #[serde(flatten)]
    pub payload: SurfacePayload,
}

impl MountSurfaceRequest {
    /// Validates structural, semantic, and exact encoded-byte bounds.
    pub fn validate(&self) -> Result<(), ValidationError> {
        if !name_valid(&self.surface_id) || self.surface_id.starts_with('.') {
            return Err(ValidationError(
                "surface_id must be 1..=128 ASCII [A-Za-z0-9._-] without leading dot".into(),
            ));
        }
        match &self.payload {
            SurfacePayload::Declarative { view, actions } => {
                view.validate()
                    .map_err(|e| ValidationError(e.to_string()))?;
                if actions.len() > MAXIMUM_SURFACE_ACTIONS
                    || actions.keys().any(|name| !name_valid(name))
                {
                    return Err(ValidationError(
                        "declarative actions exceed 32 or use invalid action names".into(),
                    ));
                }
                for spec in actions.values() {
                    validate_action_spec(spec)?;
                }
                bounded(actions, MAXIMUM_SURFACE_ACTIONS_BYTES)
                    .map_err(|e| ValidationError(e.to_string()))?;
                for element in &view.elements {
                    if let UiElement::Button { action, .. } = element
                        && !actions.contains_key(action)
                    {
                        return Err(ValidationError(format!(
                            "button references undeclared action `{action}`"
                        )));
                    }
                }
                bounded(self, MAXIMUM_DECLARATIVE_SURFACE_BYTES)
                    .map_err(|e| ValidationError(e.to_string()))
            }
            SurfacePayload::SandboxEsm {
                title,
                module_js,
                style_css,
                props,
                capabilities,
            } => {
                if title.trim().is_empty() || title.len() > 256 {
                    return Err(ValidationError(
                        "sandbox_esm title must be 1..=256 UTF-8 bytes".into(),
                    ));
                }
                if module_js.trim().is_empty() || module_js.len() > MAXIMUM_SANDBOX_MODULE_JS_BYTES
                {
                    return Err(ValidationError(
                        "sandbox_esm module_js must be 1..=262144 UTF-8 bytes".into(),
                    ));
                }
                if let Some(css) = style_css
                    && css.len() > MAXIMUM_SANDBOX_STYLE_CSS_BYTES
                {
                    return Err(ValidationError(
                        "sandbox_esm style_css exceeds 64 KiB".into(),
                    ));
                }
                bounded(props, MAXIMUM_SANDBOX_PROPS_BYTES).map_err(|e| {
                    ValidationError(format!("sandbox_esm props exceed 64 KiB: {e}"))
                })?;
                let mut seen = BTreeSet::new();
                for cap in capabilities {
                    if !seen.insert(*cap) {
                        return Err(ValidationError(
                            "duplicate capability in sandbox_esm surface".into(),
                        ));
                    }
                }
                bounded(self, MAXIMUM_SANDBOX_SURFACE_BYTES)
                    .map_err(|e| ValidationError(e.to_string()))
            }
        }
    }

    /// Maximum legal byte size for this surface kind.
    pub const fn max_envelope_bytes(&self) -> usize {
        match &self.payload {
            SurfacePayload::Declarative { .. } => MAXIMUM_DECLARATIVE_SURFACE_BYTES,
            SurfacePayload::SandboxEsm { .. } => MAXIMUM_SANDBOX_SURFACE_BYTES,
        }
    }
}

fn validate_action_spec(spec: &SurfaceActionSpec) -> Result<(), ValidationError> {
    match spec {
        SurfaceActionSpec::PrefillPrompt { template } => {
            if template.is_empty() || template.len() > MAXIMUM_INPUT_BYTES {
                return Err(ValidationError(
                    "prefill_prompt template must be 1..=65536 bytes".into(),
                ));
            }
        }
        SurfaceActionSpec::OpenDiff { path } => {
            if let Some(p) = path
                && (p.is_empty() || p.len() > 1024 || p.starts_with('/') || p.contains('\0'))
            {
                return Err(ValidationError(
                    "open_diff path must be a bounded relative path".into(),
                ));
            }
        }
        SurfaceActionSpec::CopyText { text } => {
            if text.len() > MAXIMUM_INPUT_BYTES {
                return Err(ValidationError("copy_text exceeds 64 KiB".into()));
            }
        }
    }
    Ok(())
}

/// Input arguments for `ui_unmount`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnmountSurfaceRequest {
    /// Target surface identifier.
    pub surface_id: String,
    /// Optional optimistic concurrency fence; mismatch returns `stale_surface_revision`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
}

impl UnmountSurfaceRequest {
    /// Validates `surface_id` and revision fence.
    pub fn validate(&self) -> Result<(), ValidationError> {
        if !name_valid(&self.surface_id) || self.surface_id.starts_with('.') {
            return Err(ValidationError("invalid surface_id".into()));
        }
        if self.expected_revision == Some(0) {
            return Err(ValidationError("expected_revision must be nonzero".into()));
        }
        Ok(())
    }
}

/// Receipt returned by `ui_mount`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MountSurfaceReceipt {
    /// Published surface identifier.
    pub surface_id: String,
    /// Monotonic surface revision (`1` on first mount, incremented on in-place replacement).
    pub revision: u64,
    /// Always `true` when accepted into Host memory (distinct from client DOM rendering).
    pub published: bool,
    /// Number of currently attached `session-surfaces/observe/1` streams for this Session.
    pub attached_observers: usize,
}

/// Receipt returned by `ui_unmount`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnmountSurfaceReceipt {
    /// Target surface identifier.
    pub surface_id: String,
    /// True if an active surface was removed; false if already absent (when `expected_revision` was omitted).
    pub unmounted: bool,
    /// Removed surface's revision, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
}

/// One live surface inside a [`SessionSurfacesSnapshot`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedSurface {
    /// Surface identifier.
    pub surface_id: String,
    /// Monotonic revision of this surface.
    pub revision: u64,
    /// Target workbench outlet.
    pub slot: SurfaceSlot,
    /// Validated payload.
    pub payload: SurfacePayload,
}

/// Complete live surface state for one `SessionId`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSurfacesSnapshot {
    /// Session identifier.
    pub session_id: String,
    /// Monotonic per-Session publication sequence (`0` when empty).
    pub sequence: u64,
    /// Deterministically ordered active surfaces (`<= 8`).
    pub surfaces: Vec<PublishedSurface>,
}

/// Wire request for `session-surfaces/get/1` and `session-surfaces/observe/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSurfacesTargetRequest {
    /// Exact `SessionId`.
    pub session_id: String,
    /// Canonical 64-hex `SessionHeader` fingerprint.
    pub header_key: String,
}

impl SessionSurfacesTargetRequest {
    /// Checks bounded wire syntax before `SessionReads` lookup.
    pub fn validate(&self) -> rsi_api_protocol::Result<()> {
        if self.session_id.is_empty()
            || self.session_id.len() > 128
            || !digest_valid(&self.header_key)
        {
            return Err(ApiError::Invalid(
                "invalid Session surfaces target request".into(),
            ));
        }
        Ok(())
    }
}

/// Wire request for confined `session-surfaces/read-workspace-text/1` (`<= 64 KiB`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadWorkspaceTextRequest {
    /// Exact `SessionId`.
    pub session_id: String,
    /// Canonical 64-hex `SessionHeader` fingerprint.
    pub header_key: String,
    /// Relative workspace file path (no leading `/`, `..`, or symlink traversal).
    pub path: String,
    /// Optional workspace fence supplied by graduated workspace plugins to reject cross-workspace reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_workspace_id: Option<WorkspaceId>,
}

impl ReadWorkspaceTextRequest {
    /// Validates bounded request fields before confined filesystem access.
    pub fn validate(&self) -> rsi_api_protocol::Result<()> {
        if self.session_id.is_empty()
            || self.session_id.len() > 128
            || !digest_valid(&self.header_key)
            || self.path.is_empty()
            || self.path.len() > 1024
            || self.path.starts_with('/')
            || self.path.contains('\0')
        {
            return Err(ApiError::Invalid(
                "invalid workspace_read_text request".into(),
            ));
        }
        Ok(())
    }
}

/// Bounded UTF-8 reply for `session-surfaces/read-workspace-text/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadWorkspaceTextReply {
    /// Normalized relative workspace path.
    pub path: String,
    /// Exact UTF-8 file slice (`<= 64 KiB`).
    pub text: String,
    /// True when the underlying file exceeded `64 KiB` and was truncated at a UTF-8 boundary.
    pub truncated: bool,
}

/// Structured domain error returned by `session-surfaces` operations.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceDomainError {
    /// Machine-readable error code.
    pub code: String,
    /// Human-readable diagnostic.
    pub message: String,
}

/// Registered wire operations for `rsi-session-surfaces-api` v1.
pub fn operations() -> [OperationSpec; 3] {
    [
        get_operation(),
        observe_operation(),
        read_workspace_text_operation(),
    ]
}

/// Finite `session-surfaces/get/1` operation descriptor.
pub fn get_operation() -> OperationSpec {
    OperationSpec {
        protocol: rsi_api_protocol::wire_contract!(),
        id: OperationId::new("session-surfaces", "get", 1).expect("constant operation"),
        access: OperationAccess::Authenticated,
        class: OperationClass::Data,
        effect: OperationEffect::Read,
        encoding: RequestEncoding::Json,
        maximum_request_bytes: 1024,
        maximum_response_bytes: MAXIMUM_SNAPSHOT_RESPONSE_BYTES,
    }
}

/// Streaming `session-surfaces/observe/1` operation descriptor.
pub fn observe_operation() -> OperationSpec {
    OperationSpec {
        protocol: rsi_api_protocol::wire_contract!(),
        id: OperationId::new("session-surfaces", "observe", 1).expect("constant operation"),
        access: OperationAccess::Authenticated,
        class: OperationClass::Subscription,
        effect: OperationEffect::Read,
        encoding: RequestEncoding::Json,
        maximum_request_bytes: 1024,
        maximum_response_bytes: MAXIMUM_SNAPSHOT_RESPONSE_BYTES,
    }
}

/// Finite `session-surfaces/read-workspace-text/1` operation descriptor (`<= 64 KiB` text).
pub fn read_workspace_text_operation() -> OperationSpec {
    OperationSpec {
        protocol: rsi_api_protocol::wire_contract!(),
        id: OperationId::new("session-surfaces", "read-workspace-text", 1)
            .expect("constant operation"),
        access: OperationAccess::Authenticated,
        class: OperationClass::Data,
        effect: OperationEffect::Read,
        encoding: RequestEncoding::Json,
        maximum_request_bytes: 4096,
        maximum_response_bytes: 96 * 1024,
    }
}

/// Generated protocol descriptor for package and connection admission.
pub fn protocol_descriptor() -> rsi_api_protocol::ProtocolDescriptor {
    rsi_api_protocol::wire_contract!()
}
