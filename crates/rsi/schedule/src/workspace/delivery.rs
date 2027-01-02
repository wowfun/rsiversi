//! Reserve before creating a destination. The inbox is the acknowledgment.
use super::{Ceiling, Observed, SandboxMode, Suspension, Task};
use crate::{
    DeliveryOwner, ScheduleService, SessionId, StoreError,
    delivery::{matches_delivery, schedule_attribution},
    display,
};
use rsi_agent_session_protocol::{
    ApprovalPromptPolicy, MessageDelivery, SessionHeader, SessionPermission,
};
use rsi_agent_store_protocol::MAXIMUM_SESSIONS_PER_READ;
use rsi_api_protocol::{ApiError, CallOrigin, Result as ApiResult};
use rsi_session_protocol::{
    AgentSettingsContract, CreateSession, SessionContract, SessionDraftControlContract,
    SessionError, SessionInput, SessionReadContract, SubmissionOrigin, SubmitInput,
};
use rsi_workspace_protocol::{
    WorkspaceError, WorkspaceId, WorkspaceRecord, WorkspaceRegistryContract,
};

impl Suspension {
    pub(super) fn message(self) -> &'static str {
        match self {
            Self::WorkspaceNotFound => "workspace_not_found",
            Self::PermissionChanged => "permission_changed",
            Self::TargetConflict => "target_conflict",
            Self::DeliveryFailed => "delivery_failed",
        }
    }
}

impl ScheduleService {
    pub(crate) async fn restore_workspace_deliveries(&self) -> Result<(), String> {
        let table = self.inner.workspace.table.snapshot().map_err(display)?;
        if table.entries().all(|(_, task)| task.last().is_none()) {
            return Ok(());
        }
        let store = &self.inner.store;
        // A queued message claimed during recovery moves into the open Turn index.
        for queued in [true, false] {
            let mut after = None;
            loop {
                let page = if queued {
                    store
                        .list_ready_roots(after.as_ref(), MAXIMUM_SESSIONS_PER_READ)
                        .await
                } else {
                    store
                        .list_open_sessions(after.as_ref(), MAXIMUM_SESSIONS_PER_READ)
                        .await
                }
                .map_err(display)?;
                page.validate(after.as_ref(), MAXIMUM_SESSIONS_PER_READ)
                    .map_err(display)?;
                if page.sessions.is_empty() {
                    break;
                }
                for (_, task) in table.entries() {
                    let Some(last) = task.last() else { continue };
                    let session = last
                        .target_session_id
                        .as_ref()
                        .expect("validated Workspace delivery");
                    if page.sessions.binary_search(session).is_err()
                        || task.running(&self.inner.holds.workspace.borrow())
                    {
                        continue;
                    }
                    self.restore_delivery(
                        DeliveryOwner::Workspace,
                        session,
                        &task.reminder.id,
                        &last.message_id,
                    )
                    .await;
                }
                if !page.has_more {
                    break;
                }
                after = page.sessions.into_iter().next_back();
            }
        }
        Ok(())
    }

    async fn require_workspace(&self, id: &WorkspaceId) -> Result<WorkspaceRecord, Suspension> {
        self.inner
            .context
            .lookup_local::<WorkspaceRegistryContract>()
            .ok_or(Suspension::DeliveryFailed)?
            .get(id)
            .await
            .map_err(|error| match error {
                WorkspaceError::Unknown(_) => Suspension::WorkspaceNotFound,
                _ => Suspension::DeliveryFailed,
            })
    }
    fn limits(
        header: &SessionHeader,
        selection: Option<SessionPermission>,
    ) -> Result<(SandboxMode, ApprovalPromptPolicy), Suspension> {
        if header.execution_owner().is_some() || header.protection().is_some() {
            return Err(Suspension::PermissionChanged);
        }
        Ok(match selection {
            Some(permission) => (permission.sandbox, permission.approval),
            None => (
                header.settings().sandbox(),
                header.settings().approval_prompt_policy(),
            ),
        })
    }
    async fn delivery_permission(
        &self,
        id: &SessionId,
    ) -> Result<Option<SessionPermission>, Suspension> {
        let states = self
            .inner
            .store
            .read_domain_states(id, None, Some(SessionPermission::DOMAIN))
            .await
            .map_err(|_| Suspension::DeliveryFailed)?;
        states
            .states
            .first()
            .map(|view| SessionPermission::from_snapshot(&view.snapshot))
            .transpose()
            .map(Option::flatten)
            .map_err(|_| Suspension::DeliveryFailed)
    }
    pub(super) async fn freeze(
        &self,
        origin: &CallOrigin,
        session: Option<&SessionId>,
    ) -> ApiResult<Ceiling> {
        let (sandbox, approval) = self
            .inner
            .context
            .lookup_local::<AgentSettingsContract>()
            .ok_or(ApiError::Unavailable)?
            .current_policy()
            .map_err(|error| ApiError::Backend(display(error)))?;
        let mut ceiling = Ceiling {
            sandbox,
            approval,
            preset: None,
        };
        if let Some(session) = session {
            let (lease, selection) = self
                .inner
                .context
                .lookup_local::<SessionReadContract>()
                .ok_or(ApiError::Unavailable)?
                .acquire_with_permission(origin.clone(), session)
                .await
                .map_err(|error| match error {
                    SessionError::Api(error) => error,
                    SessionError::NotFound(_) | SessionError::Invalid(_) => {
                        ApiError::Invalid("Creator session is unavailable".into())
                    }
                    SessionError::Capacity => ApiError::Capacity,
                    SessionError::ShuttingDown => ApiError::ShuttingDown,
                    _ => ApiError::Unavailable,
                })?;
            let (sandbox, approval) = Self::limits(lease.header(), selection)
                .map_err(|reason| ApiError::Invalid(reason.message().into()))?;
            ceiling.sandbox = SessionPermission::narrower_sandbox(ceiling.sandbox, sandbox);
            if approval == ApprovalPromptPolicy::Never {
                ceiling.approval = ApprovalPromptPolicy::Never;
            }
            ceiling.preset = Some(lease.header().agent_preset_id().clone());
        }
        Ok(ceiling)
    }

