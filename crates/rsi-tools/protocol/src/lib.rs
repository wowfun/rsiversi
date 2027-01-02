//! Runtime-independent process-local tool contracts.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_counters::{Mutex, observe};
use rsi_media_protocol::MediaRef;
use rsi_meta_contract::LocalContract;
use rsi_sandbox::{ConfinedProcess, EnforcementStamp, ProcessRequest, Sandbox, SandboxMode};
use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

/// Closed byte protocol for explicitly injected Portable tool contributions.
pub mod portable;

mod fragment;
pub use fragment::{bounded_json_fragment_end, bounded_json_fragment_page};

mod output;
pub use output::{
    MAXIMUM_TOOL_OUTPUT_CATALOG_BYTES, MAXIMUM_TOOL_OUTPUT_DECLARATION_BYTES,
    ToolOutputDeclaration, TypedToolOutput,
};

/// Maximum tool name or call identity bytes.
pub const MAXIMUM_TOOL_IDENTIFIER_BYTES: usize = 256;
/// Maximum encoded schema, arguments, or canonical result bytes.
pub const MAXIMUM_TOOL_JSON_BYTES: usize = 4 * 1024 * 1024;
/// Maximum model-facing text bytes in one result.
pub const MAXIMUM_TOOL_TEXT_BYTES: usize = 4 * 1024 * 1024;
/// Maximum ordered content items.
pub const MAXIMUM_TOOL_CONTENT_ITEMS: usize = 256;
/// Maximum model-visible description bytes.
pub const MAXIMUM_TOOL_DESCRIPTION_BYTES: usize = 4 * 1024;
/// Maximum provider-neutral freeform grammar bytes.
pub const MAXIMUM_FREEFORM_GRAMMAR_BYTES: usize = 64 * 1024;
/// Maximum active definitions in one Tool Runtime generation.
pub const MAXIMUM_REGISTERED_TOOLS: usize = 1_024;
/// Maximum timeout accepted by the Portable Tool wire contract, in milliseconds.
pub const MAXIMUM_PORTABLE_TOOL_TIMEOUT_MS: u64 = 600_000;
/// Maximum active-or-retained invocations across one Tool catalog provider.
pub const MAXIMUM_ADMITTED_TOOL_INVOCATIONS: usize = 1_024;
/// Maximum unpublished and sealed catalogs retained by one provider.
pub const MAXIMUM_TOOL_CATALOGS: usize = 1_024;
/// Maximum truthful process-enforcement records in one Tool result.
pub const MAXIMUM_TOOL_ENFORCEMENT_STAMPS: usize = 256;
/// Maximum nested containers in model-produced Tool arguments.
pub const MAXIMUM_TOOL_JSON_DEPTH: usize = 64;
/// Maximum values and containers in model-produced Tool arguments.
pub const MAXIMUM_TOOL_JSON_NODES: usize = 100_000;

/// Whether Tool text can display these bytes unchanged.
pub fn is_lossless_tool_text(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).is_ok_and(|text| !has_terminal_control(text))
}

/// Decode byte-source Tool output lossily and replace disallowed terminal controls.
pub fn safe_tool_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    if has_terminal_control(&text) {
        text.replace(terminal_control, "\u{fffd}")
    } else {
        text.into_owned()
    }
}

/// Replace disallowed terminal controls while writing a UTF-8 Tool display.
pub fn safe_tool_chars(text: &str) -> impl Iterator<Item = char> {
    text.chars()
        .map(|c| if terminal_control(c) { '\u{fffd}' } else { c })
}

const fn terminal_control(c: char) -> bool {
    c.is_ascii_control() && !matches!(c, '\t' | '\n' | '\r')
}

fn has_terminal_control(text: &str) -> bool {
    text.bytes().any(|byte| terminal_control(char::from(byte)))
}

/// Provider-neutral tool declaration shared by Tools, AI, and Agent.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[cfg_attr(any(test, feature = "schema"), schemars(with = "WireDefinition"))]
pub struct ToolDefinition {
    wire: Arc<WireDefinition>,
    input_nodes: usize,
    input_bytes: usize,
    description_bytes: u16,
    scheduling: ToolScheduling,
    program_role: ToolProgramRole,
    requires_full_access: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields, rename = "ToolDefinition")]
struct WireDefinition {
    name: String,
    description: String,
    input_schema: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    freeform: Option<FreeformToolDefinition>,
}

impl Serialize for ToolDefinition {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        self.wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ToolDefinition {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        Self::from_wire(WireDefinition::deserialize(deserializer)?)
            .map_err(serde::de::Error::custom)
    }
}

impl ToolDefinition {
    /// Creates a bounded function-tool definition.
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
    ) -> Result<Self> {
        Self::from_wire(WireDefinition {
            name: name.into(),
            description: description.into(),
            input_schema,
            freeform: None,
        })
    }

    fn from_wire(wire: WireDefinition) -> Result<Self> {
        validate_model_tool_name(&wire.name)?;
        let description_bytes = validate_tool_description(&wire.description)?;
        observe!(Verification);
        if !matches!(wire.input_schema, Value::Object(_) | Value::Bool(_)) {
            return Err(ToolError::InvalidInput(
                "tool input schema must be an object or boolean JSON Schema".into(),
            ));
        }
        let (input_nodes, input_bytes) =
            checked_json_size("tool input schema", &wire.input_schema)?;
        Ok(Self {
            description_bytes: u16::try_from(description_bytes)
                .expect("a 4 KiB description fits even with sixfold escaping"),
            wire: Arc::new(wire),
            input_nodes,
            input_bytes,
            scheduling: ToolScheduling::Exclusive,
            program_role: ToolProgramRole::Unavailable,
            requires_full_access: false,
        })
    }

    /// Returns the exact model-visible name.
    pub fn name(&self) -> &str {
        &self.wire.name
    }

    /// Returns the model-visible description.
    pub fn description(&self) -> &str {
        &self.wire.description
    }

    /// Returns the bounded object or boolean JSON Schema.
    pub fn input_schema(&self) -> &Value {
        &self.wire.input_schema
    }

    /// Number of JSON values in the input schema, including its root.
    pub const fn input_schema_nodes(&self) -> usize {
        self.input_nodes
    }

    /// Compact JSON bytes of the input schema plus the optional quoted grammar.
    pub fn encoded_schema_bytes(&self) -> usize {
        self.input_bytes + self.freeform().map_or(0, |f| f.grammar_bytes)
    }

    /// Compact wire bytes of the model-facing declaration, including any grammar.
    pub fn encoded_len(&self) -> usize {
        // Admitted names need no escaping. Both variable schemas are already measured.
        const FIELDS: usize = br#"{"name":"","description":,"input_schema":}"#.len();
        let freeform = match self.freeform().map(FreeformToolDefinition::format) {
            None => 0,
            Some(FreeformFormat::Lark) => br#","freeform":{"format":"lark","grammar":}"#.len(),
        };
        FIELDS
            + self.name().len()
            + usize::from(self.description_bytes)
            + self.encoded_schema_bytes()
            + freeform
    }

    /// Adds an already validated provider-neutral freeform grammar projection.
    #[must_use]
    pub fn with_freeform(mut self, freeform: FreeformToolDefinition) -> Self {
        Arc::make_mut(&mut self.wire).freeform = Some(freeform);
        self
    }

    /// Returns the optional freeform projection.
    pub fn freeform(&self) -> Option<&FreeformToolDefinition> {
        self.wire.freeform.as_ref()
    }

    /// Selects explicit process-local execution scheduling for this Tool.
    #[must_use]
    pub const fn with_scheduling(mut self, scheduling: ToolScheduling) -> Self {
        self.scheduling = scheduling;
        self
    }

    /// Returns the owner-declared execution scheduling contract.
    pub const fn scheduling(&self) -> ToolScheduling {
        self.scheduling
    }

    /// Declares process-local program dispatch eligibility in this sealed catalog.
    #[must_use]
    pub const fn with_program_role(mut self, role: ToolProgramRole) -> Self {
        self.program_role = role;
        self
    }

    /// Returns the trusted owner declaration, never taken from model arguments.
    pub const fn program_role(&self) -> ToolProgramRole {
        self.program_role
    }

    /// Requires the orchestrator's full-access mode or approval for this call.
    #[must_use]
    pub const fn requiring_full_access(mut self) -> Self {
        self.requires_full_access = true;
        self
    }

    /// Trusted owner declaration, excluded from model-facing serialization.
    pub const fn requires_full_access(&self) -> bool {
        self.requires_full_access
    }
}

