//! Native preset catalog and authoring; defaults and Draft selection retain their owners.
use super::{Empty, Never};
use rsi_agent_session_protocol::AgentPresetId;
use rsi_api_protocol::{
    ApiClient, ApiError, OperationAccess, OperationClass, OperationEffect, OperationId,
    OperationSpec, RequestEncoding, Result, call_json,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};

/// Operations against the actual composition catalog.
#[derive(Clone, Copy, Debug)]
pub enum AgentPresetsOperation {
    /// Ordered, path-free catalog with its current default.
    List,
    /// Change visibility of shipped legacy modes.
    SetLegacy,
    /// Identity and compilation health for an explicit preset or the default.
    Resolve,
    /// Exact root source and any editable switches.
    Document,
    /// Convert an unsaved draft without executing a Profile.
    Form,
    /// Copy a preset or edit an existing user root.
    Put,
    /// Remove the observed user preset.
    Delete,
}
impl AgentPresetsOperation {
    /// Returns the negotiated operation and encoded byte limits.
    ///
    /// # Panics
    /// Static operation names must be valid API identities.
    pub fn spec(self) -> OperationSpec {
        const DOCUMENT: usize = 4 * 1024 * 1024;
        let (name, version, effect, maximum_request_bytes, maximum_response_bytes) = match self {
            Self::SetLegacy => ("set-legacy", 1, OperationEffect::Mutation, 1024, 4096),
            Self::List => ("list", 3, OperationEffect::Read, 1024, 16 * 1024 * 1024),
            Self::Resolve => ("resolve", 1, OperationEffect::Read, 1024, 4096),
            Self::Document => ("document", 2, OperationEffect::Read, 1024, DOCUMENT),
            Self::Form => ("form", 1, OperationEffect::Read, DOCUMENT, DOCUMENT),
            Self::Put => ("put", 1, OperationEffect::Mutation, DOCUMENT, 4096),
            Self::Delete => ("delete", 1, OperationEffect::Mutation, 1024, 4096),
        };
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            id: OperationId::new("agent-presets", name, version).expect("static operation"),
            access: OperationAccess::Credential,
            class: OperationClass::Data,
            effect,
            encoding: RequestEncoding::Json,
            maximum_request_bytes,
            maximum_response_bytes,
        }
    }
}

/// Visibility in Session mode pickers. Exact identity access is independent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModeVisibility {
    /// Shown subject to per-mode preferences.
    Offered,
    /// Requires the Legacy preference.
    Legacy,
    /// Available to explicit callers only.
    Hidden,
}

/// A conditional change to the Legacy preference.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetLegacy {
    /// Exact observed Settings revision.
    pub version: rsi_settings_protocol::SettingsVersion,
    /// Whether to offer Legacy Mode.
    pub enabled: bool,
}

/// One catalog row; absence of `broken` proves compilation, not activation.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentPresetRow {
    /// Human picker classification.
    pub visibility: ModeVisibility,
    /// Exact catalog identity.
    pub id: AgentPresetId,
    /// Winning root class, without the filesystem path.
    pub source: crate::PluginPresetSource,
    /// Optional display name from the owning metadata file.
    pub name: Option<String>,
    /// Optional description from the owning metadata file.
    pub description: Option<String>,
    /// Safe catalog diagnostic for a broken source.
    pub broken: Option<String>,
}

/// Exact identity lookup. An omitted id selects the Host's current default.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentPresetResolveRequest {
    /// Explicit preset identity when supplied.
    pub id: Option<AgentPresetId>,
}

/// One winning composition. A missing identity is represented by a null reply.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentPresetResolution {
    /// Identity that was inspected.
    pub id: AgentPresetId,
    /// Redacted compilation diagnostic from the catalog.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub broken: Option<String>,
}

/// Fresh catalog in the source owner's precedence and display order.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentPresetList {
    /// Whether the owner offers Legacy Mode.
    pub legacy_enabled: bool,
    /// Effective ID, including a selection that currently has no matching row.
    pub default: AgentPresetId,
    /// Registration and revision of the Settings choice used for this roster.
    pub version: rsi_settings_protocol::SettingsVersion,
    /// At most 256 rows, with unique identities.
    pub presets: Vec<AgentPresetRow>,
}

