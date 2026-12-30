//! Process-local Agent composition pins and fresh-session drafts.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use async_trait::async_trait;
use rsi_agent_context::ModelContextBuilder;
use rsi_agent_session_protocol::{
    AgentPresetId, CommandMessage, DomainIdentity, MessageDelivery, SessionHeader, WorkspaceId,
};
use rsi_meta_contract::LocalContract;
use rsi_tools_protocol::ToolRuntime;
use std::fmt;
use std::sync::{Arc, OnceLock};
use thiserror::Error;

mod manifest;
mod prompt;
pub use prompt::{
    AgentPromptScope, AgentPromptScopeContract, NamedPromptSection, PreparedPrompt,
    PromptAssembler, PromptAssemblerContract, PromptInput, prompt_literals,
};
mod report;
mod request_tools;
mod tool_around;
pub use request_tools::{
    RequestCallbacks, RequestInputContext, RequestToolCatalog, RequestToolRoute, RequestToolSource,
    RequestToolSourceContract,
};
pub use tool_around::{ToolAroundContributor, ToolContinuation};
mod candidate;
mod scoped_tools;
mod seed;
pub use candidate::{AgentGenerationCandidate, GenerationValidator};
mod tool_outputs;
pub use manifest::{CompositionInstance, CompositionManifest, CompositionOrigin};
pub use seed::{AgentGenerationInputs, AgentGenerationInputsContract, AgentGenerationSeed};
pub use tool_outputs::ToolOutputCatalog;
mod command;
mod contribution;
pub use command::{
    AppliedDraftCommand, CommandInput, CommandOutcome, CommandOutcomeEvidence, CommandOutcomeOwner,
    ContinuationCommand, DraftCommandError, DraftCommandMutation, DraftCommandPreparation,
    DraftCommandResult, MAXIMUM_DRAFT_COMMAND_RECEIPTS, PreparedDraftCommand, SessionCommand,
    SessionCommandContext, SessionCommandOutput, SessionCommandRegistration,
};
mod domain;
mod projection;
mod resource;
pub use contribution::{
    BeforeStepContext, BeforeStepContributor, BeforeStepOutput, CapturedFactHistory,
    ContextContributor, ContributionBatch, ContributionCatalog, ContributionContext,
    ContributionError, ContributionFactPage, ContributionFactReader, ContributionHorizon,
    ContributionInput, ContributionKind, ContributionOutput, ContributionRegistrar,
    ContributionRegistrarContract, ContributionRegistration, ContributionResult, ContributionStage,
    DraftPublicationReceipt, ForkTransform, ForkTransformContext, MAXIMUM_AGENT_CONTRIBUTIONS,
    MAXIMUM_CONTRIBUTION_INPUT_BYTES, MAXIMUM_CONTRIBUTION_INPUTS, PostToolContributor,
    PostToolScope, Publication, PublicationObserver, PublicationReceipt, SettledToolCall,
    StepToolFilter, ToolAdvice, ToolAdvisor, ToolPolicy, ToolPolicyDecision, ToolPolicyRequest,
    ToolSettlement, ToolSettlementContext, ToolSettlementContributor, ToolSettlementScope,
};
pub use domain::{
    DomainBaseline, DomainBinding, DomainCatalog, DomainCatalogBuilder, DomainDefinition,
    DomainError, DomainForkPolicy, DomainHandle, DomainRegistrar, DomainRegistrarContract,
    DomainRegistration, DomainValidation, ValidatedDomainProposal, plugin_records_domain,
    session_permission_domain,
};
pub use projection::{SessionProjection, SessionProjectionAdapter, SessionProjectionContext};
pub use resource::{SessionResourceAdapter, SessionResourceReader};

/// Opaque lifetime owner retained by one composition pin.
pub trait AgentGenerationOwner: fmt::Debug + Send + Sync + 'static {}

impl<T> AgentGenerationOwner for T where T: fmt::Debug + Send + Sync + 'static {}

/// Exact immutable process-local Agent generation capability.
#[derive(Clone)]
pub struct AgentCompositionPin {
    binding: Arc<GenerationBinding>,
}

