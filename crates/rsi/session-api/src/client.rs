use crate::wire::{self, Failure, HandleReply, HandleRequest, Operation};
use async_trait::async_trait;
use rsi_agent_session_protocol::{AgentMessage, CancelReason, MessageId, SessionHeader, SessionId};
use rsi_agent_store_protocol::{StoreAgentSubtreeSnapshot, StoreSessionInspection};
use rsi_agent_turn_protocol::{
    CancelResult, CancelTarget, MessageReceipt, ObservationCursor, ObservationRetention,
};
use rsi_api_protocol::{ApiClient, ApiError, OperationEffect, call_json};
use rsi_approval_protocol::ApprovalDecision;
use rsi_session_protocol::SessionObservationStream;
use rsi_session_protocol::{
    ConversationHistoryPage, CreateSession, InteractionRetention, InteractionStream,
    RecentSessionCursor, RecentSessionPage, SessionError, SessionHandle, SessionHistoryPage,
    SessionService, SubmitDirectImage, SubmitInput, TurnReceipt,
};
use rsi_session_protocol::{PendingApproval, PendingQuestion};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeSet,
    sync::{Arc, RwLock},
};

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;

mod commands;
mod draft;
mod preview;

#[derive(Debug)]
pub(super) struct State {
    resources: rsi_session_protocol::ResourceRetention,
    pub api: Arc<dyn ApiClient>,
    pub observations: ObservationRetention,
    pub interactions: InteractionRetention,
    pub projections: rsi_session_protocol::ProjectionRetention,
    pub jobs: rsi_session_protocol::JobsRetention,
    preview: preview::Budget,
}
/// Shared Session application proxy over one negotiated API generation.
#[derive(Clone, Debug)]
pub struct SessionClient {
    state: Arc<State>,
}
impl SessionClient {
    /// Creates the Session proxy independently of current route availability.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self::from_api(api)
    }
    /// Attaches only the supplied Session; each operation uses current Host admission.
    pub async fn attach_target(
        api: Arc<dyn ApiClient>,
        session: &SessionId,
    ) -> rsi_session_protocol::Result<Arc<dyn SessionHandle>> {
        Self::from_api(api).attach(session).await
    }
    fn from_api(api: Arc<dyn ApiClient>) -> Self {
        Self {
            state: Arc::new(State {
                resources: rsi_session_protocol::ResourceRetention::default(),
                api,
                observations: ObservationRetention::default(),
                interactions: InteractionRetention::default(),
                projections: rsi_session_protocol::ProjectionRetention::default(),
                jobs: rsi_session_protocol::JobsRetention::default(),
                preview: preview::Budget::default(),
            }),
        }
    }
    fn handle(
        &self,
        header: Arc<SessionHeader>,
        draft_revision: Option<u64>,
    ) -> Arc<dyn SessionHandle> {
        Arc::new(Handle {
            session: Arc::new(BoundSession {
                state: self.state.clone(),
                target: header.session_id().clone(),
            }),
            binding: RwLock::new(Binding {
                header,
                draft_revision,
            }),
        })
    }
}
fn validate_reference_page(
    operation: Operation,
    page: &rsi_agent_session_protocol::ReferenceTextPage,
    offset: usize,
    maximum: usize,
) -> rsi_session_protocol::Result<()> {
    rsi_counters::observe!(Verification);
    page.validate().map_err(|_| malformed(operation))?;
    let requested = offset.min(page.reference.metadata.text_bytes);
    if rsi_counters::observe!(Budgets, page.text.len() > maximum)
        || page.offset < requested
        || page.offset > requested.saturating_add(3)
        || (page.has_more && page.text.is_empty())
    {
        return Err(malformed(operation));
    }
    if page.offset < page.reference.preview.len() {
        let end = page.next_offset.min(page.reference.preview.len());
        if !page.reference.preview.is_char_boundary(page.offset)
            || !page.reference.preview.is_char_boundary(end)
            || page.text.as_bytes().get(..end - page.offset)
                != Some(&page.reference.preview.as_bytes()[page.offset..end])
        {
            return Err(malformed(operation));
        }
    }
    Ok(())
}
pub(super) fn malformed(operation: Operation) -> SessionError {
    SessionError::Api(if operation.spec().effect == OperationEffect::Mutation {
        ApiError::OutcomeUnknown
    } else {
        ApiError::Invalid("invalid remote Session response".into())
    })
}
pub(super) fn failure(
    operation: Operation,
    failure: Failure,
) -> rsi_session_protocol::Result<SessionError> {
    let valid = match &failure {
        Failure::MaintenanceOutcomeUnknown { kind, .. } => matches!(
            (operation, kind),
            (
                Operation::Purge,
                rsi_session_protocol::MaintenanceKind::Purge
            ) | (
                Operation::CasGc,
                rsi_session_protocol::MaintenanceKind::CasGc
            )
        ),
        Failure::Terminal { error } => {
            matches!(
                operation,
                Operation::Terminal
                    | Operation::TerminalShells
                    | Operation::TerminalOutput
                    | Operation::TerminalInput
            ) && error.validate().is_ok()
        }
        Failure::Invalid { message } => rsi_counters::observe!(Budgets, message.len() <= 4096),
        Failure::QueueOperationConflict { .. } | Failure::QueueOutcomeUnknown { .. } => {
            operation == Operation::MutateQueue
        }
        Failure::DraftConflict { .. } => matches!(
            operation,
            Operation::Create | Operation::WorkspaceConversation
        ),
        Failure::Conflict { .. } => operation == Operation::Image,
        Failure::MessageConflict { .. } | Failure::MessageOutcomeUnknown { .. } => {
            operation == Operation::Submit
        }
        Failure::CommandConflict { .. } => matches!(
            operation,
            Operation::SelectModel
                | Operation::ExecuteCommand
                | Operation::CommandStatus
                | Operation::GoalControl
                | Operation::AppendPluginRecords
        ),
        Failure::CommandOutcomeUnknown { .. } => matches!(
            operation,
            Operation::SelectModel | Operation::ExecuteCommand | Operation::GoalControl
        ),
        Failure::CommandRevisionConflict { expected, actual } => {
            matches!(
                operation,
                Operation::SelectModel
                    | Operation::ExecuteCommand
                    | Operation::SelectPreset
                    | Operation::SelectPublishedPreset
                    | Operation::PrepareApplicationCommands
                    | Operation::GoalControl
            ) && expected != actual
        }
        Failure::WorkflowUnavailable { .. } => matches!(
            operation,
            Operation::Create
                | Operation::WorkspaceConversation
                | Operation::SelectPreset
                | Operation::SelectPublishedPreset
                | Operation::Submit
                | Operation::Image
        ),
        Failure::WorkflowOutcomeUnknown { .. } => operation == Operation::CancelWorkflow,
        _ => true,
    };
    if valid {
        Ok(failure.into_error())
    } else {
        Err(malformed(operation))
    }
}
impl State {
    async fn maintenance<I: Serialize + Sync, O: DeserializeOwned>(
        &self,
        operation: Operation,
        operation_id: &rsi_agent_store_protocol::MaintenanceOperationId,
        input: &I,
    ) -> rsi_session_protocol::Result<O> {
        let result = self.call(operation, input).await;
        if matches!(&result, Err(SessionError::MaintenanceOutcomeUnknown { operation_id: received, .. }) if received != operation_id)
        {
            return Err(malformed(operation));
        }
        result
    }
    pub async fn call<I: Serialize + Sync, O: DeserializeOwned>(
        &self,
        operation: Operation,
        input: &I,
    ) -> rsi_session_protocol::Result<O> {
        match call_json::<_, O, Failure>(self.api.as_ref(), &operation.spec(), input)
            .await
            .map_err(SessionError::Api)?
        {
            Ok(value) => Ok(value),
            Err(error) => Err(failure(operation, error)?),
        }
    }
}
#[async_trait]
impl SessionService for SessionClient {
    async fn preview_cas_gc(
        &self,
        limit: usize,
    ) -> rsi_session_protocol::Result<Vec<rsi_agent_store_protocol::CasGcTarget>> {
        if !(1..=256).contains(&limit) {
            return Err(SessionError::Invalid(
                "CAS preview limit must be 1..=256".into(),
            ));
        }
        let result: Vec<rsi_agent_store_protocol::CasGcTarget> =
            self.state.call(Operation::CasGcPreview, &limit).await?;
        rsi_counters::observe!(Budgets);
        if result.len() > limit {
            return Err(malformed(Operation::CasGcPreview));
        }
        for target in &result {
            target
                .validate()
                .map_err(|_| malformed(Operation::CasGcPreview))?;
        }
        Ok(result)
    }
    async fn collect_cas(
        &self,
        request: rsi_agent_store_protocol::CasGcRequest,
    ) -> rsi_session_protocol::Result<rsi_agent_store_protocol::CasGcReceipt> {
        request
            .validate()
            .map_err(|e| SessionError::Invalid(e.to_string()))?;
        let result: rsi_agent_store_protocol::CasGcReceipt = self
            .state
            .maintenance(Operation::CasGc, &request.operation_id, &request)
            .await?;
        if result.operation_id != request.operation_id || result.target != request.target {
            return Err(malformed(Operation::CasGc));
        }
        Ok(result)
    }
    async fn cas_gc_status(
        &self,
        operation: &str,
    ) -> rsi_session_protocol::Result<Option<rsi_agent_store_protocol::CasGcReceipt>> {
        rsi_agent_store_protocol::MaintenanceOperationId::new(operation)
            .map_err(|e| SessionError::Invalid(e.to_string()))?;
        let result: Option<rsi_agent_store_protocol::CasGcReceipt> =
            self.state.call(Operation::CasGcStatus, &operation).await?;
        if let Some(receipt) = &result {
            rsi_counters::observe!(Verification);
            if receipt.operation_id.as_str() != operation {
                return Err(malformed(Operation::CasGcStatus));
            }
            receipt
                .validate()
                .map_err(|_| malformed(Operation::CasGcStatus))?;
        }
        Ok(result)
    }

