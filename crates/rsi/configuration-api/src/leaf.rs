//! Reviewed single-leaf Host Profile operations with stateless previews and direct results.
use super::{
    ApiClient, ApiError, DeviceId, OperationAccess, OperationClass, OperationEffect, OperationId,
    OperationSpec, RequestEncoding, Result, call_json,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::sync::Arc;
#[path = "leaf_validate.rs"]
mod validate;
use rsi_api_protocol::HostEpoch;
pub use validate::validate_leaf;

/// Maximum encoded reply size for operations other than the paged catalog.
pub const MAXIMUM_REPLY_BYTES: usize = 64 * 1024;

/// Authenticated human identity or a native Tool's Session identity.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "id",
    rename_all = "snake_case",
    deny_unknown_fields
)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub enum Principal {
    /// Trusted local application; leaf writes still require an explicit scope grant.
    Local,
    /// Exact authenticated device.
    Device(DeviceId),
    /// Native caller that passed actual Turn admission; not a durable grant principal.
    Agent(rsi_agent_session_protocol::SessionId),
}
/// Closed source mutation classes; enable authority does not imply configuration writes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub enum ChangeKind {
    /// Enable one leaf under already enabled ancestors.
    Enable,
    /// Disable one leaf.
    Disable,
    /// Replace its entire literal configuration.
    Configuration,
}
/// Exact source selection, independent of a client-local filesystem path.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct Target {
    /// Host-issued source-root identity.
    pub root: String,
    /// Existing writable user Host Profile.
    pub profile: String,
    /// Existing all-tree plugin leaf identity.
    pub leaf: String,
}
/// Exact independently granted authority; no variant implies another.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub enum GrantScope {
    /// One source leaf and mutation class.
    Profile {
        /// Exact existing source selection.
        target: Target,
        /// Only this mutation is authorized.
        operation: ChangeKind,
    },
    /// Use an exact SSH target for execution and workspace access.
    SshUse {
        /// Stable target identity; no host alias or command.
        target: rsi_execution_protocol::ExecutionTargetId,
    },
    /// Manage one target's bounded candidate configuration, without trusting it.
    SshManage {
        /// Stable target identity.
        target: rsi_execution_protocol::ExecutionTargetId,
    },
    /// Manage one target/server stdio configuration with exact credential addresses.
    SshStdio {
        /// Stable execution target.
        target: rsi_execution_protocol::ExecutionTargetId,
        /// Exact MCP server identity.
        server: String,
        /// Sorted unique permitted references, never secret values.
        credentials: Vec<rsi_credentials_protocol::CredentialRef>,
    },
}
/// One separately granted principal and exact authority scope.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct Grant {
    /// Human caller identity selected by a Local administrator; Agent is invalid.
    pub principal: Principal,
    /// Only this exact authority is granted.
    pub scope: GrantScope,
}
/// Local-only durable grant observation.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct Grants {
    /// Exact canonical decimal CAS revision.
    pub revision: String,
    /// Sorted unique scopes, at most 256.
    pub scopes: Vec<Grant>,
}
/// Local-issued grant CAS. A lost reply is reconciled by reading grants.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetGrant {
    /// Expected durable grant revision.
    pub expected: String,
    /// Exact scope to add or remove.
    pub scope: Grant,
    /// Desired grant state.
    pub granted: bool,
}
/// One literal leaf mutation; caller-supplied configuration is never returned in previews.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    /// Set the leaf's own enabled flag.
    Enabled {
        /// Desired literal flag.
        enabled: bool,
    },
    /// Replace the complete desired configuration.
    Configuration {
        /// Exact bounded JSON.
        value: Value,
    },
}
impl std::fmt::Debug for Change {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Enabled { enabled } => f.debug_tuple("Enabled").field(enabled).finish(),
            Self::Configuration { .. } => f.write_str("Configuration(<redacted>)"),
        }
    }
}
impl Change {
    /// Returns the exact separately granted mutation class.
    pub const fn kind(&self) -> ChangeKind {
        match self {
            Self::Enabled { enabled: true } => ChangeKind::Enable,
            Self::Enabled { enabled: false } => ChangeKind::Disable,
            Self::Configuration { .. } => ChangeKind::Configuration,
        }
    }
    /// Bounds input before invoking trusted plugin preparation.
    pub fn validate(&self) -> Result<()> {
        if let Self::Configuration { value } = self {
            validate_configuration(value)?;
        }
        Ok(())
    }
}
/// Bounds exact JSON before any source transform, preparation or review.
pub fn validate_configuration(value: &Value) -> Result<()> {
    let mut pending = vec![(value, 0)];
    let mut nodes = 0;
    let mut bytes = 0usize;
    while let Some((value, depth)) = pending.pop() {
        nodes += 1;
        if depth > 32 || nodes > 4096 {
            return Err(ApiError::Invalid(
                "Profile configuration bound exceeded".into(),
            ));
        }
        match value {
            Value::Object(values) => {
                if values.len() + pending.len() > 4096 {
                    return Err(ApiError::Invalid(
                        "Profile configuration bound exceeded".into(),
                    ));
                }
                for (key, value) in values {
                    bytes = bytes.saturating_add(key.len());
                    pending.push((value, depth + 1));
                }
            }
            Value::Array(values) => {
                if values.len() + pending.len() > 4096 {
                    return Err(ApiError::Invalid(
                        "Profile configuration bound exceeded".into(),
                    ));
                }
                pending.extend(values.iter().map(|value| (value, depth + 1)));
            }
            Value::String(value) => bytes = bytes.saturating_add(value.len()),
            Value::Number(value) => bytes = bytes.saturating_add(value.as_str().len()),
            _ => {}
        }
        if bytes > 64 * 1024 {
            return Err(ApiError::Invalid(
                "Profile configuration bound exceeded".into(),
            ));
        }
    }
    if serde_json::to_vec(value)
        .map_err(|_| ApiError::Invalid("Profile configuration encoding failed".into()))?
        .len()
        > 64 * 1024
    {
        return Err(ApiError::Invalid(
            "Profile configuration bound exceeded".into(),
        ));
    }
    Ok(())
}
/// Grant-gated request for one prepared preview.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewRequest {
    /// Exact source selected from this Host's catalog.
    pub target: Target,
    /// Single literal mutation.
    pub change: Change,
}
/// One source/publication observation. No field implies runtime activation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preview {
    /// Host that prepared this review.
    pub host_epoch: HostEpoch,
    /// Exact source target.
    pub target: Target,
    /// Granted operation class.
    pub operation: ChangeKind,
    /// Review digest including original bytes, dependencies, proposal and composition.
    pub digest: String,
    /// Opaque version of the existing root and evaluated source program.
    pub previous_version: String,
    /// Proposed complete source digest.
    pub source_digest: String,
    /// Selected plugin key, with no configuration value.
    pub plugin: String,
    /// Previous own enabled flag.
    pub previous_enabled: bool,
    /// Proposed own enabled flag.
    pub enabled: bool,
    /// Proposed visibility after parent-group disabling.
    pub effective_enabled: bool,
}
/// Stateless reviewed mutation, revalidated by the publication owner.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Commit {
    /// Same Host as preview.
    pub host_epoch: HostEpoch,
    /// Exact reviewed source target.
    pub target: Target,
    /// Complete reviewed mutation, never retained by the server.
    pub change: Change,
    /// Exact digest displayed during review.
    pub digest: String,
}
/// Redacted failure category; never includes source or plugin diagnostic payloads.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "ancestor",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Failure {
    /// Source, dependencies or frozen catalog changed.
    Conflict,
    /// The requested node is not a plugin leaf.
    NotLeaf,
    /// An exact disabled ancestor blocks enabling.
    DisabledAncestor(String),
    /// A proposed enabled plugin rejected preparation.
    Preparation,
    /// Source cannot be read/written through its protected boundary.
    Source,
    /// Bounded capacity is occupied.
    Busy,
    /// Caller no longer has scope authority.
    Unauthorized,
}
/// Actual observed application, separate from source publication.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Application {
    /// This Profile is not the current running source.
    NotSelected,
    /// Source is saved and current owner has not converged yet.
    Pending,
    /// Desired and observed source are converged without failed instances.
    Applied,
    /// The Profile owner explicitly requires restart.
    RestartRequired,
    /// The current source or graph failed convergence.
    Failed,
    /// Current owner no longer establishes application state.
    Unknown,
}
/// Publication result. A lost reply requires a new source inspection.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    /// A client has submitted the edit and is waiting for a reply.
    Pending,
    /// Atomic source replacement returned successfully.
    Saved {
        /// Published source version, absent when it could not be observed after rename.
        version: Option<String>,
        /// Directory durability result after publication.
        directory_synced: bool,
        /// Independent current Profile observation.
        application: Application,
    },
    /// Determinate rejection before source replacement.
    Failed {
        /// Closed reason.
        failure: Failure,
    },
    /// A client lost the reply and cannot determine whether publication succeeded.
    Unknown,
}
/// Direct operation result, not retained for later lookup.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeResult {
    /// Reviewed source and configuration identity, always redacted.
    pub preview: Preview,
    /// Source result and separate runtime observation.
    pub outcome: Outcome,
}
/// Finite source catalog query. Omitted profile lists writable Host roots only.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogRequest {
    /// Existing user Host Profile to inspect, without preparation.
    pub profile: Option<String>,
    /// Exact lexical continuation from the previous page.
    pub after: Option<String>,
}
/// One effective source leaf without raw configuration.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Leaf {
    /// Exact target for preview/grant.
    pub target: Target,
    /// Plugin catalog identity.
    pub plugin: String,
    /// Own enabled flag.
    pub enabled: bool,
    /// Effective flag including ancestors.
    pub effective_enabled: bool,
    /// Current caller's separately granted operation classes.
    pub allowed: Vec<ChangeKind>,
}
/// Redacted source selection. An absent root means no writable root is present.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    /// Owner generation.
    pub host_epoch: HostEpoch,
    /// Caller identity, derived by the authenticated owner.
    pub principal: Principal,
    /// Exact root identity if present.
    pub root: Option<String>,
    /// Currently running user Profile, when the Host is using a writable catalog root.
    pub selected: Option<String>,
    /// Profiles when no profile was selected; at most 64.
    pub profiles: Vec<String>,
    /// Leaves in the selected profile; at most 64.
    pub leaves: Vec<Leaf>,
    /// Lexical continuation for this query.
    pub next: Option<String>,
}
/// Exact negotiated Profile leaf wire identities.
#[derive(Clone, Copy, Debug)]
pub enum Operation {
    /// Bounded redacted source metadata.
    Catalog,
    /// Prepare one explicitly granted proposal.
    Preview,
    /// Publish one reviewed proposal.
    Commit,
    /// Local grant snapshot.
    Grants,
    /// Local expected-revision grant mutation.
    SetGrant,
}
impl Operation {
    /// Returns the closed wire bounds and access policy.
    ///
    /// # Panics
    /// Static operation names satisfy API identifiers.
    pub fn spec(self) -> OperationSpec {
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            id: OperationId::new(
                "profile-leaves",
                match self {
                    Self::Catalog => "catalog",
                    Self::Preview => "preview",
                    Self::Commit => "commit",
                    Self::Grants => "grants",
                    Self::SetGrant => "set-grant",
                },
                match self {
                    Self::Catalog | Self::Preview | Self::Commit => 4,
                    Self::Grants | Self::SetGrant => 3,
                },
            )
            .expect("static profile operation"),
            access: if matches!(self, Self::Grants | Self::SetGrant) {
                OperationAccess::Local
            } else {
                OperationAccess::Credential
            },
            class: OperationClass::Data,
            effect: if matches!(self, Self::Commit | Self::SetGrant) {
                OperationEffect::Mutation
            } else {
                OperationEffect::Read
            },
            encoding: RequestEncoding::Json,
            maximum_request_bytes: 128 * 1024,
            maximum_response_bytes: if matches!(self, Self::Catalog) {
                128 * 1024
            } else {
                MAXIMUM_REPLY_BYTES
            },
        }
    }
}