#[derive(Clone)]
struct GenerationBinding {
    preset_id: AgentPresetId,
    creation_preset: Option<AgentPresetId>,
    source_digest: Arc<str>,
    selection: rsi_agent_session_protocol::GenerationSelection,
    tools: Arc<dyn ToolRuntime>,
    sdk_bindings: bool,
    application: Option<Arc<request_tools::RequestPreparation>>,
    requires_local_application: bool,
    catalog_admission: Arc<OnceLock<Result<()>>>,
    context_builder: Arc<dyn ModelContextBuilder>,
    prompt: Option<(Arc<dyn PromptAssembler>, rsi_meta_scope::ScopeKey)>,
    tool_order: Option<Arc<[String]>>,
    unrestricted_tools: Option<Arc<dyn ToolRuntime>>,
    domains: DomainCatalog,
    contributions: ContributionCatalog,
    owner: Arc<dyn AgentGenerationOwner>,
    manifest: Option<Arc<CompositionManifest>>,
    output_contract: Option<rsi_agent_session_protocol::OutputContract>,
}

impl GenerationBinding {
    fn restrict_tools(&mut self, allowed: scoped_tools::ToolScope) {
        self.tools = Arc::new(scoped_tools::ScopedTools {
            inner: Arc::clone(&self.tools),
            allowed,
        });
        if !matches!(self.catalog_admission.get(), Some(Ok(()))) {
            self.catalog_admission = Arc::default();
        }
    }

    fn set_tools(&mut self, tools: Arc<dyn ToolRuntime>) {
        self.tools = tools;
        self.catalog_admission = Arc::default();
    }
}

impl AgentCompositionPin {
    /// Creates a pin from one validated generation and its opaque owner.
    ///
    /// # Errors
    ///
    /// Returns [`AgentCompositionError::InvalidInput`] when `source_digest` is
    /// not lowercase SHA-256 hexadecimal.
    pub fn new(
        preset_id: AgentPresetId,
        source_digest: impl Into<Arc<str>>,
        tools: Arc<dyn ToolRuntime>,
        context_builder: Arc<dyn ModelContextBuilder>,
        domains: DomainCatalog,
        contributions: ContributionCatalog,
        owner: Arc<dyn AgentGenerationOwner>,
    ) -> Result<Self> {
        let source_digest = source_digest.into();
        Ok(Self {
            binding: Arc::new(GenerationBinding {
                preset_id,
                creation_preset: None,
                selection: rsi_agent_session_protocol::GenerationSelection::new(Arc::clone(
                    &source_digest,
                ))
                .map_err(|error| AgentCompositionError::InvalidInput(error.to_string()))?,
                source_digest,
                sdk_bindings: tools.program_role("run_code")
                    == Some(rsi_tools_protocol::ToolProgramRole::Coordinator),
                tools,
                application: None,
                requires_local_application: false,
                catalog_admission: Arc::default(),
                context_builder,
                prompt: None,
                tool_order: None,
                unrestricted_tools: None,
                domains,
                contributions,
                owner,
                manifest: None,
                output_contract: None,
            }),
        })
    }

    /// Returns the durable logical preset identity.
    pub fn preset_id(&self) -> &AgentPresetId {
        &self.binding.preset_id
    }

    /// Session identity against which the effective preset was bound.
    pub fn header_preset_id(&self) -> &AgentPresetId {
        self.binding
            .creation_preset
            .as_ref()
            .unwrap_or(&self.binding.preset_id)
    }

    /// Selects the Host-local application as the required model input owner.
    #[must_use]
    pub fn requiring_local_application(mut self) -> Self {
        Arc::make_mut(&mut self.binding).requires_local_application = true;
        self
    }

    /// Whether this composition can execute only with its Host-local application.
    pub fn requires_local_application(&self) -> bool {
        self.binding.requires_local_application
    }

    /// Captures the composition owner's current executable identity.
    #[must_use]
    pub fn with_selection(
        mut self,
        selection: rsi_agent_session_protocol::GenerationSelection,
    ) -> Self {
        Arc::make_mut(&mut self.binding).selection = selection;
        self
    }

    /// Binds the selected logical preset to this Session's creation identity.
    #[must_use]
    pub fn for_session_preset(mut self, initial: &AgentPresetId) -> Self {
        let changed = self.preset_id() != initial;
        let creation = changed.then_some(initial);
        let selected = changed.then_some(self.preset_id());
        if self.binding.creation_preset.as_ref() != creation
            || self.selection().preset() != selected
        {
            let binding = Arc::make_mut(&mut self.binding);
            binding.creation_preset = creation.cloned();
            binding.selection = binding
                .selection
                .clone()
                .with_preset(changed.then(|| binding.preset_id.clone()));
        }
        self
    }

