//! Process-local Agent composition pins and fresh-session drafts.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use async_trait::async_trait;
use rsi_agent_context::ModelContextBuilder;
use rsi_agent_session_protocol::{AgentPresetId, DomainIdentity, SessionHeader};
use rsi_meta_contract::LocalContract;
use rsi_tools_protocol::ToolRuntime;
use std::fmt;
use std::sync::{Arc, OnceLock};
use thiserror::Error;

mod manifest;
mod prompt;
pub use prompt::{
    AgentPromptScope, AgentPromptScopeContract, NamedPromptSection, PreparedPrompt,
    PromptAssembler, PromptAssemblerContract, PromptInput,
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
    DraftCommandResult, MAXIMUM_DRAFT_COMMAND_RECEIPTS, PreparedCommandInput, PreparedDraftCommand,
    SessionCommand, SessionCommandContext, SessionCommandOutput, SessionCommandRegistration,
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
    Publication, PublicationObserver, PublicationReceipt, StepToolFilter, ToolPolicy,
    ToolPolicyDecision, ToolPolicyRequest, ToolSettlement, ToolSettlementContext,
    ToolSettlementContributor,
};
pub use domain::{
    DomainBaseline, DomainBinding, DomainCatalog, DomainCatalogBuilder, DomainDefinition,
    DomainError, DomainForkPolicy, DomainHandle, DomainReferencePolicy, DomainRegistrar,
    DomainRegistrarContract, DomainRegistration, ValidatedDomainProposal, plugin_records_domain,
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
    preset_id: AgentPresetId,
    creation_preset: Option<Arc<AgentPresetId>>,
    source_digest: String,
    selection: rsi_agent_session_protocol::GenerationSelection,
    tools: Arc<dyn ToolRuntime>,
    application: Option<Arc<request_tools::RequestPreparation>>,
    requires_local_application: bool,
    tool_weight: Arc<OnceLock<Result<usize>>>,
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

impl AgentCompositionPin {
    /// Creates a pin from one validated generation and its opaque owner.
    ///
    /// # Errors
    ///
    /// Returns [`AgentCompositionError::InvalidInput`] when `source_digest` is
    /// not lowercase SHA-256 hexadecimal.
    pub fn new(
        preset_id: AgentPresetId,
        source_digest: impl Into<String>,
        tools: Arc<dyn ToolRuntime>,
        context_builder: Arc<dyn ModelContextBuilder>,
        domains: DomainCatalog,
        contributions: ContributionCatalog,
        owner: Arc<dyn AgentGenerationOwner>,
    ) -> Result<Self> {
        let source_digest = source_digest.into();
        if source_digest.len() != 64
            || !source_digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
        {
            return Err(AgentCompositionError::InvalidInput(
                "Agent composition source digest must be lowercase SHA-256 hex".into(),
            ));
        }
        Ok(Self {
            preset_id,
            creation_preset: None,
            selection: rsi_agent_session_protocol::GenerationSelection::new(source_digest.clone())
                .map_err(|error| AgentCompositionError::InvalidInput(error.to_string()))?,
            source_digest,
            tools,
            application: None,
            requires_local_application: false,
            tool_weight: Arc::default(),
            context_builder,
            prompt: None,
            tool_order: None,
            unrestricted_tools: None,
            domains,
            contributions,
            owner,
            manifest: None,
            output_contract: None,
        })
    }

    /// Returns the durable logical preset identity.
    pub const fn preset_id(&self) -> &AgentPresetId {
        &self.preset_id
    }

    fn header_preset_id(&self) -> &AgentPresetId {
        self.creation_preset.as_deref().unwrap_or(&self.preset_id)
    }

    /// Selects the Host-local application as the required model input owner.
    #[must_use]
    pub const fn requiring_local_application(mut self) -> Self {
        self.requires_local_application = true;
        self
    }

    /// Whether this composition can execute only with its Host-local application.
    pub const fn requires_local_application(&self) -> bool {
        self.requires_local_application
    }

    /// Captures the composition owner's current executable identity.
    #[must_use]
    pub fn with_selection(
        mut self,
        selection: rsi_agent_session_protocol::GenerationSelection,
    ) -> Self {
        self.selection = selection;
        self
    }

    /// Binds the selected logical preset to this Session's creation identity.
    #[must_use]
    pub fn for_session_preset(mut self, initial: &AgentPresetId) -> Self {
        let (creation, selected) = if &self.preset_id == initial {
            (None, None)
        } else {
            (
                Some(Arc::new(initial.clone())),
                Some(self.preset_id.clone()),
            )
        };
        self.creation_preset = creation;
        self.selection = self.selection.with_preset(selected);
        self
    }

    /// Diagnostic selection committed alongside Domain changes.
    pub const fn selection(&self) -> &rsi_agent_session_protocol::GenerationSelection {
        &self.selection
    }

    /// Captures the immutable redacted evidence built with this pin.
    #[must_use]
    pub fn with_manifest(mut self, manifest: Arc<CompositionManifest>) -> Self {
        self.manifest = Some(manifest);
        self
    }

    /// Returns captured evidence, absent for custom providers without manifests.
    pub fn manifest(&self) -> Option<Arc<CompositionManifest>> {
        self.manifest.clone()
    }

    /// Returns the effective source identity used to build this generation.
    ///
    /// The standing builder combines the Profile program and frozen executable
    /// catalog. This process-local identity is not a persisted artifact locator.
    pub fn source_digest(&self) -> &str {
        &self.source_digest
    }
    /// Compares exact linked-generation ownership, not merely identical source bytes.
    pub fn same_generation(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.owner, &other.owner)
    }

    /// Returns the immutable Tool Runtime pinned by this generation.
    pub fn tools(&self) -> Arc<dyn ToolRuntime> {
        Arc::clone(&self.tools)
    }

    /// Exact encoded array weight of the immutable selected Tool catalog, cached
    /// without copying schema payloads. Cloned pins share the measurement.
    ///
    /// # Errors
    /// Returns [`AgentCompositionError::InvalidInput`] if the catalog exceeds
    /// its bounded encoded allowance.
    pub fn tool_definition_weight(&self) -> Result<usize> {
        self.tool_weight
            .get_or_init(|| {
                let mut weights = Some((2usize, 0usize, 0usize));
                self.tools.visit_definitions(&mut |definition| {
                    weights = weights.and_then(|(bytes, schemas, count)| {
                        let count = count.checked_add(1)?;
                        if count > rsi_ai_protocol::MAX_TOOLS {
                            return None;
                        }
                        let measure = |value: &serde_json::Value| {
                            rsi_api_protocol::measure_json(
                                value,
                                rsi_ai_protocol::MAX_TOOL_SCHEMA_BYTES,
                            )
                            .ok()
                        };
                        let schemas = schemas
                            .checked_add(measure(definition.input_schema())?)?
                            .checked_add(definition.freeform().map_or(Some(0), |freeform| {
                                rsi_api_protocol::measure_json(
                                    freeform.grammar(),
                                    rsi_ai_protocol::MAX_TOOL_SCHEMA_BYTES,
                                )
                                .ok()
                            })?)?;
                        let bytes = bytes
                            .checked_add(
                                rsi_api_protocol::measure_json(
                                    definition,
                                    rsi_ai_protocol::MAX_REQUEST_BYTES,
                                )
                                .ok()?,
                            )?
                            .checked_add(usize::from(count > 1))?;
                        (schemas <= rsi_ai_protocol::MAX_TOOL_SCHEMA_BYTES
                            && bytes <= rsi_ai_protocol::MAX_REQUEST_BYTES)
                            .then_some((bytes, schemas, count))
                    });
                });
                weights.map(|(bytes, _, _)| bytes).ok_or_else(|| {
                    AgentCompositionError::InvalidInput(
                        "Tool catalog exceeds AI count, schema or request encoding bounds".into(),
                    )
                })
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
            self.tool_weight = Arc::default();
            self.unrestricted_tools = Some(Arc::clone(&self.tools));
            self.tools = Arc::new(scoped_tools::ScopedTools {
                inner: self.tools,
                allowed: scoped_tools::ToolScope::Only(policy.tools().clone()),
            });
        }
        self
    }

    /// Reserves application-owned names without changing the underlying preset generation.
    #[must_use]
    pub fn without_preset_tools(
        mut self,
        names: Option<Arc<std::collections::BTreeSet<String>>>,
    ) -> Self {
        if let Some(names) = names {
            self.tool_weight = Arc::default();
            self.tools = Arc::new(scoped_tools::ScopedTools {
                inner: self.tools,
                allowed: scoped_tools::ToolScope::Except(names),
            });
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
        self.tools = Arc::new(report::ReportTools::new(
            self.tools,
            owner,
            contract.clone(),
        )?);
        self.tool_weight = Arc::default();
        self.output_contract = Some(contract);
        Ok(self)
    }

    /// Returns the output contract installed for this claim, absent on ordinary turns.
    pub const fn output_contract(&self) -> Option<&rsi_agent_session_protocol::OutputContract> {
        self.output_contract.as_ref()
    }

    /// Returns the unique immutable context builder from this exact generation.
    pub fn context_builder(&self) -> Arc<dyn ModelContextBuilder> {
        Arc::clone(&self.context_builder)
    }

    /// Freezes native preparation with this generation's existing exact scope.
    #[must_use]
    pub fn with_prompt_assembler(
        mut self,
        assembler: Option<Arc<dyn PromptAssembler>>,
        scope: rsi_meta_scope::ScopeKey,
    ) -> Self {
        self.prompt = assembler.map(|assembler| (assembler, scope));
        self
    }

    /// Returns the native prompt assembler unless a legacy non-merging application capture owns the prompt.
    pub fn prompt_assembler(&self) -> Option<(&dyn PromptAssembler, &rsi_meta_scope::ScopeKey)> {
        if self.application.is_some() && !self.merges_named_prompt_sections() {
            return None;
        }
        self.prompt
            .as_ref()
            .map(|(assembler, scope)| (assembler.as_ref(), scope))
    }

    /// Retains presentation order for the admitted request series and its retries.
    #[must_use]
    pub fn with_tool_order(mut self, order: Vec<String>) -> Self {
        self.tool_order = Some(order.into());
        self
    }

    /// Ordered admitted names, separate from durable execution-subset authority.
    pub fn tool_order(&self) -> Option<&[String]> {
        self.tool_order.as_deref()
    }

    /// Names known before delegation restriction, plus any request-owned reporting Tool.
    pub fn known_tool_names(&self) -> Vec<String> {
        let mut names = std::collections::BTreeSet::new();
        if let Some(tools) = &self.unrestricted_tools {
            tools.visit_definitions(&mut |tool| {
                names.insert(tool.name().to_owned());
            });
        }
        self.tools.visit_definitions(&mut |tool| {
            names.insert(tool.name().to_owned());
        });
        names.into_iter().collect()
    }

    /// Returns the exact immutable domain definitions frozen with this generation.
    pub const fn domains(&self) -> &DomainCatalog {
        &self.domains
    }

    /// Returns callbacks captured and ordered with this exact generation.
    pub const fn contributions(&self) -> &ContributionCatalog {
        &self.contributions
    }
}

impl fmt::Debug for AgentCompositionPin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AgentCompositionPin")
            .field("preset_id", &self.preset_id)
            .field("source_digest", &self.source_digest)
            .field("tools", &"<immutable Tool Runtime>")
            .field("context_builder", self.context_builder.identity())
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
    start_draft: bool,
    execution: Option<rsi_execution::ExecutionLease>,
    header: Arc<SessionHeader>,
    composition: AgentCompositionPin,
    baseline: DomainBaseline,
    command_inputs: Vec<PreparedCommandInput>,
}

impl PreparedFreshSession {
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
        if header.agent_preset_id() != composition.preset_id() {
            return Err(AgentCompositionError::InvalidInput(
                "fresh Session header and composition preset identities differ".into(),
            ));
        }
        baseline.ensure_catalog(composition.domains())?;
        Ok(Self {
            inner: Box::new(PreparedFreshSessionInner {
                start_draft: false,
                execution: None,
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
    pub fn command_inputs(&self) -> &[PreparedCommandInput] {
        &self.inner.command_inputs
    }
    /// Command-owned first turn submitted with this baseline, if present.
    ///
    /// # Panics
    /// Panics if the internal prepared session has lost its required final steering input.
    pub fn first_command_task(&self) -> Option<&rsi_agent_session_protocol::AgentMessage> {
        self.inner.start_draft.then(|| {
            self.inner
                .command_inputs
                .last()
                .expect("prepared first task")
                .message()
        })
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
            self.inner.start_draft,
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
    command_inputs: Vec<PreparedCommandInput>,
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
    /// Returns the exact command inputs held by this draft revision.
    pub fn command_inputs(&self) -> &[PreparedCommandInput] {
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
            .any(|input| message_ids.contains(&input.message().message_id))
        {
            return Ok(());
        }
        let revision = self.next_revision()?;
        self.command_inputs
            .retain(|input| !message_ids.contains(&input.message().message_id));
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
        let inner = *prepared.inner;
        Self {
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
        if composition.preset_id() != header.agent_preset_id() {
            return Err(AgentCompositionError::InvalidInput(
                "Agent composition returned a different preset identity".into(),
            ));
        }
        let baseline = DomainBaseline::new(composition.domains().clone())?;
        Ok(Self {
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
                start_draft: false,
                execution: None,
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
            if composition.preset_id() != &preset_id {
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
                start_draft: false,
                execution: None,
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