/// Trusted program-dispatch role, recorded by Agent for cold provenance validation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ToolProgramRole {
    /// Cannot participate in internal program dispatch.
    #[default]
    Unavailable,
    /// May be called by one started program coordinator.
    Callable,
    /// May request internal calls, but cannot itself be called by a program.
    Coordinator,
}

/// Process-local overlap contract declared by the Tool owner.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ToolScheduling {
    /// The call is an ordering barrier and runs alone.
    #[default]
    Exclusive,
    /// The call runs alone and must be last in provider source order.
    ExclusiveFinal,
    /// Adjacent calls with the same declaration may overlap safely.
    ParallelSafe,
}

/// Bounded provider-neutral freeform grammar attached to one tool.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct FreeformToolDefinition {
    format: FreeformFormat,
    grammar: String,
    #[serde(skip)]
    grammar_bytes: usize,
}

impl<'de> Deserialize<'de> for FreeformToolDefinition {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WireFreeform {
            format: FreeformFormat,
            grammar: String,
        }

        let wire = WireFreeform::deserialize(deserializer)?;
        Self::new(wire.format, wire.grammar).map_err(serde::de::Error::custom)
    }
}

/// Closed freeform grammar families understood by provider adapters.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum FreeformFormat {
    /// Lark grammar used by Responses custom tools.
    Lark,
}

impl FreeformToolDefinition {
    /// Creates a bounded freeform grammar.
    pub fn new(format: FreeformFormat, grammar: impl Into<String>) -> Result<Self> {
        let grammar = grammar.into();
        let grammar_bytes = checked_text(
            "tool freeform grammar",
            &grammar,
            MAXIMUM_FREEFORM_GRAMMAR_BYTES,
            false,
            declaration_bytes,
        )?;
        Ok(Self {
            format,
            grammar,
            grammar_bytes,
        })
    }

    /// Returns the grammar family.
    pub const fn format(&self) -> FreeformFormat {
        self.format
    }

    /// Returns the exact grammar text.
    pub fn grammar(&self) -> &str {
        &self.grammar
    }
}

/// Exact sandbox inputs pinned by the orchestrator before Tool execution.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ToolExecutionPolicy {
    /// Exact resolved sandbox mode.
    pub mode: SandboxMode,
    /// Canonical working directory.
    pub cwd: PathBuf,
    /// Canonical writable-workspace boundary.
    pub workspace: PathBuf,
}

impl<'de> Deserialize<'de> for ToolExecutionPolicy {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WirePolicy {
            mode: SandboxMode,
            cwd: PathBuf,
            workspace: PathBuf,
        }

        let wire = WirePolicy::deserialize(deserializer)?;
        let policy = Self {
            mode: wire.mode,
            cwd: wire.cwd,
            workspace: wire.workspace,
        };
        policy
            .validate()
            .map(|()| policy)
            .map_err(serde::de::Error::custom)
    }
}

impl ToolExecutionPolicy {
    /// Validates process-plan paths before Tool preparation is started.
    pub fn validate(&self) -> Result<()> {
        observe!(Verification);
        if !rsi_workspace_path::is_absolute_path(&self.cwd)
            || !rsi_workspace_path::is_absolute_path(&self.workspace)
        {
            return Err(ToolError::InvalidInput(
                "Tool sandbox paths must be absolute".into(),
            ));
        }
        Ok(())
    }
}

/// Start-time authority supplied to one prepared Tool call.
#[derive(Clone, Debug)]
pub struct ToolStart {
    /// Cooperative turn cancellation.
    pub cancellation: CancellationToken,
    /// Exact durable execution policy.
    pub policy: ToolExecutionPolicy,
    /// Active sandbox planner generation.
    pub sandbox: Arc<dyn Sandbox>,
    /// Exact optional Jobs scope authority for this Agent invocation.
    pub job_scope: Option<rsi_jobs::JobScopeAuthority>,
    /// Orchestrator-owned typed capabilities unavailable to model arguments.
    pub extensions: ToolExecutionExtensions,
}

/// Host-owned encoded-byte allowance for optional Tool result evidence.
#[derive(Clone, Copy, Debug)]
pub struct ToolEvidenceBudget {
    maximum_bytes: usize,
}

impl ToolEvidenceBudget {
    /// Creates a host-owned allowance for encoded optional evidence per call.
    pub const fn new(maximum_bytes: usize) -> Self {
        Self { maximum_bytes }
    }

    /// Returns the encoded-byte allowance; zero permits only omission metadata.
    pub const fn maximum_bytes(self) -> usize {
        self.maximum_bytes
    }
}

/// Read capability for images present in a single post-compaction request.
#[derive(Debug)]
pub struct PreparedStepMedia {
    reader: Arc<dyn rsi_media_protocol::Media>,
    images: Vec<rsi_media_protocol::MediaDescriptor>,
}

impl PreparedStepMedia {
    /// The orchestrator supplies the final request's image descriptors, without loading bytes.
    pub fn new(
        reader: Arc<dyn rsi_media_protocol::Media>,
        images: Vec<rsi_media_protocol::MediaDescriptor>,
    ) -> Self {
        Self { reader, images }
    }
    /// Find an exact canonical PNG, including its length for admission before the read.
    pub fn image(&self, sha256: &str) -> Option<PreparedImage<'_>> {
        let image = self
            .images
            .iter()
            .find(|m| m.sha256() == sha256 && m.mime_type() == "image/png")?;
        let (w, h) = image.dimensions()?;
        Some(PreparedImage {
            reader: self.reader.as_ref(),
            reference: MediaRef::new(
                image.id().clone(),
                image.mime_type(),
                image.byte_len(),
                w,
                h,
            )
            .ok()?,
        })
    }
}

/// Borrowed access to a single selected image.
#[derive(Debug)]
pub struct PreparedImage<'a> {
    reader: &'a dyn rsi_media_protocol::Media,
    reference: MediaRef,
}
impl PreparedImage<'_> {
    /// Exact encoded size.
    pub fn byte_len(&self) -> u64 {
        self.reference.bytes()
    }
    /// Read through the existing verified Media backend.
    pub async fn read(&self) -> rsi_media_protocol::Result<rsi_media_protocol::StoredMedia> {
        self.reader.read(&self.reference).await
    }
}

/// Opaque, typed process-local capabilities injected at Tool start.
#[derive(Clone, Default)]
pub struct ToolExecutionExtensions {
    values: Arc<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
}

impl fmt::Debug for ToolExecutionExtensions {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ToolExecutionExtensions")
            .field("count", &self.values.len())
            .finish()
    }
}

impl ToolExecutionExtensions {
    /// Adds one exact typed capability, rejecting duplicate types.
    pub fn with<T>(mut self, value: Arc<T>) -> Result<Self>
    where
        T: Any + Send + Sync,
    {
        let values = Arc::make_mut(&mut self.values);
        if values.insert(TypeId::of::<T>(), value).is_some() {
            return Err(ToolError::InvalidInput(
                "Tool execution extension type was supplied more than once".into(),
            ));
        }
        Ok(self)
    }

    fn borrow<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.values.get(&TypeId::of::<T>())?.downcast_ref()
    }

    /// Resolves one exact typed capability without exposing the registry.
    pub fn get<T>(&self) -> Option<Arc<T>>
    where
        T: Any + Send + Sync,
    {
        self.values
            .get(&TypeId::of::<T>())
            .cloned()
            .and_then(|value| value.downcast::<T>().ok())
    }
}

/// Process-local service which transfers one executor lane around a blocking Tool wait.
#[async_trait]
pub trait ToolLaneParkingService: fmt::Debug + Send + Sync + 'static {
    /// Releases the calling Turn's exact executor admission.
    async fn park(&self) -> Result<()>;
    /// Reacquires bounded executor admission before Tool execution continues.
    async fn resume(&self, cancellation: CancellationToken) -> Result<()>;
}

/// Opaque orchestrator-issued lane-parking authority carried as a typed Tool extension.
#[derive(Clone)]
pub struct ToolLaneParkingAuthority {
    service: Arc<dyn ToolLaneParkingService>,
}

impl fmt::Debug for ToolLaneParkingAuthority {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ToolLaneParkingAuthority(..)")
    }
}

impl ToolLaneParkingAuthority {
    /// Wraps one exact executor-owned parking service.
    pub fn new(service: Arc<dyn ToolLaneParkingService>) -> Self {
        Self { service }
    }

    /// Releases the current executor lane and returns a single-use resume guard.
    pub async fn park(&self) -> Result<ParkedToolLane> {
        self.service.park().await?;
        Ok(ParkedToolLane {
            service: Arc::clone(&self.service),
        })
    }
}