    /// Diagnostic selection committed alongside Domain changes.
    pub fn selection(&self) -> &rsi_agent_session_protocol::GenerationSelection {
        &self.binding.selection
    }

    /// Captures the immutable redacted evidence built with this pin.
    #[must_use]
    pub fn with_manifest(mut self, manifest: Arc<CompositionManifest>) -> Self {
        Arc::make_mut(&mut self.binding).manifest = Some(manifest);
        self
    }

    /// Returns captured evidence, absent for custom providers without manifests.
    pub fn manifest(&self) -> Option<Arc<CompositionManifest>> {
        self.binding.manifest.clone()
    }

    /// Returns the effective source identity used to build this generation.
    ///
    /// The standing builder combines the Profile program and frozen executable
    /// catalog. This process-local identity is not a persisted artifact locator.
    pub fn source_digest(&self) -> &str {
        &self.binding.source_digest
    }
    /// Compares exact linked-generation ownership, not merely identical source bytes.
    pub fn same_generation(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.binding.owner, &other.binding.owner)
    }

    /// Returns the immutable Tool Runtime pinned by this generation.
    pub fn tools(&self) -> Arc<dyn ToolRuntime> {
        Arc::clone(&self.binding.tools)
    }

    /// Whether this Step routes Callable Tools through the program coordinator.
    /// Only a Step filter or delegation may remove that requirement. An
    /// application reservation cannot expose the underlying bindings.
    pub fn uses_sdk_bindings(&self, selected: Option<&[String]>) -> bool {
        self.binding.sdk_bindings
            && selected.is_none_or(|names| {
                names
                    .binary_search_by(|name| name.as_str().cmp("run_code"))
                    .is_ok()
                    || self.binding.tools.program_role("run_code")
                        != Some(rsi_tools_protocol::ToolProgramRole::Coordinator)
            })
    }

    /// Checks the immutable catalog once across all clones of this pin.
    ///
    /// # Errors
    /// Returns [`AgentCompositionError::InvalidInput`] if the catalog exceeds
    /// the AI count or combined schema and grammar allowance.
    pub fn validate_tool_catalog(&self) -> Result<()> {
        self.binding
            .catalog_admission
            .get_or_init(|| {
                rsi_counters::observe!(Counting);
                rsi_counters::observe!(Budgets);
                let mut count = 0usize;
                let mut schema_bytes = 0usize;
                self.binding.tools.visit_definitions(&mut |definition| {
                    count += 1;
                    schema_bytes = schema_bytes.saturating_add(definition.encoded_schema_bytes());
                });
                if count > rsi_ai_protocol::MAX_TOOLS
                    || schema_bytes > rsi_ai_protocol::MAX_TOOL_SCHEMA_BYTES
                {
                    return Err(AgentCompositionError::InvalidInput(
                        "Tool catalog exceeds AI count or schema limits".into(),
                    ));
                }
                Ok(())
            })
            .clone()
    }

    /// Applies a claim's immutable restriction without mutating the generation catalog.
    #[must_use]
    pub fn for_delegation(
        mut self,
        policy: Option<&rsi_agent_session_protocol::DelegationPolicy>,
    ) -> Self {
        if let Some(policy) = policy {
            let binding = Arc::make_mut(&mut self.binding);
            binding.sdk_bindings &= policy.tools().contains("run_code");
            binding.unrestricted_tools = Some(Arc::clone(&binding.tools));
            binding.restrict_tools(scoped_tools::ToolScope::Only(policy.tools().clone()));
        }
        self
    }

    /// Reserves application-owned names without changing the underlying preset generation.
    #[must_use]
    pub fn without_preset_tools(
        mut self,
        names: Option<Arc<std::collections::BTreeSet<String>>>,
    ) -> Self {
        if let Some(names) = names
            && !names.is_empty()
        {
            Arc::make_mut(&mut self.binding).restrict_tools(scoped_tools::ToolScope::Except(names));
        }
        self
    }

    /// Adds a private reporting Tool. Retain the returned pin for this resident Turn.
    ///
    /// # Errors
    /// Rejects a catalog that already uses the reserved reporting name.
    pub fn with_output_contract(
        mut self,
        owner: &str,
        contract: rsi_agent_session_protocol::OutputContract,
    ) -> Result<Self> {
        let tools = report::ReportTools::new(self.tools(), owner, contract.clone())?;
        let binding = Arc::make_mut(&mut self.binding);
        binding.set_tools(Arc::new(tools));
        binding.output_contract = Some(contract);
        Ok(self)
    }

    /// Returns the output contract installed for this claim, absent on ordinary turns.
    pub fn output_contract(&self) -> Option<&rsi_agent_session_protocol::OutputContract> {
        self.binding.output_contract.as_ref()
    }

    /// Returns the unique immutable context builder from this exact generation.
    pub fn context_builder(&self) -> Arc<dyn ModelContextBuilder> {
        Arc::clone(&self.binding.context_builder)
    }

    /// Freezes native preparation with this generation's existing exact scope.
    #[must_use]
    pub fn with_prompt_assembler(
        mut self,
        assembler: Option<Arc<dyn PromptAssembler>>,
        scope: rsi_meta_scope::ScopeKey,
    ) -> Self {
        Arc::make_mut(&mut self.binding).prompt = assembler.map(|assembler| (assembler, scope));
        self
    }

    /// Returns the native prompt assembler unless a legacy non-merging application capture owns the prompt.
    pub fn prompt_assembler(&self) -> Option<(&dyn PromptAssembler, &rsi_meta_scope::ScopeKey)> {
        if self.binding.application.is_some() && !self.merges_named_prompt_sections() {
            return None;
        }
        self.binding
            .prompt
            .as_ref()
            .map(|(assembler, scope)| (assembler.as_ref(), scope))
    }

    /// Retains presentation order for the admitted request series and its retries.
    #[must_use]
    pub fn with_tool_order(mut self, order: Vec<String>) -> Self {
        Arc::make_mut(&mut self.binding).tool_order = Some(order.into());
        self
    }

    /// Ordered admitted names, separate from durable execution-subset authority.
    pub fn tool_order(&self) -> Option<&[String]> {
        self.binding.tool_order.as_deref()
    }

    /// Names visible to this pin after delegation and application reservations.
    pub fn tool_names(&self) -> std::collections::BTreeSet<String> {
        let mut names = std::collections::BTreeSet::new();
        self.binding.tools.visit_definitions(&mut |tool| {
            names.insert(tool.name().to_owned());
        });
        names
    }

    /// Wider presentation vocabulary for delegated claims, including any reporting Tool.
    pub fn pre_delegation_tool_names(&self) -> Option<Vec<String>> {
        let original = self.binding.unrestricted_tools.as_ref()?;
        let mut names = self.tool_names();
        original.visit_definitions(&mut |tool| {
            names.insert(tool.name().to_owned());
        });
        Some(names.into_iter().collect())
    }

    /// Returns the exact immutable domain definitions frozen with this generation.
    pub fn domains(&self) -> &DomainCatalog {
        &self.binding.domains
    }

    /// Returns callbacks captured and ordered with this exact generation.
    pub fn contributions(&self) -> &ContributionCatalog {
        &self.binding.contributions
    }
}

