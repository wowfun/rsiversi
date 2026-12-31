//! Native standard-product Session domain service.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_agent_composition_protocol::{AgentComposition, AgentSessionDraft};
use rsi_agent_session_protocol::{
    AgentMessage, AgentMessageContent, AgentMessageSource, AgentPresetId, CancelReason,
    MAXIMUM_FACTS_PER_READ, MessageId, MessageOptions, SessionHeader, SessionId,
};
use rsi_agent_store_protocol::{
    MAXIMUM_SESSIONS_PER_READ, SessionStore, StoreError, StoreRecentSessionCursor,
};
use rsi_agent_turn_protocol::{
    CancelResult, CancelTarget, MessageReceipt, ObservationCursor, SubmitImage,
    SubmitMessage as SubmitAgentMessage, SubmitSession, TurnError, TurnService,
};
use rsi_ai_protocol::{ImageCall, LanguageCall};
use rsi_approval_protocol::ApprovalDecision;
use rsi_media_protocol::{Media, MediaError};
use rsi_workspace_protocol::WorkspaceRegistry;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;

mod access;
mod activity;
mod commands;
mod conversation_tail;
mod drafts;
mod goal;
mod inherited;
mod interactions;
mod lifecycle;
mod maintenance;
mod plugin;
mod projections;
mod reads;
mod recorded_tool;
mod references;
mod resources;
mod schedule_catalog;
mod team;
mod terminal;
mod workspace_conversation;
mod workspace_environment;
pub use plugin::SessionFactory;
use references::map_reference_error;

use rsi_session_protocol::{
    AgentSettingsSource, ConversationReader, CreateSession, DraftClaim, InteractionRetention,
    RecentSessionCursor, RecentSessionPage, Result, SessionApprovalControl, SessionError,
    SessionHandle, SessionHistoryPage, SessionInput, SessionObservationStream, SessionService,
    SessionSummary, SubmitDirectImage, SubmitInput, TurnReceipt, ValidatedSessionInput,
};

type PurgeCleanupLookup =
    dyn Fn() -> Option<Arc<dyn rsi_session_protocol::SessionPurgeCleanup>> + Send + Sync;

type SpillLookup = dyn Fn() -> Option<Arc<dyn rsi_spill::SpillStore>> + Send + Sync;

type FileLookup = Arc<dyn Fn() -> Option<Arc<dyn rsi_media_protocol::FileRead>> + Send + Sync>;

/// Process-local adapter over the Agent Kernel and mechanical Store.
#[derive(Clone)]
pub struct LocalSessionService {
    lifecycles: Arc<lifecycle::Lifecycles>,
    maintenance: Arc<tokio::sync::Semaphore>,
    active_purge: Arc<rsi_counters::Mutex<Option<maintenance::ActivePurge>>>,
    pending_purge: Arc<tokio::sync::Mutex<Option<maintenance::PendingAdmission>>>,
    purge_cleanup: Option<Arc<PurgeCleanupLookup>>,
    spill: Option<Arc<SpillLookup>>,
    origin: rsi_api_protocol::CallOrigin,
    recent_cursors: Arc<rsi_counters::Mutex<access::RecentCursors>>,
    protection: Option<Arc<dyn rsi_session_protocol::SessionProtection>>,
    frozen: Option<(
        SessionHeader,
        rsi_agent_composition_protocol::AgentCompositionPin,
    )>,
    resolver: Option<Arc<dyn rsi_execution::ExecutionResolver>>,
    activity: Arc<activity::Managed>,
    terminals: Option<Arc<terminal::Terminals>>,
    resources: Option<Arc<dyn rsi_agent_turn_protocol::SessionResources>>,
    references: Option<Arc<rsi_agent_references::References>>,
    resource_retention: rsi_session_protocol::ResourceRetention,
    jobs: Option<Arc<dyn rsi_agent_turn_protocol::TurnJobs>>,
    jobs_retention: rsi_session_protocol::JobsRetention,
    preview_workers: Arc<tokio::sync::Semaphore>,
    export_workers: Arc<tokio::sync::Semaphore>,
    plugin_context: Option<rsi_meta::Context>,
    browser_slot: Option<&'static str>,
    goals: Option<Arc<dyn rsi_goal::GoalController>>,
    continuations: Option<Arc<dyn rsi_agent_turn_protocol::SessionContinuations>>,
    projection_service: Arc<dyn rsi_agent_turn_protocol::SessionProjections>,
    projection_retention: rsi_session_protocol::ProjectionRetention,
    projection_stopped: tokio_util::sync::CancellationToken,
    metrics: Arc<metrics::MetricsCache>,
    conversation_tails: Arc<rsi_counters::Mutex<conversation_tail::TailCache>>,
    evidence: Arc<evidence::EvidenceReader>,
    execution: rsi_meta::Execution,
    turns: Arc<dyn TurnService>,
    commands: Arc<dyn rsi_agent_turn_protocol::SessionCommands>,
    draft_commands: Arc<commands::DraftCommands>,
    store: Arc<dyn SessionStore>,
    context_budget: rsi_agent_context::ContextBudget,
    composition: Arc<dyn AgentComposition>,
    workspace: Arc<dyn WorkspaceRegistry>,
    settings: Arc<dyn AgentSettingsSource>,
    language: Arc<dyn LanguageCall>,
    image: Arc<dyn ImageCall>,
    media: Arc<dyn Media>,
    files: Option<FileLookup>,
    approvals: Arc<dyn SessionApprovalControl>,
    questions: Option<Arc<dyn rsi_user_questions_protocol::UserQuestions>>,
    interaction_retention: InteractionRetention,
    drafts: Arc<drafts::Drafts>,
}

impl fmt::Debug for LocalSessionService {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LocalSessionService")
            .finish_non_exhaustive()
    }
}

impl LocalSessionService {
    /// Resolves the optional current-generation cache owner for retirement and cleanup.
    #[must_use]
    pub fn with_spill(
        mut self,
        lookup: impl Fn() -> Option<Arc<dyn rsi_spill::SpillStore>> + Send + Sync + 'static,
    ) -> Self {
        self.spill = Some(Arc::new(lookup));
        self
    }
    /// Supplies late-bound metadata cleanup without retaining its composition owner.
    #[must_use]
    pub fn with_purge_cleanup(
        mut self,
        lookup: impl Fn() -> Option<Arc<dyn rsi_session_protocol::SessionPurgeCleanup>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.purge_cleanup = Some(Arc::new(lookup));
        self
    }

    /// Installs the product source policy; ordinary Sessions remain independent.
    #[must_use]
    pub fn with_protection(
        mut self,
        policy: Arc<dyn rsi_session_protocol::SessionProtection>,
    ) -> Self {
        self.protection = Some(policy);
        self
    }
    /// Creates a private frozen draft. The exact pin and Header remain bound to its owner.
    pub async fn create_frozen(
        &self,
        header: SessionHeader,
        pin: rsi_agent_composition_protocol::AgentCompositionPin,
    ) -> Result<Arc<dyn SessionHandle>> {
        if !matches!(self.origin, rsi_api_protocol::CallOrigin::Local)
            || header.protection().is_none()
            || header.agent_preset_id() != pin.preset_id()
        {
            return Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized));
        }
        let workspace_id = self
            .workspace
            .find(&rsi_workspace_protocol::WorkspaceKey::from_coordinates(
                header.coordinates(),
            ))
            .await
            .map_err(|error| map_workspace_error(&error))?
            .ok_or_else(|| SessionError::Invalid("Workspace is not registered".into()))?
            .id;
        let service = Self {
            frozen: Some((header.clone(), pin)),
            ..self.clone()
        };
        let request = CreateSession {
            fork: None,
            workspace_id,
            session_id: header.session_id().clone(),
            agent_preset_id: Some(header.agent_preset_id().clone()),
        };
        let handle = self
            .drafts
            .create(
                service,
                drafts::DraftRequest::Private(request),
                drafts::DraftCreator::Local,
                DraftClaim::JoinIdentical,
            )
            .await?;
        if handle.header_snapshot().await?.as_ref() != &header || !handle.private_owner {
            return Err(SessionError::DraftConflict {
                session: header.session_id().to_string(),
            });
        }
        Ok(handle)
    }
    /// Supplies target selection and revocable caller admission for this service generation.
    #[must_use]
    pub fn with_execution(mut self, resolver: Arc<dyn rsi_execution::ExecutionResolver>) -> Self {
        self.resolver = Some(resolver);
        self
    }
    /// Supplies one generation-owned terminal registry, independent of Agent residency.
    #[must_use]
    pub fn with_terminals(
        mut self,
        provider: Arc<dyn rsi_pty_protocol::PtyProvider>,
        sandbox: Arc<dyn rsi_sandbox::Sandbox>,
    ) -> Self {
        self.terminals = Some(Arc::new(terminal::Terminals::new(provider, sandbox)));
        self
    }
    /// Supplies the bounded immutable conversation reference owner.
    #[must_use]
    pub fn with_references(mut self, references: Arc<rsi_agent_references::References>) -> Self {
        self.references = Some(references);
        self
    }
    /// Supplies the independent finite resource reader from the owning Kernel.
    #[must_use]
    pub fn with_resources(
        mut self,
        resources: Arc<dyn rsi_agent_turn_protocol::SessionResources>,
    ) -> Self {
        self.resources = Some(resources);
        self
    }
    /// Creates one local adapter from already-owned Host dependencies.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        execution: rsi_meta::Execution,
        commands: Arc<dyn rsi_agent_turn_protocol::SessionCommands>,
        projections: Arc<dyn rsi_agent_turn_protocol::SessionProjections>,
        turns: Arc<dyn TurnService>,
        store: Arc<dyn SessionStore>,
        context_budget: rsi_agent_context::ContextBudget,
        composition: Arc<dyn AgentComposition>,
        workspace: Arc<dyn WorkspaceRegistry>,
        settings: Arc<dyn AgentSettingsSource>,
        language: Arc<dyn LanguageCall>,
        image: Arc<dyn ImageCall>,
        media: Arc<dyn Media>,
        approvals: Arc<dyn SessionApprovalControl>,
    ) -> Self {
        Self {
            origin: rsi_api_protocol::CallOrigin::Local,
            recent_cursors: Arc::default(),
            lifecycles: Arc::default(),
            maintenance: Arc::new(tokio::sync::Semaphore::new(1)),
            active_purge: Arc::default(),
            pending_purge: Arc::default(),
            purge_cleanup: None,
            spill: None,
            protection: None,
            frozen: None,
            resolver: None,
            activity: Arc::new(activity::Managed::default()),
            terminals: None,
            resources: None,
            references: None,
            resource_retention: rsi_session_protocol::ResourceRetention::default(),
            plugin_context: None,
            browser_slot: None,
            goals: None,
            jobs: None,
            jobs_retention: rsi_session_protocol::JobsRetention::default(),
            preview_workers: Arc::new(tokio::sync::Semaphore::new(2)),
            export_workers: Arc::new(tokio::sync::Semaphore::new(2)),
            continuations: None,
            projection_service: projections,
            projection_retention: rsi_session_protocol::ProjectionRetention::default(),
            projection_stopped: tokio_util::sync::CancellationToken::new(),
            metrics: Arc::new(metrics::MetricsCache::default()),
            conversation_tails: Arc::default(),
            evidence: Arc::new(evidence::EvidenceReader::default()),
            execution: execution.clone(),
            turns,
            commands,
            draft_commands: commands::DraftCommands::new(),
            store,
            context_budget,
            composition,
            workspace,
            settings,
            language,
            image,
            media,
            files: None,
            approvals,
            questions: None,
            interaction_retention: InteractionRetention::default(),
            drafts: drafts::Drafts::new(execution),
        }
    }

    /// Resolves independently published file attachments when input is admitted.
    #[must_use]
    pub fn with_files(
        mut self,
        files: impl Fn() -> Option<Arc<dyn rsi_media_protocol::FileRead>> + Send + Sync + 'static,
    ) -> Self {
        self.files = Some(Arc::new(files));
        self
    }

    /// Supplies the Host-generation human question capability.
    #[must_use]
    pub fn with_questions(
        mut self,
        questions: Option<Arc<dyn rsi_user_questions_protocol::UserQuestions>>,
    ) -> Self {
        self.questions = questions;
        self
    }

    /// Supplies the independently owned Host Goal controller and its Kernel admission seam.
    #[must_use]
    pub fn with_goals(
        mut self,
        goals: Arc<dyn rsi_goal::GoalController>,
        continuations: Arc<dyn rsi_agent_turn_protocol::SessionContinuations>,
    ) -> Self {
        self.goals = Some(goals);
        self.continuations = Some(continuations);
        self
    }

    /// Supplies the Kernel's current-claim read-only Jobs relay.
    #[must_use]
    pub fn with_jobs(mut self, jobs: Arc<dyn rsi_agent_turn_protocol::TurnJobs>) -> Self {
        self.jobs = Some(jobs);
        self
    }

    fn handle_from_state(
        &self,
        state: HandleState,
        lease: Option<drafts::DraftLease>,
        lifecycle: rsi_session_protocol::SessionEpoch,
    ) -> Result<Arc<LocalSessionHandle>> {
        let header = state.header()?;
        self.activity.opened(header.session_id());
        Ok(Arc::new(LocalSessionHandle {
            lifecycle,
            origin: self.origin.clone(),
            protection: self.protection.clone(),
            scope: header.protection().cloned(),
            private_owner: self.frozen.is_some(),
            resolver: self.resolver.clone(),
            coordinates: header.coordinates().clone(),
            terminals: self.terminals.clone(),
            references: self.references.clone(),
            resources: self.resources.clone(),
            resource_retention: self.resource_retention.clone(),
            plugin_context: self.plugin_context.clone(),
            browser_slot: self.browser_slot,
            goals: self.goals.clone(),
            continuations: self.continuations.clone(),
            jobs: self.jobs.clone(),
            jobs_retention: self.jobs_retention.clone(),
            background_scope_id: std::sync::OnceLock::new(),
            preview_workers: self.preview_workers.clone(),
            export_workers: self.export_workers.clone(),
            projection_service: self.projection_service.clone(),
            projection_retention: self.projection_retention.clone(),
            projection_stopped: self.projection_stopped.clone(),
            metrics: self.metrics.clone(),
            conversation_tails: self.conversation_tails.clone(),
            evidence: self.evidence.clone(),
            execution: self.execution.clone(),
            projection_changes: Arc::new(tokio::sync::watch::channel(()).0),
            session_id: header.session_id().clone(),
            published: Arc::new(std::sync::atomic::AtomicBool::new(matches!(
                state,
                HandleState::Attached(_)
            ))),
            lease,
            state: Arc::new(Mutex::new(state)),
            turns: Arc::clone(&self.turns),
            commands: self.commands.clone(),
            draft_commands: self.draft_commands.clone(),
            store: Arc::clone(&self.store),
            context_budget: self.context_budget.clone(),
            workspace: Arc::clone(&self.workspace),
            language: Arc::clone(&self.language),
            image: Arc::clone(&self.image),
            media: Arc::clone(&self.media),
            files: self.files.clone(),
            approvals: Arc::clone(&self.approvals),
            questions: self.questions.clone(),
            interaction_retention: self.interaction_retention.clone(),
        }))
    }
}