    async fn submit_workspace(&self, task: &Task) -> Result<(), Suspension> {
        use Suspension::{DeliveryFailed, PermissionChanged, TargetConflict};
        let pending = task.pending.as_ref().expect("reserved workspace delivery");
        let id = &task.reserved_session_id;
        let message_id = pending
            .follow_up
            .as_ref()
            .unwrap_or(&task.first_delivery_message_id);
        let input = || rsi_agent_schedule::manual_input(&task.reminder, pending.occurrence_ms);
        let create = match self.inner.store.read_agent_message(id, message_id).await {
            Ok(Some(message)) if matches_delivery(&message, id, &input()) => return Ok(()),
            Ok(None) if pending.follow_up.is_some() => false,
            Err(StoreError::NotFound(_)) if pending.follow_up.is_none() => true,
            Ok(_) | Err(StoreError::NotFound(_)) => return Err(TargetConflict),
            Err(_) => return Err(DeliveryFailed),
        };
        let workspace = self.require_workspace(&task.workspace_id).await?;
        let sessions = self
            .inner
            .context
            .lookup_local::<SessionContract>()
            .ok_or(DeliveryFailed)?;
        let target = if create {
            #[cfg(feature = "test-support")]
            if let Some(probe) = crate::DELIVERY_PHASE.get() {
                probe("before-create", id);
            }
            sessions
                .create(CreateSession {
                    workspace_id: workspace.id,
                    session_id: id.clone(),
                    agent_preset_id: task.ceiling.preset.clone(),
                    fork: None,
                })
                .await
        } else {
            sessions.attach(id).await
        }
        .map_err(|_| DeliveryFailed)?;
        let header = target.header().await.map_err(|_| DeliveryFailed)?;
        if header.coordinates() != &workspace.coordinates {
            return Err(PermissionChanged);
        }
        let selection = if create {
            None
        } else {
            self.delivery_permission(id).await?
        };
        let (sandbox, approval) = Self::limits(&header, selection)?;
        if task.ceiling.approval == ApprovalPromptPolicy::Never
            && approval != ApprovalPromptPolicy::Never
        {
            // An identical create would reuse the rejected draft's frozen approval on retry.
            if create
                && let Some(drafts) = self
                    .inner
                    .context
                    .lookup_local::<SessionDraftControlContract>()
            {
                drafts.release_draft(id);
            }
            return Err(PermissionChanged);
        }
        #[cfg(feature = "test-support")]
        if let Some(probe) = crate::DELIVERY_PHASE.get() {
            probe("before-submit", id);
        }
        target
            .submit(SubmitInput {
                origin: SubmissionOrigin::Application,
                attribution: Some(schedule_attribution(message_id)),
                message_id: message_id.clone(),
                delivery: MessageDelivery::NextTurn,
                content: vec![SessionInput::Text { text: input() }]
                    .try_into()
                    .map_err(|_| DeliveryFailed)?,
                sandbox: Some(SessionPermission::narrower_sandbox(
                    task.ceiling.sandbox,
                    sandbox,
                )),
                model: None,
                reasoning_effort: None,
            })
            .await
            .map_err(|_| DeliveryFailed)?;
        Ok(())
    }

    // Return the exact failed revision. A newer edit may already be visible to the timer.
    pub(crate) async fn dispatch_workspace(&self, due: &Observed, now: u64) -> Result<(), u64> {
        let id = &due.id;
        let workspace = &self.inner.workspace;
        let mut task = {
            let _guard = workspace.writer.lock().await;
            let Some(current) = workspace.table.get(id.as_str()).map_err(|_| due.revision)? else {
                return Ok(());
            };
            if current.due().is_none_or(|at| at > now)
                || self.archived(&current.reserved_session_id)
                || current.running(&self.inner.holds.workspace.borrow())
            {
                return Ok(());
            }
            let mut task = (*current).clone();
            if task.pending.is_none() {
                task.reserve(now, false).map_err(|_| task.revision)?;
                workspace
                    .save(task.clone())
                    .await
                    .map_err(|_| task.revision)?;
                task.revision += 1;
            }
            task
        };
        // The pending row excludes concurrent edits while Session ingress runs.
        let result = self.submit_workspace(&task).await;
        // Retirement can delete or rotate the reservation while ingress is in flight.
        let _guard = workspace.writer.lock().await;
        if workspace
            .table
            .get(id.as_str())
            .map_err(|_| task.revision)?
            .is_none_or(|row| row.revision != task.revision)
        {
            return Ok(());
        }
        match result {
            Ok(()) => {
                #[cfg(feature = "test-support")]
                if let Some(probe) = crate::DELIVERY_PHASE.get() {
                    probe("before-confirm", &task.reserved_session_id);
                }
                self.hold(DeliveryOwner::Workspace, &task.reserved_session_id, id);
                task.confirm(self.inner.clock.now_ms())
                    .map_err(|_| task.revision)?;
            }
            Err(reason) => {
                task.suspended = Some(reason);
                if reason != Suspension::DeliveryFailed {
                    task.pending = None;
                }
            }
        }
        let revision = task.revision;
        workspace.save(task).await.map_err(|_| revision)?;
        Ok(())
    }
}