impl fmt::Debug for AgentCompositionPin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AgentCompositionPin")
            .field("preset_id", &self.binding.preset_id)
            .field("source_digest", &self.binding.source_digest)
            .field("tools", &"<immutable Tool Runtime>")
            .field("context_builder", self.binding.context_builder.identity())
            .finish_non_exhaustive()
    }
}

/// Standing Agent-generation resolver.
#[async_trait]
pub trait AgentComposition: fmt::Debug + Send + Sync + 'static {
    /// Captures changed executable inputs before Kernel reads current Domain state.
    /// Immutable custom providers need no update preparation.
    ///
    /// # Errors
    /// Source/preflight failures preserve the caller's currently committed pin.
    async fn prepare_update(
        &self,
        header: &SessionHeader,
        current: &AgentCompositionPin,
    ) -> Result<Option<Box<dyn AgentGenerationCandidate>>> {
        let _ = (header, current);
        Ok(None)
    }
    /// Resolves explicit Session-bound inputs before ordinary preset selection.
    /// Owners must reject missing private inputs rather than use unrelated defaults.
    ///
    /// # Errors
    /// Returns the same closed composition failures as `pin`.
    async fn pin_session(
        &self,
        header: &SessionHeader,
        seed: Option<&AgentGenerationSeed>,
    ) -> Result<AgentCompositionPin> {
        self.pin(header.agent_preset_id(), seed).await
    }
    /// Reads the effective default identity from this resolver's catalog
    /// authority.
    ///
    /// # Errors
    ///
    /// Returns [`AgentCompositionError::DefaultUnavailable`] when the catalog's
    /// default adapter cannot be read, or [`AgentCompositionError::ShuttingDown`]
    /// after provider admission closes.
    async fn default_preset_id(&self) -> Result<AgentPresetId>;

    /// Resolves and pins one healthy generation for a preset.
    /// `None` selects current source inputs; `Some` restores the saved baseline
    /// before plugins declare and seal their generation's catalog.
    ///
    /// # Errors
    ///
    /// Returns the closed [`AgentCompositionError`] class for invalid identity,
    /// unavailable source, exhausted capacity, or provider shutdown.
    async fn pin(
        &self,
        preset_id: &AgentPresetId,
        seed: Option<&AgentGenerationSeed>,
    ) -> Result<AgentCompositionPin>;
}