/// Single-use proof that a Tool wait released its executor admission.
pub struct ParkedToolLane {
    service: Arc<dyn ToolLaneParkingService>,
}

impl fmt::Debug for ParkedToolLane {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ParkedToolLane(..)")
    }
}

impl ParkedToolLane {
    /// Reacquires bounded executor admission and consumes the parked proof.
    pub async fn resume(self, cancellation: CancellationToken) -> Result<()> {
        self.service.resume(cancellation).await
    }
}

mod preparation;
pub use preparation::{
    BoundToolStart, ProcessLimits, ToolPlan, ToolPreparation, ToolPreparedEffect, ToolProcess,
};

/// Execution supplied to one trusted tool body.
#[derive(Clone, Debug)]
pub struct ToolExecution {
    _admission: Option<Arc<rsi_execution::ExecutionOperation>>,
    /// Exact call identity.
    pub call_id: String,
    /// Cooperative cancellation token.
    pub cancellation: CancellationToken,
    policy: ToolExecutionPolicy,
    sandbox: Arc<dyn Sandbox>,
    job_scope: Option<rsi_jobs::JobScopeAuthority>,
    extensions: ToolExecutionExtensions,
    state: Arc<Mutex<ExecutionState>>,
}

impl ToolExecution {
    /// Borrows the exact target lease supplied by trusted orchestration, if present.
    pub fn execution_lease(&self) -> Option<Arc<rsi_execution::ExecutionLease>> {
        self.extension::<rsi_execution::ExecutionLease>()
    }
    /// Selects Files from the same tuple as workspace scope preparation.
    pub fn files(
        &self,
        native: &Arc<dyn rsi_files_protocol::Files>,
    ) -> Result<Arc<dyn rsi_files_protocol::Files>> {
        match self.execution_lease() {
            Some(execution) => execution.files().map_err(execution_error),
            None => Ok(native.clone()),
        }
    }

    /// Plans a workspace-only read through the exact pinned policy and Sandbox generation.
    pub async fn workspace_read(&self) -> Result<rsi_sandbox::WorkspaceReadScope> {
        if self.cancellation.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let request = rsi_sandbox::WorkspaceReadRequest {
            mode: self.policy.mode,
            cwd: self.policy.cwd.clone(),
            workspace: self.policy.workspace.clone(),
        };
        if let Some(execution) = self.execution_lease() {
            return execution
                .workspace_read(request)
                .await
                .map_err(execution_error);
        }
        self.sandbox
            .workspace_read(request)
            .await
            .map_err(ToolError::Sandbox)
    }
    /// Returns the exact orchestrator-pinned process policy.
    pub const fn policy(&self) -> &ToolExecutionPolicy {
        &self.policy
    }

    /// Returns the exact optional Jobs scope authority pinned at Tool start.
    pub const fn job_scope(&self) -> Option<&rsi_jobs::JobScopeAuthority> {
        self.job_scope.as_ref()
    }

    /// Resolves one orchestrator-owned typed capability.
    pub fn extension<T>(&self) -> Option<Arc<T>>
    where
        T: Any + Send + Sync,
    {
        self.extensions.get::<T>()
    }

    /// Confines one process using the pinned mode and workspace authority.
    pub async fn confine(
        &self,
        program: PathBuf,
        arguments: Vec<String>,
    ) -> Result<ConfinedProcess> {
        if self.execution_lease().is_some_and(|lease| {
            *lease.binding().location() != rsi_execution::ExecutionLocation::Local
        }) {
            return Err(ToolError::Execution(
                "target process requires opaque execution preparation".into(),
            ));
        }
        let confined = self
            .sandbox
            .confine(ProcessRequest {
                stdio: rsi_sandbox::ProcessStdio::Pipes,
                mode: self.policy.mode,
                program,
                arguments,
                cwd: self.policy.cwd.clone(),
                workspace: self.policy.workspace.clone(),
            })
            .await
            .map_err(ToolError::Sandbox)?;
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record(&confined.stamp)?;
        Ok(confined)
    }

    /// Creates one execution and its caller-owned enforcement collector.
    pub fn from_start(call_id: String, start: ToolStart) -> Result<(Self, ToolEnforcement)> {
        start.policy.validate()?;
        Self::admit(call_id, start, None)
    }

    fn admit(
        call_id: String,
        start: ToolStart,
        process: Option<Box<ToolProcess>>,
    ) -> Result<(Self, ToolEnforcement)> {
        let admission = start
            .extensions
            .borrow::<rsi_execution::ExecutionLease>()
            .map(|lease| lease.admit().map(Arc::new))
            .transpose()
            .map_err(execution_error)?;
        let state = Arc::new(Mutex::new(ExecutionState {
            process,
            stamps: Vec::new(),
        }));
        Ok((
            Self {
                _admission: admission,
                call_id,
                cancellation: start.cancellation,
                policy: start.policy,
                sandbox: start.sandbox,
                job_scope: start.job_scope,
                extensions: start.extensions,
                state: Arc::clone(&state),
            },
            ToolEnforcement { state },
        ))
    }
}

#[derive(Debug)]
struct ExecutionState {
    process: Option<Box<ToolProcess>>,
    stamps: Vec<EnforcementStamp>,
}

impl ExecutionState {
    fn record(&mut self, stamp: &EnforcementStamp) -> Result<()> {
        observe!(Budgets);
        if self.stamps.len() >= MAXIMUM_TOOL_ENFORCEMENT_STAMPS {
            return Err(ToolError::Execution(
                "Tool enforcement record capacity is exhausted".into(),
            ));
        }
        self.stamps.push(stamp.clone());
        Ok(())
    }
}

/// Opaque caller-owned collector for truthful confinement stamps.
#[derive(Debug)]
pub struct ToolEnforcement {
    state: Arc<Mutex<ExecutionState>>,
}

impl ToolEnforcement {
    /// Attaches all host-collected stamps as of settlement.
    pub fn attach(self, mut result: ToolResult) -> Result<ToolResult> {
        result.0.enforcement = match Arc::try_unwrap(self.state) {
            Ok(state) => {
                state
                    .into_inner()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .stamps
            }
            Err(shared) => shared
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .stamps
                .clone(),
        };
        result.check_enforcement()?;
        Ok(result)
    }
}

/// Model-facing ordered content.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolContent {
    /// UTF-8 text.
    Text {
        /// Exact model-facing text.
        text: String,
    },
    /// Durable image reference.
    Image {
        /// Immutable Media reference.
        media: MediaRef,
    },
}

/// Complete bounded tool outcome suitable for durable Agent Facts.
///
/// A caller cannot invalidate an admitted result by editing its fields.
///
/// ```compile_fail,E0594
/// let mut result = rsi_tools_protocol::ToolResult::new(serde_json::Value::Null, vec![], true).unwrap();
/// result.concludes_turn = true;
/// ```
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[cfg_attr(any(test, feature = "schema"), schemars(with = "ToolResultFields"))]
#[serde(try_from = "ToolResultFields")]
pub struct ToolResult(ToolResultFields);

impl std::ops::Deref for ToolResult {
    type Target = ToolResultFields;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Owned fields of a Tool result. Conversion to [`ToolResult`] checks all bounds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[cfg_attr(any(test, feature = "schema"), schemars(inline))]
#[serde(deny_unknown_fields)]
pub struct ToolResultFields {
    /// Best-effort complete text references, independent of Media lifetime.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spills: Vec<rsi_spill::SpillRef>,
    /// Canonical JSON value for programmatic consumers.
    pub value: Value,
    /// Ordered model-facing content.
    pub content: Vec<ToolContent>,
    /// Whether this is a tool-owned error result.
    pub is_error: bool,
    /// Optional producer-owned presentation and diagnostic fields, separate from model content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Box<Value>>,
    /// A successful body waived the usual model follow-up for this batch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub concludes_turn: bool,
    /// Truthful process confinement selected through [`ToolExecution::confine`].
    pub enforcement: Vec<EnforcementStamp>,
    /// Ordered plugin context for the next model Step, independent of visible tool output.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_contexts: Vec<ToolContextMessage>,
}

/// One plugin-authored message. Metadata describes its source without granting input authority.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ToolContextMessage {
    /// Source message identity.
    pub id: String,
    /// Original plugin-supplied provenance.
    pub source: Value,
    /// Ordered model-visible text blocks.
    pub text: Vec<String>,
}
impl ToolContextMessage {
    /// Validates the ordered messages returned by a Tool body or its policy.
    pub fn validate_batch(messages: &[Self]) -> Result<()> {
        if messages.is_empty() {
            return Ok(());
        }
        observe!(Budgets);
        if messages.len() > 64 {
            return Err(ToolError::InvalidInput(
                "too many tool context messages".into(),
            ));
        }
        output::bounded_json_len(&messages, 64 * 1024, "tool contexts")?;
        messages.iter().try_for_each(Self::validate)
    }
    /// Validates the original attribution also carried by an entered message.
    pub fn validate_source(id: &str, source: &Value) -> Result<()> {
        validate_safe_text(
            "tool context message ID",
            id,
            MAXIMUM_TOOL_IDENTIFIER_BYTES,
            false,
        )?;
        validate_json("tool context source", source)
    }
    /// Validates a decoded message before retaining it in a result or checkpoint.
    pub fn validate(&self) -> Result<()> {
        Self::validate_source(&self.id, &self.source)?;
        output::bounded_json_len(self, 64 * 1024, "tool context")?;
        observe!(Budgets);
        if self.text.is_empty()
            || self.text.len() > MAXIMUM_TOOL_CONTENT_ITEMS
            || self.text.iter().all(|s| s.trim().is_empty())
        {
            return Err(ToolError::InvalidInput(
                "invalid tool context text blocks".into(),
            ));
        }
        for text in &self.text {
            validate_safe_text("tool context text", text, 64 * 1024, true)?;
        }
        Ok(())
    }
}

