use super::{
    DomainSnapshot, Result, SandboxMode, SessionError, SessionHeader, validate_safe_diagnostic,
};
use serde::{Deserialize, Serialize};

/// How to resolve an actual approval requirement in this Session.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum ApprovalPromptPolicy {
    /// Consult the configured approval answerers.
    #[default]
    Ask,
    /// Deny the requested action without asking an answerer.
    Never,
}

/// The knobs and preset identity selected together by the Session owner.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SessionPermission {
    /// Public name from the contributing permission preset catalog.
    pub preset: String,
    /// Requested filesystem boundary.
    pub sandbox: SandboxMode,
    /// Resolution policy for actions that still require approval.
    pub approval: ApprovalPromptPolicy,
}

impl SessionPermission {
    /// Session domain shared by the permission command and its execution consumers.
    pub const DOMAIN: &'static str = "rsi.permission";
    /// Current persisted permission selection format.
    pub const VERSION: u32 = 2;
    /// Owner-only command updating the selected pair of knobs.
    pub const COMMAND: &'static str = "rsi.permission.select";
    /// Owner command changing an exact Session approval rule.
    pub const REMEMBER: &'static str = "rsi.permission.remember";
    /// Owner command enabling or disabling isolated review.
    pub const AUTO_REVIEW: &'static str = "rsi.permission.auto-review";
    /// Projection of the selection used by connected clients.
    pub const VIEW: &'static str = "rsi.permission.view";

    /// Resolves a native composer's selection from the standard permission catalog.
    pub fn standard(name: &str) -> Result<Self> {
        let (sandbox, approval) = match name {
            "read-only" => (SandboxMode::ReadOnly, ApprovalPromptPolicy::Ask),
            "workspace-write" => (SandboxMode::WorkspaceWrite, ApprovalPromptPolicy::Ask),
            "danger-full-access" => (SandboxMode::DangerFullAccess, ApprovalPromptPolicy::Never),
            _ => {
                return Err(SessionError::Invalid(
                    "Unknown standard permission preset".into(),
                ));
            }
        };
        Ok(Self {
            preset: name.into(),
            sandbox,
            approval,
        })
    }

    /// Validates a catalog name crossing the command or persistence boundary.
    pub fn validate(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        validate_safe_diagnostic("permission preset", &self.preset)
    }

    /// Bounds an inherited sandbox to the narrower ceiling frozen for this child.
    pub fn bounded_sandbox(header: &SessionHeader, selected: SandboxMode) -> SandboxMode {
        if header.execution_owner().is_none() {
            return selected;
        }
        Self::narrower_sandbox(header.settings().sandbox(), selected)
    }

    /// Intersects a delegate's filesystem scope with its caller's authority.
    pub fn narrower_sandbox(first: SandboxMode, second: SandboxMode) -> SandboxMode {
        use SandboxMode::{DangerFullAccess, ReadOnly, WorkspaceWrite};
        match (first, second) {
            (ReadOnly, _) | (_, ReadOnly) => ReadOnly,
            (WorkspaceWrite, _) | (_, WorkspaceWrite) => WorkspaceWrite,
            (DangerFullAccess, DangerFullAccess) => DangerFullAccess,
        }
    }

    /// Resolves the initial prompt policy before a Session has a selection.
    pub fn initial_approval(header: &SessionHeader) -> ApprovalPromptPolicy {
        if matches!(
            header.execution_owner(),
            Some(
                super::ExecutionOwner::Plugin { .. } | super::ExecutionOwner::TurnActivation { .. }
            )
        ) {
            ApprovalPromptPolicy::Never
        } else {
            header.settings().approval_prompt_policy()
        }
    }

    /// Reads a versioned snapshot. An unselected Session retains its configured policy.
    pub fn from_snapshot(snapshot: &DomainSnapshot) -> Result<Option<Self>> {
        let state = permission_value(snapshot)?;
        let Some(selection) = state.get("selection") else {
            return Ok(None);
        };
        let selected: Option<Self> = Deserialize::deserialize(selection)
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        if let Some(value) = &selected {
            value.validate()?;
        }
        Ok(selected)
    }
}