/// Nominal Local contract for [`AgentComposition`].
#[derive(Debug)]
pub struct AgentCompositionContract;

impl LocalContract for AgentCompositionContract {
    const KEY: &'static str = "rsi.agent.composition";
    type Service = dyn AgentComposition;
}

/// Move-only fresh-session admission carrying the exact composition pin.
#[derive(Debug)]
pub struct PreparedFreshSession {
    inner: Box<PreparedFreshSessionInner>,
}

#[derive(Debug)]
struct PreparedFreshSessionInner {
    workspace_environment: Option<WorkspaceId>,
    execution: Option<rsi_execution::ExecutionLease>,
    header: Arc<SessionHeader>,
    composition: AgentCompositionPin,
    baseline: DomainBaseline,
    command_inputs: Vec<CommandMessage>,
}

impl PreparedFreshSession {
    /// Registration to resolve for each Turn, independent of current directories.
    pub fn workspace_environment(&self) -> Option<&WorkspaceId> {
        self.inner.workspace_environment.as_ref()
    }

    /// Binds this admission to an existing Workspace registration.
    #[must_use]
    pub fn with_workspace_environment(mut self, workspace: Option<WorkspaceId>) -> Self {
        self.inner.workspace_environment = workspace;
        self
    }

    /// Binds this submission to a live lease of its exact execution location.
    ///
    /// # Errors
    /// Rejects a lease issued for a different machine.
    pub fn with_execution(mut self, execution: rsi_execution::ExecutionLease) -> Result<Self> {
        if execution.binding().location() != self.inner.header.coordinates().location() {
            return Err(AgentCompositionError::InvalidInput(
                "submission execution location differs".into(),
            ));
        }
        self.inner.execution = Some(execution);
        Ok(self)
    }
    /// Borrows the exact optional process-local execution owner.
    pub fn execution(&self) -> Option<&rsi_execution::ExecutionLease> {
        self.inner.execution.as_ref()
    }

    /// Pairs a fresh header with its exact matching composition generation.
    ///
    /// # Errors
    ///
    /// Rejects mismatched preset identities or invalid initial domain state.
    pub fn new(header: SessionHeader, composition: AgentCompositionPin) -> Result<Self> {
        let baseline = DomainBaseline::new(composition.domains().clone())?;
        Self::from_baseline(header, composition, baseline)
    }

    /// Pairs an existing baseline with its exact pinned generation.
    ///
    /// # Errors
    /// Rejects a different Header preset or a baseline from another catalog.
    pub fn from_baseline(
        header: SessionHeader,
        composition: AgentCompositionPin,
        baseline: DomainBaseline,
    ) -> Result<Self> {
        if header.agent_preset_id() != composition.header_preset_id() {
            return Err(AgentCompositionError::InvalidInput(
                "fresh Session header and composition preset identities differ".into(),
            ));
        }
        baseline.ensure_catalog(composition.domains())?;
        Ok(Self {
            inner: Box::new(PreparedFreshSessionInner {
                execution: None,
                workspace_environment: None,
                header: Arc::new(header),
                composition,
                baseline,
                command_inputs: vec![],
            }),
        })
    }

    /// Returns the immutable candidate Header.
    pub fn header(&self) -> &SessionHeader {
        &self.inner.header
    }

    /// Returns the exact candidate composition pin.
    pub const fn composition(&self) -> &AgentCompositionPin {
        &self.inner.composition
    }