/// Application-returned output. Native execution evidence belongs to the tool owner.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolOutput {
    /// Optional completed text references, admitted at this external boundary.
    #[serde(default)]
    pub spills: Vec<rsi_spill::SpillRef>,
    /// Canonical result value.
    pub value: Value,
    /// Model-visible tool response.
    pub content: Vec<ToolContent>,
    /// Whether the tool reported failure.
    pub is_error: bool,
    /// Producer-owned result metadata to retain with the canonical value.
    #[serde(default)]
    pub metadata: Option<Box<Value>>,
    /// Whether this successful result waives the usual model follow-up.
    #[serde(default)]
    pub concludes_turn: bool,
    /// Ordered deferred inputs authored by tool hooks.
    #[serde(default)]
    pub additional_contexts: Vec<ToolContextMessage>,
}
impl ToolOutput {
    /// Validates the output and constructs a result with no process enforcement stamps.
    pub fn into_result(self) -> Result<ToolResult> {
        ToolResultFields {
            spills: self.spills,
            value: self.value,
            content: self.content,
            is_error: self.is_error,
            metadata: self.metadata,
            concludes_turn: self.concludes_turn,
            enforcement: vec![],
            additional_contexts: self.additional_contexts,
        }
        .try_into()
    }
}

impl ToolResult {
    /// Creates and validates a complete Tool result.
    pub fn new(value: Value, content: Vec<ToolContent>, is_error: bool) -> Result<Self> {
        validate_json("tool canonical result", &value)?;
        Self::from_validated_value(value, content, is_error)
    }

    fn from_validated_value(
        value: Value,
        content: Vec<ToolContent>,
        is_error: bool,
    ) -> Result<Self> {
        validate_content(&content)?;
        Ok(Self(ToolResultFields {
            spills: Vec::new(),
            value,
            content,
            is_error,
            metadata: None,
            concludes_turn: false,
            enforcement: Vec::new(),
            additional_contexts: Vec::new(),
        }))
    }

    /// Transfers ownership of the result's fields.
    #[must_use]
    pub fn into_fields(self) -> ToolResultFields {
        self.0
    }

    /// Moves model content out, leaving an empty presentation.
    pub fn take_content(&mut self) -> Vec<ToolContent> {
        std::mem::take(&mut self.0.content)
    }

    /// Suppresses deferred model inputs when settling a program call.
    pub fn clear_additional_contexts(&mut self) {
        self.0.additional_contexts.clear();
    }

    /// Appends a complete output reference.
    pub fn push_spill(&mut self, reference: rsi_spill::SpillRef) -> Result<()> {
        check_spills(self.spills.len() + 1)?;
        self.0.spills.push(reference);
        Ok(())
    }

    /// Changes the model-visible projection without changing the canonical value.
    pub fn replace_content(&mut self, content: Vec<ToolContent>) -> Result<()> {
        validate_content(&content)?;
        self.0.content = content;
        Ok(())
    }
}

impl TryFrom<ToolResultFields> for ToolResult {
    type Error = ToolError;
    fn try_from(fields: ToolResultFields) -> Result<Self> {
        validate_json("tool canonical result", &fields.value)?;
        observe!(Verification);
        if fields.is_error && fields.concludes_turn {
            return Err(ToolError::InvalidInput(
                "an error result cannot conclude a Turn".into(),
            ));
        }
        ToolContextMessage::validate_batch(&fields.additional_contexts)?;
        if let Some(metadata) = &fields.metadata {
            if !metadata.is_object() {
                return Err(ToolError::InvalidInput(
                    "tool metadata must be an object".into(),
                ));
            }
            validate_json("tool metadata", metadata)?;
        }
        check_spills(fields.spills.len())?;
        validate_content(&fields.content)?;
        fields.check_enforcement()?;
        Ok(Self(fields))
    }
}

fn check_spills(count: usize) -> Result<()> {
    observe!(Budgets);
    if count > MAXIMUM_TOOL_CONTENT_ITEMS {
        return Err(ToolError::InvalidInput(
            "tool result contains too many spill references".into(),
        ));
    }
    Ok(())
}

fn validate_content(content: &[ToolContent]) -> Result<()> {
    observe!(Budgets);
    if content.len() > MAXIMUM_TOOL_CONTENT_ITEMS {
        return Err(ToolError::InvalidInput(
            "tool result contains too many content items".into(),
        ));
    }
    let mut remaining = MAXIMUM_TOOL_TEXT_BYTES;
    for item in content {
        if let ToolContent::Text { text } = item {
            validate_safe_text("tool result text", text, remaining, true)?;
            remaining -= text.len();
        }
    }
    Ok(())
}

impl ToolResultFields {
    fn check_enforcement(&self) -> Result<()> {
        observe!(Budgets);
        if self.enforcement.len() > MAXIMUM_TOOL_ENFORCEMENT_STAMPS {
            return Err(ToolError::InvalidInput(
                "tool result contains too many enforcement stamps".into(),
            ));
        }
        for stamp in &self.enforcement {
            stamp
                .validate()
                .map_err(|error| ToolError::InvalidInput(error.to_string()))?;
        }
        Ok(())
    }
}

/// Trusted process-local tool body.
#[async_trait]
pub trait ToolExecutor: fmt::Debug + Send + Sync + 'static {
    /// True for a native inspector with no externally mutating action.
    fn read_only(&self) -> bool {
        false
    }

    /// Resolves effects and any process after policy admission, before approval, without spawning.
    async fn prepare(&self, _arguments: &Value, _execution: &ToolExecution) -> Result<ToolPlan> {
        Ok(if self.read_only() {
            ToolPlan::read_only()
        } else {
            ToolPlan::default()
        })
    }
    /// Executes one validated bounded argument value.
    async fn execute(
        &self,
        arguments: ToolArguments,
        execution: ToolExecution,
    ) -> Result<ToolResult>;
}

/// One already-prepared invocation. Consuming it enters exactly the admitted body.
#[derive(Debug)]
pub struct ToolBody<'a> {
    arguments: ToolArguments,
    execution: ToolExecution,
    executor: &'a dyn ToolExecutor,
}

impl<'a> ToolBody<'a> {
    /// Binds the immutable native call and its exact prepared execution.
    pub fn new(
        executor: &'a dyn ToolExecutor,
        arguments: ToolArguments,
        execution: ToolExecution,
    ) -> Self {
        Self {
            arguments,
            execution,
            executor,
        }
    }
    /// Scoped authority and cancellation for this invocation.
    #[must_use]
    pub fn execution(&self) -> &ToolExecution {
        &self.execution
    }
    /// Borrows the immutable arguments already admitted for this body.
    #[must_use]
    pub fn arguments(&self) -> &Value {
        &self.arguments
    }
    /// Executes the prepared body once.
    pub async fn run(self) -> Result<ToolResult> {
        if self.execution.cancellation.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        self.executor.execute(self.arguments, self.execution).await
    }
}

/// Application middleware around a native body inside the Tool owner's retention scope.
#[async_trait]
pub trait AroundTool: fmt::Debug + Send + Sync + 'static {
    /// Resolves if the continuation is withdrawn during native human review.
    async fn withdrawn(&mut self) {
        std::future::pending::<()>().await;
    }
    /// Runs once for this invocation, optionally consuming the supplied body.
    async fn execute(self: Box<Self>, body: ToolBody<'_>) -> Result<ToolResult>;
}