/// Public response preserves a known domain rejection separately from reply loss.
pub type Reply<T> = Result<std::result::Result<T, Failure>>;
/// One authenticated connection; unknown source mutations are never replayed.
#[derive(Clone, Debug)]
pub struct Client {
    api: Arc<dyn ApiClient>,
}
impl Client {
    /// Creates a typed proxy; availability is resolved when each operation is called.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self { api }
    }
    async fn call<I: Serialize + Sync, O: DeserializeOwned>(
        &self,
        op: Operation,
        input: &I,
    ) -> Reply<O> {
        let result = call_json(self.api.as_ref(), &op.spec(), input).await?;
        if let Err(error) = &result {
            Failure::validate(error)?;
        }
        Ok(result)
    }
    /// Reads one redacted page of source choices and current caller authority.
    pub async fn catalog(&self, request: CatalogRequest) -> Reply<Catalog> {
        request.validate()?;
        let result = self.call(Operation::Catalog, &request).await?;
        if let Ok(page) = &result {
            Catalog::validate(page, &request, &self.api.description().host_epoch)?;
        }
        Ok(result)
    }
    /// Computes a granted preview without retaining server resources.
    pub async fn preview(&self, request: PreviewRequest) -> Reply<Preview> {
        request.target.validate()?;
        request.change.validate()?;
        let result = self.call(Operation::Preview, &request).await?;
        if let Ok(preview) = &result {
            Preview::validate(preview, &self.api.description().host_epoch)?;
            if preview.target != request.target || preview.operation != request.change.kind() {
                return Err(ApiError::Unavailable);
            }
        }
        Ok(result)
    }
    /// Revalidates a reviewed change and returns its direct publication result.
    pub async fn commit(&self, preview: &Preview, request: PreviewRequest) -> Reply<ChangeResult> {
        preview.validate(&self.api.description().host_epoch)?;
        request.target.validate()?;
        request.change.validate()?;
        if request.target != preview.target || request.change.kind() != preview.operation {
            return Err(ApiError::Invalid("Change differs from its review".into()));
        }
        let result = self
            .call(
                Operation::Commit,
                &Commit {
                    host_epoch: preview.host_epoch.clone(),
                    target: request.target,
                    change: request.change,
                    digest: preview.digest.clone(),
                },
            )
            .await?;
        if let Ok(value) = &result {
            ChangeResult::validate(value, &self.api.description().host_epoch)
                .map_err(|_| ApiError::OutcomeUnknown)?;
            if value.preview != *preview {
                return Err(ApiError::OutcomeUnknown);
            }
        }
        Ok(result)
    }
    /// Reads the Local administrator's complete bounded grant document.
    pub async fn grants(&self) -> Reply<Grants> {
        let result = self.call(Operation::Grants, &serde_json::json!({})).await?;
        if let Ok(grants) = &result {
            Grants::validate(grants)?;
        }
        Ok(result)
    }
    /// Changes one explicit grant with revision CAS; never available remotely.
    pub async fn set_grant(&self, request: SetGrant) -> Reply<Grants> {
        let expected = request.validate()?;
        let result = self.call(Operation::SetGrant, &request).await?;
        if let Ok(grants) = &result {
            let revision = Grants::validate(grants).map_err(|_| ApiError::OutcomeUnknown)?;
            if expected.checked_add(1) != Some(revision)
                || grants.scopes.binary_search(&request.scope).is_ok() != request.granted
            {
                return Err(ApiError::OutcomeUnknown);
            }
        }
        Ok(result)
    }
}