    /// Returns the actual frozen initial states to be committed with first acceptance.
    pub const fn baseline(&self) -> &DomainBaseline {
        &self.inner.baseline
    }
    /// Keeps a source owner alive with the prepared baseline through publication or release.
    pub fn retain_source<T: fmt::Debug + Send + Sync + 'static>(&mut self, source: Arc<T>) {
        self.inner.baseline.retain(source);
    }
    /// Returns command inputs retained by this exact unpublished payload.
    pub fn command_inputs(&self) -> &[CommandMessage] {
        &self.inner.command_inputs
    }
    /// Command-owned first turn submitted with this baseline, if present.
    pub fn first_command_task(&self) -> Option<&rsi_agent_session_protocol::AgentMessage> {
        self.inner
            .command_inputs
            .last()
            .filter(|input| input.delivery == MessageDelivery::NextTurn)
            .map(|input| input.message.as_ref())
    }
    /// Complete initial publication, binding the baseline and all held command input.
    ///
    /// # Errors
    /// Rejects an input batch inconsistent with this candidate's baseline.
    pub fn initial_commit(
        &self,
    ) -> ContributionResult<rsi_agent_session_protocol::DomainStateCommit> {
        command::initial_commit(
            &self.inner.baseline,
            &self.inner.command_inputs,
            self.inner.composition.selection(),
            self.workspace_environment(),
        )
    }

    /// Selects already prepared initial state from the exact same generation.
    ///
    /// # Errors
    /// Rejects a baseline from another generation.
    pub fn with_baseline(mut self, baseline: DomainBaseline) -> Result<Self> {
        baseline.ensure_catalog(self.inner.composition.domains())?;
        self.inner.baseline = baseline;
        Ok(self)
    }

    /// Consumes the fresh admission into its exact owned parts.
    pub fn into_parts(self) -> (Arc<SessionHeader>, AgentCompositionPin, DomainBaseline) {
        let inner = *self.inner;
        (inner.header, inner.composition, inner.baseline)
    }
}

/// Process-local empty-session draft that has not created Store state.
#[derive(Debug)]
pub struct AgentSessionDraft {
    workspace_environment: Option<WorkspaceId>,
    identity: Arc<()>,
    revision: u64,
    command_receipts: std::collections::BTreeMap<
        rsi_agent_session_protocol::DomainRequestId,
        rsi_agent_session_protocol::SessionCommandReceipt,
    >,
    header: Arc<SessionHeader>,
    composition_service: Arc<dyn AgentComposition>,
    composition: AgentCompositionPin,
    baseline: DomainBaseline,
    command_inputs: Vec<CommandMessage>,
}

/// Move-only replacement generation prepared for one exact draft predecessor.
#[derive(Debug)]
pub struct PreparedDraftPreset {
    identity: Arc<()>,
    expected_revision: u64,
    header: SessionHeader,
    composition: AgentCompositionPin,
    baseline: DomainBaseline,
}

impl PreparedDraftPreset {
    /// Header to persist when this selection changes a discoverable blank.
    pub fn header(&self) -> &SessionHeader {
        &self.header
    }
}

impl AgentSessionDraft {
    /// Registration to resolve for each Turn, independent of current directories.
    pub fn workspace_environment(&self) -> Option<&WorkspaceId> {
        self.workspace_environment.as_ref()
    }

    /// Binds this admission to an existing Workspace registration.
    #[must_use]
    pub fn with_workspace_environment(mut self, workspace: Option<WorkspaceId>) -> Self {
        self.workspace_environment = workspace;
        self
    }