impl LocalSessionService {
    async fn attach_local(&self, session_id: &SessionId) -> Result<Arc<LocalSessionHandle>> {
        self.check_origin()?;
        // Retain the gate before Header observation so retirement cannot lose
        // this in-flight attachment when the previous handles disappear.
        let (lifecycle, shared) = self.lifecycles.gate(session_id)?.attach_with_header()?;
        let authorize = |header: &SessionHeader| {
            self.protect_header(header)?;
            self.admit(header.coordinates().location()).map(drop)
        };
        if let Some(header) = shared {
            authorize(&header)?;
            return self.handle_from_state(HandleState::Attached(header), None, lifecycle);
        }
        if let Some(handle) = self.drafts.get(session_id).await? {
            let handle = self.bind_handle(&handle)?;
            match handle.header().await {
                Ok(_) => {
                    if handle.published.load(std::sync::atomic::Ordering::Acquire) {
                        // A previous membership commit can fail after Store acceptance.
                        // Reopening retries it without withholding an authorized Session.
                        let _ = handle.finish_workspace_enrollment().await;
                    }
                    return Ok(handle);
                }
                Err(SessionError::NotFound(_)) => {}
                Err(error) => return Err(error),
            }
        }
        let summary = self
            .store
            .session_summary(session_id)
            .await
            .map_err(map_store_error)?;
        authorize(&summary.header)?;
        if summary.is_blank() {
            return self
                .open_draft(
                    drafts::DraftRequest::Restore(Box::new(summary.header)),
                    DraftClaim::JoinIdentical,
                )
                .await;
        }
        let header = Arc::new(summary.header);
        lifecycle.share_published_header(&header)?;
        self.handle_from_state(HandleState::Attached(header), None, lifecycle)
    }

    async fn open_draft(
        &self,
        request: drafts::DraftRequest,
        claim: DraftClaim,
    ) -> Result<Arc<LocalSessionHandle>> {
        self.check_origin()?;
        let creator = match &self.origin {
            rsi_api_protocol::CallOrigin::Local => drafts::DraftCreator::Local,
            rsi_api_protocol::CallOrigin::Device(device) => {
                drafts::DraftCreator::Device(device.id.clone())
            }
            rsi_api_protocol::CallOrigin::Ingress(ingress) => drafts::DraftCreator::Ingress {
                host_id: ingress.host_id.clone(),
                ingress_id: ingress.ingress_id.clone(),
            },
        };
        let handle = self
            .drafts
            .create(self.clone(), request, creator, claim)
            .await?;
        self.bind_handle(&handle)
    }

    /// Stops draft admission and waits for service-owned preparation and sweeping.
    pub async fn stop(&self) -> Result<()> {
        self.projection_stopped.cancel();
        // Close read admission before awaiting terminal retirement.
        self.evidence.close();
        let terminals = if let Some(terminals) = &self.terminals {
            terminals.stop().await
        } else {
            Ok(())
        };
        let (commands, (), evidence) = tokio::join!(
            self.draft_commands.stop(),
            self.drafts.stop(),
            self.evidence.stop()
        );
        terminals.and(commands).and(evidence)
    }

    #[allow(clippy::too_many_lines)]
    async fn prepare_draft(
        &self,
        request: drafts::DraftRequest,
        mut lease: drafts::DraftLease,
    ) -> Result<Arc<LocalSessionHandle>> {
        let request = match request {
            drafts::DraftRequest::Restore(header) => {
                let workspace = self
                    .navigation()
                    .and_then(|nav| nav.workspace_of(header.session_id()));
                return self
                    .compose_draft(*header, self.composition.clone(), lease, false, workspace)
                    .await;
            }
            drafts::DraftRequest::Shared(input) => input,
            drafts::DraftRequest::Fork(id, fork) => {
                return self.prepare_fork_draft(id, None, fork, None, lease).await;
            }
            drafts::DraftRequest::Private(input) => {
                let workspace = self
                    .workspace
                    .get(&input.workspace_id)
                    .await
                    .map_err(|error| map_workspace_error(&error))?;
                if let Some(fork) = input.fork {
                    return self
                        .prepare_fork_draft(
                            input.session_id,
                            input.agent_preset_id,
                            fork,
                            Some(workspace),
                            lease,
                        )
                        .await;
                }
                if self.frozen.is_none() {
                    lease.enrollment = Some(input.workspace_id);
                }
                rsi_session_protocol::BlankSession {
                    workspace: None,
                    session_id: input.session_id,
                    coordinates: workspace.coordinates,
                    agent_preset_id: input.agent_preset_id,
                }
            }
        };
        let _admission = self.admit(request.coordinates.location())?;
        let agent_preset_id = self.workspace_preset(request.agent_preset_id).await?;
        let settings = match &self.frozen {
            Some((header, _)) => header.settings().clone(),
            None => self.settings.current()?,
        };
        let session_id = request.session_id;
        match self.store.session_summary(&session_id).await {
            Ok(_) => {
                return Err(SessionError::Invalid(format!(
                    "Session identity `{session_id}` already exists in the durable Store"
                )));
            }
            Err(StoreError::NotFound(_)) => {}
            Err(error) => return Err(map_store_error(error)),
        }
        let header = SessionHeader::new(
            session_id,
            now_ms()?,
            request.coordinates,
            agent_preset_id,
            settings,
        )
        .map_err(|error| SessionError::Invalid(error.to_string()))?;
        let (header, composition) = match &self.frozen {
            Some((frozen, pin))
                if frozen.session_id() == header.session_id()
                    && frozen.coordinates() == header.coordinates() =>
            {
                (
                    frozen.clone(),
                    Arc::new(FixedComposition(pin.clone())) as Arc<dyn AgentComposition>,
                )
            }
            Some(_) => {
                return Err(SessionError::Invalid(
                    "frozen draft binding mismatch".into(),
                ));
            }
            None => (header, Arc::clone(&self.composition)),
        };
        let register = lease.shared;
        let workspace = request
            .workspace
            .as_ref()
            .or(lease.enrollment.as_ref())
            .cloned();
        let handle = self
            .compose_draft(header, composition, lease, register, workspace)
            .await?;
        if let Some(workspace) = request.workspace {
            handle.enroll_workspace(&workspace).await?;
        }
        Ok(handle)
    }

    async fn compose_draft(
        &self,
        header: SessionHeader,
        composition: Arc<dyn AgentComposition>,
        lease: drafts::DraftLease,
        register: bool,
        workspace: Option<rsi_workspace_protocol::WorkspaceId>,
    ) -> Result<Arc<LocalSessionHandle>> {
        let mut draft = AgentSessionDraft::new(header, composition)
            .await
            .map_err(|error| {
                use rsi_agent_composition_protocol::AgentCompositionError as Error;
                match error {
                    Error::Unavailable { .. } | Error::InvalidInput(_) => {
                        SessionError::Invalid(error.to_string())
                    }
                    Error::Capacity => SessionError::Capacity,
                    Error::ShuttingDown => SessionError::ShuttingDown,
                    _ => SessionError::Backend(error.to_string()),
                }
            })?
            .with_workspace_environment(workspace);
        self.initialize_team(&mut draft)?;
        if register {
            self.store
                .save_blank(draft.header().as_ref().clone(), None)
                .await
                .map_err(map_store_error)?;
        }
        let lifecycle = self.lifecycles.attach(draft.header().session_id())?;
        self.handle_from_state(HandleState::Fresh(Box::new(draft)), Some(lease), lifecycle)
    }

    async fn prepare_fork_draft(
        &self,
        session_id: SessionId,
        preset: Option<AgentPresetId>,
        fork: rsi_session_protocol::ForkDraft,
        workspace: Option<rsi_workspace_protocol::WorkspaceRecord>,
        mut lease: drafts::DraftLease,
    ) -> Result<Arc<LocalSessionHandle>> {
        if self.frozen.is_some() {
            return Err(SessionError::Invalid(
                "protected Sessions cannot create manual fork drafts".into(),
            ));
        }
        let source_lifetime = self.lifecycles.attach(&fork.source_session_id)?.hard()?;
        let source = self.read_summary(&fork.source_session_id).await?.header;
        if source.protection().is_some() {
            return Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized));
        }
        let _admission = self.admit(source.coordinates().location())?;
        if let Some(navigation) = self.navigation() {
            lease.enrollment = navigation.workspace_of(&fork.source_session_id);
        }
        if let Some(record) = workspace
            && (record.coordinates.location() != source.coordinates().location()
                || record.coordinates != *source.coordinates()
                    && lease.enrollment.as_ref() != Some(&record.id))
        {
            return Err(SessionError::Invalid(
                "fork workspace must match its source".into(),
            ));
        }
        match self.store.session_summary(&session_id).await {
            Ok(_) => {
                return Err(SessionError::Invalid(
                    "fork target Session already exists".into(),
                ));
            }
            Err(StoreError::NotFound(_)) => {}
            Err(error) => return Err(map_store_error(error)),
        }
        let preset = match preset {
            Some(preset) => preset,
            None => published_preset(self.store.as_ref(), &source).await?.1,
        };
        let caller_revoked = self.origin.revoked_token().cloned().unwrap_or_default();
        let prepared = self
            .turns
            .prepare_fork(rsi_agent_turn_protocol::PrepareFork {
                source,
                session_id,
                created_at_ms: now_ms()?,
                agent_preset_id: preset,
                point: fork.point,
                turns: fork.turns,
                cancellation: caller_revoked,
            })
            .await;
        self.check_origin()?;
        let mut prepared = prepared.map_err(map_turn_error)?;
        let _admission = self.admit(prepared.header().coordinates().location())?;
        prepared.retain_source(Arc::new(source_lifetime));
        let mut draft = AgentSessionDraft::from_prepared(prepared, Arc::clone(&self.composition));
        self.initialize_team(&mut draft)?;
        let lifecycle = self.lifecycles.attach(draft.header().session_id())?;
        self.handle_from_state(HandleState::Fresh(Box::new(draft)), Some(lease), lifecycle)
    }
}

impl rsi_session_protocol::SessionDraftControl for LocalSessionService {
    fn release_draft(&self, session: &SessionId) -> rsi_session_protocol::DraftRelease {
        let result = self.drafts.release(session);
        if result == rsi_session_protocol::DraftRelease::Released
            && let Some(references) = &self.references
        {
            references.release_session(session);
        }
        result
    }
}

#[async_trait]
impl SessionService for LocalSessionService {
    async fn preview_cas_gc(
        &self,
        limit: usize,
    ) -> Result<Vec<rsi_agent_store_protocol::CasGcTarget>> {
        self.local_maintenance_store()?
            .preview_cas_gc(limit)
            .await
            .map_err(map_store_error)
    }
    async fn collect_cas(
        &self,
        request: rsi_agent_store_protocol::CasGcRequest,
    ) -> Result<rsi_agent_store_protocol::CasGcReceipt> {
        let store = self.local_maintenance_store()?;
        request.validate().map_err(map_store_error)?;
        store
            .collect_cas(request.operation_id.as_str(), request.target)
            .await
            .map_err(|error| {
                maintenance::mutation_error(
                    error,
                    rsi_session_protocol::MaintenanceKind::CasGc,
                    &request.operation_id,
                )
            })
    }
    async fn cas_gc_status(
        &self,
        operation: &str,
    ) -> Result<Option<rsi_agent_store_protocol::CasGcReceipt>> {
        self.local_maintenance_store()?
            .cas_gc_status(operation)
            .await
            .map_err(map_store_error)
    }

    async fn preview_purge(
        &self,
        request: rsi_agent_store_protocol::PurgeRequest,
    ) -> Result<rsi_agent_store_protocol::PurgePreview> {
        self.maintenance_preview(request).await
    }
    async fn purge(
        &self,
        request: rsi_agent_store_protocol::PurgeRequest,
    ) -> Result<
        std::result::Result<
            rsi_session_protocol::SessionPurgeReceipt,
            rsi_agent_store_protocol::PurgePreview,
        >,
    > {
        self.maintenance_purge(request).await
    }
    async fn purge_status(
        &self,
        operation_id: &str,
    ) -> Result<Option<rsi_session_protocol::SessionPurgeReceipt>> {
        self.maintenance_status(operation_id).await
    }

    async fn read_summary(
        &self,
        session_id: &SessionId,
    ) -> Result<rsi_session_protocol::SessionSummary> {
        self.check_origin()?;
        let summary = self
            .store
            .session_summary(session_id)
            .await
            .map_err(map_store_error)?;
        let _protection = self.protect_header(&summary.header)?;
        let _admission = self.admit(summary.header.coordinates().location())?;
        Ok(summary)
    }
    async fn visible_activity_sessions(&self, sessions: &[SessionId]) -> Result<Vec<SessionId>> {
        self.filter_activity_sessions(sessions).await
    }

    async fn activity(&self) -> Result<rsi_session_protocol::SessionActivityPage> {
        self.collect_activity().await
    }
    async fn create(&self, request: CreateSession) -> Result<Arc<dyn SessionHandle>> {
        Ok(self
            .open_draft(
                drafts::DraftRequest::Private(request),
                DraftClaim::JoinIdentical,
            )
            .await?)
    }

    async fn workspace_shells(
        &self,
        workspace: &rsi_workspace_protocol::WorkspaceId,
    ) -> Result<Vec<rsi_session_protocol::terminal::ShellChoice>> {
        self.check_origin()?;
        access::credential_device(&self.origin)?;
        if self.terminals.is_none() {
            return Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable));
        }
        let workspace = self
            .workspace
            .get(workspace)
            .await
            .map_err(|e| map_workspace_error(&e))?;
        let location = workspace.coordinates.location();
        let _admission = self.admit(location)?;
        if self.projection_stopped.is_cancelled() {
            return Err(SessionError::ShuttingDown);
        }
        let (sandbox, _) = self.settings.current_policy()?;
        let (_, choices) = terminal::catalog_shells(location, sandbox)?;
        Ok(choices)
    }

    async fn attach(&self, session_id: &SessionId) -> Result<Arc<dyn SessionHandle>> {
        self.attach_local(session_id)
            .await
            .map(|handle| handle as Arc<dyn SessionHandle>)
    }
    async fn chat_import_limits(&self) -> Result<Option<rsi_session_protocol::ChatImportLimits>> {
        self.check_origin()?;
        Ok(access::credential_is_host_owner(
            &self.origin,
            self.browser_slot,
            self.plugin_context.as_ref(),
        )?
        .then_some(rsi_session_protocol::ChatImportLimits {
            max_sessions: 1000,
            max_conversation_bytes: rsi_session_protocol::MAXIMUM_CHAT_IMPORT_BYTES,
            max_exchanges: rsi_agent_store_protocol::MAXIMUM_STORE_BATCH_FACTS,
            max_title_bytes: rsi_agent_session_protocol::MAXIMUM_IMPORTED_TITLE_BYTES,
        }))
    }
    async fn import_chat(
        &self,
        request: rsi_session_protocol::ChatImport,
    ) -> Result<rsi_session_protocol::ChatImported> {
        self.import_conversation(request).await
    }
    async fn open_workspace(
        &self,
        request: rsi_session_protocol::OpenWorkspaceConversation,
    ) -> Result<Arc<dyn SessionHandle>> {
        self.open_workspace_conversation(request).await
    }

    async fn list_recent(
        &self,
        after: Option<&RecentSessionCursor>,
        limit: usize,
    ) -> Result<RecentSessionPage> {
        if limit == 0 || limit > MAXIMUM_SESSIONS_PER_READ {
            return Err(SessionError::Invalid(format!(
                "recent-session limit must be within 1..={MAXIMUM_SESSIONS_PER_READ}"
            )));
        }
        let (sessions, next) = self
            .visible_recent(
                after,
                limit,
                None,
                |row| std::future::ready(Ok(row)),
                SessionSummary::cursor,
            )
            .await?;
        Ok(RecentSessionPage {
            sessions,
            has_more: next.is_some(),
            next,
        })
    }

    async fn observe_scheduled_tasks(&self) -> Result<rsi_session_protocol::ScheduleCatalogStream> {
        self.observe_catalog()
    }

    async fn scheduled_tasks(
        &self,
        after: Option<&RecentSessionCursor>,
    ) -> Result<rsi_session_protocol::ScheduleCatalogPage> {
        let archived = self.navigation().map(|owner| owner.archived_sessions());
        self.catalog_page(after, archived.as_ref()).await
    }
    async fn scheduled_task_history(
        &self,
        task: rsi_session_protocol::ScheduledTaskId,
    ) -> Result<rsi_session_protocol::ScheduledTaskHistory> {
        self.reminder_history(task).await
    }
    async fn delete_inactive_schedules(
        &self,
        groups: Vec<rsi_session_protocol::InactiveSchedules>,
    ) -> Result<usize> {
        self.clear_completed(groups).await
    }
    async fn delete_scheduled_task(
        &self,
        task: rsi_session_protocol::ScheduledTaskDeletion,
    ) -> Result<bool> {
        self.edit_reminder(schedule_catalog::TaskAction::Delete(&task))
            .await
    }
    async fn run_scheduled_task(
        &self,
        task: rsi_session_protocol::ScheduledTaskId,
    ) -> Result<bool> {
        self.edit_reminder(schedule_catalog::TaskAction::Run(&task))
            .await
    }
}