/// The exact native registration and its owned, single-use continuation slot.
#[derive(Debug)]
pub struct NativeToolPlan<'a> {
    /// Immutable call fixed by the provider.
    pub call: &'a ToolCall,
    /// Successful output contract of this registration.
    pub output: Option<&'a ToolOutputDeclaration>,
    /// Timing and retention selected before approval for a native process.
    pub limits: Option<ProcessLimits>,
    /// Filled after policy and any human approval have completed.
    pub continuation: &'a mut Option<Box<dyn AroundTool>>,
}

/// Captured application policy on a native call outside the execution timeout.
#[async_trait]
pub trait ToolMiddleware: fmt::Debug + Send + Sync + 'static {
    /// Runs the invocation's policy once, stopping at a decision or user review.
    async fn prepare(
        self: Arc<Self>,
        invocation: &ToolInvocation,
        output: Option<&ToolOutputDeclaration>,
        stop: &CancellationToken,
    ) -> Result<ToolGate>;
}

/// Native policy can share one human review with a prepared application call.
#[derive(Debug)]
pub enum ToolGate {
    /// The application reached its decision without requesting a human.
    Decided(ToolDecision),
    /// This same call is suspended at the application's human approval.
    Ask {
        /// Human-facing explanation from the policy.
        reason: String,
        /// One response resumes the original policy.
        pending: Box<dyn PendingToolApproval>,
    },
}

/// Cold receipt sink written before or alongside external/short-circuit tool settlement.
#[async_trait]
pub trait ColdToolReceiptSink: fmt::Debug + Send + Sync + 'static {
    /// Persists a verified tool outcome for cold restart recovery when plugins are disabled.
    async fn record(
        &self,
        session_id: &str,
        effect_id: &str,
        identity: &ToolResultIdentity,
        result: &ToolResult,
    ) -> Result<()>;

    /// Best-effort removal of a receipt once its `ToolResult` is durably committed to the Store.
    async fn release(&self, _session_id: &str, _effect_id: &str) {}
}

/// Terminal preparation decision before publishing a Tool intent.
#[derive(Debug)]
pub enum ToolDecision {
    /// Policy approved execution without installing an [`AroundTool`] continuation.
    Proceed {
        /// Optional lowercase SHA-256 hex digest verified during policy/approval preparation.
        verified_request_sha256: Option<String>,
    },
    /// The owner may settle the call under the supplied continuation.
    Ready(Box<dyn AroundTool>),
    /// The owner may settle the call only if `request_sha256` still matches the canonical call digest.
    ReadyWithVerifiedDigest {
        /// Lowercase SHA-256 hex digest verified during policy/approval preparation.
        request_sha256: String,
        /// Single-use continuation wrapping the native or plugin tool body.
        continuation: Box<dyn AroundTool>,
    },
    /// Short-circuits execution without invoking the tool body.
    ShortCircuit {
        /// Deciding policy contribution identifier recorded on `ToolResultIdentity`.
        contribution_id: String,
        /// Validated settled outcome to persist immediately.
        result: ToolResult,
        /// Optional cold-recovery receipt sink.
        cold_receipt: Option<Arc<dyn ColdToolReceiptSink>>,
    },
    /// The body was refused before start.
    Denied {
        /// Human- and model-visible explanation.
        reason: String,
        /// Ordered inputs supplied by the completed policy.
        additional_contexts: Vec<ToolContextMessage>,
    },
}

/// A live human review belonging to one native invocation.
#[async_trait]
pub trait PendingToolApproval: fmt::Debug + Send + 'static {
    /// Resolves when this application's pending question ceases to exist.
    async fn withdrawn(&mut self);
    /// Delivers the decision and waits for the application's final preparation.
    async fn answer(self: Box<Self>, allow: bool, stop: &CancellationToken)
    -> Result<ToolDecision>;
}

/// Whether executing a Tool requires synchronous human interaction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolInteraction {
    /// No synchronous human interaction.
    Automatic,
    /// Synchronous human interaction requiring exclusive-final scheduling.
    Human,
}

/// Independent owner-declared interaction and cooperative execution deadline.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ToolRunPolicy {
    /// Interaction requirements, independent of the optional deadline.
    pub interaction: ToolInteraction,
    /// Maximum execution duration. `None` installs no execution timer.
    pub deadline: Option<std::time::Duration>,
}
impl ToolRunPolicy {
    /// Automatic execution with a finite deadline, checked at registration.
    pub const fn execution(deadline: std::time::Duration) -> Self {
        Self {
            interaction: ToolInteraction::Automatic,
            deadline: Some(deadline),
        }
    }
    /// Human interaction bounded by cancellation and provider ownership.
    pub const fn human_interaction() -> Self {
        Self {
            interaction: ToolInteraction::Human,
            deadline: None,
        }
    }
}

/// One process-local implementation registered for a model-visible definition.
#[derive(Clone)]
pub struct ToolRegistration {
    /// Model-visible definition.
    pub definition: ToolDefinition,
    /// Optional canonical successful-output contract, outside model-visible schema.
    pub output: Option<ToolOutputDeclaration>,
    /// Owner-declared execution policy; model arguments cannot select it.
    pub run_policy: ToolRunPolicy,
    /// Trusted body.
    pub executor: Arc<dyn ToolExecutor>,
}

impl fmt::Debug for ToolRegistration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ToolRegistration")
            .field("definition", &self.definition)
            .field("output", &self.output)
            .field("run_policy", &self.run_policy)
            .field("executor", &"<tool executor>")
            .finish()
    }
}

/// The admitted argument value shared by the invocation, Tool and publication.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[cfg_attr(any(test, feature = "schema"), schemars(inline, with = "Value"))]
#[serde(try_from = "Value")]
pub struct ToolArguments(Arc<AdmittedArguments>);

#[derive(Clone, Debug, Serialize)]
#[serde(transparent)]
struct AdmittedArguments {
    value: Value,
    #[serde(skip)]
    proof: Option<ToolArgumentProof>,
}

impl PartialEq for ToolArguments {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.value == other.0.value
    }
}

/// Private issuance authority for one immutable batch of proposals.
#[derive(Debug, Default)]
pub struct ToolArgumentIssuer(Arc<()>);

/// A check-only identity for the admitted arguments of a particular proposal.
#[derive(Clone, Debug)]
pub struct ToolArgumentProof {
    issuer: Arc<()>,
    block: u32,
}

impl ToolArgumentIssuer {
    /// Identifies the source block without retaining its text or decoded value.
    #[must_use]
    pub fn proof(&self, block: u32) -> ToolArgumentProof {
        ToolArgumentProof {
            issuer: self.0.clone(),
            block,
        }
    }

    /// Binds the owner's admitted invocation to the block it decoded.
    pub fn bind(&self, block: u32, invocation: &mut ToolInvocation) {
        Arc::make_mut(&mut invocation.call.arguments.0).proof = Some(self.proof(block));
    }
}

impl ToolArgumentProof {
    /// Checks the exact issuance, independently of value equality.
    #[must_use]
    pub fn matches(&self, arguments: &ToolArguments) -> bool {
        arguments.0.proof.as_ref().is_some_and(|other| {
            self.block == other.block && Arc::ptr_eq(&self.issuer, &other.issuer)
        })
    }
}

impl TryFrom<Value> for ToolArguments {
    type Error = ToolError;

    fn try_from(value: Value) -> Result<Self> {
        validate_json("tool arguments", &value)?;
        Ok(Self::admitted(value))
    }
}

impl std::ops::Deref for ToolArguments {
    type Target = Value;

    fn deref(&self) -> &Value {
        &self.0.value
    }
}

impl ToolArguments {
    fn admitted(value: Value) -> Self {
        Self(Arc::new(AdmittedArguments { value, proof: None }))
    }

    /// Decodes a Tool's input directly from the shared argument tree.
    pub fn decode<'a, T: Deserialize<'a>>(&'a self) -> serde_json::Result<T> {
        T::deserialize(&self.0.value)
    }

    /// Takes an independent JSON value when another owner needs it.
    #[must_use]
    pub fn into_value(self) -> Value {
        Arc::unwrap_or_clone(self.0).value
    }
}

/// One model-produced tool call.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ToolCall {
    /// Exact call identity.
    pub id: String,
    /// Exact registered tool name.
    pub name: String,
    /// Canonical JSON arguments.
    pub arguments: ToolArguments,
}

impl<'de> Deserialize<'de> for ToolCall {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WireCall {
            id: String,
            name: String,
            arguments: ToolArguments,
        }