    async fn preview_purge(
        &self,
        request: rsi_agent_store_protocol::PurgeRequest,
    ) -> rsi_session_protocol::Result<rsi_agent_store_protocol::PurgePreview> {
        request
            .validate()
            .map_err(|e| SessionError::Invalid(e.to_string()))?;
        let preview: rsi_agent_store_protocol::PurgePreview =
            self.state.call(Operation::PurgePreview, &request).await?;
        validate_purge_preview(Operation::PurgePreview, &request, &preview)?;
        Ok(preview)
    }
    async fn purge(
        &self,
        request: rsi_agent_store_protocol::PurgeRequest,
    ) -> rsi_session_protocol::Result<
        Result<rsi_session_protocol::SessionPurgeReceipt, rsi_agent_store_protocol::PurgePreview>,
    > {
        request
            .validate()
            .map_err(|e| SessionError::Invalid(e.to_string()))?;
        let result: Result<
            rsi_session_protocol::SessionPurgeReceipt,
            rsi_agent_store_protocol::PurgePreview,
        > = self
            .state
            .maintenance(Operation::Purge, &request.operation_id, &request)
            .await?;
        match &result {
            Ok(receipt)
                if rsi_counters::observe!(
                    Verification,
                    receipt.store.operation_id != request.operation_id
                ) =>
            {
                return Err(malformed(Operation::Purge));
            }
            Err(preview) => validate_purge_preview(Operation::Purge, &request, preview)?,
            _ => {}
        }
        Ok(result)
    }
    async fn purge_status(
        &self,
        operation_id: &str,
    ) -> rsi_session_protocol::Result<Option<rsi_session_protocol::SessionPurgeReceipt>> {
        rsi_agent_store_protocol::MaintenanceOperationId::new(operation_id)
            .map_err(|e| SessionError::Invalid(e.to_string()))?;
        let result: Option<rsi_session_protocol::SessionPurgeReceipt> = self
            .state
            .call(Operation::PurgeStatus, &operation_id)
            .await?;
        if result.as_ref().is_some_and(|receipt| {
            rsi_counters::observe!(
                Verification,
                receipt.store.operation_id.as_str() != operation_id
            )
        }) {
            return Err(malformed(Operation::PurgeStatus));
        }
        Ok(result)
    }