#[async_trait]
impl rsi_session_protocol::SessionIngress for LocalSessionService {
    async fn fork_from(
        &self,
        session: SessionId,
        fork: rsi_session_protocol::ForkDraft,
        origin: rsi_api_protocol::CallOrigin,
    ) -> Result<Arc<dyn SessionHandle>> {
        let scoped = Self {
            origin,
            ..self.clone()
        };
        Ok(scoped
            .open_draft(
                drafts::DraftRequest::Fork(session, fork),
                DraftClaim::JoinIdentical,
            )
            .await?)
    }
    async fn create_shared_blank(
        &self,
        request: rsi_session_protocol::BlankSession,
        origin: rsi_api_protocol::CallOrigin,
        claim: DraftClaim,
    ) -> Result<Arc<dyn SessionHandle>> {
        let scoped = Self {
            origin,
            ..self.clone()
        };
        Ok(scoped
            .open_draft(drafts::DraftRequest::Shared(request), claim)
            .await?)
    }
    fn watch_directory(
        &self,
        device: &rsi_api_protocol::AuthenticatedDevice,
    ) -> Result<Option<rsi_session_protocol::DirectoryChanges>> {
        use futures_util::StreamExt;
        let mut durable = self
            .projection_service
            .watch_activity()
            .map_err(map_turn_error)?
            .unwrap_or_else(|| {
                futures_util::stream::unfold(self.execution.clone(), |clock| async move {
                    clock.sleep(std::time::Duration::from_secs(1)).await;
                    Some(((), clock))
                })
                .boxed()
            });
        let mut drafts = self.drafts.watch_membership();
        let mut shared = self.drafts.watch_shared();
        let caller = Self {
            origin: rsi_api_protocol::CallOrigin::Device(device.clone()),
            ..self.clone()
        };
        let revoked = device.revoked.clone();
        let stopped = self.projection_stopped.clone();
        let mut visibility = caller.visibility_changes();
        Ok(Some(Box::pin(async_stream::try_stream! {
            loop {
                use rsi_session_protocol::DirectoryChange;
                let change = tokio::select! {
                    biased;
                    () = revoked.cancelled() => break,
                    () = stopped.cancelled() => break,
                    updated = shared.recv() => match updated {
                        Ok(hint) => {
                            if caller.admit(&hint.location).is_err() ||
                                !caller.protect_scope(hint.scope.as_ref()).is_ok_and(|token| token.is_none_or(|t| !t.is_cancelled())) { continue; }
                            DirectoryChange::SharedBlank(hint.id)
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => DirectoryChange::RecheckSharedBlanks,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    },
                    updated = drafts.changed() => { if updated.is_err() { break; } DirectoryChange::Catalog },
                    updated = durable.next() => { if updated.is_none() { break; } DirectoryChange::Catalog },
                    update = visibility.next() => { if update.is_none() { break; } DirectoryChange::Catalog },
                };
                yield change;
            }
        })))
    }

    async fn device_drafts(
        &self,
        device: &rsi_api_protocol::AuthenticatedDevice,
        workspace: Option<&rsi_workspace_protocol::WorkspaceId>,
    ) -> Result<Vec<rsi_session_protocol::DeviceDraft>> {
        let scope = Self {
            origin: rsi_api_protocol::CallOrigin::Device(device.clone()),
            ..self.clone()
        };
        let visible = scope.visibility()?;
        let mut protections = Vec::new();
        let mut rows = Vec::new();
        for handle in self.drafts.ready_for(&device.id, workspace) {
            if !visible.locations().contains(handle.coordinates.location()) {
                continue;
            }
            // Enumeration must not extend the idle lease of every blank conversation.
            let protection = match scope.protect_scope(handle.scope.as_ref()) {
                Ok(token) => token,
                Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized)) => continue,
                Err(error) => return Err(error),
            };
            let Some(lease) = &handle.lease else { continue };
            let _inspection = match lease.inspect() {
                Ok(guard) => guard,
                Err(SessionError::NotFound(_)) => continue,
                Err(error) => return Err(error),
            };
            let state = match handle.reconciled_state().await {
                Ok(state) => state,
                Err(SessionError::NotFound(_)) => continue,
                Err(error) => return Err(error),
            };
            if let HandleState::Fresh(draft) = &*state {
                let header = draft.header();
                rows.push(rsi_session_protocol::DeviceDraft {
                    session_id: header.session_id().clone(),
                    workspace_id: lease.workspace().cloned(),
                    coordinates: header.coordinates().clone(),
                    created_at_ms: header.created_at_ms(),
                    inherited_turns: header
                        .history_origin()
                        .map_or(0, |origin| origin.effective_turns),
                });
                protections.extend(protection);
            }
        }
        scope.check_origin()?;
        if protections
            .iter()
            .any(tokio_util::sync::CancellationToken::is_cancelled)
        {
            return Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized));
        }
        Ok(rows)
    }
    fn scoped(&self, origin: rsi_api_protocol::CallOrigin) -> Arc<dyn SessionService> {
        Arc::new(Self {
            origin,
            ..self.clone()
        })
    }
}

const fn ingress_sandbox_permitted(
    actual: rsi_sandbox::SandboxMode,
    max: rsi_sandbox::SandboxMode,
) -> bool {
    use rsi_sandbox::SandboxMode;
    match (actual, max) {
        (SandboxMode::DangerFullAccess, _)
        | (_, SandboxMode::DangerFullAccess)
        | (SandboxMode::WorkspaceWrite, SandboxMode::ReadOnly) => false,
        (SandboxMode::ReadOnly, SandboxMode::ReadOnly | SandboxMode::WorkspaceWrite)
        | (SandboxMode::WorkspaceWrite, SandboxMode::WorkspaceWrite) => true,
    }
}

#[async_trait]
impl rsi_session_protocol::SessionTurnIngress for LocalSessionService {
    async fn submit_ingress_turn(
        &self,
        origin: rsi_api_protocol::CallOrigin,
        policy: &rsi_session_protocol::IngressTurnPolicy,
        submission: rsi_session_protocol::IngressTurnSubmission,
    ) -> Result<MessageReceipt> {
        if !matches!(origin, rsi_api_protocol::CallOrigin::Ingress(_))
            || origin.is_revoked()
            || policy.allowed_workspaces.is_empty()
            || policy.max_sandbox == rsi_sandbox::SandboxMode::DangerFullAccess
        {
            return Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized));
        }
        let record =
            if let Ok(id) = rsi_workspace_protocol::WorkspaceId::parse(&submission.workspace) {
                self.workspace
                    .get(&id)
                    .await
                    .map_err(|error| map_workspace_error(&error))?
            } else {
                let canonical = std::fs::canonicalize(Path::new(&submission.workspace))
                    .map(rsi_workspace_protocol::canonical_native_path)
                    .map_err(|_| SessionError::Api(rsi_api_protocol::ApiError::Unauthorized))?;
                let key = rsi_workspace_protocol::WorkspaceKey::from_canonical_path(&canonical)
                    .map_err(|error| SessionError::Invalid(error.to_string()))?;
                self.workspace
                    .find(&key)
                    .await
                    .map_err(|error| map_workspace_error(&error))?
                    .ok_or(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized))?
            };
        if *record.coordinates.location() != rsi_workspace_protocol::ExecutionLocation::Local {
            return Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized));
        }
        let workspace_allowed = policy.allowed_workspaces.contains(record.id.as_str())
            || policy
                .allowed_workspaces
                .contains(record.coordinates.path())
            || policy.allowed_workspaces.iter().any(|allowed| {
                rsi_workspace_protocol::WorkspaceId::parse(allowed).is_err()
                    && std::fs::canonicalize(Path::new(allowed))
                        .ok()
                        .map(rsi_workspace_protocol::canonical_native_path)
                        .is_some_and(|path| path.to_str() == Some(record.coordinates.path()))
            });
        if !workspace_allowed {
            return Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized));
        }
        let effective_preset = match (&policy.required_preset, submission.agent_preset_id) {
            (Some(required), Some(requested)) if required != &requested => {
                return Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized));
            }
            (Some(required), _) => Some(required.clone()),
            (None, requested) => requested,
        };
        let scoped = Self {
            origin,
            ..self.clone()
        };
        let handle = match scoped.attach_local(&submission.session_id).await {
            Ok(handle) => handle,
            Err(SessionError::NotFound(_)) => {
                let (sandbox, _) = self.settings.current_policy()?;
                if !ingress_sandbox_permitted(sandbox, policy.max_sandbox) {
                    return Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized));
                }
                scoped
                    .open_draft(
                        drafts::DraftRequest::Private(CreateSession {
                            workspace_id: record.id.clone(),
                            session_id: submission.session_id.clone(),
                            agent_preset_id: effective_preset,
                            fork: None,
                        }),
                        DraftClaim::JoinIdentical,
                    )
                    .await?
            }
            Err(error) => return Err(error),
        };
        let header = handle.header().await?;
        if header.coordinates() != &record.coordinates {
            return Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized));
        }
        if let Some(required) = &policy.required_preset
            && header.agent_preset_id() != required
        {
            return Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized));
        }
        if !ingress_sandbox_permitted(header.settings().sandbox(), policy.max_sandbox) {
            return Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized));
        }
        handle
            .submit(SubmitInput {
                origin: rsi_session_protocol::SubmissionOrigin::Application,
                delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
                message_id: submission.message_id,
                attribution: submission.attribution,
                content: submission.content,
                model: None,
                reasoning_effort: None,
                sandbox: None,
            })
            .await
    }
}

enum HandleState {
    Fresh(Box<AgentSessionDraft>),
    Attached(Arc<SessionHeader>),
    Expired,
}

impl HandleState {
    fn header(&self) -> Result<&Arc<SessionHeader>> {
        match self {
            Self::Fresh(draft) => Ok(draft.header()),
            Self::Attached(header) => Ok(header),
            Self::Expired => Err(SessionError::NotFound("draft lease".into())),
        }
    }
}

#[derive(Clone)]
struct LocalSessionHandle {
    files: Option<FileLookup>,
    lifecycle: rsi_session_protocol::SessionEpoch,
    origin: rsi_api_protocol::CallOrigin,
    protection: Option<Arc<dyn rsi_session_protocol::SessionProtection>>,
    scope: Option<rsi_agent_session_protocol::SessionProtectionScope>,
    private_owner: bool,
    resolver: Option<Arc<dyn rsi_execution::ExecutionResolver>>,
    coordinates: rsi_workspace_protocol::ExecutionCoordinates,
    terminals: Option<Arc<terminal::Terminals>>,
    references: Option<Arc<rsi_agent_references::References>>,
    resources: Option<Arc<dyn rsi_agent_turn_protocol::SessionResources>>,
    resource_retention: rsi_session_protocol::ResourceRetention,
    jobs: Option<Arc<dyn rsi_agent_turn_protocol::TurnJobs>>,
    jobs_retention: rsi_session_protocol::JobsRetention,
    background_scope_id: std::sync::OnceLock<rsi_jobs::JobScopeId>,
    preview_workers: Arc<tokio::sync::Semaphore>,
    export_workers: Arc<tokio::sync::Semaphore>,
    plugin_context: Option<rsi_meta::Context>,
    browser_slot: Option<&'static str>,
    goals: Option<Arc<dyn rsi_goal::GoalController>>,
    continuations: Option<Arc<dyn rsi_agent_turn_protocol::SessionContinuations>>,
    projection_service: Arc<dyn rsi_agent_turn_protocol::SessionProjections>,
    projection_retention: rsi_session_protocol::ProjectionRetention,
    projection_stopped: tokio_util::sync::CancellationToken,
    metrics: Arc<metrics::MetricsCache>,
    conversation_tails: Arc<rsi_counters::Mutex<conversation_tail::TailCache>>,
    evidence: Arc<evidence::EvidenceReader>,
    execution: rsi_meta::Execution,
    projection_changes: Arc<tokio::sync::watch::Sender<()>>,
    session_id: SessionId,
    state: Arc<Mutex<HandleState>>,
    lease: Option<drafts::DraftLease>,
    published: Arc<std::sync::atomic::AtomicBool>,
    turns: Arc<dyn TurnService>,
    commands: Arc<dyn rsi_agent_turn_protocol::SessionCommands>,
    draft_commands: Arc<commands::DraftCommands>,
    store: Arc<dyn SessionStore>,
    context_budget: rsi_agent_context::ContextBudget,
    workspace: Arc<dyn WorkspaceRegistry>,
    language: Arc<dyn LanguageCall>,
    image: Arc<dyn ImageCall>,
    media: Arc<dyn Media>,
    approvals: Arc<dyn SessionApprovalControl>,
    questions: Option<Arc<dyn rsi_user_questions_protocol::UserQuestions>>,
    interaction_retention: InteractionRetention,
}

impl fmt::Debug for LocalSessionHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LocalSessionHandle")
            .field("session_id", self.session_id())
            .finish_non_exhaustive()
    }
}

fn background_job_error(error: rsi_jobs::JobsError) -> SessionError {
    match error {
        rsi_jobs::JobsError::UnknownJob(_) | rsi_jobs::JobsError::ScopeClosed => {
            SessionError::NotFound("background job".into())
        }
        rsi_jobs::JobsError::Capacity => SessionError::Capacity,
        other => SessionError::Backend(other.to_string()),
    }
}

fn background_sample(
    jobs: &dyn rsi_jobs::Jobs,
    scope: &rsi_jobs::JobScopeAuthority,
    job: &rsi_session_protocol::BackgroundJobId,
) -> Result<Option<rsi_agent_turn_protocol::JobPreview>> {
    let Some(sample) = jobs
        .peek(scope, &job.id, job.origin.as_str(), [8192; 2])
        .map_err(background_job_error)?
    else {
        return Ok(None);
    };
    Ok(Some(rsi_agent_turn_protocol::JobPreview {
        status: sample.job.status,
        stdout: rsi_agent_turn_protocol::JobPreviewStream::from_read(sample.stdout, 8192)
            .map_err(map_turn_error)?,
        stderr: rsi_agent_turn_protocol::JobPreviewStream::from_read(sample.stderr, 8192)
            .map_err(map_turn_error)?,
    }))
}