/// Native composition document format.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentPresetFormat {
    /// RSI Profile TOML preset document.
    Toml,
}

/// Exact native composition source.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentPresetDocument {
    /// Requested identity.
    pub id: AgentPresetId,
    /// Language of the returned source.
    pub format: AgentPresetFormat,
    /// Complete source without conversion or truncation.
    pub content: String,
    /// Opaque root version, present only for writable sources.
    pub revision: Option<String>,
    /// Direct literal switches. Read-only sources have none.
    pub controls: Vec<AgentPresetControl>,
    /// Optional display name.
    pub name: Option<String>,
    /// Optional description.
    pub description: Option<String>,
}

/// Exact document lookup; identifiers are validated during decoding.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentPresetDocumentRequest {
    /// Preset to read from the winning root.
    pub id: AgentPresetId,
}

/// Definite document lookup failures, distinct from transport availability.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentPresetDocumentError {
    /// No root supplied the requested identity.
    NotFound,
    /// The winning source could not be read as bounded UTF-8 text.
    Broken {
        /// Safe diagnostic from the owning catalog.
        reason: String,
    },
}

/// One editable, directly declared plugin instance in the root.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentPresetControl {
    /// Instance identity in this draft.
    pub id: String,
    /// Declared plugin name.
    pub plugin: String,
    /// Local literal or implicit switch, before patches.
    pub enabled: bool,
}

/// One unsaved source and any unapplied changes to its literal switches.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentPresetDraft {
    /// Root TOML.
    pub content: String,
    /// Instance ID to requested state.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub changes: BTreeMap<String, bool>,
}

/// A view of a draft without compilation, publication or durable identity.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentPresetForm {
    /// Updated TOML only when the request changed switches.
    pub content: Option<String>,
    /// Literal switches for the resulting source.
    pub controls: Vec<AgentPresetControl>,
}

/// A create-if-absent copy or a conditional edit.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentPresetPut {
    /// Materialize the winning source and its siblings as a new user preset.
    Copy {
        /// Current source identity.
        source: AgentPresetId,
        /// Fresh identity for the copy.
        id: AgentPresetId,
        /// Optional display name.
        name: Option<String>,
    },
    /// Validate and replace just the root file.
    Edit {
        /// Existing writable user preset.
        id: AgentPresetId,
        /// Observed root revision.
        expected: String,
        /// Proposed root and pending switches.
        draft: AgentPresetDraft,
    },
}

impl AgentPresetPut {
    /// Target identity for the receipt.
    pub fn id(&self) -> &AgentPresetId {
        match self {
            Self::Copy { id, .. } | Self::Edit { id, .. } => id,
        }
    }
}

/// Delete an observed, writable user preset.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentPresetDelete {
    /// Preset to remove.
    pub id: AgentPresetId,
    /// Observed root revision.
    pub expected: String,
}

/// A completed change to the catalog.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentPresetReceipt {
    /// Identity actually changed.
    pub id: AgentPresetId,
}

/// Definite, path-free authoring failures.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentPresetEditError {
    /// Source or target is absent.
    NotFound,
    /// The observed source has been replaced.
    Conflict,
    /// The target belongs to an immutable layer or is protected from deletion.
    ReadOnly,
    /// The copy would shadow or overwrite an existing identity.
    Exists,
    /// The source cannot be copied within the catalog's filesystem rules.
    CannotCopy,
    /// The draft is invalid.
    Invalid {
        /// Categorical, path-free diagnosis.
        reason: String,
    },
}