    /// Returns the exact command inputs held by this draft revision.
    pub fn command_inputs(&self) -> &[CommandMessage] {
        &self.command_inputs
    }
    /// Removes selected held inputs, retaining command retry receipts and domain state.
    ///
    /// # Errors
    /// Rejects exhausted revision space before changing any input.
    pub fn discard_command_inputs(
        &mut self,
        message_ids: &[rsi_agent_session_protocol::MessageId],
    ) -> Result<()> {
        if !self
            .command_inputs
            .iter()
            .any(|input| message_ids.contains(&input.message.message_id))
        {
            return Ok(());
        }
        let revision = self.next_revision()?;
        self.command_inputs
            .retain(|input| !message_ids.contains(&input.message.message_id));
        self.revision = revision;
        Ok(())
    }
    /// Clears held inputs in one revision, retaining domain state and retry receipts.
    ///
    /// # Errors
    /// Rejects exhausted revision space before dropping any input.
    pub fn clear_command_inputs(&mut self) -> Result<bool> {
        if self.command_inputs.is_empty() {
            return Ok(false);
        }
        let revision = self.next_revision()?;
        self.command_inputs.clear();
        self.revision = revision;
        Ok(true)
    }
    /// Opens an already captured unpublished payload for ordinary draft operations.
    pub fn from_prepared(
        prepared: PreparedFreshSession,
        composition_service: Arc<dyn AgentComposition>,
    ) -> Self {
        let mut inner = *prepared.inner;
        if let Some(last) = inner.command_inputs.last_mut() {
            last.delivery = MessageDelivery::NextStep;
        }
        Self {
            workspace_environment: inner.workspace_environment,
            header: inner.header,
            composition_service,
            composition: inner.composition,
            baseline: inner.baseline,
            identity: Arc::new(()),
            revision: 0,
            command_receipts: std::collections::BTreeMap::new(),
            command_inputs: inner.command_inputs,
        }
    }
    /// Resolves the Header's initial preset into one draft pin.
    ///
    /// # Errors
    ///
    /// Propagates composition resolution failure or rejects a service result
    /// carrying a different preset identity.
    pub async fn new(
        header: SessionHeader,
        composition_service: Arc<dyn AgentComposition>,
    ) -> Result<Self> {
        let composition = composition_service.pin_session(&header, None).await?;
        if composition.header_preset_id() != header.agent_preset_id() {
            return Err(AgentCompositionError::InvalidInput(
                "Agent composition returned a different preset identity".into(),
            ));
        }
        let baseline = DomainBaseline::new(composition.domains().clone())?;
        Ok(Self {
            workspace_environment: None,
            header: Arc::new(header),
            composition_service,
            composition,
            baseline,
            identity: Arc::new(()),
            revision: 0,
            command_receipts: std::collections::BTreeMap::new(),
            command_inputs: vec![],
        })
    }

    /// Returns the actual candidate Header, including the currently selected preset.
    pub const fn header(&self) -> &Arc<SessionHeader> {
        &self.header
    }

    /// Returns the currently selected logical preset identity.
    pub fn agent_preset_id(&self) -> &AgentPresetId {
        self.header.agent_preset_id()
    }

    /// Returns the exact currently staged generation.
    pub const fn composition(&self) -> &AgentCompositionPin {
        &self.composition
    }

    /// Returns the current process-local initial states.
    pub const fn baseline(&self) -> &DomainBaseline {
        &self.baseline
    }

    /// Applies a typed initial-state proposal without writing a Header or control.
    ///
    /// # Errors
    /// Rejects wrong generations, nonzero revisions and aggregate bound violations.
    pub fn apply_domain_initial(&mut self, proposal: &ValidatedDomainProposal) -> Result<()> {
        self.apply_domain_initial_batch(std::slice::from_ref(proposal))
    }

    /// Applies a complete initial-state batch without publishing a successful prefix.
    ///
    /// # Errors
    /// Rejects invalid generation, revision, duplicate domain or aggregate bounds.
    pub fn apply_domain_initial_batch(
        &mut self,
        proposals: &[ValidatedDomainProposal],
    ) -> Result<()> {
        if proposals.is_empty() {
            return Ok(());
        }
        let revision = self.next_revision()?;
        self.baseline.apply_batch(proposals)?;
        self.revision = revision;
        Ok(())
    }

    fn next_revision(&self) -> Result<u64> {
        self.revision
            .checked_add(1)
            .ok_or_else(|| AgentCompositionError::InvalidInput("draft revision exhausted".into()))
    }

    /// Freezes the actual draft payload for one first-publication attempt.
    /// The lease owner serializes this operation with mutations and publication.
    pub fn freeze(&self) -> PreparedFreshSession {
        PreparedFreshSession {
            inner: Box::new(PreparedFreshSessionInner {
                execution: None,
                workspace_environment: self.workspace_environment.clone(),
                header: Arc::clone(&self.header),
                composition: self.composition.clone(),
                baseline: self.baseline.clone(),
                command_inputs: self.command_inputs.clone(),
            }),
        }
    }

    /// Fully stages and then atomically selects one replacement preset.
    ///
    /// # Errors
    ///
    /// Propagates composition resolution failure or rejects a service result
    /// carrying a different preset identity. Failure leaves the draft intact.
    pub async fn select_preset(&mut self, preset_id: AgentPresetId) -> Result<()> {
        let prepared = self.prepare_preset_selection(preset_id).await?;
        self.apply_preset_selection(prepared)
            .map_err(|error| AgentCompositionError::InvalidInput(error.to_string()))
    }