        let wire = WireCall::deserialize(deserializer)?;
        let call = Self {
            id: wire.id,
            name: wire.name,
            arguments: wire.arguments,
        };
        call.validate()
            .map(|()| call)
            .map_err(serde::de::Error::custom)
    }
}

impl ToolCall {
    fn validate(&self) -> Result<()> {
        validate_identifier("tool call id", &self.id)?;
        validate_model_tool_name(&self.name)
    }
}

/// A bounded process-local call admitted for one invocation.
#[derive(Debug, Clone)]
pub struct ToolInvocation {
    invocation_id: String,
    call: ToolCall,
    request_sha256: String,
}

impl ToolInvocation {
    /// Admits an owned call and freezes its canonical request digest.
    pub fn new(invocation_id: &str, call: ToolCall) -> Result<Self> {
        use sha2::{Digest as _, Sha256};
        validate_identifier("tool invocation", invocation_id)?;
        call.validate()?;
        observe!(Fingerprinting);
        observe!(Hashing);
        let mut hash = Sha256::new();
        hash.update(br#"{"arguments":"#);
        // Canonical ordering only permutes keys in the admitted JSON.
        observe!(
            Serialization,
            serde_json::to_writer(&mut hash, &rsi_meta_contract::SortedJson(&call.arguments))
        )
        .map_err(|_| ToolError::InvalidInput("tool argument encoding failed".into()))?;
        // Validated tool names contain only unescaped ASCII.
        hash.update(br#","name":""#);
        hash.update(call.name.as_bytes());
        hash.update(br#""}"#);
        Ok(Self {
            invocation_id: invocation_id.to_owned(),
            call,
            request_sha256: observe!(Encoding, format!("{:x}", hash.finalize())),
        })
    }

    /// Admits strict JSON arguments directly from their source text.
    pub fn from_json(invocation_id: &str, id: String, name: String, text: &str) -> Result<Self> {
        let arguments = ToolArguments::admitted(parse_tool_arguments(text)?);
        Self::new(
            invocation_id,
            ToolCall {
                id,
                name,
                arguments,
            },
        )
    }

    /// Original call, with its argument order intact.
    pub fn call(&self) -> &ToolCall {
        &self.call
    }

    /// Consumes the invocation for publication of its call fields.
    pub fn into_call(self) -> ToolCall {
        self.call
    }

    /// Exact canonical request digest for policy and approval.
    pub fn request_sha256(&self) -> &str {
        &self.request_sha256
    }

    /// Checks whether the provider prepared this invocation.
    pub fn matches(&self, identity: &ToolResultIdentity) -> bool {
        observe!(Verification);
        self.invocation_id == identity.invocation_id()
            && self.call.id == identity.call_id()
            && self.request_sha256 == identity.request_sha256()
    }

    /// Binds the selected registration owner to the admitted call.
    pub fn bind(self, owner_id: &str) -> Result<(ToolCall, ToolResultIdentity)> {
        validate_identifier("tool result owner", owner_id)?;
        let identity = ToolResultIdentity {
            wire: Arc::new(WireIdentity {
                owner_id: owner_id.to_owned(),
                invocation_id: self.invocation_id,
                call_id: self.call.id.clone(),
                request_sha256: self.request_sha256,
                short_circuit_contribution: None,
            }),
        };
        Ok((self.call, identity))
    }
}

/// Exact retained-result identity frozen before Tool execution starts.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[cfg_attr(any(test, feature = "schema"), schemars(with = "WireIdentity"))]
pub struct ToolResultIdentity {
    wire: Arc<WireIdentity>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields, rename = "ToolResultIdentity")]
struct WireIdentity {
    owner_id: String,
    invocation_id: String,
    call_id: String,
    request_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    short_circuit_contribution: Option<String>,
}

impl Serialize for ToolResultIdentity {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        self.wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ToolResultIdentity {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        Self::from_wire(WireIdentity::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

impl ToolResultIdentity {
    /// Creates a validated exact retained-result identity.
    pub fn new(
        owner_id: impl Into<String>,
        invocation_id: impl Into<String>,
        call_id: impl Into<String>,
        request_sha256: impl Into<String>,
    ) -> Result<Self> {
        Self::from_wire(WireIdentity {
            owner_id: owner_id.into(),
            invocation_id: invocation_id.into(),
            call_id: call_id.into(),
            request_sha256: request_sha256.into(),
            short_circuit_contribution: None,
        })
    }

    fn from_wire(identity: WireIdentity) -> Result<Self> {
        validate_identifier("tool result owner", &identity.owner_id)?;
        validate_identifier("tool invocation", &identity.invocation_id)?;
        validate_identifier("tool call id", &identity.call_id)?;
        observe!(Verification);
        if identity.request_sha256.len() != 64
            || !identity
                .request_sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
        {
            return Err(ToolError::InvalidInput(
                "tool request digest must be lowercase SHA-256 hex".into(),
            ));
        }
        if let Some(contribution) = &identity.short_circuit_contribution {
            validate_identifier("short-circuit contribution", contribution)?;
        }
        Ok(Self {
            wire: Arc::new(identity),
        })
    }

    /// Marks this identity as short-circuited by a pre-intent policy hook contribution.
    pub fn with_short_circuit(mut self, contribution_id: impl Into<String>) -> Result<Self> {
        let contribution_id = contribution_id.into();
        validate_identifier("short-circuit contribution", &contribution_id)?;
        Arc::make_mut(&mut self.wire).short_circuit_contribution = Some(contribution_id);
        Ok(self)
    }

    /// Returns the deciding pre-intent policy hook contribution when short-circuited.
    pub fn short_circuit_contribution(&self) -> Option<&str> {
        self.wire.short_circuit_contribution.as_deref()
    }

    /// Returns the exact Tool registration generation.
    pub fn owner_id(&self) -> &str {
        &self.wire.owner_id
    }

    /// Returns the orchestrator-owned invocation identity.
    pub fn invocation_id(&self) -> &str {
        &self.wire.invocation_id
    }

    /// Returns the model-produced call identity.
    pub fn call_id(&self) -> &str {
        &self.wire.call_id
    }

    /// Returns the canonical request digest.
    pub fn request_sha256(&self) -> &str {
        &self.wire.request_sha256
    }
}

/// Bounded failure retained after an invocation settled without a Tool result.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetainedToolFailure {
    /// Stable failure category.
    pub kind: RetainedToolFailureKind,
    /// Bounded diagnostic without secrets or provider values.
    pub summary: String,
}

/// Stable retained Tool failure categories.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RetainedToolFailureKind {
    /// Caller cancellation won and the body settled.
    Cancelled,
    /// Registration timeout won and the body settled.
    Timeout,
    /// An admitted effect has no verifiable outcome and must not be replayed.
    OutcomeUnknown,
    /// Tool body or result validation failed.
    Execution,
}

/// Point-in-time state for an exact retained Tool invocation.
#[derive(Clone, Debug, PartialEq)]
pub enum RetainedToolResult {
    /// No invocation with that exact identity exists in this runtime generation.
    Absent,
    /// Invocation started but has not settled.
    Pending,
    /// The same completed value returned by the started call.
    Returned(Arc<ToolResult>),
    /// Invocation settled without a Tool result.
    Failed(Arc<RetainedToolFailure>),
}

/// One Tool call pinned to the registration generation resolved at prepare.
#[async_trait]
pub trait PreparedToolCall: fmt::Debug + Send + 'static {
    /// Classification of this exact execution. Unclassified calls require review.
    fn prepared_effect(&self) -> &ToolPreparedEffect {
        &ToolPreparedEffect::RequiresReview
    }
    /// Requires full access or per-call approval in the owning orchestrator.
    /// Wrappers must preserve the wrapped registration's requirement.
    fn requires_full_access(&self) -> bool;
    /// Exposes the native continuation when this registration supports wrapping its body.
    fn native_plan(&mut self) -> Option<NativeToolPlan<'_>> {
        None
    }
    /// Returns the immutable exact retained-result identity.
    fn identity(&self) -> &ToolResultIdentity;
    /// Fixes execution authority and an optional opaque process before requesting Approval.
    async fn prepare_execution(
        &mut self,
        start: ToolStart,
    ) -> Result<Option<rsi_execution::ExecutionReview>>;
    /// Starts the Tool at most once and retains its eventual result.
    async fn start(self: Box<Self>, start: ToolStart) -> Result<Arc<ToolResult>>;
}

/// Closed tool failure taxonomy.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum ToolError {
    /// Malformed or out-of-bounds input/output.
    #[error("invalid tool value: {0}")]
    InvalidInput(String),
    /// Duplicate exact-name registration.
    #[error("tool `{0}` is already registered")]
    Duplicate(String),
    /// No active exact-name definition.
    #[error("tool `{0}` is not registered")]
    Unknown(String),
    /// The exact registration generation pinned at prepare was withdrawn before start.
    #[error("tool `{0}` registration was withdrawn")]
    Withdrawn(String),
    /// The unpublished catalog stage was already sealed or abandoned.
    #[error("Tool catalog stage is sealed")]
    Sealed,
    /// A provider-wide catalog or active-or-retained invocation bound is exhausted.
    #[error("Tool capacity is exhausted")]
    Capacity,
    /// The Tool catalog provider has begun shutdown.
    #[error("Tool catalog provider is shutting down")]
    ShuttingDown,
    /// Sandbox planning rejected the process before spawn.
    #[error(transparent)]
    Sandbox(rsi_sandbox::SandboxError),
    /// Call cancellation won and the body has settled.
    #[error("tool call was cancelled")]
    Cancelled,
    /// Tool timeout won and the body has settled.
    #[error("tool call timed out")]
    Timeout,
    /// An admitted effect may have occurred without a verifiable outcome.
    #[error("tool outcome is unknown; do not replay")]
    OutcomeUnknown,
    /// Tool body returned a failure.
    #[error("tool execution failed: {0}")]
    Execution(String),
}