impl LocalSessionHandle {
    fn compactor(&self) -> Result<Arc<dyn rsi_agent_turn_protocol::ManualCompactor>> {
        self.plugin_context
            .as_ref()
            .and_then(
                rsi_meta::Context::lookup_local::<rsi_agent_turn_protocol::ManualCompactorContract>,
            )
            .ok_or_else(|| SessionError::Invalid("no active compaction executor".into()))
    }
    async fn background_scope(
        &self,
    ) -> Result<(Arc<dyn rsi_jobs::Jobs>, rsi_jobs::JobScopeAuthority)> {
        let _admission = self.admit()?;
        let jobs = self
            .plugin_context
            .as_ref()
            .and_then(rsi_meta::Context::lookup_local::<rsi_jobs::JobsContract>)
            .ok_or_else(|| SessionError::NotFound("background jobs".into()))?;
        let id = if let Some(id) = self.background_scope_id.get() {
            id.clone()
        } else {
            let state = rsi_counters::observe!(Locking, self.state.lock().await);
            let HandleState::Attached(header) = &*state else {
                return Err(SessionError::NotFound("published session".into()));
            };
            let hash = header.fingerprint();
            let id =
                rsi_agent_turn_protocol::session_job_scope(hash).map_err(background_job_error)?;
            self.background_scope_id.get_or_init(|| id).clone()
        };
        let scope = jobs.acquire_scope(id).map_err(background_job_error)?;
        Ok((jobs, scope))
    }

    fn session_id(&self) -> &SessionId {
        &self.session_id
    }

    async fn resume_for_input(&self) -> Result<SubmitSession> {
        let prepared = self
            .turns
            .prepare_resume(self.session_id())
            .await
            .map_err(map_turn_error)?;
        Ok(SubmitSession::Resume(prepared))
    }

    async fn header_snapshot(&self) -> Result<Arc<SessionHeader>> {
        self.lifecycle.check()?;
        rsi_counters::observe!(Locking, self.state.lock().await)
            .header()
            .cloned()
    }

    fn begin_read(
        &self,
    ) -> Result<(
        rsi_session_protocol::SessionLifecycleActivity,
        Option<drafts::Activity>,
    )> {
        Ok((self.lifecycle.read()?, self.begin_draft_activity()?))
    }
    fn begin_activity(
        &self,
    ) -> Result<(
        rsi_session_protocol::SessionLifecycleActivity,
        Option<drafts::Activity>,
    )> {
        Ok((self.lifecycle.hard()?, self.begin_draft_activity()?))
    }

    async fn read_until_retired<T>(
        &self,
        read: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        let activity = self.begin_read()?;
        tokio::select! { biased;
            () = activity.0.retiring().cancelled() => Err(SessionError::ShuttingDown),
            () = self.projection_stopped.cancelled() => Err(SessionError::ShuttingDown),
            result = read => result,
        }
    }

    async fn job_preview(
        &self,
        request: &rsi_agent_turn_protocol::JobPreviewRequest,
    ) -> Result<Option<rsi_agent_turn_protocol::JobPreview>> {
        self.read_until_retired(async {
            let _admission = self.admit()?;
            let service = self
                .jobs
                .as_ref()
                .ok_or_else(|| SessionError::NotFound("live job output".into()))?;
            let header = self.header_snapshot().await?;
            rsi_counters::observe!(Budgets);
            let _permit = self
                .preview_workers
                .try_acquire()
                .map_err(|_| SessionError::Api(rsi_api_protocol::ApiError::Capacity))?;
            service
                .peek_job(
                    self.session_id(),
                    header.fingerprint(),
                    request,
                    &self.projection_stopped,
                )
                .map_err(|error| match error {
                    TurnError::StaleClaim => SessionError::NotFound("live job output".into()),
                    error => map_turn_error(error),
                })
        })
        .await
    }

    fn begin_draft_activity(&self) -> Result<Option<drafts::Activity>> {
        begin_draft_activity(&self.published, || {
            self.lease
                .as_ref()
                .ok_or_else(|| SessionError::NotFound("draft lease".into()))?
                .begin()
        })
    }

    fn expire_draft(&self) {
        if self.published.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        let mut state = rsi_counters::observe!(Locking, self.state.try_lock())
            .expect("only an inactive final draft lease expires");
        if matches!(*state, HandleState::Fresh(_)) {
            let old = std::mem::replace(&mut *state, HandleState::Expired);
            self.projection_changes.send_replace(());
            drop(state);
            drop(old);
            if let Some(references) = &self.references {
                references.release_session(self.session_id());
            }
        }
    }

    async fn reconcile_fresh_submission(
        &self,
        state: &mut HandleState,
        accepted: bool,
    ) -> Result<()> {
        let matching = if accepted {
            true
        } else {
            let Ok(header) = self.store.header(self.session_id()).await else {
                return Ok(());
            };
            state
                .header()
                .is_ok_and(|candidate| candidate.as_ref() == &header)
        };
        self.finish_fresh(state, matching).await
    }

    async fn publish_fresh(&self, state: &mut HandleState) -> Result<Option<u64>> {
        let HandleState::Fresh(draft) = state else {
            return Ok(None);
        };
        let seq = self
            .commands
            .publish_baseline(draft.freeze())
            .await
            .map_err(map_turn_error)?;
        self.finish_fresh(state, true).await?;
        Ok(Some(seq))
    }

    async fn finish_fresh(&self, state: &mut HandleState, matching: bool) -> Result<()> {
        if matching {
            *state = HandleState::Attached(Arc::clone(state.header()?));
            self.published
                .store(true, std::sync::atomic::Ordering::Release);
        } else {
            *state = HandleState::Expired;
        }
        self.projection_changed();
        if matching {
            self.finish_workspace_enrollment().await?;
            // Only bypass draft lookup once enrollment needs no retry.
            // Concurrent retirement cannot undo a successful publication.
            let _ = self.lifecycle.share_published_header(state.header()?);
        } else if let Some(lease) = &self.lease {
            lease.published();
        }
        Ok(())
    }

    async fn finish_workspace_enrollment(&self) -> Result<()> {
        let Some(lease) = &self.lease else {
            return Ok(());
        };
        if let Some(workspace) = lease.workspace() {
            self.enroll_workspace(workspace).await?;
        }
        lease.published();
        Ok(())
    }

    async fn enroll_workspace(
        &self,
        workspace: &rsi_workspace_protocol::WorkspaceId,
    ) -> Result<()> {
        if let Some(navigation) = self
            .plugin_context
            .as_ref()
            .and_then(rsi_meta::Context::lookup_local::<rsi_navigation::NavigationContract>)
        {
            let failure = |error| {
                SessionError::Backend(format!(
                    "Session '{}' was published but could not join Workspace '{}': {error}",
                    self.session_id, workspace
                ))
            };
            let attach = navigation
                .attach_workspace_session(
                    self.origin.clone(),
                    workspace.clone(),
                    self.session_id.clone(),
                )
                .map_err(&failure)?;
            attach.await.map_err(failure)?;
        }
        Ok(())
    }

    /// Captures a live state under the same lock that reconciles external publication.
    async fn reconciled_state(&self) -> Result<tokio::sync::MutexGuard<'_, HandleState>> {
        let mut state = rsi_counters::observe!(Locking, self.state.lock().await);
        let draft = match &*state {
            HandleState::Attached(_) => return Ok(state),
            HandleState::Expired => return Err(SessionError::NotFound("draft lease".into())),
            HandleState::Fresh(draft) => draft,
        };
        let durable = match self.store.header(self.session_id()).await {
            Ok(header) => header,
            Err(StoreError::NotFound(_)) => return Ok(state),
            Err(error) => return Err(map_store_error(error)),
        };
        let matching = draft.header().as_ref() == &durable;
        self.finish_fresh(&mut state, matching).await?;
        if matching {
            Ok(state)
        } else {
            Err(SessionError::NotFound(
                "draft Header conflicts with durable Session".into(),
            ))
        }
    }

    async fn reconcile_fresh_read(&self) -> Result<bool> {
        Ok(matches!(
            &*self.reconciled_state().await?,
            HandleState::Attached(_)
        ))
    }

    async fn reconciled_header(&self) -> Result<Arc<SessionHeader>> {
        let state = self.reconciled_state().await?;
        self.lifecycle.check()?;
        state.header().cloned()
    }

    async fn prepare_workspace(
        &self,
        header: &SessionHeader,
    ) -> Result<Option<rsi_execution::ExecutionLease>> {
        let execution = self.execution_lease()?;
        self.validate_workspace(header, execution.as_ref()).await?;
        Ok(execution)
    }

    async fn validate_workspace(
        &self,
        header: &SessionHeader,
        execution: Option<&rsi_execution::ExecutionLease>,
    ) -> Result<rsi_workspace_protocol::ExecutionCoordinates> {
        let selected =
            if header.coordinates().location() == &rsi_execution::ExecutionLocation::Local {
                self.turns
                    .working_directory(header, None)
                    .await
                    .map_err(map_turn_error)?
            } else {
                header.coordinates().clone()
            };
        if let Some(execution) = execution {
            let coordinates = execution
                .canonicalize(selected.path())
                .await
                .map_err(|_| SessionError::Api(rsi_api_protocol::ApiError::Unavailable))?;
            if coordinates != selected {
                return Err(SessionError::Invalid(
                    "durable Session workspace changed on its execution target".into(),
                ));
            }
            return Ok(selected);
        }
        access::require_native(header.coordinates().location())?;
        let cwd = canonical_workspace_directory(Path::new(selected.path())).await?;
        if cwd.to_str() != Some(selected.path()) {
            return Err(SessionError::Invalid(
                "durable Session workspace no longer resolves to its canonical path".into(),
            ));
        }
        self.workspace
            .get_or_create(&cwd)
            .await
            .map_err(|error| SessionError::Backend(error.to_string()))?;
        Ok(selected)
    }

    fn map_session_input(blocks: ValidatedSessionInput) -> Vec<AgentMessageContent> {
        blocks
            .into_iter()
            .map(|block| match block {
                SessionInput::Text { text } => AgentMessageContent::Text { text },
                SessionInput::File { file } => AgentMessageContent::File { file },
                SessionInput::Image {
                    media,
                    presentation,
                } => AgentMessageContent::Image {
                    media,
                    presentation,
                },
                SessionInput::Reference { reference } => {
                    AgentMessageContent::Reference { reference }
                }
            })
            .collect()
    }

    async fn verify_message_content(
        &self,
        content: &[AgentMessageContent],
        header: &SessionHeader,
    ) -> Result<(
        Option<rsi_execution::ExecutionLease>,
        Vec<rsi_agent_store_protocol::PreparedCasObject>,
    )> {
        let mut media_bytes: usize = 0;
        for block in content {
            if let AgentMessageContent::Image { media, .. } = block {
                let bytes = usize::try_from(media.bytes).map_err(|_| {
                    SessionError::Invalid("Session media input is too large".into())
                })?;
                media_bytes = media_bytes
                    .checked_add(bytes)
                    .filter(|&total| {
                        total <= rsi_session_protocol::MAXIMUM_SESSION_INPUT_MEDIA_BYTES
                    })
                    .ok_or_else(|| {
                        SessionError::Invalid("Session media input exceeds its byte limit".into())
                    })?;
            }
        }
        let execution = self.prepare_workspace(header).await?;
        let mut publications = Vec::new();
        for block in content {
            match block {
                AgentMessageContent::Text { .. } => {}
                AgentMessageContent::File { file } => {
                    self.files
                        .as_ref()
                        .and_then(|lookup| lookup())
                        .ok_or_else(|| {
                            SessionError::Backend("File attachment reader is unavailable".into())
                        })?
                        .verify(file)
                        .await
                        .map_err(|error| map_media_error(&error))?;
                }
                AgentMessageContent::Image { media, .. } => {
                    self.media
                        .read(media)
                        .await
                        .map_err(|error| map_media_error(&error))?;
                }
                AgentMessageContent::Reference { reference } => {
                    publications.push(
                        self.reference_owner()?
                            .verify(
                                header.clone(),
                                (**reference).clone(),
                                self.projection_stopped.clone(),
                            )
                            .await
                            .map_err(map_reference_error)?,
                    );
                }
            }
        }
        Ok((execution, publications))
    }

    async fn prepare_message(
        &self,
        request: SubmitInput,
        header: &SessionHeader,
    ) -> Result<(
        AgentMessage,
        Option<rsi_execution::ExecutionLease>,
        Vec<rsi_agent_store_protocol::PreparedCasObject>,
    )> {
        let content = Self::map_session_input(request.content);
        let (execution, publications) = self.verify_message_content(&content, header).await?;
        let message = AgentMessage {
            message_id: request.message_id,
            source: match request.origin {
                rsi_session_protocol::SubmissionOrigin::User => AgentMessageSource::Human {
                    attribution: request.attribution,
                },
                rsi_session_protocol::SubmissionOrigin::Application => {
                    AgentMessageSource::Application {
                        attribution: request.attribution,
                    }
                }
            },
            content,
            options: MessageOptions {
                reasoning_effort: request.reasoning_effort,
                model: request.model,
                sandbox: request.sandbox,
            },
        };
        message
            .validate()
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        Ok((message, execution, publications))
    }
}

#[async_trait]
#[allow(clippy::too_many_lines)]
impl SessionHandle for LocalSessionHandle {
    async fn release_reference(
        &self,
        snapshot: rsi_agent_session_protocol::ReferenceSnapshotRef,
    ) -> Result<()> {
        let _admission = self.admit_mutation()?;
        let _activity = self.begin_activity()?;
        snapshot
            .validate()
            .map_err(|e| SessionError::Invalid(e.to_string()))?;
        self.reference_owner()?
            .release_pending(self.session_id(), &snapshot);
        Ok(())
    }