    /// Captures an owned generation-preparation future without holding mutation admission.
    ///
    /// # Errors
    /// The future rejects exhausted revisions, unavailable or mismatched generations.
    pub fn prepare_preset_selection(
        &self,
        preset_id: AgentPresetId,
    ) -> impl std::future::Future<Output = Result<PreparedDraftPreset>> + Send + 'static {
        let next = self.next_revision();
        let expected_revision = self.revision;
        let identity = self.identity.clone();
        let service = self.composition_service.clone();
        let header = Arc::clone(&self.header);
        let captured = self.header.history_origin().map(|_| self.baseline.clone());
        async move {
            next?;
            let header = Arc::unwrap_or_clone(header)
                .with_agent_preset_id(preset_id.clone())
                .map_err(|error| AgentCompositionError::InvalidInput(error.to_string()))?;
            let composition = service.pin_session(&header, None).await?;
            if composition.header_preset_id() != &preset_id {
                return Err(AgentCompositionError::InvalidInput(
                    "Agent composition returned a different preset identity".into(),
                ));
            }
            let baseline = match captured {
                Some(baseline) => baseline.rebind(composition.domains().clone())?,
                None => DomainBaseline::new(composition.domains().clone())?,
            };
            Ok(PreparedDraftPreset {
                identity,
                expected_revision,
                header,
                composition,
                baseline,
            })
        }
    }

    /// Atomically selects a prepared Header, pin and defaults for the same draft predecessor.
    ///
    /// # Errors
    /// Rejects another draft or any intervening mutation, preserving the current payload.
    pub fn apply_preset_selection(
        &mut self,
        prepared: PreparedDraftPreset,
    ) -> DraftCommandResult<()> {
        use rsi_agent_session_protocol::CommandRevision;
        if !Arc::ptr_eq(&self.identity, &prepared.identity) {
            return Err(DraftCommandError::WrongDraft);
        }
        if self.revision != prepared.expected_revision {
            return Err(DraftCommandError::Revision {
                expected: CommandRevision::Draft {
                    revision: prepared.expected_revision,
                },
                actual: self.revision(),
            });
        }
        self.header = Arc::new(prepared.header);
        self.composition = prepared.composition;
        self.baseline = prepared.baseline;
        self.command_inputs.clear();
        self.revision = prepared.expected_revision + 1;
        Ok(())
    }

    /// Consumes this draft into one fresh-session admission.
    pub fn into_fresh(self) -> PreparedFreshSession {
        PreparedFreshSession {
            inner: Box::new(PreparedFreshSessionInner {
                execution: None,
                workspace_environment: self.workspace_environment,
                header: self.header,
                composition: self.composition,
                baseline: self.baseline,
                command_inputs: self.command_inputs,
            }),
        }
    }
}

/// Closed composition failure taxonomy.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum AgentCompositionError {
    /// A saved Domain requires a codec its owner no longer accepts.
    #[error(
        "unsupported saved Domain codec {stored:?}; expected {expected:?}; start a new conversation using the current preset"
    )]
    UnsupportedSeedCodec {
        /// Structurally validated saved identity; never includes state contents.
        stored: DomainIdentity,
        /// Exact codec required by the current Domain owner.
        expected: DomainIdentity,
    },
    /// Typed initial-state validation or binding failed.
    #[error(transparent)]
    Domain(#[from] DomainError),
    /// Malformed or internally inconsistent bounded input.
    #[error("invalid Agent composition input: {0}")]
    InvalidInput(String),
    /// The requested preset cannot currently produce a healthy generation.
    #[error("Agent preset {preset_id} is unavailable: {reason}")]
    Unavailable {
        /// Exact logical preset identity.
        preset_id: AgentPresetId,
        /// Bounded safe diagnostic.
        reason: String,
    },
    /// The catalog's effective default cannot currently be read.
    #[error("default Agent preset is unavailable: {reason}")]
    DefaultUnavailable {
        /// Bounded safe diagnostic.
        reason: String,
    },
    /// Standing generation or build admission is exhausted.
    #[error("Agent composition capacity is exhausted")]
    Capacity,
    /// The composition owner no longer admits new generations.
    #[error("Agent composition is shutting down")]
    ShuttingDown,
}

/// Composition result.
pub type Result<T> = std::result::Result<T, AgentCompositionError>;