/// Tool result.
pub type Result<T> = std::result::Result<T, ToolError>;

/// Write-only exact-name registration interface for one unpublished catalog.
pub trait ToolRegistrar: fmt::Debug + Send + Sync + 'static {
    /// Registers one definition that its lease can withdraw while the stage is open.
    fn register(&self, registration: ToolRegistration) -> Result<ToolLease>;
    /// Atomically registers one nonempty batch, withdrawable only before sealing.
    fn register_batch(&self, registrations: Vec<ToolRegistration>) -> Result<ToolBatchLease>;
}

/// One unpublished Tool catalog stage.
pub trait ToolCatalogStage: fmt::Debug + Send + 'static {
    /// Returns the write-only registrar for this exact stage.
    fn registrar(&self) -> Arc<dyn ToolRegistrar>;
    /// Consumes and seals the complete catalog into one immutable runtime.
    fn seal(self: Box<Self>) -> Result<Arc<dyn ToolRuntime>>;
}

/// Process-wide owner of bounded Tool catalogs and retained results.
pub trait ToolCatalogProvider: fmt::Debug + Send + Sync + 'static {
    /// Begins one unpublished bounded catalog stage.
    fn begin_stage(&self) -> Result<Box<dyn ToolCatalogStage>>;
}

/// Immutable exact-name Tool execution authority.
#[async_trait]
pub trait ToolRuntime: fmt::Debug + Send + Sync + 'static {
    /// Exact native result owner when the runtime publishes registration bindings.
    fn registration_owner(&self, _name: &str) -> Option<&str> {
        None
    }
    /// Returns ordered model-visible definitions of the active tools.
    fn definitions(&self) -> Vec<ToolDefinition> {
        let mut definitions = Vec::new();
        self.visit_definitions(&mut |definition| definitions.push(definition.clone()));
        definitions
    }
    /// Visits immutable definitions without cloning schema payloads, for pre-copy admission.
    fn visit_definitions(&self, visitor: &mut dyn FnMut(&ToolDefinition));
    /// Looks up one definition in the same immutable exact-name authority as preparation.
    /// Implementations clone only the selected definition, never the complete catalog.
    fn definition(&self, name: &str) -> Option<ToolDefinition>;
    /// Exact-name scheduling from the sealed authority without enumerating or cloning schemas.
    fn scheduling(&self, name: &str) -> Option<ToolScheduling>;
    /// Exact role from the same immutable authority, without cloning schema payloads.
    fn program_role(&self, name: &str) -> Option<ToolProgramRole>;
    /// Exact-name declarations from this immutable catalog; absent names are opaque.
    fn output_declarations(&self) -> std::collections::BTreeMap<String, ToolOutputDeclaration> {
        std::collections::BTreeMap::new()
    }
    /// Resolves and pins one call without starting external Tool code.
    fn prepare(&self, invocation: ToolInvocation) -> Result<Box<dyn PreparedToolCall>>;
    /// Queries one exact invocation retained by this runtime generation.
    fn query(&self, identity: &ToolResultIdentity) -> Result<RetainedToolResult>;
    /// Waits until one exact invocation is absent or settled, or cancellation fires.
    async fn wait(
        &self,
        identity: &ToolResultIdentity,
        cancellation: CancellationToken,
    ) -> Result<RetainedToolResult>;
    /// Retires one exact settled invocation after its outcome is durable.
    fn commit(&self, identity: &ToolResultIdentity) -> Result<()>;
}

/// Nominal Local contract for [`ToolRegistrar`].
#[derive(Debug)]
pub struct ToolRegistrarContract;

impl LocalContract for ToolRegistrarContract {
    const KEY: &'static str = "rsi.tools.registrar";
    type Service = dyn ToolRegistrar;
}

/// Nominal Local contract for [`ToolCatalogProvider`].
#[derive(Debug)]
pub struct ToolCatalogProviderContract;

impl LocalContract for ToolCatalogProviderContract {
    const KEY: &'static str = "rsi.tools.catalog";
    type Service = dyn ToolCatalogProvider;
}

/// Opaque atomic registration-batch lease.
///
/// Dropping or retiring withdraws the exact batch only while its catalog stage
/// remains open. Once sealed, the immutable catalog owns the registered
/// executors and calls, so releasing this contributor lease has no effect.
pub struct ToolBatchLease {
    withdraw: Option<Box<dyn FnOnce() + Send + Sync + 'static>>,
}

impl ToolBatchLease {
    /// Creates a lease from one exact open-stage withdrawal action.
    pub fn new<F>(withdraw: F) -> Self
    where
        F: FnOnce() + Send + Sync + 'static,
    {
        Self {
            withdraw: Some(Box::new(withdraw)),
        }
    }

    /// Withdraws the complete batch if its catalog stage is still open.
    pub fn retire(mut self) -> Result<()> {
        if let Some(withdraw) = self.withdraw.take() {
            withdraw();
        }
        Ok(())
    }
}

impl fmt::Debug for ToolBatchLease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ToolBatchLease(..)")
    }
}

impl Drop for ToolBatchLease {
    fn drop(&mut self) {
        if let Some(withdraw) = self.withdraw.take() {
            withdraw();
        }
    }
}

/// Opaque registration lease.
pub struct ToolLease {
    batch: Option<ToolBatchLease>,
}

impl ToolLease {
    /// Creates a single-definition lease with batch-equivalent withdrawal semantics.
    pub fn new(batch: ToolBatchLease) -> Self {
        Self { batch: Some(batch) }
    }

    /// Withdraws the definition if its catalog stage is still open.
    pub fn retire(mut self) -> Result<()> {
        match self.batch.take() {
            Some(batch) => batch.retire(),
            None => Ok(()),
        }
    }
}

impl fmt::Debug for ToolLease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ToolLease(..)")
    }
}

impl Drop for ToolLease {
    fn drop(&mut self) {
        drop(self.batch.take());
    }
}

/// Validates one exact tool or call identifier.
pub fn validate_identifier(kind: &str, value: &str) -> Result<()> {
    observe!(Verification);
    observe!(Budgets);
    if value.is_empty()
        || value.len() > MAXIMUM_TOOL_IDENTIFIER_BYTES
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b':'))
    {
        return Err(ToolError::InvalidInput(format!(
            "{kind} must be a nonempty bounded ASCII identifier"
        )));
    }
    Ok(())
}

/// Validates the exact bounded model-visible name grammar shared by definitions and calls.
///
/// # Errors
/// Rejects an empty, oversized or malformed Tool name.
pub fn validate_model_tool_name(value: &str) -> Result<()> {
    observe!(Verification);
    observe!(Budgets);
    if value.is_empty()
        || value.len() > MAXIMUM_TOOL_IDENTIFIER_BYTES
        || !value.bytes().enumerate().all(|(index, byte)| {
            byte.is_ascii_alphanumeric() || (index > 0 && matches!(byte, b'.' | b'_' | b'-'))
        })
    {
        return Err(ToolError::InvalidInput(
            "tool name must start with an ASCII alphanumeric and contain only ASCII alphanumerics, '.', '_', or '-'".into(),
        ));
    }
    Ok(())
}

