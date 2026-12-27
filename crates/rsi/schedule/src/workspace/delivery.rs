//! Reserve before creating a destination. The inbox is the acknowledgment.
use super::{Ceiling, Suspension, Task};
use crate::{
    DomainRequestId, ScheduleController, ScheduleService, SessionId, StoreError,
    delivery::{matches_delivery, schedule_attribution},
    display,
};
use rsi_agent_session_protocol::{
    ApprovalPromptPolicy, MessageDelivery, SessionHeader, SessionPermission,
};
use rsi_session_protocol::{
    AgentSettingsContract, CreateSession, SessionContract, SessionInput, SubmissionOrigin,
    SubmitInput,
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
    pub(super) async fn require_workspace(
        &self,
        id: &WorkspaceId,
    ) -> Result<WorkspaceRecord, Suspension> {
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
    async fn current_permission(&self, header: &SessionHeader) -> Result<Ceiling, Suspension> {
        if header.execution_owner().is_some() || header.protection().is_some() {
            return Err(Suspension::PermissionChanged);
        }
        let states = self
            .inner
            .store
            .read_domain_states(header.session_id(), None, Some(SessionPermission::DOMAIN))
            .await
            .map_err(|_| Suspension::DeliveryFailed)?;
        let selection = states
            .states
            .first()
            .map(|view| SessionPermission::from_snapshot(&view.snapshot))
            .transpose()
            .map_err(|_| Suspension::DeliveryFailed)?
            .flatten();
        Ok(Ceiling {
            sandbox: selection
                .as_ref()
                .map_or(header.settings().sandbox(), |v| v.sandbox),
            approval: selection.map_or(header.settings().approval_prompt_policy(), |v| v.approval),
            preset: Some(header.agent_preset_id().clone()),
        })
    }
    pub(super) async fn freeze(&self, session: Option<&SessionId>) -> Result<Ceiling, String> {
        let settings = self
            .inner
            .context
            .lookup_local::<AgentSettingsContract>()
            .ok_or("Agent settings unavailable")?
            .current()
            .map_err(display)?;
        let mut ceiling = Ceiling {
            sandbox: settings.sandbox(),
            approval: settings.approval_prompt_policy(),
            preset: None,
        };
        if let Some(session) = session {
            let header = self.inner.store.header(session).await.map_err(display)?;
            let creator = self
                .current_permission(&header)
                .await
                .map_err(Suspension::message)?;
            ceiling.sandbox = SessionPermission::narrower_sandbox(ceiling.sandbox, creator.sandbox);
            if creator.approval == ApprovalPromptPolicy::Never {
                ceiling.approval = ApprovalPromptPolicy::Never;
            }
            ceiling.preset = creator.preset;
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
        let text = rsi_agent_schedule::manual_input(&task.reminder, pending.occurrence_ms);
        let create = match self.inner.store.read_agent_message(id, message_id).await {
            Ok(Some(message)) if matches_delivery(&message, id, &text) => return Ok(()),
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
        if header.coordinates() != &workspace.coordinates
            || header.protection().is_some()
            || header.execution_owner().is_some()
        {
            return Err(PermissionChanged);
        }
        let (sandbox, approval) = if create {
            (
                header.settings().sandbox(),
                header.settings().approval_prompt_policy(),
            )
        } else {
            let selected = self.current_permission(&header).await?;
            (selected.sandbox, selected.approval)
        };
        if task.ceiling.approval == ApprovalPromptPolicy::Never
            && approval != ApprovalPromptPolicy::Never
        {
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
                content: vec![SessionInput::Text { text }]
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

    pub(crate) async fn dispatch_workspace(
        &self,
        id: &DomainRequestId,
        now: u64,
    ) -> Result<(), String> {
        let workspace = &self.inner.workspace;
        let mut task = {
            let _guard = workspace.writer.lock().await;
            let Some(current) = workspace.table.get(id.as_str()).map_err(display)? else {
                return Ok(());
            };
            if current.due().is_none_or(|at| at > now)
                || self.archived(&current.reserved_session_id)
                || current.running(&self.inner.delivery_holds.borrow())
            {
                return Ok(());
            }
            let mut task = (*current).clone();
            if task.pending.is_none() {
                task.reserve(now, false)?;
                workspace.save(task.clone()).await?;
                task.revision += 1;
            }
            task
        };
        // The pending row excludes concurrent edits while Session ingress runs.
        match self.submit_workspace(&task).await {
            Ok(()) => {
                #[cfg(feature = "test-support")]
                if let Some(probe) = crate::DELIVERY_PHASE.get() {
                    probe("before-confirm", &task.reserved_session_id);
                }
                self.hold_delivery(&task.reserved_session_id, id);
                task.confirm(self.inner.clock.now_ms())?;
            }
            Err(reason) => {
                task.suspended = Some(reason);
                if reason != Suspension::DeliveryFailed {
                    task.pending = None;
                }
            }
        }
        let _guard = workspace.writer.lock().await;
        workspace.save(task).await?;
        Ok(())
    }
}