/// Typed catalog access through the caller's existing API connection.
#[derive(Clone, Debug)]
pub struct AgentPresetsClient {
    api: Arc<dyn ApiClient>,
}
impl AgentPresetsClient {
    /// Uses this connection's origin and negotiated registrations.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self { api }
    }

    /// Reads a fresh catalog without building a generation.
    pub async fn list(&self) -> Result<AgentPresetList> {
        let list: AgentPresetList = match call_json::<_, _, Never>(
            self.api.as_ref(),
            &AgentPresetsOperation::List.spec(),
            &Empty {},
        )
        .await?
        {
            Ok(list) => list,
            Err(never) => match never {},
        };
        let mut ids = std::collections::BTreeSet::new();
        if list.presets.len() > 256 || list.presets.iter().any(|row| !ids.insert(&row.id)) {
            return Err(ApiError::Invalid("invalid Agent preset catalog".into()));
        }
        Ok(list)
    }

    /// Updates the Legacy switch against the observed roster version.
    pub async fn set_legacy(
        &self,
        input: &SetLegacy,
    ) -> Result<std::result::Result<rsi_settings_protocol::SettingsVersion, AgentPresetEditError>>
    {
        call_json(
            self.api.as_ref(),
            &AgentPresetsOperation::SetLegacy.spec(),
            input,
        )
        .await
    }

    /// Resolves one identity independently of roster size.
    pub async fn resolve(
        &self,
        id: Option<&AgentPresetId>,
    ) -> Result<Option<AgentPresetResolution>> {
        let resolution: Option<AgentPresetResolution> = match call_json::<_, _, Never>(
            self.api.as_ref(),
            &AgentPresetsOperation::Resolve.spec(),
            &AgentPresetResolveRequest { id: id.cloned() },
        )
        .await?
        {
            Ok(value) => value,
            Err(never) => match never {},
        };
        if let (Some(wanted), Some(row)) = (id, &resolution)
            && wanted != &row.id
        {
            return Err(ApiError::Invalid(
                "Agent preset lookup identity differs".into(),
            ));
        }
        Ok(resolution)
    }

    /// Reads an exact document or a definite catalog failure.
    pub async fn document(
        &self,
        id: &AgentPresetId,
    ) -> Result<std::result::Result<AgentPresetDocument, AgentPresetDocumentError>> {
        let result: std::result::Result<AgentPresetDocument, AgentPresetDocumentError> = call_json(
            self.api.as_ref(),
            &AgentPresetsOperation::Document.spec(),
            &AgentPresetDocumentRequest { id: id.clone() },
        )
        .await?;
        if result.as_ref().is_ok_and(|document| &document.id != id) {
            return Err(ApiError::Invalid(
                "Agent preset document identity differs".into(),
            ));
        }
        Ok(result)
    }

    /// Convert an unsaved draft on an explicit change of view.
    pub async fn form(
        &self,
        draft: &AgentPresetDraft,
    ) -> Result<std::result::Result<AgentPresetForm, AgentPresetEditError>> {
        call_json(
            self.api.as_ref(),
            &AgentPresetsOperation::Form.spec(),
            draft,
        )
        .await
    }

    /// Copy or save once against the supplied precondition.
    pub async fn put(
        &self,
        request: &AgentPresetPut,
    ) -> Result<std::result::Result<AgentPresetReceipt, AgentPresetEditError>> {
        self.write(AgentPresetsOperation::Put, request.id(), request)
            .await
    }

    /// Delete once against the supplied revision.
    pub async fn delete(
        &self,
        request: &AgentPresetDelete,
    ) -> Result<std::result::Result<AgentPresetReceipt, AgentPresetEditError>> {
        self.write(AgentPresetsOperation::Delete, &request.id, request)
            .await
    }

    async fn write(
        &self,
        operation: AgentPresetsOperation,
        id: &AgentPresetId,
        request: &(impl Serialize + Sync),
    ) -> Result<std::result::Result<AgentPresetReceipt, AgentPresetEditError>> {
        let result: std::result::Result<AgentPresetReceipt, AgentPresetEditError> =
            call_json(self.api.as_ref(), &operation.spec(), request).await?;
        if result.as_ref().is_ok_and(|receipt| &receipt.id != id) {
            return Err(ApiError::OutcomeUnknown);
        }
        Ok(result)
    }
}