/// Checks a model-facing description and returns its quoted JSON byte length.
pub fn validate_tool_description(description: &str) -> Result<usize> {
    checked_text(
        "tool description",
        description,
        MAXIMUM_TOOL_DESCRIPTION_BYTES,
        true,
        declaration_bytes,
    )
}

fn validate_safe_text(
    kind: &str,
    value: &str,
    maximum_bytes: usize,
    allow_empty: bool,
) -> Result<()> {
    checked_text(kind, value, maximum_bytes, allow_empty, |value| {
        (!has_terminal_control(value)).then_some(())
    })
}

fn checked_text<T>(
    kind: &str,
    value: &str,
    maximum_bytes: usize,
    allow_empty: bool,
    inspect: impl FnOnce(&str) -> Option<T>,
) -> Result<T> {
    observe!(Verification);
    observe!(Budgets);
    if (allow_empty || !value.is_empty())
        && value.len() <= maximum_bytes
        && let Some(result) = inspect(value)
    {
        return Ok(result);
    }
    Err(ToolError::InvalidInput(format!(
        "{kind} must contain {}..={maximum_bytes} safe UTF-8 bytes",
        usize::from(!allow_empty)
    )))
}

fn declaration_bytes(text: &str) -> Option<usize> {
    // A zero width identifies a forbidden control. Other UTF-8 bytes pass through.
    const WIDTHS: [u8; 256] = {
        let mut widths = rsi_meta_contract::JSON_ESCAPE_WIDTHS;
        let mut byte = 0_u8;
        while byte < 128 {
            if terminal_control(byte as char) {
                widths[byte as usize] = 0;
            }
            byte += 1;
        }
        widths
    };
    let mut bytes = 2;
    for byte in text.bytes() {
        let width = WIDTHS[usize::from(byte)];
        if width == 0 {
            return None;
        }
        bytes += usize::from(width);
    }
    Some(bytes)
}

/// Validates one bounded JSON value.
pub fn validate_json(kind: &str, value: &Value) -> Result<()> {
    if let Value::String(text) = value
        && observe!(Budgets, text.len() <= (MAXIMUM_TOOL_JSON_BYTES - 2) / 6)
    {
        observe!(Verification);
        return Ok(());
    }
    checked_json_size(kind, value).map(drop)
}

fn checked_json_size(kind: &str, value: &Value) -> Result<(usize, usize)> {
    if let Some(encoded) = rsi_meta_contract::fixed_json_encoding(value) {
        observe!(Verification);
        return Ok((1, encoded.len()));
    }
    observe!(Counting);
    let size = inspect_json(
        kind,
        value,
        MAXIMUM_TOOL_JSON_DEPTH,
        MAXIMUM_TOOL_JSON_NODES,
        Some(MAXIMUM_TOOL_JSON_BYTES),
    )?;
    if observe!(Budgets, size.1 > MAXIMUM_TOOL_JSON_BYTES) {
        return Err(ToolError::InvalidInput(format!(
            "{kind} exceeds its byte bound"
        )));
    }
    Ok(size)
}

fn inspect_json(
    kind: &str,
    value: &Value,
    depth: usize,
    nodes: usize,
    bytes: Option<usize>,
) -> Result<(usize, usize)> {
    use rsi_meta_contract::JsonValueError;
    observe!(Verification);
    observe!(Budgets);
    rsi_meta_contract::inspect_json(value, depth, nodes, bytes, |number| {
        validate_json_number(kind, number)
    })
    .map_err(|error| match error {
        JsonValueError::TooDeep => {
            ToolError::InvalidInput(format!("{kind} exceeds the JSON depth bound"))
        }
        JsonValueError::TooManyNodes => {
            ToolError::InvalidInput(format!("{kind} exceeds the JSON node bound"))
        }
        JsonValueError::Number(error) => error,
    })
}

/// Parses one exact JSON value while preserving duplicate-key evidence.
pub fn parse_tool_arguments(text: &str) -> Result<Value> {
    observe!(Budgets);
    if text.is_empty() || text.len() > MAXIMUM_TOOL_JSON_BYTES {
        return Err(ToolError::InvalidInput(format!(
            "tool arguments must contain 1..={MAXIMUM_TOOL_JSON_BYTES} JSON bytes"
        )));
    }
    observe!(Serialization);
    observe!(Verification);
    observe!(Budgets);
    let value = rsi_meta_contract::decode_unique_json(
        text.as_bytes(),
        MAXIMUM_TOOL_JSON_DEPTH,
        MAXIMUM_TOOL_JSON_NODES,
        |number| validate_json_number("tool arguments", number).map_err(|error| error.to_string()),
    )
    .map_err(|error| ToolError::InvalidInput(error.to_string()))?;
    // Compact encoding can grow only by an inserted '+' per unsigned
    // exponent. Even if every node were such a number, most inputs fit.
    if text.len() > MAXIMUM_TOOL_JSON_BYTES - MAXIMUM_TOOL_JSON_NODES {
        output::bounded_json_len(&value, MAXIMUM_TOOL_JSON_BYTES, "tool arguments")?;
    }
    Ok(value)
}

fn validate_json_number(kind: &str, number: &Number) -> Result<()> {
    if number.is_i64() || number.is_u64() {
        return Ok(());
    }
    let raw = number.as_str();
    let represented = raw
        .parse::<f64>()
        .ok()
        .and_then(Number::from_f64)
        .ok_or_else(|| {
            ToolError::InvalidInput(format!(
                "{kind} contains a number that cannot be represented"
            ))
        })?;
    if raw != represented.as_str() && !decimal_values_equal(raw, represented.as_str()) {
        return Err(ToolError::InvalidInput(format!(
            "{kind} contains a number that cannot round-trip exactly"
        )));
    }
    Ok(())
}

#[derive(Debug, Eq, PartialEq)]
struct CanonicalDecimal {
    negative: bool,
    digits: String,
    exponent: i128,
}

fn decimal_values_equal(left: &str, right: &str) -> bool {
    canonical_decimal(left).is_some_and(|left| canonical_decimal(right) == Some(left))
}

fn canonical_decimal(text: &str) -> Option<CanonicalDecimal> {
    let (negative, unsigned) = text
        .strip_prefix('-')
        .map_or((false, text), |unsigned| (true, unsigned));
    let exponent_start = unsigned.find(['e', 'E']);
    let (mantissa, explicit_exponent) = exponent_start.map_or((unsigned, "0"), |index| {
        (&unsigned[..index], &unsigned[index + 1..])
    });

    let fraction_digits = mantissa
        .split_once('.')
        .map_or(0, |(_, fraction)| fraction.len());
    let digits = mantissa
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(char::from)
        .collect::<String>();
    let without_leading = digits.trim_start_matches('0');
    if without_leading.is_empty() {
        return Some(CanonicalDecimal {
            negative: false,
            digits: "0".to_owned(),
            exponent: 0,
        });
    }
    let coefficient = without_leading.trim_end_matches('0');
    let trailing_zeros = without_leading.len().checked_sub(coefficient.len())?;
    let exponent = parse_decimal_exponent(explicit_exponent)?
        .checked_sub(i128::try_from(fraction_digits).ok()?)?
        .checked_add(i128::try_from(trailing_zeros).ok()?)?;
    Some(CanonicalDecimal {
        negative,
        digits: coefficient.to_owned(),
        exponent,
    })
}

fn parse_decimal_exponent(text: &str) -> Option<i128> {
    let (negative, magnitude) = text.strip_prefix('-').map_or_else(
        || (false, text.strip_prefix('+').unwrap_or(text)),
        |magnitude| (true, magnitude),
    );
    let magnitude = magnitude.trim_start_matches('0');
    if magnitude.is_empty() {
        return Some(0);
    }
    magnitude
        .parse::<i128>()
        .ok()?
        .checked_mul(if negative { -1 } else { 1 })
}

fn execution_error(error: rsi_process::ProcessError) -> ToolError {
    match error {
        rsi_process::ProcessError::OutcomeUnknown => ToolError::OutcomeUnknown,
        rsi_process::ProcessError::Capacity => ToolError::Capacity,
        rsi_process::ProcessError::ShuttingDown => ToolError::ShuttingDown,
        rsi_process::ProcessError::Sandbox(cause) => ToolError::Sandbox(cause),
        _ => ToolError::Execution("execution provider or admission is unavailable".into()),
    }
}

/// Trusted Session namespace selected by the orchestrator, never a model argument.
#[derive(Clone, Debug)]
pub struct ToolExecutionSession {
    /// The native caller can use a local prepared workspace shortcut.
    pub classify: bool,
    /// Scope fenced by the Session owner before canonical retirement.
    pub scope: rsi_spill::SpillScope,
}