    async fn terminal(
        &self,
        request: rsi_session_protocol::terminal::Request,
    ) -> Result<rsi_session_protocol::terminal::Reply> {
        self.terminal_request(request).await
    }
    async fn observe_terminal_output(
        &self,
        request: rsi_session_protocol::terminal::Request,
    ) -> Result<rsi_session_protocol::terminal::TerminalOutputStream> {
        use futures_util::StreamExt as _;
        use rsi_session_protocol::terminal::{Operation as PtyOperation, PtyError, Request};
        let (read, _admission) = self.begin_stream()?;
        let _draft = self.begin_draft_activity()?;
        request.validate()?;
        let Request::Operate {
            operation:
                PtyOperation::Read {
                    terminal,
                    attachment,
                    stream_epoch,
                    cursor,
                    wait_for_output,
                },
        } = request
        else {
            return Err(rsi_session_protocol::terminal::PtyError::Invalid(
                "terminal output observation accepts only read operations".into(),
            )
            .into());
        };
        let terminals = self
            .terminals
            .as_ref()
            .ok_or_else(|| PtyError::Unavailable("terminal provider is absent".into()))?
            .clone();
        let session_id = self.session_id.clone();
        Ok(self.guard_stream(
            read,
            async_stream::try_stream! {
                let mut source = terminals.existing_scope(&session_id)?
                    .ok_or_else(|| PtyError::Unavailable(
                        "live terminal ID is unavailable in this service generation".into(),
                    ))?
                    .output(terminal, attachment, stream_epoch, cursor, wait_for_output);
                while let Some(page) = source.next().await {
                    yield page?;
                }
            },
        ))
    }
    async fn terminal_catalog(&self) -> Result<rsi_session_protocol::terminal::Catalog> {
        self.read_until_retired(self.read_terminal_catalog()).await
    }
    async fn observe_agent_terminals(
        &self,
    ) -> Result<rsi_session_protocol::terminal::AgentTerminalStream> {
        self.agent_terminal_openings()
    }
    async fn wait_terminal_closed(&self, key: &str) -> Result<()> {
        self.read_until_retired(self.wait_for_terminal(key)).await
    }
    async fn open_agent_terminal(
        self: Arc<Self>,
        request: rsi_session_protocol::terminal::AgentRequest,
    ) -> Result<Box<dyn rsi_session_protocol::terminal::AgentTerminal>> {
        self.open_agent_shell(request).await
    }
    async fn borrow_terminal(
        &self,
        request: rsi_session_protocol::terminal::Request,
    ) -> Result<Box<dyn rsi_session_protocol::terminal::AttachmentLease>> {
        self.borrow_attachment(request).await
    }
    async fn read_recorded_reference(
        &self,
        request: rsi_agent_session_protocol::ReferenceReadRequest,
    ) -> Result<rsi_agent_session_protocol::ReferenceTextPage> {
        self.read_until_retired(async {
            let _admission = self.admit()?;
            let header = self.reconciled_header().await?;
            self.reference_owner()?
                .read_recorded((*header).clone(), request, self.projection_stopped.clone())
                .await
                .map_err(map_reference_error)
        })
        .await
    }
    async fn capture_reference(
        &self,
        source: SessionId,
    ) -> Result<rsi_agent_session_protocol::FrozenReference> {
        let admission = self.admit_mutation()?;
        let activity = self.begin_activity()?;
        let header = self.reconciled_header().await?;
        let source_header = self.store.header(&source).await.map_err(map_store_error)?;
        let source_admission = access::admit_execution(
            self.resolver.as_ref(),
            &self.origin,
            source_header.coordinates().location(),
        )?;
        if source_header.protection().is_some() || header.protection().is_some() {
            return Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized));
        }
        let resolver = self.resolver.clone();
        let origin = self.origin.clone();
        let source_coordinates = source_header.coordinates().clone();
        let target_coordinates = header.coordinates().clone();
        let stopped = self.projection_stopped.clone();
        let context = rsi_agent_references::CaptureContext::new(
            rsi_agent_session_protocol::ReferenceSource::Native {
                binding: rsi_agent_session_protocol::ReferenceBinding {
                    session_id: source,
                    header_sha256: source_header.fingerprint().to_owned(),
                },
            },
            source_coordinates.clone(),
            header,
            (source_admission, admission, activity),
            move || {
                !stopped.is_cancelled()
                    && access::admit_execution(
                        resolver.as_ref(),
                        &origin,
                        source_coordinates.location(),
                    )
                    .is_ok()
                    && access::admit_execution(
                        resolver.as_ref(),
                        &origin,
                        target_coordinates.location(),
                    )
                    .is_ok()
            },
        )
        .map_err(map_reference_error)?;
        self.reference_owner()?
            .capture(context, self.projection_stopped.clone())
            .await
            .map_err(map_reference_error)
    }
    async fn preview_reference(
        &self,
        reference: rsi_agent_session_protocol::FrozenReference,
        offset: usize,
        maximum: usize,
    ) -> Result<rsi_agent_session_protocol::ReferenceTextPage> {
        self.read_until_retired(async {
            let _admission = self.admit()?;
            let header = self.reconciled_header().await?;
            self.reference_owner()?
                .preview(
                    (*header).clone(),
                    reference,
                    offset,
                    maximum,
                    self.projection_stopped.clone(),
                )
                .await
                .map_err(map_reference_error)
        })
        .await
    }
    async fn read_resource(
        &self,
        request: rsi_agent_session_protocol::SessionResourceRequest,
    ) -> Result<rsi_session_protocol::ResourceSnapshot> {
        let _admission = self.admit()?;
        self.resource_read(request).await
    }
    async fn observe_background_jobs(&self) -> Result<rsi_session_protocol::BackgroundJobsStream> {
        let (jobs, scope) = self.background_scope().await?;
        let owner = self.clone();
        Ok(Box::pin(async_stream::try_stream! {
            loop {
                let changed = scope.roster_changed();
                let rows = {
                    let _admission = owner.admit()?;
                    jobs.roster(&scope).map_err(background_job_error)?
                };
                yield rows;
                tokio::select! {
                    () = owner.projection_stopped.cancelled() => break,
                    () = changed => {},
                }
            }
        }))
    }
    async fn observe_job_output(
        &self,
        target: rsi_session_protocol::JobOutputTarget,
    ) -> Result<rsi_session_protocol::JobOutputStream> {
        use rsi_session_protocol::JobOutputTarget;
        enum Binding {
            Background(
                Arc<dyn rsi_jobs::Jobs>,
                rsi_jobs::JobScopeAuthority,
                rsi_session_protocol::BackgroundJobId,
            ),
            Foreground(rsi_agent_turn_protocol::JobPreviewRequest),
        }
        let owner = self.clone();
        Ok(Box::pin(async_stream::try_stream! {
            let mut previous = None;
            let (binding,mut changes) = match target {
                JobOutputTarget::Background(job) => {
                    let (jobs, scope) = owner.background_scope().await?;
                    let watch = jobs.output_watch(&scope,Some(&job.id),job.origin.as_str())
                        .map_err(background_job_error)?
                        .ok_or_else(||SessionError::NotFound("background job".into()))?;
                    (Binding::Background(jobs,scope,job),watch.changes)
                }
                JobOutputTarget::Foreground {turn_id,effect_id} => {
                    let header = {
                        let _admission = owner.admit()?;
                        owner.header_snapshot().await?
                    };
                    let jobs = owner.jobs.as_ref().ok_or_else(||SessionError::NotFound("live job output".into()))?;
                    let watch = jobs.watch_output(owner.session_id(),header.fingerprint(),&turn_id,&effect_id);
                    let (generation, watch) = tokio::select! {
                        () = owner.projection_stopped.cancelled() => return,
                        result = watch => result,
                    }.map_err(map_turn_error)?;
                    (Binding::Foreground(rsi_agent_turn_protocol::JobPreviewRequest {
                        turn_id,generation,job_id:watch.id,effect_id,stdout_bytes:8192,stderr_bytes:8192,
                    }),watch.changes)
                }
            };
            loop {
                let roster = match &binding {
                    Binding::Background(_,scope,_) => Some(scope.roster_changed()),
                    Binding::Foreground(_) => None,
                };
                if let Some(streams) = &mut changes {
                    for stream in streams { stream.borrow_and_update(); }
                }
                let sample = match &binding {
                    Binding::Background(jobs,scope,job) => {
                        let _admission = owner.admit()?;
                        background_sample(jobs.as_ref(),scope,job)?
                    }
                    Binding::Foreground(request) => match owner.job_preview(request).await {
                        Ok(preview) => preview,
                        Err(SessionError::NotFound(_)) => None,
                        Err(error) => Err(error)?,
                    }
                };
                let Some(sample) = sample else {break};
                let terminal = sample.status.is_terminal();
                let position = (sample.stdout.end, sample.stderr.end, sample.status);
                if previous != Some(position) {
                    previous = Some(position);
                    yield sample;
                }
                if terminal || (roster.is_none() && changes.is_none()) {break}
                tokio::select! {
                    () = owner.projection_stopped.cancelled() => break,
                    () = async {
                        if let Some(changed) = roster { changed.await; } else { std::future::pending().await }
                    } => {},
                    closed = async {
                        let Some([stdout, stderr]) = &mut changes else { return std::future::pending().await };
                        tokio::select! { update = stdout.changed() => update.is_err(), update = stderr.changed() => update.is_err() }
                    } => {
                        if closed {changes = None;}
                    }
                }
                // Coalesce bursts without waking an idle stream.
                tokio::select! {
                    () = owner.projection_stopped.cancelled() => break,
                    () = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
                }
            }
        }))
    }
    async fn is_host_owner(&self) -> Result<bool> {
        let _admission = self.admit()?;
        self.credential_is_host_owner()
    }
    async fn stop_background_job(&self, job: rsi_session_protocol::BackgroundJobId) -> Result<()> {
        let _admission = self.admit_mutation()?;
        self.require_host_owner()?;
        let (jobs, scope) = self.background_scope().await?;
        jobs.request_stop(&scope, &job.id, job.origin.as_str())
            .map_err(background_job_error)
    }
    async fn peek_job(
        &self,
        request: rsi_agent_turn_protocol::JobPreviewRequest,
    ) -> Result<rsi_agent_turn_protocol::JobPreviewPage> {
        Ok(rsi_agent_turn_protocol::JobPreviewPage {
            preview: self.job_preview(&request).await?,
            session_id: self.session_id().clone(),
            request,
        })
    }
    async fn evidence(
        &self,
        request: rsi_session_protocol::EvidenceRead,
    ) -> Result<rsi_session_protocol::EvidencePage> {
        let _admission = self.admit()?;
        request.validate()?;
        let _activity = self.begin_read()?;
        if !self.reconcile_fresh_read().await? {
            return Err(SessionError::NotFound(self.session_id().to_string()));
        }
        let retiring = _activity.0.retiring().clone();
        tokio::select! {
            biased;
            () = retiring.cancelled() => Err(SessionError::ShuttingDown),
            () = self.projection_stopped.cancelled() => Err(SessionError::ShuttingDown),
            result = self.evidence.read(self.store.clone(), self.session_id.clone(), &request, retiring.clone(), (_admission, _activity)) => result,
        }
    }
    async fn read_jobs(
        &self,
        request: rsi_agent_turn_protocol::TurnJobsRequest,
    ) -> Result<rsi_session_protocol::JobsSnapshot> {
        self.read_until_retired(async {
            let _admission = self.admit()?;
            request.validate().map_err(map_turn_error)?;
            let service = self
                .jobs
                .as_ref()
                .ok_or_else(|| SessionError::NotFound("current-Turn Jobs".into()))?;
            let reservation = self.jobs_retention.reserve_capture()?;
            let header = self.header_snapshot().await?;
            let cancellation = self.projection_stopped.child_token();
            let _cancel_on_drop = cancellation.clone().drop_guard();
            let page = tokio::time::timeout(
                std::time::Duration::from_secs(30),
                service.read_jobs(
                    self.session_id(),
                    header.fingerprint(),
                    request.clone(),
                    cancellation,
                ),
            )
            .await
            .map_err(|_| SessionError::Backend("Jobs status read deadline elapsed".into()))?
            .map_err(|error| match error {
                TurnError::StaleClaim => SessionError::NotFound("current-Turn Jobs source".into()),
                error => map_turn_error(error),
            })?;
            reservation.retain(page)
        })
        .await
    }
    async fn control_goal(
        &self,
        request: rsi_goal::GoalControl,
    ) -> Result<rsi_goal::GoalControlReceipt> {
        if request.requires_application() {
            return Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized));
        }
        self.dispatch_goal(request, false).await
    }
    async fn control_application_goal(
        &self,
        request: rsi_goal::GoalControl,
    ) -> Result<rsi_goal::GoalControlReceipt> {
        self.dispatch_goal(request, true).await
    }
    async fn disarm_application_goal(&self) -> Result<()> {
        self.require_host_owner()?;
        let _admission = self.admit_mutation()?;
        let _activity = self.begin_activity()?;
        self.goals
            .as_ref()
            .ok_or_else(|| SessionError::NotFound("Goal controller".into()))?
            .disarm(self.session_id())
            .await
            .map_err(goal::session_error)
    }
    async fn goal_status(&self) -> Result<rsi_goal::GoalLiveState> {
        let _admission = self.admit()?;
        self.lifecycle.check()?;
        self.goals
            .as_ref()
            .ok_or_else(|| SessionError::NotFound("Goal controller".into()))?
            .status(self.session_id())
            .map_err(goal::session_error)
    }
    async fn observe_goal(&self) -> Result<rsi_session_protocol::GoalStream> {
        use futures_util::StreamExt;
        let (read, _admission) = self.begin_stream()?;
        let stream = self
            .goals
            .as_ref()
            .ok_or_else(|| SessionError::NotFound("Goal controller".into()))?
            .observe(self.session_id())
            .map_err(goal::session_error)?;
        Ok(self.guard_stream(read, stream.map(|item| item.map_err(goal::session_error))))
    }
    async fn observe_projections(&self) -> Result<rsi_session_protocol::ProjectionStream> {
        self.projection_stream().await
    }
    async fn draft_snapshot(&self) -> Result<rsi_session_protocol::SessionDraftView> {
        let _admission = self.admit()?;
        self.read_draft_snapshot().await
    }
    async fn discard_draft_inputs(
        &self,
        request: rsi_session_protocol::DiscardDraftInputs,
    ) -> Result<rsi_session_protocol::SessionDraftView> {
        self.discard_held_inputs(request).await
    }
    async fn select_preset(
        &self,
        request: rsi_session_protocol::SelectDraftPreset,
    ) -> Result<rsi_session_protocol::SessionDraftView> {
        self.require_host_owner()?;
        let _admission = self.admit_mutation()?;
        self.draft_commands
            .select_preset(self.clone(), request)
            .await
    }
    async fn preset_view(&self) -> Result<rsi_session_protocol::SessionPresetView> {
        use rsi_agent_session_protocol::CommandRevision;
        use rsi_session_protocol::SessionPresetView;
        let _admission = self.admit()?;
        let _activity = self.begin_read()?;
        let state = self.reconciled_state().await?;
        let header = match &*state {
            HandleState::Fresh(draft) => {
                return Ok(SessionPresetView {
                    preset_id: draft.header().agent_preset_id().clone(),
                    revision: (draft.header().execution_owner().is_none()
                        && draft.header().protection().is_none())
                    .then(|| draft.revision()),
                });
            }
            HandleState::Attached(header) => Arc::clone(header),
            HandleState::Expired => return Err(SessionError::NotFound("draft lease".into())),
        };
        drop(state);
        let (cut, preset_id) = published_preset(self.store.as_ref(), &header).await?;
        Ok(SessionPresetView {
            preset_id,
            revision: (header.allows_unstarted_preset() && cut.fact_seq == 0).then_some(
                CommandRevision::Durable {
                    control_seq: cut.control_seq,
                },
            ),
        })
    }
    async fn select_published_preset(
        &self,
        request: rsi_session_protocol::SelectPublishedPreset,
    ) -> Result<u64> {
        self.require_host_owner()?;
        let _admission = self.admit_mutation()?;
        let _activity = self.begin_activity()?;
        self.commands
            .select_unstarted_preset(self.session_id(), request.preset_id, request.control_seq)
            .await
            .map_err(|error| match error {
                TurnError::SessionBusy => SessionError::NotFound("editable Agent preset".into()),
                TurnError::CommandRevisionConflict { expected, actual } => {
                    SessionError::CommandRevisionConflict { expected, actual }
                }
                other => map_turn_error(other),
            })
    }
    async fn commands(&self) -> Result<rsi_agent_session_protocol::SessionCommandsView> {
        let _admission = self.admit()?;
        self.list_commands().await
    }
    async fn prepare_application_commands(
        &self,
        expected_draft_revision: Option<u64>,
    ) -> Result<rsi_agent_session_protocol::CommandRevision> {
        use rsi_agent_session_protocol::CommandRevision;
        self.require_host_owner()?;
        let _admission = self.admit_mutation()?;
        let _activity = self.begin_activity()?;
        let mut state = rsi_counters::observe!(Locking, self.state.lock().await);
        let expected = expected_draft_revision.map(|revision| CommandRevision::Draft { revision });
        if let HandleState::Fresh(draft) = &*state
            && let Some(expected) = expected
            && draft.revision() != expected
        {
            return Err(SessionError::CommandRevisionConflict {
                expected,
                actual: draft.revision(),
            });
        }
        let control_seq = if let Some(seq) = self.publish_fresh(&mut state).await? {
            seq
        } else {
            state.header()?;
            drop(state);
            let control_seq = self
                .store
                .read_watermarks(self.session_id())
                .await
                .map_err(map_store_error)?
                .durable_control_seq;
            if let Some(expected) = expected {
                return Err(SessionError::CommandRevisionConflict {
                    expected,
                    actual: CommandRevision::Durable { control_seq },
                });
            }
            control_seq
        };
        Ok(CommandRevision::Durable { control_seq })
    }
    async fn message_feedback(
        &self,
        message: std::num::NonZeroU64,
    ) -> Result<Option<rsi_agent_session_protocol::SavedMessageFeedback>> {
        let _operation = self.admit()?;
        self.read_until_retired(async {
            if !self.reconcile_fresh_read().await? {
                return Ok(None);
            }
            self.store
                .read_message_feedback(self.session_id(), message)
                .await
                .map(|snapshot| snapshot.current)
                .map_err(map_store_error)
        })
        .await
    }
    async fn change_message_feedback(
        &self,
        change: rsi_agent_session_protocol::MessageFeedbackChange,
    ) -> Result<rsi_agent_session_protocol::MessageFeedbackOutcome> {
        let _operation = self.admit_mutation()?;
        let _activity = self.begin_activity()?;
        if !self.reconcile_fresh_read().await? {
            return if change.value.is_none() {
                Ok(rsi_agent_session_protocol::MessageFeedbackOutcome::Saved { current: None })
            } else {
                Err(SessionError::NotFound("assistant message".into()))
            };
        }
        self.turns
            .change_message_feedback(self.session_id(), change)
            .await
            .map_err(map_turn_error)
    }
    async fn plugin_records(&self) -> Result<rsi_agent_session_protocol::PluginRecordsView> {
        let _operation = self.admit()?;
        self.read_until_retired(async {
            if let HandleState::Fresh(draft) = &*self.reconciled_state().await? {
                return draft
                    .baseline()
                    .plugin_records()
                    .map_err(|error| SessionError::Invalid(error.to_string()));
            }
            self.turns
                .plugin_records(self.session_id())
                .await
                .map_err(map_turn_error)
        })
        .await
    }
    async fn read_plugin_record_segment(
        &self,
        request: rsi_agent_session_protocol::PluginRecordSegmentRequest,
    ) -> Result<rsi_agent_session_protocol::PluginRecordSegmentPage> {
        let _operation = self.admit()?;
        self.read_until_retired(async {
            let draft = match &*self.reconciled_state().await? {
                HandleState::Fresh(draft) => Some(draft.baseline().clone()),
                _ => None,
            };
            self.turns
                .read_plugin_record_segment(self.session_id(), request, draft)
                .await
                .map_err(map_turn_error)
        })
        .await
    }
    async fn append_plugin_records(
        &self,
        request: rsi_agent_session_protocol::AppendPluginRecordsRequest,
    ) -> Result<rsi_agent_session_protocol::PluginRecordsAppendOutcome> {
        request
            .validate()
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        let _operation = self.admit_mutation()?;
        let _activity = self.begin_activity()?;
        {
            let mut state = self.reconciled_state().await?;
            self.publish_fresh(&mut state).await?;
        }
        self.turns
            .append_plugin_records(self.session_id(), request)
            .await
            .map_err(map_turn_error)
    }
    async fn compact_status(
        &self,
        command: rsi_agent_session_protocol::DomainRequestId,
    ) -> Result<Option<rsi_agent_turn_protocol::CompactionOutcome>> {
        let _operation = self.admit()?;
        self.read_until_retired(async {
            if !self.reconcile_fresh_read().await? {
                return Ok(None);
            }
            let fact = self
                .store
                .manual_compaction_fact(self.session_id(), &command)
                .await
                .map_err(map_store_error)?;
            Ok(fact
                .as_ref()
                .and_then(rsi_agent_turn_protocol::CompactionOutcome::recorded))
        })
        .await
    }

    async fn compact(
        &self,
        command: rsi_agent_session_protocol::DomainRequestId,
    ) -> Result<rsi_agent_turn_protocol::CompactionOutcome> {
        use rsi_agent_turn_protocol::{CompactionOutcome, ManualCompactionAdmission};
        self.require_host_owner()?;
        let _operation = self.admit_mutation()?;
        let (_activity, _draft) = self.begin_activity()?;
        if !self.reconcile_fresh_read().await? {
            return Ok(CompactionOutcome::NoChange);
        }
        match self
            .turns
            .reserve_manual_compaction(self.session_id(), &command)
            .await
            .map_err(map_turn_error)?
        {
            ManualCompactionAdmission::Busy => Ok(CompactionOutcome::Busy),
            ManualCompactionAdmission::Recorded(outcome) => Ok(outcome),
            ManualCompactionAdmission::Idle(lease) => {
                let compactor = self.compactor()?;
                let model = self.current_model_selection().await?;
                compactor
                    .compact(lease, model)
                    .await
                    .map_err(map_turn_error)
            }
        }
    }
    async fn begin_application_maintenance(
        &self,
    ) -> Result<Option<Box<dyn rsi_agent_turn_protocol::SessionMaintenance>>> {
        self.require_host_owner()?;
        let _operation = self.admit_mutation()?;
        match self.turns.begin_maintenance(self.session_id()).await {
            Ok(lease) => Ok(Some(lease)),
            Err(TurnError::SessionBusy) => Ok(None),
            Err(error) => Err(map_turn_error(error)),
        }
    }
    async fn compact_application_region(
        &self,
        region: rsi_agent_turn_protocol::CompactionRegion,
    ) -> Result<rsi_agent_session_protocol::EffectId> {
        self.require_host_owner()?;
        let _operation = self.admit_mutation()?;
        let _activity = self.begin_activity()?;
        let compactor = self.compactor()?;
        let model = self.current_model_selection().await?;
        compactor
            .compact_region(self.session_id(), region, model)
            .await
            .map_err(map_turn_error)
    }
    async fn install_plugin_checkpoint(
        &self,
        turn: rsi_agent_session_protocol::TurnId,
        effect: rsi_agent_session_protocol::EffectId,
        checkpoint: rsi_agent_session_protocol::PluginCheckpoint,
    ) -> Result<()> {
        self.require_host_owner()?;
        let _operation = self.admit_mutation()?;
        let _activity = self.begin_activity()?;
        self.compactor()?
            .install_plugin_checkpoint(self.session_id(), &turn, effect, checkpoint)
            .await
            .map_err(map_turn_error)
    }
    async fn execute_command(
        &self,
        invocation: rsi_agent_session_protocol::SessionCommandInvocation,
    ) -> Result<rsi_agent_session_protocol::SessionCommandReceipt> {
        self.require_host_owner()?;
        if invocation.command.as_str() == rsi_agent_goal::GOAL_COMMAND
            && matches!(
                invocation.arguments.value()["action"].as_str(),
                Some("complete" | "block" | "clear")
            )
        {
            return Err(SessionError::Invalid(
                "Use the Goal controller for this action".into(),
            ));
        }
        let _admission = self.admit_mutation()?;
        self.dispatch_command(invocation).await
    }
    async fn select_model(
        &self,
        request: rsi_session_protocol::SelectSessionModel,
    ) -> Result<rsi_agent_session_protocol::SessionCommandReceipt> {
        let _admission = self.admit_mutation()?;
        self.dispatch_command(request.invocation()?).await
    }
    async fn command_status(
        &self,
        request_id: &rsi_agent_session_protocol::DomainRequestId,
    ) -> Result<Option<rsi_agent_session_protocol::SessionCommandReceipt>> {
        let _admission = self.admit()?;
        self.lookup_command(request_id).await
    }
    async fn read_message(
        &self,
        message_id: &MessageId,
        accepted_control_seq: u64,
    ) -> Result<AgentMessage> {
        let _admission = self.admit()?;
        let _activity = self.begin_read()?;
        let after = accepted_control_seq.checked_sub(1).ok_or_else(|| {
            SessionError::Invalid("acceptance control cursor must be positive".into())
        })?;
        let page = self
            .store
            .read_controls(
                self.session_id(),
                after,
                1,
                rsi_agent_store_protocol::MAXIMUM_STORE_CONTROL_PAGE_BYTES,
            )
            .await
            .map_err(map_store_error)?;
        if let Some(record) = page.records.into_iter().next()
            && record.seq() == accepted_control_seq
            && let rsi_agent_session_protocol::AgentControlRecordBody::MessageAccepted {
                message,
                ..
            } = record.into_body()
            && message.message_id == *message_id
        {
            return Ok(message);
        }
        Err(SessionError::NotFound("exact message acceptance".into()))
    }

    async fn header(&self) -> Result<Arc<SessionHeader>> {
        let _admission = self.admit()?;
        let _activity = self.begin_read()?;
        self.reconciled_header().await
    }

    async fn submit(&self, request: SubmitInput) -> Result<MessageReceipt> {
        let _admission = self.admit_mutation()?;
        if request.sandbox.is_some() {
            self.require_host_owner()?;
        }
        let _activity = self.begin_activity()?;
        let pending: Vec<_> = request
            .content
            .iter()
            .filter_map(|block| match block {
                SessionInput::Reference { reference } => Some(reference.snapshot.clone()),
                _ => None,
            })
            .collect();
        let delivery = request.delivery;
        if delivery == rsi_agent_session_protocol::MessageDelivery::NextStep
            && (request.model.is_some()
                || request.reasoning_effort.is_some()
                || request.sandbox.is_some())
        {
            return Err(SessionError::Invalid(
                "non-waking input cannot select new-Turn options".into(),
            ));
        }
        if request.reasoning_effort.is_some() && request.model.is_none() {
            return Err(SessionError::Invalid(
                "effort override requires an explicit model".into(),
            ));
        }
        if delivery != rsi_agent_session_protocol::MessageDelivery::NextStep {
            let selected = if let Some(model) = &request.model {
                rsi_agent_session_protocol::ModelSelection {
                    model: model.clone(),
                    reasoning_effort: request.reasoning_effort.clone(),
                }
            } else {
                self.current_model_selection().await?
            };
            self.validate_model_selection(&selected)?;
        }
        let mut state = rsi_counters::observe!(Locking, self.state.lock().await);
        if let HandleState::Attached(header) = &*state {
            let header = Arc::clone(header);
            drop(state);
            let session = self.resume_for_input().await?;
            // These publication guards are GC roots until the awaited admission returns.
            let (message, execution, _publications) =
                self.prepare_message(request, &header).await?;
            let result = self
                .turns
                .submit_message(SubmitAgentMessage {
                    session: Self::bind_submission(session, execution)?,
                    message,
                    delivery,
                })
                .await
                .map_err(map_turn_error);
            if result.is_ok()
                && let Some(owner) = &self.references
            {
                for snapshot in &pending {
                    owner.release_pending(self.session_id(), snapshot);
                }
            }
            return result;
        }
        let header = state.header()?;
        let (message, execution, _publications) = self.prepare_message(request, header).await?;
        // Directory recovery may have published the otherwise blank child during preparation.
        if header.is_redirected() {
            self.reconcile_fresh_submission(&mut state, false).await?;
        }
        let session = match &*state {
            HandleState::Fresh(draft) => SubmitSession::Fresh(draft.freeze()),
            HandleState::Attached(_) => self.resume_for_input().await?,
            HandleState::Expired => return Err(SessionError::NotFound("draft lease".into())),
        };
        let result = self
            .turns
            .submit_message(SubmitAgentMessage {
                session: Self::bind_submission(session, execution)?,
                message,
                delivery,
            })
            .await;
        let enrollment = if matches!(*state, HandleState::Fresh(_)) {
            self.reconcile_fresh_submission(&mut state, result.is_ok())
                .await
        } else {
            Ok(())
        };
        if result.is_ok()
            && let Some(owner) = &self.references
        {
            for snapshot in &pending {
                owner.release_pending(self.session_id(), snapshot);
            }
        }
        let receipt = result.map_err(map_turn_error)?;
        enrollment.map_err(|_| SessionError::MessageOutcomeUnknown {
            session: receipt.session_id.to_string(),
            message: receipt.message_id.to_string(),
        })?;
        Ok(receipt)
    }

    async fn message_status(&self, message_id: &MessageId) -> Result<MessageReceipt> {
        let _admission = self.admit()?;
        let _activity = self.begin_read()?;
        self.turns
            .message_status(self.session_id(), message_id)
            .await
            .map_err(map_turn_error)
    }

    async fn resume_queue(
        &self,
        request: rsi_agent_session_protocol::QueueResumeRequest,
    ) -> Result<rsi_agent_session_protocol::QueueResumeReceipt> {
        let _admission = self.admit_mutation()?;
        let _activity = self.begin_activity()?;
        self.reconcile_fresh_read().await?;
        self.turns
            .resume_queue(self.session_id(), request)
            .await
            .map_err(map_turn_error)
    }

    async fn mutate_queue(
        &self,
        request: rsi_agent_session_protocol::QueueMutationRequest,
    ) -> Result<rsi_agent_session_protocol::QueueMutationReceipt> {
        use rsi_agent_session_protocol::QueueMutation;
        let _admission = self.admit_mutation()?;
        let _activity = self.begin_activity()?;
        request
            .validate()
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        self.reconcile_fresh_read().await?;
        let (execution, _publications) = match &request.mutation {
            QueueMutation::Withdraw => (None, Vec::new()),
            // Resolve retries before reconnecting or reading media.
            _ if self
                .turns
                .queue_mutation_status(self.session_id(), &request.operation_id)
                .await
                .map_err(map_turn_error)?
                .is_some() =>
            {
                (None, Vec::new())
            }
            QueueMutation::Replace { content, .. } => {
                let header = self.header_snapshot().await?;
                self.verify_message_content(content, &header).await?
            }
            QueueMutation::ConvertToSteer { .. } => (
                self.prepare_workspace(self.header_snapshot().await?.as_ref())
                    .await?,
                Vec::new(),
            ),
        };
        let pending = match &request.mutation {
            QueueMutation::Replace { content, .. } => content
                .iter()
                .filter_map(|item| match item {
                    AgentMessageContent::Reference { reference } => {
                        Some(reference.snapshot.clone())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        let result = self
            .turns
            .mutate_queue(self.session_id(), request, execution)
            .await
            .map_err(map_turn_error);
        if result.is_ok()
            && let Some(owner) = &self.references
        {
            for snapshot in &pending {
                owner.release_pending(self.session_id(), snapshot);
            }
        }
        result
    }
    async fn queue_mutation_status(
        &self,
        operation: &rsi_agent_session_protocol::QueueOperationId,
    ) -> Result<Option<rsi_agent_session_protocol::QueueMutationReceipt>> {
        let _admission = self.admit()?;
        let _activity = self.begin_read()?;
        self.turns
            .queue_mutation_status(self.session_id(), operation)
            .await
            .map_err(map_turn_error)
    }
    async fn generate_image(&self, request: SubmitDirectImage) -> Result<TurnReceipt> {
        let _admission = self.admit_mutation()?;
        let _activity = self.begin_activity()?;
        self.image
            .describe(&request.model)
            .map_err(|error| map_ai_error(&error))?;
        let mut state = rsi_counters::observe!(Locking, self.state.lock().await);
        if matches!(&*state, HandleState::Attached(_)) {
            drop(state);
            let session = self.resume_for_input().await?;
            return self
                .turns
                .submit_image(SubmitImage {
                    session: Self::bind_submission(session, self.execution_lease()?)?,
                    turn_id: request.turn_id,
                    model: request.model,
                    request: request.request,
                })
                .await
                .map(TurnReceipt::from)
                .map_err(map_turn_error);
        }
        let HandleState::Fresh(draft) = &*state else {
            return Err(SessionError::NotFound("draft lease".into()));
        };
        let session = SubmitSession::Fresh(draft.freeze());
        let result = self
            .turns
            .submit_image(SubmitImage {
                session: Self::bind_submission(session, self.execution_lease()?)?,
                turn_id: request.turn_id,
                model: request.model,
                request: request.request,
            })
            .await;
        let enrollment = self
            .reconcile_fresh_submission(&mut state, result.is_ok())
            .await;
        let receipt = result.map(TurnReceipt::from).map_err(map_turn_error)?;
        enrollment?;
        Ok(receipt)
    }

    async fn wait_idle(&self) -> Result<()> {
        self.read_until_retired(async {
            let _admission = self.admit()?;
            if !self.reconcile_fresh_read().await?
                && self
                    .turns
                    .maintenance_cancellation(self.session_id())
                    .is_none()
            {
                return Ok(());
            }
            self.turns
                .wait_idle(self.session_id())
                .await
                .map_err(map_turn_error)
        })
        .await
    }

    async fn cancel(
        &self,
        target: CancelTarget,
        reason: Option<CancelReason>,
    ) -> Result<CancelResult> {
        let _admission = self.admit_mutation()?;
        let _activity = self.begin_activity()?;
        if let CancelTarget::Session { .. } | CancelTarget::Inbox = &target {
            let keep_inbox = matches!(target, CancelTarget::Session { keep_inbox: true });
            let mut state = self.reconciled_state().await?;
            if let HandleState::Fresh(draft) = &mut *state {
                if let Some(reason) = &reason {
                    reason
                        .validate()
                        .map_err(|error| SessionError::Invalid(error.to_string()))?;
                }
                let stopped = if matches!(target, CancelTarget::Session { .. })
                    && let Some(signal) = self.turns.maintenance_cancellation(self.session_id())
                    && self.credential_is_host_owner()?
                {
                    let active = !signal.is_cancelled();
                    signal.cancel();
                    active
                } else {
                    false
                };
                let cleared = !keep_inbox
                    && draft
                        .clear_command_inputs()
                        .map_err(|error| SessionError::Invalid(error.to_string()))?;
                drop(state);
                if cleared {
                    self.projection_changed();
                }
                return Ok(CancelResult {
                    accepted: cleared || stopped,
                    already_terminal: false,
                });
            }
        }
        self.require_host_owner()?;
        self.turns
            .cancel_target(self.session_id(), target, reason)
            .await
            .map_err(map_turn_error)
    }

    async fn export(
        &self,
        options: rsi_session_protocol::export::ExportOptions,
    ) -> Result<rsi_session_protocol::export::ExportStream> {
        let (read, _admission) = self.begin_stream()?;
        let _draft = self.begin_draft_activity()?;
        let session = {
            let state = self.reconciled_state().await?;
            self.lifecycle.check()?;
            let header = Arc::clone(state.header()?);
            if matches!(&*state, HandleState::Fresh(_)) {
                rsi_session_export::ExportSession::Draft(header)
            } else {
                rsi_session_export::ExportSession::Published(header)
            }
        };
        rsi_counters::observe!(Budgets);
        let permit = self
            .export_workers
            .clone()
            .try_acquire_owned()
            .map_err(|_| SessionError::Capacity)?;
        let mut source = rsi_session_export::export(
            self.store.clone(),
            session,
            options,
            self.projection_stopped.clone(),
            self.context_budget.clone(),
        )
        .await?;
        Ok(self.guard_stream(read, async_stream::try_stream! {
            let _permit = permit;
            while let Some(item) = futures_util::StreamExt::next(&mut source).await { yield item?; }
        }))
    }

    async fn inherited_history(
        &self,
        cursor: rsi_session_protocol::InheritedCursor,
    ) -> Result<rsi_session_protocol::InheritedPage> {
        self.read_until_retired(async {
            let _admission = self.admit()?;
            let header = self.header_snapshot().await?;
            inherited::read(self.store.as_ref(), &header, cursor).await
        })
        .await
    }

    async fn recorded_tool(
        &self,
        request: rsi_session_protocol::RecordedToolRead,
    ) -> Result<rsi_session_protocol::RecordedToolResult> {
        self.read_until_retired(async {
            let _admission = self.admit()?;
            let _activity = self.begin_read()?;
            recorded_tool::read(self.store.as_ref(), self.session_id(), request).await
        })
        .await
    }

    async fn history_before(
        &self,
        exclusive_before_seq: Option<u64>,
        limit: usize,
    ) -> Result<SessionHistoryPage> {
        self.read_until_retired(async {
            let _admission = self.admit()?;
            if limit == 0 || limit > MAXIMUM_FACTS_PER_READ {
                return Err(SessionError::Invalid(format!(
                    "history limit must be within 1..={MAXIMUM_FACTS_PER_READ}"
                )));
            }
            if !self.reconcile_fresh_read().await? {
                return Ok(SessionHistoryPage {
                    durable_control_seq: 0,
                    before_seq: 1,
                    facts: Vec::new(),
                    durable_seq: 0,
                    has_more: false,
                });
            }
            let mut page = self
                .store
                .read_facts_before(
                    self.session_id(),
                    exclusive_before_seq.unwrap_or(0),
                    limit,
                    rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
                )
                .await
                .map_err(map_store_error)?;
            if !self.credential_is_host_owner()? {
                for fact in &mut page.facts {
                    if let Some(redacted) = fact
                        .without_failure_detail()
                        .map_err(|error| SessionError::Invalid(error.to_string()))?
                    {
                        *fact = redacted;
                    }
                }
            }
            Ok(page)
        })
        .await
    }

    async fn turn_outline(
        &self,
        number: std::num::NonZeroU64,
    ) -> Result<rsi_session_protocol::TurnOutlineEntry> {
        let _operation = self.admit()?;
        self.read_until_retired(async {
            if !self.reconcile_fresh_read().await? {
                return Err(SessionError::Invalid("Turn number exceeds history".into()));
            }
            self.store
                .read_turn_excerpt(self.session_id(), number)
                .await
                .map(|excerpt| rsi_session_protocol::TurnOutlineEntry::project(number, &excerpt))
                .map_err(map_store_error)
        })
        .await
    }

    async fn conversation_history_before(
        &self,
        exclusive_before_seq: Option<u64>,
        limit: usize,
    ) -> Result<Arc<rsi_session_protocol::ConversationHistoryPage>> {
        self.read_until_retired(async {
            let _admission = self.admit()?;
            if limit == 0 || limit > MAXIMUM_FACTS_PER_READ {
                return Err(SessionError::Invalid(format!(
                    "history limit must be within 1..={MAXIMUM_FACTS_PER_READ}"
                )));
            }
            let (published, is_root) = {
                let state = self.reconciled_state().await?;
                (
                    matches!(&*state, HandleState::Attached(_)),
                    state.header()?.execution_owner().is_none(),
                )
            };
            if !published {
                return Ok(Arc::new(rsi_session_protocol::ConversationHistoryPage {
                    reviews: Vec::new(),
                    earlier_turns: 0,
                    is_root,
                    durable_control_seq: 0,
                    before_seq: 1,
                    durable_seq: 0,
                    next_before_seq: None,
                    pending: Vec::new(),
                    inbox_paused: false,
                    running: false,
                    last_terminal_turn: None,
                    turn_usage: std::collections::BTreeMap::new(),
                    model_requests: Vec::new(),
                    last_settled_seq: None,
                    unmatched_tool_intents: Vec::new(),
                    entries: Vec::new(),
                }));
            }
            let reader = if self.credential_is_host_owner()? {
                ConversationReader::HostOwner
            } else {
                ConversationReader::Other
            };
            if exclusive_before_seq.is_none() {
                let watermarks = self
                    .store
                    .read_watermarks(self.session_id())
                    .await
                    .map_err(map_store_error)?;
                if let Some(cached) = self
                    .conversation_tails
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(
                        self.session_id(),
                        limit,
                        reader,
                        watermarks.durable_fact_seq,
                        watermarks.durable_control_seq,
                    )
                {
                    return Ok(cached);
                }
            }
            let window = self
                .store
                .read_conversation_facts_before(
                    self.session_id(),
                    exclusive_before_seq.unwrap_or(0),
                    limit,
                    rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
                )
                .await
                .map_err(map_store_error)?;
            let projected = Arc::new(rsi_session_protocol::project_conversation_window(
                window, is_root, reader,
            ));
            if exclusive_before_seq.is_none() {
                self.conversation_tails
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(
                        self.session_id().clone(),
                        limit,
                        reader,
                        Arc::clone(&projected),
                    );
            }
            Ok(projected)
        })
        .await
    }

    async fn observe_models(&self) -> Result<rsi_session_protocol::ModelLiveStream> {
        use futures_util::StreamExt as _;
        let (read, _admission) = self.begin_stream()?;
        let source = self
            .turns
            .observe_models(self.session_id())
            .await
            .map_err(map_turn_error)?;
        Ok(self.guard_stream(read, source.map(|item| item.map_err(map_turn_error))))
    }

    async fn observe(&self, cursor: ObservationCursor) -> Result<SessionObservationStream> {
        use futures_util::StreamExt as _;
        let (read, _admission) = self.begin_stream()?;
        let _draft = self.begin_draft_activity()?;
        let owner = self.credential_is_host_owner()?;
        let mut publication = self.projection_changes.subscribe();
        if !self.reconcile_fresh_read().await? {
            if cursor.control_seq != 0 || cursor.fact_seq != 0 {
                return Err(SessionError::Invalid(
                    "draft observation requires cursor zero".into(),
                ));
            }
            let published = self.published.clone();
            let lease = self
                .lease
                .clone()
                .ok_or_else(|| SessionError::NotFound("draft lease".into()))?;
            let turns = self.turns.clone();
            let session = self.session_id().clone();
            return Ok(self.guard_stream(read, async_stream::try_stream!{
                loop {
                    if begin_draft_activity(&published,||lease.inspect())?.is_none(){break;}
                    publication.changed().await.map_err(|_|SessionError::ShuttingDown)?;
                }
                let mut source=turns.observe_session(&session,cursor).await.map_err(map_turn_error)?;
                while let Some(item)=source.next().await {yield item.and_then(|event|event.for_reader(owner)).map_err(map_turn_error)?;}
            }));
        }
        let source = self
            .turns
            .observe_session(self.session_id(), cursor)
            .await
            .map_err(map_turn_error)?;
        Ok(self.guard_stream(
            read,
            source.map(move |item| {
                item.and_then(|event| event.for_reader(owner))
                    .map_err(map_turn_error)
            }),
        ))
    }

    async fn observe_draft(&self) -> Result<rsi_session_protocol::DraftRevisionStream> {
        let (read, _admission) = self.begin_stream()?;
        let mut changes = self.projection_changes.subscribe();
        let published = self.published.clone();
        let lease = self.lease.clone();
        let inspect = || {
            lease
                .as_ref()
                .ok_or_else(|| SessionError::NotFound("draft lease".into()))?
                .inspect()
        };
        {
            let _activity = begin_draft_activity(&published, inspect)?;
            self.reconcile_fresh_read().await?;
        }
        let state = self.state.clone();
        Ok(self.guard_stream(read, async_stream::try_stream! {
            let mut previous = None;
            loop {
                // Mark before reading: a mutation racing the read remains observable.
                changes.borrow_and_update();
                let revision = {
                  let _activity = begin_draft_activity(&published, || lease.as_ref().ok_or_else(|| SessionError::NotFound("draft lease".into()))?.inspect())?;
                  let state = rsi_counters::observe!(Locking, state.lock().await);
                  match &*state {
                    HandleState::Fresh(draft) => {
                        let rsi_agent_session_protocol::CommandRevision::Draft { revision } = draft.revision()
                            else { unreachable!("draft revision") };
                        Some(revision)
                    }
                    HandleState::Attached(_) => None,
                    HandleState::Expired => Err(SessionError::NotFound("draft lease".into()))?,
                  }
                };
                if previous != Some(revision) {
                    previous = Some(revision);
                    yield revision;
                }
                if revision.is_none() { break; }
                changes.changed().await.map_err(|_| SessionError::ShuttingDown)?;
            }
        }))
    }

    fn is_shared_blank(&self) -> bool {
        self.lease.as_ref().is_some_and(|lease| lease.shared)
    }
    fn retain_draft(&self) -> Result<Option<Box<dyn rsi_session_protocol::DraftOwner>>> {
        let _admission = self.admit()?;
        self.lifecycle.check()?;
        begin_draft_activity(&self.published, || {
            self.lease
                .as_ref()
                .ok_or_else(|| SessionError::NotFound("draft lease".into()))?
                .retain()
        })
        .map(|owner| {
            owner.map(|owner| Box::new(owner) as Box<dyn rsi_session_protocol::DraftOwner>)
        })
    }

    async fn model_selection(&self) -> Result<rsi_session_protocol::SessionModelView> {
        self.read_until_retired(async {
            let _admission = self.admit()?;
            Ok(self.current_model_read().await?.0)
        })
        .await
    }
    async fn metrics(&self) -> Result<rsi_session_protocol::MetricsRead> {
        use rsi_session_protocol::{MetricsRead, ModelAvailability};
        self.read_until_retired(async {
            let _admission = self.admit()?;
            let (model, durable) = self.current_model_read().await?;
            let current_model = model.current_model;
            let Some((header, watermark)) = durable else {
                return Ok(MetricsRead {
                    current_model,
                    session_id: self.session_id.clone(),
                    watermark: 0,
                    complete: true,
                    summary: rsi_conversation::SessionMetrics::default(),
                });
            };
            let mut progress = tokio::select! {
                biased;
                () = self.projection_stopped.cancelled() => return Err(SessionError::ShuttingDown),
                result = self.metrics.read(self.store.as_ref(), &header, watermark) => result?,
            };
            if let Some(context) = &progress.summary.last_context
                && !matches!(&current_model.availability, ModelAvailability::Available {description} if context.description() == description) {
                progress.summary.last_context = None;
            }
            Ok(MetricsRead {
                current_model,
                session_id:self.session_id.clone(),
                watermark:progress.watermark,
                complete:progress.complete,
                summary:progress.summary,
            })
        }).await
    }

    async fn tree_metrics(&self, refresh: bool) -> Result<rsi_session_protocol::TreeMetricsRead> {
        self.read_until_retired(async {
            let _admission = self.admit()?;
            if !self.reconcile_fresh_read().await? {
                return Ok(rsi_session_protocol::TreeMetricsRead {
                    session_id: self.session_id.clone(),
                    membership_control_seq: 0,
                    membership_complete: true,
                    complete: true,
                    members: vec![rsi_session_protocol::TreeMetricsMember {
                        session_id: self.session_id.clone(),
                        watermark: Some(0),
                        through_seq: 0,
                        complete: true,
                    }],
                    totals: rsi_conversation::UsageTotals::default(),
                });
            }
            tokio::select! {biased;
                ()=self.projection_stopped.cancelled()=>Err(SessionError::ShuttingDown),
                result=self.metrics.tree(self.store.as_ref(),&self.session_id,refresh)=>result,
            }
        })
        .await
    }

    async fn team_tasks(
        &self,
        tasks: rsi_session_protocol::TeamTaskBatch,
    ) -> Result<Vec<Option<String>>> {
        self.read_until_retired(async {
            let _admission = self.admit()?;
            if !matches!(&*self.reconciled_state().await?,
                HandleState::Attached(header) if header.fork_origin().is_none()
            ) {
                return Ok(vec![None; tasks.keys().len()]);
            }
            let Some((_, view)) = self
                .turns
                .domain_state(self.session_id(), rsi_agent_team::DOMAIN)
                .await
                .map_err(map_turn_error)?
            else {
                return Ok(vec![None; tasks.keys().len()]);
            };
            let keys = tasks
                .keys()
                .iter()
                .map(|key| (key.id.get(), key.revision.get()));
            let rows = rsi_agent_team::task_descriptions(&view, keys)
                .map_err(|e| SessionError::Backend(e.to_string()))?;
            Ok(team::page(rows))
        })
        .await
    }

    async fn agent_subtree(&self) -> Result<rsi_agent_store_protocol::StoreAgentSubtreeSnapshot> {
        let _admission = self.admit()?;
        let _activity = self.begin_read()?;
        self.store
            .read_agent_subtree_snapshot(self.session_id())
            .await
            .map_err(map_store_error)
    }

    async fn inspect(&self) -> Result<rsi_agent_store_protocol::StoreSessionInspection> {
        let _admission = self.admit()?;
        let _activity = self.begin_read()?;
        self.store
            .inspect_session(self.session_id())
            .await
            .map_err(map_store_error)
    }

    async fn hold_interaction(
        &self,
        request: rsi_session_protocol::HoldInteraction,
    ) -> Result<bool> {
        let _admission = self.admit_mutation()?;
        let _activity = self.begin_activity()?;
        match request {
            rsi_session_protocol::HoldInteraction::Question { id } => self
                .questions
                .as_ref()
                .ok_or_else(|| {
                    SessionError::Invalid("human questions are unavailable in this Host".into())
                })?
                .hold(self.session_id().as_str(), &id)
                .await
                .map_err(map_question_error),
            rsi_session_protocol::HoldInteraction::Approval { owner, id } => {
                self.require_approval_owner(&owner).await?;
                self.approvals.hold(&owner, &id).await
            }
        }
    }

    async fn pending_questions(&self) -> Result<Vec<rsi_session_protocol::PendingQuestion>> {
        let _admission = self.admit()?;
        let _activity = self.begin_read()?;
        let Some(questions) = &self.questions else {
            return Ok(Vec::new());
        };
        questions
            .pending(self.session_id().as_str())
            .await
            .map_err(map_question_error)
    }

    async fn answer_question(
        &self,
        id: &str,
        answer: rsi_user_questions_protocol::QuestionAnswer,
    ) -> Result<bool> {
        let _admission = self.admit_mutation()?;
        let _activity = self.begin_activity()?;
        let questions = self.questions.as_ref().ok_or_else(|| {
            SessionError::Invalid("human questions are unavailable in this Host".into())
        })?;
        questions
            .answer(self.session_id().as_str(), id, answer)
            .await
            .map_err(map_question_error)
    }

    async fn pending_approvals(&self) -> Result<Vec<rsi_session_protocol::PendingApproval>> {
        let _admission = self.admit()?;
        let _activity = self.begin_read()?;
        let sessions = self
            .turns
            .tree_sessions(self.session_id())
            .await
            .map_err(map_turn_error)?;
        let selected = rsi_session_protocol::ApprovalSessions::new(sessions)?;
        Ok(self
            .approvals
            .pending_for_sessions(&selected, None)
            .await?
            .0)
    }

    async fn answer_approval(
        &self,
        owner: &SessionId,
        approval_id: &str,
        decision: ApprovalDecision,
    ) -> Result<bool> {
        let _admission = self.admit_mutation()?;
        let _activity = self.begin_activity()?;
        self.require_approval_owner(owner).await?;
        self.approvals.answer(owner, approval_id, decision).await
    }

    async fn answer_response(&self, answer: rsi_session_protocol::ResponseAnswer) -> Result<bool> {
        self.require_host_owner()?;
        let _admission = self.admit_mutation()?;
        let _activity = self.begin_activity()?;
        self.approvals.answer_response(self.session_id(), answer)
    }

    async fn permission_catalog(&self) -> Result<rsi_session_protocol::PermissionCatalog> {
        use rsi_agent_session_protocol::SessionPermission;
        self.require_host_owner()?;
        let _admission = self.admit()?;
        let header = self.header_snapshot().await?;
        let context = self.plugin_context.as_ref();
        let enabled = context
            .and_then(rsi_meta::Context::lookup_local::<rsi_settings_protocol::SettingsContract>)
            .and_then(|settings| settings.scope("rsi.auto-review").ok())
            .and_then(|scope| scope.get().ok())
            .is_some_and(|setting| setting.value["enabled"] == true);
        let modes = ["read-only", "workspace-write", "auto", "danger-full-access"]
            .into_iter()
            .filter(|&name| name != "auto" || enabled)
            .map(|name| SessionPermission::standard(name).expect("built-in permission"))
            .filter(|mode| {
                SessionPermission::bounded_sandbox(&header, mode.sandbox) == mode.sandbox
            })
            .collect();
        let reviewer = if enabled
            && let Some(support) = context.and_then(
                rsi_meta::Context::lookup_local::<rsi_agent_turn_protocol::ModelSupportContract>,
            ) {
            let primary = self
                .current_model_read()
                .await?
                .0
                .current_model
                .selection
                .model;
            support
                .reviewer(&header, primary)
                .map(|route| route.selection.model)
        } else {
            None
        };
        Ok(rsi_session_protocol::PermissionCatalog { modes, reviewer })
    }

    async fn answer_and_remember(
        &self,
        answer: rsi_session_protocol::RememberApproval,
    ) -> Result<rsi_session_protocol::RememberApprovalResult> {
        use rsi_agent_session_protocol::CommandOutcome;
        use rsi_session_protocol::RememberApprovalResult as Outcome;

        self.require_host_owner()?;
        let _admission = self.admit_mutation()?;
        let (_activity, draft) = self.begin_activity()?;
        if draft.is_some() && !self.reconcile_fresh_read().await? {
            return Ok(Outcome::Unavailable);
        }
        let (release, waiting) = tokio::sync::oneshot::channel();
        let Some(request) = self
            .approvals
            .answer_for_rule(self.session_id(), &answer, waiting)?
        else {
            return Ok(Outcome::Unavailable);
        };
        let Some(command) = interactions::rule_invocation(answer, &request) else {
            return Ok(Outcome::Failed);
        };
        drop(request);
        // The suspended Tool must not advance its own control cursor before
        // this CAS. Cancellation or dropping this operation releases it too.
        let result = self.dispatch_durable_command(command).await;
        drop(release);
        Ok(match result.map(|receipt| receipt.outcome()) {
            Ok(CommandOutcome::Committed { control_seq }) => Outcome::Saved { control_seq },
            Err(SessionError::CommandRevisionConflict { .. }) => Outcome::Changed,
            Err(SessionError::CommandOutcomeUnknown { .. }) => Outcome::Unknown,
            _ => Outcome::Failed,
        })
    }

    async fn observe_interactions(&self) -> Result<rsi_session_protocol::InteractionStream> {
        let (read, _admission) = self.begin_stream()?;
        let _draft = self.begin_draft_activity()?;
        let header = self.header_snapshot().await?;
        let stream = interactions::observe(
            self.session_id().clone(),
            header
                .fork_origin()
                .map_or(self.session_id(), |origin| &origin.root_session_id)
                .clone(),
            self.turns.clone(),
            self.approvals.clone(),
            self.questions.clone(),
            self.interaction_retention.clone(),
            self.credential_is_host_owner()?,
        )
        .await?;
        Ok(self.guard_stream(read, stream))
    }
}

/// Resolves and validates one caller-owned workspace directory.
///
/// Remote adapters call this before transport so relative paths retain the
/// caller's working-directory meaning. The owning local adapter repeats the
/// check before constructing or using durable state.
pub async fn canonical_workspace_directory(path: &Path) -> Result<PathBuf> {
    let canonical = tokio::fs::canonicalize(path)
        .await
        .map_err(|error| SessionError::Invalid(format!("workspace: {error}")))?;
    let metadata = tokio::fs::symlink_metadata(&canonical)
        .await
        .map_err(|error| SessionError::Invalid(error.to_string()))?;
    if !metadata.is_dir() {
        return Err(SessionError::Invalid(
            "workspace path is not a directory".into(),
        ));
    }
    Ok(rsi_workspace_protocol::canonical_native_path(canonical))
}

fn now_ms() -> Result<u64> {
    let value = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| SessionError::Backend(error.to_string()))?;
    Ok(u64::try_from(value.as_millis()).unwrap_or(u64::MAX).max(1))
}

fn map_turn_error(error: TurnError) -> SessionError {
    match error {
        TurnError::Invalid(message) => SessionError::Invalid(message),
        TurnError::SessionNotFound(session) => SessionError::NotFound(session),
        TurnError::MessageNotFound { session, message } => {
            SessionError::NotFound(format!("{session}/{message}"))
        }
        TurnError::TurnNotFound { session, turn } => {
            SessionError::NotFound(format!("{session}/{turn}"))
        }
        TurnError::SubmissionConflict { session, turn } => SessionError::Conflict { session, turn },
        TurnError::MessageConflict { session, message } => {
            SessionError::MessageConflict { session, message }
        }
        TurnError::Capacity | TurnError::ObserverCapacity | TurnError::ProjectionCapacity => {
            SessionError::Capacity
        }
        TurnError::ExecutionUnavailable => {
            SessionError::Api(rsi_api_protocol::ApiError::Unavailable)
        }
        TurnError::ExecutionOutcomeUnknown => {
            SessionError::Api(rsi_api_protocol::ApiError::OutcomeUnknown)
        }
        TurnError::ShuttingDown => SessionError::ShuttingDown,
        TurnError::DomainRequestConflict { request_id } => {
            match rsi_agent_session_protocol::DomainRequestId::new(&request_id) {
                Ok(request_id) => SessionError::CommandConflict { request_id },
                Err(_) => SessionError::Backend(format!("domain request conflict: {request_id}")),
            }
        }
        TurnError::QueueOperationConflict => SessionError::QueueOperationConflict,
        other => SessionError::Backend(other.to_string()),
    }
}

async fn published_preset(
    store: &dyn SessionStore,
    header: &SessionHeader,
) -> Result<(
    rsi_agent_store_protocol::StoreDomainWatermarks,
    AgentPresetId,
)> {
    let (cut, generation) = store
        .read_executable_generation(header.session_id())
        .await
        .map_err(map_store_error)?;
    let preset_id = generation
        .as_ref()
        .and_then(|row| row.selection.preset())
        .unwrap_or_else(|| header.agent_preset_id())
        .clone();
    Ok((cut, preset_id))
}

fn map_store_error(error: StoreError) -> SessionError {
    match error {
        StoreError::ReadCapacity | StoreError::ValidationBusy => SessionError::Capacity,
        StoreError::Unsupported(_) => SessionError::Api(rsi_api_protocol::ApiError::Unavailable),
        StoreError::Invalid(message) => SessionError::Invalid(message),
        StoreError::NotFound(value) => SessionError::NotFound(value),
        StoreError::TurnNotFound { session, turn } => {
            SessionError::NotFound(format!("{session}/{turn}"))
        }
        other => SessionError::Backend(other.to_string()),
    }
}

fn map_ai_error(error: &rsi_ai_protocol::AiError) -> SessionError {
    SessionError::Invalid(error.to_string())
}

fn map_workspace_error(error: &rsi_workspace_protocol::WorkspaceError) -> SessionError {
    use rsi_workspace_protocol::WorkspaceError;
    match error {
        WorkspaceError::Api(error) => SessionError::Api(error.clone()),
        WorkspaceError::InvalidInput(_)
        | WorkspaceError::InstallationDirectory { .. }
        | WorkspaceError::Unknown(_) => SessionError::Invalid(error.to_string()),
        WorkspaceError::Capacity => SessionError::Capacity,
        WorkspaceError::ShuttingDown => SessionError::ShuttingDown,
        WorkspaceError::Storage(_) | WorkspaceError::Corrupt(_) => {
            SessionError::Backend(error.to_string())
        }
    }
}

fn map_media_error(error: &MediaError) -> SessionError {
    match error {
        MediaError::Api(error) => SessionError::Api(error.clone()),
        MediaError::Unsupported(_) => SessionError::Api(rsi_api_protocol::ApiError::Unavailable),
        MediaError::InvalidInput(_) | MediaError::Codec(_) => {
            SessionError::Invalid(error.to_string())
        }
        MediaError::AdmissionFull(_) => SessionError::Capacity,
        MediaError::NotFound(_) | MediaError::Corrupt(_) | MediaError::Io(_) => {
            SessionError::Backend(error.to_string())
        }
    }
}

#[cfg(test)]
mod media_error_tests {
    use super::*;

    #[test]
    fn unsupported_media_is_unavailability_without_backend_diagnostics() {
        assert_eq!(
            map_media_error(&MediaError::Unsupported("private backend detail".into())),
            SessionError::Api(rsi_api_protocol::ApiError::Unavailable)
        );
        assert!(matches!(
            map_media_error(&MediaError::InvalidInput("bad request".into())),
            SessionError::Invalid(_)
        ));
    }
}

#[cfg(test)]
mod store_error_tests {
    use super::*;

    #[test]
    fn unsupported_store_is_unavailability_without_backend_diagnostics() {
        assert_eq!(
            map_store_error(StoreError::ReadCapacity),
            SessionError::Capacity
        );
        assert_eq!(
            map_store_error(StoreError::ValidationBusy),
            SessionError::Capacity
        );
        assert_eq!(
            map_store_error(StoreError::Unsupported("private backend detail".into())),
            SessionError::Api(rsi_api_protocol::ApiError::Unavailable)
        );
        assert!(matches!(
            map_store_error(StoreError::Invalid("bad request".into())),
            SessionError::Invalid(_)
        ));
    }
}

fn begin_draft_activity<T>(
    published: &std::sync::atomic::AtomicBool,
    begin: impl FnOnce() -> Result<T>,
) -> Result<Option<T>> {
    if published.load(std::sync::atomic::Ordering::Acquire) {
        return Ok(None);
    }
    match begin() {
        Err(SessionError::NotFound(_)) if published.load(std::sync::atomic::Ordering::Acquire) => {
            Ok(None)
        }
        result => result.map(Some),
    }
}

fn map_question_error(error: rsi_user_questions_protocol::QuestionError) -> SessionError {
    use rsi_user_questions_protocol::QuestionError;
    match error {
        QuestionError::Cancelled => SessionError::ShuttingDown,
        QuestionError::Capacity => SessionError::Capacity,
        error @ (QuestionError::Invalid(_) | QuestionError::Conflict | QuestionError::TimedOut) => {
            SessionError::Invalid(error.to_string())
        }
    }
}

#[cfg(test)]
mod publication_admission_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    #[test]
    fn publication_between_check_and_lease_admission_preserves_durable_activity() {
        let published = AtomicBool::new(false);
        // finish_fresh publishes before retiring its lease. Force that exact
        // interleaving after the first read, without timing or a retry loop.
        let result = begin_draft_activity::<()>(&published, || {
            published.store(true, Ordering::Release);
            Err(SessionError::NotFound("retired draft lease".into()))
        });
        assert!(matches!(result, Ok(None)), "{result:?}");
    }
    #[test]
    fn expiry_and_shutdown_are_not_successful_publication() {
        let published = AtomicBool::new(false);
        assert!(matches!(
            begin_draft_activity::<()>(&published, || Err(SessionError::NotFound(
                "expired".into()
            ))),
            Err(SessionError::NotFound(_))
        ));
        assert!(matches!(
            begin_draft_activity::<()>(&published, || {
                published.store(true, Ordering::Release);
                Err(SessionError::ShuttingDown)
            }),
            Err(SessionError::ShuttingDown)
        ));
    }
}

mod evidence;
mod metrics;
mod model_selection;

#[derive(Debug)]
struct FixedComposition(rsi_agent_composition_protocol::AgentCompositionPin);
#[async_trait]
impl rsi_session_protocol::FrozenSessionOwner for LocalSessionService {
    async fn create_frozen(
        &self,
        header: SessionHeader,
        pin: rsi_agent_composition_protocol::AgentCompositionPin,
    ) -> Result<Arc<dyn SessionHandle>> {
        LocalSessionService::create_frozen(self, header, pin).await
    }
}
#[async_trait]
impl AgentComposition for FixedComposition {
    async fn default_preset_id(
        &self,
    ) -> rsi_agent_composition_protocol::Result<rsi_agent_session_protocol::AgentPresetId> {
        Ok(self.0.preset_id().clone())
    }
    async fn pin(
        &self,
        id: &rsi_agent_session_protocol::AgentPresetId,
        _seed: Option<&rsi_agent_composition_protocol::AgentGenerationSeed>,
    ) -> rsi_agent_composition_protocol::Result<rsi_agent_composition_protocol::AgentCompositionPin>
    {
        if id != self.0.preset_id() {
            return Err(
                rsi_agent_composition_protocol::AgentCompositionError::InvalidInput(
                    "frozen preset mismatch".into(),
                ),
            );
        }
        Ok(self.0.clone())
    }
}