fn permission_value(snapshot: &DomainSnapshot) -> Result<&serde_json::Value> {
    if snapshot.identity().id() != SessionPermission::DOMAIN
        || snapshot.identity().version() != SessionPermission::VERSION
    {
        return Err(SessionError::Invalid(
            "unsupported Session permission domain".into(),
        ));
    }
    Ok(snapshot.state().value())
}

/// A single exact prepared action. Its digest comes from Tool admission.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PermissionScope {
    /// Registered Tool, never a prefix or pattern.
    pub tool_name: String,
    /// Digest of the canonical Tool name and arguments.
    pub request_sha256: String,
    /// Exact working directory and execution location.
    pub coordinates: super::ExecutionCoordinates,
    /// Target revision for a lease-bound execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_revision: Option<u64>,
    /// A distinct prepared workspace root, if supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Only a call at this exact sandbox level can match.
    pub sandbox: SandboxMode,
}

impl PermissionScope {
    /// Checks the immutable prepared action without rehashing the arguments
    /// or retaining any transient execution capability.
    pub fn matches(
        &self,
        tool: &str,
        digest: &str,
        coordinates: &super::ExecutionCoordinates,
        sandbox: SandboxMode,
        execution: Option<&rsi_execution_protocol::ExecutionReview>,
    ) -> bool {
        self.tool_name == tool
            && self.request_sha256 == digest
            && self.sandbox == sandbox
            && &self.coordinates == coordinates
            && self.target_revision == execution.map(|e| e.binding().target_revision())
            && execution.is_none_or(|e| e.binding().location() == coordinates.location())
            && self.workspace.as_deref()
                == execution
                    .map(rsi_execution_protocol::ExecutionReview::workspace)
                    .filter(|root| *root != coordinates.path())
    }

    /// Checks a command or persisted exact scope.
    pub fn validate(&self) -> Result<()> {
        rsi_tools_protocol::validate_model_tool_name(&self.tool_name)
            .map_err(|e| SessionError::Invalid(e.to_string()))?;
        super::validate_sha256("permission request", &self.request_sha256)?;
        let local = matches!(self.coordinates.location(), super::ExecutionLocation::Local);
        if local != (self.target_revision.unwrap_or_default() == 0) {
            return Err(SessionError::Invalid(
                "permission target revision disagrees with location".into(),
            ));
        }
        if let Some(root) = &self.workspace {
            super::ExecutionCoordinates::new(self.coordinates.location().clone(), root.clone())
                .map_err(|e| SessionError::Invalid(e.to_string()))?;
        }
        Ok(())
    }
}

/// Persistent policy separate from any one-off approval receipt.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PermissionRule {
    /// Exact prepared scope.
    pub scope: PermissionScope,
    /// Whether to permit the matched action.
    pub allow: bool,
}

/// Optional per-Session policy. No fields are copied into Host defaults.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PermissionState {
    /// Independent selection of ordinary preset knobs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<SessionPermission>,
    /// Request an isolated model decision for unmatched approvals.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_review: bool,
    /// Exact exceptions under this Session's sandbox ceiling.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<PermissionRule>,
}

impl PermissionState {
    /// Validates the complete state at its domain boundary.
    pub fn validate(&self) -> Result<()> {
        if let Some(selection) = &self.selection {
            selection.validate()?;
        }
        for rule in &self.rules {
            rule.scope.validate()?;
        }
        Ok(())
    }

    /// Decodes a committed permission domain for an actual approval.
    pub fn from_snapshot(snapshot: &DomainSnapshot) -> Result<Self> {
        let state: Option<Self> = Deserialize::deserialize(permission_value(snapshot)?)
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        Ok(state.unwrap_or_default())
    }
}