    async fn read_summary(
        &self,
        session_id: &SessionId,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionSummary> {
        let summary: rsi_session_protocol::SessionSummary = self
            .state
            .call(
                Operation::ReadSummary,
                &wire::Attach {
                    session_id: session_id.clone(),
                },
            )
            .await?;
        if summary.header.session_id() != session_id
            || summary.last_activity_ms < summary.header.created_at_ms()
        {
            return Err(malformed(Operation::ReadSummary));
        }
        Ok(summary)
    }
    async fn create(
        &self,
        request: CreateSession,
    ) -> rsi_session_protocol::Result<Arc<dyn SessionHandle>> {
        let result: rsi_session_protocol::Result<wire::Created> =
            self.state.call(Operation::Create, &request).await;
        if matches!(&result, Err(SessionError::DraftConflict { session }) if session != request.session_id.as_str())
        {
            return Err(malformed(Operation::Create));
        }
        let created = result?;
        if created.creation != request || created.draft.validate().is_err() {
            return Err(malformed(Operation::Create));
        }
        let header = created.draft.header;
        if header.session_id() != &request.session_id
            || header.execution_owner().is_some()
            || !match (&request.fork, header.history_origin()) {
                (None, None) => true,
                (Some(fork), Some(origin)) => {
                    origin.parent_session_id == fork.source_session_id
                        && origin.point == fork.point
                        && origin.requested_turns == fork.turns
                }
                _ => false,
            }
            || (created.draft.revision == 0
                && request
                    .agent_preset_id
                    .as_ref()
                    .is_some_and(|preset| header.agent_preset_id() != preset))
        {
            return Err(malformed(Operation::Create));
        }
        Ok(self.handle(header, Some(created.draft.revision)))
    }
    async fn chat_import_limits(
        &self,
    ) -> rsi_session_protocol::Result<Option<rsi_session_protocol::ChatImportLimits>> {
        self.state.call(Operation::ChatImportLimits, &()).await
    }
    async fn import_chat(
        &self,
        request: rsi_session_protocol::ChatImport,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::ChatImported> {
        self.state.call(Operation::ImportChat, &request).await
    }
    async fn open_workspace(
        &self,
        request: rsi_session_protocol::OpenWorkspaceConversation,
    ) -> rsi_session_protocol::Result<Arc<dyn SessionHandle>> {
        let header: Arc<SessionHeader> = self
            .state
            .call(Operation::WorkspaceConversation, &request)
            .await?;
        if header.history_origin().is_some()
            || header.execution_owner().is_some()
            || header.protection().is_some()
        {
            return Err(malformed(Operation::WorkspaceConversation));
        }
        Ok(self.handle(header, None))
    }
    async fn attach(
        &self,
        session_id: &SessionId,
    ) -> rsi_session_protocol::Result<Arc<dyn SessionHandle>> {
        let header: Arc<SessionHeader> = self
            .state
            .call(
                Operation::Attach,
                &wire::Attach {
                    session_id: session_id.clone(),
                },
            )
            .await?;
        if header.session_id() != session_id {
            return Err(malformed(Operation::Attach));
        }
        Ok(self.handle(header, None))
    }
    async fn list_recent(
        &self,
        after: Option<&RecentSessionCursor>,
        limit: usize,
    ) -> rsi_session_protocol::Result<RecentSessionPage> {
        rsi_agent_store_protocol::validate_session_read_limit(limit)
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        if let Some(cursor) = after {
            cursor.validate()?;
        }
        let page: RecentSessionPage = self
            .state
            .call(
                Operation::Recent,
                &wire::Recent {
                    after: after.cloned(),
                    limit,
                },
            )
            .await?;
        page.validate(after, limit.min(wire::RECENT_READ_LIMIT))
            .map_err(|_| malformed(Operation::Recent))?;
        Ok(page)
    }
    async fn observe_scheduled_tasks(
        &self,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::ScheduleCatalogStream> {
        super::client_stream::scheduled_tasks(&self.state).await
    }
    async fn scheduled_task_history(
        &self,
        task: rsi_session_protocol::ScheduledTaskId,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::ScheduledTaskHistory> {
        let history: rsi_session_protocol::ScheduledTaskHistory = self
            .state
            .call(Operation::ScheduledTaskHistory, &task)
            .await?;
        history
            .validate()
            .map_err(|_| malformed(Operation::ScheduledTaskHistory))?;
        Ok(history)
    }
    async fn delete_inactive_schedules(
        &self,
        groups: Vec<rsi_session_protocol::InactiveSchedules>,
    ) -> rsi_session_protocol::Result<usize> {
        self.state
            .call(Operation::DeleteInactiveSchedules, &groups)
            .await
    }
    async fn delete_scheduled_task(
        &self,
        task: rsi_session_protocol::ScheduledTaskId,
    ) -> rsi_session_protocol::Result<bool> {
        self.state.call(Operation::DeleteScheduledTask, &task).await
    }
    async fn run_scheduled_task(
        &self,
        task: rsi_session_protocol::ScheduledTaskId,
    ) -> rsi_session_protocol::Result<bool> {
        self.state.call(Operation::RunScheduledTask, &task).await
    }

    async fn scheduled_tasks(
        &self,
        after: Option<&RecentSessionCursor>,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::ScheduleCatalogPage> {
        if let Some(cursor) = after {
            cursor.validate()?;
        }
        let page: rsi_session_protocol::ScheduleCatalogPage =
            self.state.call(Operation::ScheduledTasks, &after).await?;
        page.validate(after)
            .map_err(|_| malformed(Operation::ScheduledTasks))?;
        Ok(page)
    }
}

#[derive(Debug)]
pub(super) struct Handle {
    pub(super) session: Arc<BoundSession>,
    binding: RwLock<Binding>,
}
#[derive(Debug)]
struct Binding {
    header: Arc<SessionHeader>,
    draft_revision: Option<u64>,
}
#[derive(Debug)]
pub(super) struct BoundSession {
    pub(super) state: Arc<State>,
    pub(super) target: SessionId,
}
impl wire::History {
    fn local(before: Option<u64>, limit: usize) -> rsi_session_protocol::Result<Self> {
        rsi_agent_store_protocol::validate_read_limit(limit)
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        Ok(Self {
            before,
            limit,
            include_inherited: false,
            include_coordinates: false,
        })
    }

    fn matches_cursor(&self, before: u64, durable: u64) -> bool {
        rsi_counters::observe!(Verification);
        // Unpublished drafts have a single empty window, including after a reset.
        let Some(end) = durable.checked_add(1) else {
            return false;
        };
        before <= end
            && before
                == match self.before {
                    Some(cursor) if cursor > 0 && durable > 0 => cursor,
                    _ => end,
                }
    }
}

impl Handle {
    fn cached_header(&self) -> Arc<SessionHeader> {
        rsi_counters::observe!(Locking);
        self.binding
            .read()
            .expect("Session binding poisoned")
            .header
            .clone()
    }
    async fn call<I: Serialize + Sync, O: DeserializeOwned>(
        &self,
        operation: Operation,
        input: &I,
    ) -> rsi_session_protocol::Result<O> {
        self.session.call(operation, input).await
    }
}
impl BoundSession {
    async fn call<I: Serialize + Sync, O: DeserializeOwned>(
        &self,
        operation: Operation,
        input: &I,
    ) -> rsi_session_protocol::Result<O> {
        let request = HandleRequest {
            target: &self.target,
            input,
        };
        let reply: HandleReply<O> = self.state.call(operation, &request).await?;
        if reply.target != self.target {
            return Err(malformed(operation));
        }
        Ok(reply.body)
    }
    async fn agent_subtree(&self) -> rsi_session_protocol::Result<StoreAgentSubtreeSnapshot> {
        let tree: StoreAgentSubtreeSnapshot = self.call(Operation::AgentSubtree, &()).await?;
        if tree.session.session_id != self.target || tree.validate().is_err() {
            return Err(malformed(Operation::AgentSubtree));
        }
        Ok(tree)
    }
    async fn inspect(&self) -> rsi_session_protocol::Result<StoreSessionInspection> {
        let inspection: StoreSessionInspection = self.call(Operation::Inspect, &()).await?;
        inspection
            .validate()
            .map_err(|_| malformed(Operation::Inspect))?;
        if inspection.header.session_id() != &self.target {
            return Err(malformed(Operation::Inspect));
        }
        Ok(inspection)
    }
    pub async fn verify_owners(
        &self,
        requests: &[PendingApproval],
        verified: &mut BTreeSet<String>,
    ) -> rsi_session_protocol::Result<()> {
        rsi_counters::observe!(Verification);
        if requests
            .iter()
            .any(|request| !verified.contains(request.request.subject.session_id()))
        {
            let tree = self.agent_subtree().await?;
            verified.insert(tree.session.session_id.to_string());
            verified.extend(
                tree.descendants
                    .into_iter()
                    .map(|entry| entry.status.session_id.to_string()),
            );
            if rsi_counters::observe!(
                Budgets,
                verified.len() > rsi_agent_session_protocol::MAXIMUM_DURABLE_AGENT_TREE_NODES
            ) || requests
                .iter()
                .any(|request| !verified.contains(request.request.subject.session_id()))
            {
                return Err(malformed(Operation::Approvals));
            }
        }
        Ok(())
    }
}
#[async_trait]
impl SessionHandle for Handle {
    async fn release_reference(
        &self,
        snapshot: rsi_agent_session_protocol::ReferenceSnapshotRef,
    ) -> rsi_session_protocol::Result<()> {
        snapshot
            .validate()
            .map_err(|e| SessionError::Invalid(e.to_string()))?;
        self.call(Operation::ReleaseReference, &snapshot).await
    }

    async fn terminal_catalog(
        &self,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::terminal::Catalog> {
        let catalog: rsi_session_protocol::terminal::Catalog =
            self.call(Operation::TerminalShells, &()).await?;
        catalog
            .validate()
            .map_err(|_| malformed(Operation::TerminalShells))?;
        Ok(catalog)
    }

    async fn terminal(
        &self,
        request: rsi_session_protocol::terminal::Request,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::terminal::Reply> {
        request.validate()?;
        if request.is_output() {
            let mut stream =
                std::pin::pin!(crate::client_stream::terminal_output(self, request).await?);
            return futures_util::StreamExt::next(&mut stream)
                .await
                .ok_or_else(|| malformed(Operation::TerminalOutput))?
                .map(rsi_session_protocol::terminal::Reply::Output);
        }
        let (operation, reply) = if request.is_input() {
            let operation = Operation::TerminalInput;
            let spec = operation.spec();
            let api = self.session.state.api.as_ref();
            let bytes = crate::terminal_input::encode(
                &api.input_budget(spec.class),
                &self.session.target,
                &request,
            )
            .map_err(SessionError::Api)?;
            let reply: HandleReply<_> = match rsi_api_protocol::call_with_bytes(api, &spec, bytes)
                .await
                .map_err(SessionError::Api)?
            {
                Ok(reply) => reply,
                Err(error) => return Err(failure(operation, error)?),
            };
            if reply.target != self.session.target {
                return Err(malformed(operation));
            }
            (operation, reply.body)
        } else {
            (
                Operation::Terminal,
                self.call(Operation::Terminal, &request).await?,
            )
        };
        request
            .validate_reply(&reply)
            .map_err(|_| malformed(operation))?;
        Ok(reply)
    }

    async fn observe_terminal_output(
        &self,
        request: rsi_session_protocol::terminal::Request,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::terminal::TerminalOutputStream> {
        request.validate()?;
        Ok(Box::pin(
            crate::client_stream::terminal_output(self, request).await?,
        ))
    }

    async fn capture_reference(
        &self,
        source: SessionId,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::FrozenReference> {
        let handle = &self.session;
        let reference: rsi_agent_session_protocol::FrozenReference = handle
            .call(
                Operation::CaptureReference,
                &wire::Attach {
                    session_id: source.clone(),
                },
            )
            .await?;
        reference
            .validate()
            .map_err(|_| malformed(Operation::CaptureReference))?;
        if reference
            .metadata
            .source
            .native()
            .is_none_or(|binding| binding.session_id != source)
            || !matches!(
                reference.metadata.capture,
                rsi_agent_session_protocol::ReferenceCapture::Suffix { .. }
            )
            || reference.metadata.target.session_id != handle.target
        {
            return Err(malformed(Operation::CaptureReference));
        }
        Ok(reference)
    }
    async fn preview_reference(
        &self,
        reference: rsi_agent_session_protocol::FrozenReference,
        offset: usize,
        maximum: usize,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::ReferenceTextPage> {
        reference
            .validate()
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        rsi_agent_session_protocol::validate_reference_page_bounds(offset, maximum)
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        let handle = &self.session;
        if reference.metadata.target.session_id != handle.target {
            return Err(SessionError::Invalid(
                "reference belongs to another target Session".into(),
            ));
        }
        let page: rsi_agent_session_protocol::ReferenceTextPage = handle
            .call(
                Operation::PreviewReference,
                &wire::ReferencePreview {
                    reference: reference.clone(),
                    offset,
                    maximum,
                },
            )
            .await?;
        validate_reference_page(Operation::PreviewReference, &page, offset, maximum)?;
        if page.recorded.is_some() || page.reference != reference {
            return Err(malformed(Operation::PreviewReference));
        }
        Ok(page)
    }
    async fn read_recorded_reference(
        &self,
        request: rsi_agent_session_protocol::ReferenceReadRequest,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::ReferenceTextPage> {
        let handle = &self.session;
        let header = self.cached_header();
        let parent = request
            .recorded_parent(&header)
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        let page: rsi_agent_session_protocol::ReferenceTextPage =
            handle.call(Operation::ReadReference, &request).await?;
        validate_reference_page(
            Operation::ReadReference,
            &page,
            request.offset,
            request.maximum,
        )?;
        if page.recorded.as_ref() != Some(&request)
            || parent.is_some_and(|digest| {
                rsi_counters::observe!(
                    Verification,
                    page.reference.metadata.target.header_sha256 != digest
                )
            })
        {
            return Err(malformed(Operation::ReadReference));
        }
        Ok(page)
    }
    async fn read_resource(
        &self,
        request: rsi_agent_session_protocol::SessionResourceRequest,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::ResourceSnapshot> {
        request
            .validate()
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        let handle = &self.session;
        let reservation = handle.state.resources.reserve()?;
        let response: rsi_agent_session_protocol::SessionResourceResponse =
            handle.call(Operation::Resource, &request).await?;
        if response.session_id != handle.target || response.request != request {
            return Err(malformed(Operation::Resource));
        }
        reservation.retain(response)
    }
    async fn observe_background_jobs(
        &self,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::BackgroundJobsStream> {
        let view = rsi_session_protocol::SurfaceView::attached(
            rsi_agent_turn_protocol::ObservationCursor::default(),
        )
        .one(rsi_session_protocol::SurfaceSource::BackgroundJobs);
        let mut surface = crate::surface::open(self, view).await?;
        Ok(Box::pin(async_stream::try_stream! {
            while let Some(update) = futures_util::StreamExt::next(&mut surface).await {
                match update? {
                    rsi_session_protocol::SurfaceUpdate::BackgroundJobs(rows) => yield rows,
                    rsi_session_protocol::SurfaceUpdate::Stopped(_, error) => Err(error)?,
                    _ => Err(malformed(Operation::SurfaceObserve))?,
                }
            }
        }))
    }
    async fn is_host_owner(&self) -> rsi_session_protocol::Result<bool> {
        self.call(Operation::IsHostOwner, &()).await
    }
    async fn observe_background_output(
        &self,
        job: rsi_session_protocol::BackgroundJobId,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::BackgroundOutputStream> {
        crate::client_stream::background_output(self, &job).await
    }
    async fn stop_background_job(
        &self,
        job: rsi_session_protocol::BackgroundJobId,
    ) -> rsi_session_protocol::Result<()> {
        self.call(Operation::StopBackgroundJob, &job).await
    }
    async fn peek_job(
        &self,
        request: rsi_agent_turn_protocol::JobPreviewRequest,
    ) -> rsi_session_protocol::Result<rsi_agent_turn_protocol::JobPreviewPage> {
        request
            .validate()
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        let handle = &self.session;
        let _permit = handle.state.preview.reserve(web_time::Instant::now())?;
        let page: rsi_agent_turn_protocol::JobPreviewPage =
            handle.call(Operation::PeekJob, &request).await?;
        page.validate_for(&handle.target, &request)
            .map_err(|_| malformed(Operation::PeekJob))?;
        Ok(page)
    }
    async fn evidence(
        &self,
        request: rsi_session_protocol::EvidenceRead,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::EvidencePage> {
        request.validate()?;
        let response: rsi_session_protocol::EvidencePage =
            self.call(Operation::Evidence, &request).await?;
        response
            .validate(&request)
            .map_err(|_| malformed(Operation::Evidence))?;
        Ok(response)
    }
    async fn read_jobs(
        &self,
        request: rsi_agent_turn_protocol::TurnJobsRequest,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::JobsSnapshot> {
        request
            .validate()
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        let handle = &self.session;
        let reservation = handle.state.jobs.reserve_decode()?;
        let page: rsi_agent_turn_protocol::TurnJobsPage =
            handle.call(Operation::Jobs, &request).await?;
        page.validate_for(&handle.target, &request)
            .map_err(|_| malformed(Operation::Jobs))?;
        reservation.retain(page)
    }
    async fn control_goal(
        &self,
        request: rsi_goal::GoalControl,
    ) -> rsi_session_protocol::Result<rsi_goal::GoalControlReceipt> {
        self.control_checked_goal(request).await
    }
    async fn goal_status(&self) -> rsi_session_protocol::Result<rsi_goal::GoalLiveState> {
        let state: rsi_goal::GoalLiveState = self.call(Operation::GoalStatus, &()).await?;
        state
            .validate()
            .map_err(|_| malformed(Operation::GoalStatus))?;
        Ok(state)
    }
    async fn export(
        &self,
        options: rsi_session_protocol::export::ExportOptions,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::export::ExportStream> {
        crate::client_stream::export(self, options).await
    }
    async fn observe_goal(&self) -> rsi_session_protocol::Result<rsi_session_protocol::GoalStream> {
        crate::client_stream::goal(self).await
    }
    async fn observe_projections(
        &self,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::ProjectionStream> {
        crate::client_stream::projections(self).await
    }
    async fn draft_snapshot(
        &self,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionDraftView> {
        self.checked_draft_snapshot().await
    }
    async fn observe_draft(
        &self,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::DraftRevisionStream> {
        crate::client_stream::draft(self).await
    }
    async fn select_preset(
        &self,
        request: rsi_session_protocol::SelectDraftPreset,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionDraftView> {
        self.select_checked_preset(request).await
    }
    async fn preset_view(
        &self,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionPresetView> {
        self.call(Operation::PresetView, &()).await
    }
    async fn select_published_preset(
        &self,
        request: rsi_session_protocol::SelectPublishedPreset,
    ) -> rsi_session_protocol::Result<u64> {
        let seq = self
            .call(Operation::SelectPublishedPreset, &request)
            .await?;
        if seq != request.control_seq && request.control_seq.checked_add(1) != Some(seq) {
            return Err(malformed(Operation::SelectPublishedPreset));
        }
        Ok(seq)
    }
    async fn discard_draft_inputs(
        &self,
        request: rsi_session_protocol::DiscardDraftInputs,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionDraftView> {
        self.discard_checked_inputs(request).await
    }

    async fn commands(
        &self,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::SessionCommandsView> {
        self.call(Operation::Commands, &()).await
    }
    async fn prepare_application_commands(
        &self,
        expected_draft_revision: Option<u64>,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::CommandRevision> {
        let revision = self
            .call(
                Operation::PrepareApplicationCommands,
                &expected_draft_revision,
            )
            .await?;
        match revision {
            rsi_agent_session_protocol::CommandRevision::Durable { .. } => Ok(revision),
            rsi_agent_session_protocol::CommandRevision::Draft { .. } => {
                Err(malformed(Operation::PrepareApplicationCommands))
            }
        }
    }
    async fn message_feedback(
        &self,
        message: std::num::NonZeroU64,
    ) -> rsi_session_protocol::Result<Option<rsi_agent_session_protocol::SavedMessageFeedback>>
    {
        self.call(Operation::MessageFeedback, &message).await
    }
    async fn change_message_feedback(
        &self,
        change: rsi_agent_session_protocol::MessageFeedbackChange,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::MessageFeedbackOutcome> {
        self.call(Operation::ChangeMessageFeedback, &change).await
    }
    async fn plugin_records(
        &self,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::PluginRecordsView> {
        let view: rsi_agent_session_protocol::PluginRecordsView =
            self.call(Operation::PluginRecords, &()).await?;
        view.validate()
            .map_err(|_| malformed(Operation::PluginRecords))?;
        Ok(view)
    }
    async fn read_plugin_record_segment(
        &self,
        request: rsi_agent_session_protocol::PluginRecordSegmentRequest,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::PluginRecordSegmentPage> {
        let page: rsi_agent_session_protocol::PluginRecordSegmentPage =
            self.call(Operation::PluginRecordSegment, &request).await?;
        page.validate_for(&request)
            .map_err(|_| malformed(Operation::PluginRecordSegment))?;
        Ok(page)
    }
    async fn append_plugin_records(
        &self,
        request: rsi_agent_session_protocol::AppendPluginRecordsRequest,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::PluginRecordsAppendOutcome> {
        request
            .validate()
            .map_err(|error| rsi_session_protocol::SessionError::Invalid(error.to_string()))?;
        let expected_id = request.request_id.clone();
        let outcome: rsi_agent_session_protocol::PluginRecordsAppendOutcome =
            match self.call(Operation::AppendPluginRecords, &request).await {
                Ok(outcome) => outcome,
                Err(SessionError::CommandConflict { request_id }) if request_id != expected_id => {
                    return Err(malformed(Operation::AppendPluginRecords));
                }
                Err(error) => return Err(error),
            };
        outcome
            .validate()
            .map_err(|_| malformed(Operation::AppendPluginRecords))?;
        Ok(outcome)
    }
    async fn compact_status(
        &self,
        command: rsi_agent_session_protocol::DomainRequestId,
    ) -> rsi_session_protocol::Result<Option<rsi_agent_turn_protocol::CompactionOutcome>> {
        self.call(Operation::CompactStatus, &command).await
    }
    async fn compact(
        &self,
        command: rsi_agent_session_protocol::DomainRequestId,
    ) -> rsi_session_protocol::Result<rsi_agent_turn_protocol::CompactionOutcome> {
        self.call(Operation::Compact, &command).await
    }
    async fn execute_command(
        &self,
        invocation: rsi_agent_session_protocol::SessionCommandInvocation,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::SessionCommandReceipt> {
        self.execute_checked_command(&invocation, Operation::ExecuteCommand, &invocation)
            .await
    }
    async fn model_selection(
        &self,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionModelView> {
        let view: rsi_session_protocol::SessionModelView =
            self.call(Operation::ModelSelection, &()).await?;
        view.current_model
            .validate()
            .map_err(|_| malformed(Operation::ModelSelection))?;
        Ok(view)
    }
    async fn select_model(
        &self,
        request: rsi_session_protocol::SelectSessionModel,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::SessionCommandReceipt> {
        self.execute_checked_command(&request.invocation()?, Operation::SelectModel, &request)
            .await
    }
    async fn command_status(
        &self,
        request_id: &rsi_agent_session_protocol::DomainRequestId,
    ) -> rsi_session_protocol::Result<Option<rsi_agent_session_protocol::SessionCommandReceipt>>
    {
        self.checked_command_status(request_id).await
    }
    async fn header(&self) -> rsi_session_protocol::Result<Arc<SessionHeader>> {
        Ok(self.cached_header())
    }
    async fn read_message(
        &self,
        message_id: &MessageId,
        accepted_control_seq: u64,
    ) -> rsi_session_protocol::Result<AgentMessage> {
        if accepted_control_seq == 0 {
            return Err(SessionError::Invalid(
                "acceptance cursor must be positive".into(),
            ));
        }
        let reply: wire::MessageReadReply = self
            .call(
                Operation::ReadMessage,
                &wire::MessageRead {
                    message_id: message_id.clone(),
                    accepted_control_seq,
                },
            )
            .await?;
        if reply.accepted_control_seq != accepted_control_seq
            || reply.message.message_id != *message_id
            || reply.message.validate().is_err()
        {
            return Err(malformed(Operation::ReadMessage));
        }
        Ok(reply.message)
    }
    async fn submit(&self, request: SubmitInput) -> rsi_session_protocol::Result<MessageReceipt> {
        let result = self.call(Operation::Submit, &request).await;
        match result {
            Ok(receipt) => self.receipt(receipt, &request.message_id, Operation::Submit),
            Err(SessionError::Api(ApiError::OutcomeUnknown)) => {
                Err(SessionError::MessageOutcomeUnknown {
                    session: self.session.target.to_string(),
                    message: request.message_id.to_string(),
                })
            }
            Err(
                error @ (SessionError::MessageConflict { .. }
                | SessionError::MessageOutcomeUnknown { .. }),
            ) => {
                let (SessionError::MessageConflict { session, message }
                | SessionError::MessageOutcomeUnknown { session, message }) = &error
                else {
                    unreachable!()
                };
                if session != self.session.target.as_str() || message != request.message_id.as_str()
                {
                    return Err(SessionError::MessageOutcomeUnknown {
                        session: self.session.target.to_string(),
                        message: request.message_id.to_string(),
                    });
                }
                Err(error)
            }
            Err(error) => Err(error),
        }
    }
    async fn message_status(
        &self,
        message_id: &MessageId,
    ) -> rsi_session_protocol::Result<MessageReceipt> {
        self.receipt(
            self.call(Operation::MessageStatus, message_id).await?,
            message_id,
            Operation::MessageStatus,
        )
    }
    async fn mutate_queue(
        &self,
        request: rsi_agent_session_protocol::QueueMutationRequest,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::QueueMutationReceipt> {
        request
            .validate()
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        let unknown = || SessionError::QueueOutcomeUnknown {
            operation_id: request.operation_id.clone(),
        };
        let result: rsi_session_protocol::Result<rsi_agent_session_protocol::QueueMutationReceipt> =
            self.call(Operation::MutateQueue, &request).await;
        let receipt = match result {
            Ok(receipt) => receipt,
            Err(
                SessionError::Api(ApiError::OutcomeUnknown)
                | SessionError::QueueOutcomeUnknown { .. },
            ) => return Err(unknown()),
            Err(error) => return Err(error),
        };
        if receipt.validate_for(&request).is_err() {
            return Err(unknown());
        }
        Ok(receipt)
    }
    async fn queue_mutation_status(
        &self,
        operation: &rsi_agent_session_protocol::QueueOperationId,
    ) -> rsi_session_protocol::Result<Option<rsi_agent_session_protocol::QueueMutationReceipt>>
    {
        let receipt: Option<rsi_agent_session_protocol::QueueMutationReceipt> =
            self.call(Operation::QueueMutationStatus, operation).await?;
        if receipt.as_ref().is_some_and(|receipt| {
            receipt.validate().is_err()
                || rsi_counters::observe!(Verification, &receipt.operation_id != operation)
        }) {
            return Err(malformed(Operation::QueueMutationStatus));
        }
        Ok(receipt)
    }
    async fn generate_image(
        &self,
        request: SubmitDirectImage,
    ) -> rsi_session_protocol::Result<TurnReceipt> {
        let result: rsi_session_protocol::Result<TurnReceipt> =
            self.call(Operation::Image, &request).await;
        if matches!(&result, Err(SessionError::Conflict { session, turn }) if session != self.session.target.as_str() || turn != request.turn_id.as_str())
        {
            return Err(malformed(Operation::Image));
        }
        let receipt = result?;
        if rsi_counters::observe!(Verification, receipt.session_id != self.session.target)
            || rsi_counters::observe!(Verification, receipt.turn_id != request.turn_id)
            || rsi_counters::observe!(Verification, receipt.accepted_seq == 0)
        {
            return Err(malformed(Operation::Image));
        }
        Ok(receipt)
    }
    async fn wait_idle(&self) -> rsi_session_protocol::Result<()> {
        self.call(Operation::WaitIdle, &()).await
    }
    async fn cancel(
        &self,
        target: CancelTarget,
        reason: Option<CancelReason>,
    ) -> rsi_session_protocol::Result<CancelResult> {
        let result: CancelResult = self
            .call(Operation::Cancel, &wire::Cancel { target, reason })
            .await?;
        if result.accepted && result.already_terminal {
            return Err(malformed(Operation::Cancel));
        }
        Ok(result)
    }
    async fn inherited_history(
        &self,
        cursor: rsi_session_protocol::InheritedCursor,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::InheritedPage> {
        self.call(Operation::InheritedHistory, &cursor).await
    }
    async fn recorded_tool(
        &self,
        request: rsi_session_protocol::RecordedToolRead,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::RecordedToolResult> {
        self.call(Operation::ToolResult, &request).await
    }
    async fn history_before(
        &self,
        before: Option<u64>,
        limit: usize,
    ) -> rsi_session_protocol::Result<SessionHistoryPage> {
        let request = wire::History::local(before, limit)?;
        let page: SessionHistoryPage = self.call(Operation::History, &request).await?;
        if rsi_counters::observe!(Budgets, page.facts.len() > limit)
            || !request.matches_cursor(page.before_seq, page.durable_seq)
        {
            return Err(malformed(Operation::History));
        }
        page.validate().map_err(|_| malformed(Operation::History))?;
        Ok(page)
    }
    async fn conversation_history_before(
        &self,
        before: Option<u64>,
        limit: usize,
    ) -> rsi_session_protocol::Result<Arc<ConversationHistoryPage>> {
        let request = wire::History::local(before, limit)?;
        let page: Arc<ConversationHistoryPage> =
            self.call(Operation::ConversationHistory, &request).await?;
        let first = page.next_before_seq.unwrap_or(1);
        let scanned = first..page.before_seq;
        if !request.matches_cursor(page.before_seq, page.durable_seq)
            || page
                .next_before_seq
                .is_some_and(|next| next <= 1 || next >= page.before_seq)
            || rsi_counters::observe!(Budgets, page.before_seq - first > limit as u64)
            || page
                .entries
                .iter()
                .any(|entry| !scanned.contains(&entry.fact_seq))
            || page
                .last_settled_seq
                .is_some_and(|seq| !scanned.contains(&seq))
            || page
                .unmatched_tool_intents
                .iter()
                .any(|row| !scanned.contains(&row.intent_seq))
        {
            return Err(malformed(Operation::ConversationHistory));
        }
        Ok(page)
    }
    async fn observe_surface(
        self: Arc<Self>,
        view: rsi_session_protocol::SurfaceView,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::SurfaceStream> {
        crate::surface::open(&self, view).await
    }
    async fn observe_models(
        &self,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::ModelLiveStream> {
        crate::client_stream::models(self).await
    }
    async fn observe(
        &self,
        cursor: ObservationCursor,
    ) -> rsi_session_protocol::Result<SessionObservationStream> {
        crate::client_stream::observe(self, cursor).await
    }
    async fn observe_interactions(&self) -> rsi_session_protocol::Result<InteractionStream> {
        crate::client_stream::interactions(self).await
    }
    async fn metrics(&self) -> rsi_session_protocol::Result<rsi_session_protocol::MetricsRead> {
        let metrics: rsi_session_protocol::MetricsRead = self.call(Operation::Metrics, &()).await?;
        metrics
            .validate()
            .map_err(|_| malformed(Operation::Metrics))?;
        if metrics.session_id != self.session.target {
            return Err(malformed(Operation::Metrics));
        }
        Ok(metrics)
    }
    async fn tree_metrics(
        &self,
        refresh: bool,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::TreeMetricsRead> {
        let metrics: rsi_session_protocol::TreeMetricsRead =
            self.call(Operation::TreeMetrics, &refresh).await?;
        metrics
            .validate()
            .map_err(|_| malformed(Operation::TreeMetrics))?;
        if metrics.session_id != self.session.target {
            return Err(malformed(Operation::TreeMetrics));
        }
        Ok(metrics)
    }
    async fn team_task(
        &self,
        task: rsi_session_protocol::TeamTaskRead,
    ) -> rsi_session_protocol::Result<Option<String>> {
        let text: Option<String> = self.call(Operation::TeamTask, &task).await?;
        if text
            .as_ref()
            .is_some_and(|s| s.is_empty() || s.trim() != s || s.chars().nth(16_384).is_some())
        {
            return Err(malformed(Operation::TeamTask));
        }
        Ok(text)
    }

    async fn workflow_readiness(
        &self,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::WorkflowReadiness> {
        let result: rsi_session_protocol::WorkflowReadiness =
            self.call(Operation::WorkflowReadiness, &()).await?;
        if result
            .generation
            .as_ref()
            .is_some_and(|v| v.len() != 64 || !v.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(malformed(Operation::WorkflowReadiness));
        }
        Ok(result)
    }
    async fn list_workflows(
        &self,
        request: rsi_session_protocol::WorkflowList,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::WorkflowPage> {
        request.validate()?;
        let page: rsi_session_protocol::WorkflowPage =
            self.call(Operation::ListWorkflows, &request).await?;
        page.validate(&self.session.target, &request)
            .map_err(|_| malformed(Operation::ListWorkflows))?;
        Ok(page)
    }
    async fn read_workflow(
        &self,
        request: rsi_session_protocol::WorkflowRead,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::WorkflowDetail> {
        request.validate()?;
        let detail: rsi_session_protocol::WorkflowDetail =
            self.call(Operation::ReadWorkflow, &request).await?;
        detail
            .validate(&self.session.target, &request)
            .map_err(|_| malformed(Operation::ReadWorkflow))?;
        Ok(detail)
    }
    async fn cancel_workflow(
        &self,
        run: &rsi_agent_session_protocol::ProgramRunId,
    ) -> rsi_session_protocol::Result<rsi_agent_turn_protocol::ProgramCancelReceipt> {
        let result: rsi_agent_turn_protocol::ProgramCancelReceipt = self
            .call(Operation::CancelWorkflow, run)
            .await
            .map_err(|error| match error {
                SessionError::Api(rsi_api_protocol::ApiError::OutcomeUnknown) => {
                    SessionError::WorkflowOutcomeUnknown {
                        session: self.session.target.clone(),
                        run: run.clone(),
                    }
                }
                other => other,
            })?;
        if result.run_id() != run {
            return Err(malformed(Operation::CancelWorkflow));
        }
        if let rsi_agent_turn_protocol::ProgramCancelReceipt::AlreadyTerminal { outcome, .. } =
            &result
        {
            outcome
                .validate()
                .map_err(|_| malformed(Operation::CancelWorkflow))?;
        }
        let seq = match &result {
            rsi_agent_turn_protocol::ProgramCancelReceipt::Accepted { control_seq, .. }
            | rsi_agent_turn_protocol::ProgramCancelReceipt::AlreadyTerminal {
                control_seq, ..
            }
            | rsi_agent_turn_protocol::ProgramCancelReceipt::OrphanedRequiresRestart {
                control_seq,
                ..
            } => *control_seq,
        };
        if seq == 0 {
            return Err(malformed(Operation::CancelWorkflow));
        }
        Ok(result)
    }
    async fn agent_subtree(&self) -> rsi_session_protocol::Result<StoreAgentSubtreeSnapshot> {
        self.session.agent_subtree().await
    }
    async fn inspect(&self) -> rsi_session_protocol::Result<StoreSessionInspection> {
        self.session.inspect().await
    }
    async fn hold_interaction(
        &self,
        request: rsi_session_protocol::HoldInteraction,
    ) -> rsi_session_protocol::Result<bool> {
        self.call(Operation::HoldInteraction, &request).await
    }
    async fn pending_questions(&self) -> rsi_session_protocol::Result<Vec<PendingQuestion>> {
        let requests: Vec<PendingQuestion> = self.call(Operation::Questions, &()).await?;
        let mut ids = BTreeSet::new();
        if rsi_counters::observe!(Budgets, requests.len() > 256)
            || requests.iter().any(|request| {
                request.request.session_id() != self.session.target.as_str()
                    || !ids.insert(request.request.id())
            })
        {
            return Err(malformed(Operation::Questions));
        }
        Ok(requests)
    }
    async fn answer_question(
        &self,
        id: &str,
        answer: rsi_user_questions_protocol::QuestionAnswer,
    ) -> rsi_session_protocol::Result<bool> {
        rsi_user_questions_protocol::validate_identity(id)
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        self.call(
            Operation::AnswerQuestion,
            &wire::QuestionAnswer {
                id: id.into(),
                answer,
            },
        )
        .await
    }
    async fn pending_approvals(&self) -> rsi_session_protocol::Result<Vec<PendingApproval>> {
        let session = &self.session;
        let requests: Vec<PendingApproval> = session.call(Operation::Approvals, &()).await?;
        validate_approvals(&requests)?;
        session
            .verify_owners(
                &requests,
                &mut BTreeSet::from([self.session.target.to_string()]),
            )
            .await?;
        Ok(requests)
    }
    async fn answer_approval(
        &self,
        owner: &SessionId,
        approval_id: &str,
        decision: ApprovalDecision,
    ) -> rsi_session_protocol::Result<bool> {
        self.call(
            Operation::AnswerApproval,
            &wire::ApprovalAnswer {
                owner: owner.clone(),
                id: approval_id.into(),
                decision,
            },
        )
        .await
    }
}
impl Handle {
    fn receipt(
        &self,
        receipt: MessageReceipt,
        message: &MessageId,
        operation: Operation,
    ) -> rsi_session_protocol::Result<MessageReceipt> {
        if rsi_counters::observe!(Verification, receipt.session_id != self.session.target)
            || rsi_counters::observe!(Verification, receipt.message_id != *message)
            || receipt.validate().is_err()
        {
            return Err(if operation == Operation::Submit {
                SessionError::MessageOutcomeUnknown {
                    session: self.session.target.to_string(),
                    message: message.to_string(),
                }
            } else {
                malformed(operation)
            });
        }
        Ok(receipt)
    }
}
pub(super) fn validate_approvals(requests: &[PendingApproval]) -> rsi_session_protocol::Result<()> {
    rsi_counters::observe!(Verification);
    rsi_counters::observe!(Budgets);
    if requests.len() > 1024 {
        return Err(malformed(Operation::Approvals));
    }
    let mut ids = BTreeSet::new();
    let mut bytes = 0usize;
    for item in requests {
        let request = &item.request;
        request
            .validate()
            .map_err(|_| malformed(Operation::Approvals))?;
        if !ids.insert((request.subject.session_id(), &request.id)) {
            return Err(malformed(Operation::Approvals));
        }
        bytes = bytes
            .checked_add(
                request
                    .encoded_len()
                    .map_err(|_| malformed(Operation::Approvals))?,
            )
            .filter(|bytes| *bytes <= 16 * 1024 * 1024)
            .ok_or_else(|| malformed(Operation::Approvals))?;
    }
    Ok(())
}

fn validate_purge_preview(
    operation: Operation,
    request: &rsi_agent_store_protocol::PurgeRequest,
    preview: &rsi_agent_store_protocol::PurgePreview,
) -> rsi_session_protocol::Result<()> {
    rsi_counters::observe!(Verification);
    use rsi_agent_store_protocol::PurgeBlocker;
    rsi_counters::observe!(Budgets);
    if preview.blockers.len() > rsi_agent_store_protocol::MAXIMUM_PURGE_BLOCKERS {
        return Err(malformed(operation));
    }
    for (index, blocker) in preview.blockers.iter().enumerate() {
        if preview.blockers[..index].contains(blocker) {
            return Err(malformed(operation));
        }
        let id = match blocker {
            PurgeBlocker::Changed { session_id }
            | PurgeBlocker::Busy { session_id }
            | PurgeBlocker::UncertainWork { session_id }
            | PurgeBlocker::ProductOwned { session_id } => session_id,
            PurgeBlocker::Referenced { target, .. } => target,
        };
        if !request
            .targets
            .iter()
            .any(|target| &target.session_id == id)
        {
            return Err(malformed(operation));
        }
    }
    Ok(())
}
