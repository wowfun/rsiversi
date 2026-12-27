//! Reconcile a single reserved recipient through ordinary Session ingress.
use super::{
    ContinuationAction, DomainRequestId, Live, SCHEDULE_SETTLE, ScheduleService, SessionId,
    SettleSchedule, StoreError, display,
};
use rsi_agent_schedule::PendingDelivery;
use rsi_agent_session_protocol::{
    AgentMessageContent, AgentMessageSource, MessageAttribution, MessageDelivery, MessageId,
    SessionPermission,
};
use rsi_session_protocol::{
    CreateSession, SessionContract, SessionInput, SubmissionOrigin, SubmitInput,
};
use rsi_workspace_protocol::{WorkspaceKey, WorkspaceRegistryContract};

/// Subprocess tests terminate the Host at a chosen publication boundary.
#[cfg(feature = "test-support")]
pub static DELIVERY_PHASE: std::sync::OnceLock<fn(&str, &SessionId)> = std::sync::OnceLock::new();

pub(super) fn schedule_attribution(message_id: &MessageId) -> MessageAttribution {
    MessageAttribution {
        id: message_id.as_str().into(),
        source: serde_json::json!({"kind":"schedule"}),
    }
}

pub(super) fn matches_delivery(
    accepted: &rsi_agent_store_protocol::StoreAgentMessage,
    target_session_id: &SessionId,
    text: &str,
) -> bool {
    accepted.root_session_id == *target_session_id
        && accepted.delivery == MessageDelivery::NextTurn
        && matches!(
            &accepted.message.source,
            AgentMessageSource::Application { attribution: Some(origin) }
                if origin.id == accepted.message.message_id.as_str() && origin.source["kind"] == "schedule"
        )
        && matches!(&accepted.message.content[..], [AgentMessageContent::Text { text: original }] if original == text)
}

impl ScheduleService {
    pub(super) async fn deliver(
        &self,
        live: &Live,
        pending: PendingDelivery,
    ) -> Result<(), String> {
        let PendingDelivery {
            target_session_id,
            message_id,
            text,
        } = pending;
        let source = live.lease.session_id();
        let store = &self.inner.store;
        match store
            .read_agent_message(&target_session_id, &message_id)
            .await
        {
            Ok(Some(accepted)) if matches_delivery(&accepted, &target_session_id, &text) => {}
            Ok(_) => return Err("Reserved Schedule destination belongs to another delivery".into()),
            Err(StoreError::NotFound(_)) => {
                self.submit_delivery(source, &target_session_id, &message_id, text)
                    .await?;
            }
            Err(error) => return Err(display(error)),
        }
        #[cfg(feature = "test-support")]
        if let Some(probe) = DELIVERY_PHASE.get() {
            probe("before-confirm", &target_session_id);
        }
        self.command(
            live,
            SCHEDULE_SETTLE,
            DomainRequestId::new(format!("confirm-{}", target_session_id.as_str()))
                .map_err(display)?,
            SettleSchedule {
                message_id,
                delivered_ms: Some(self.inner.clock.now_ms()),
            },
            ContinuationAction::Settle,
            None,
        )
        .await
        .map_err(display)
    }
    async fn submit_delivery(
        &self,
        source: &SessionId,
        target_session_id: &SessionId,
        message_id: &MessageId,
        text: String,
    ) -> Result<(), String> {
        let store = &self.inner.store;
        let header = store.header(source).await.map_err(display)?;
        if header.execution_owner().is_some() || header.protection().is_some() {
            return Err("A fresh destination requires an independent, unprotected source".into());
        }
        let workspaces = self
            .inner
            .context
            .lookup_local::<WorkspaceRegistryContract>()
            .ok_or("Schedule workspace registry is unavailable")?;
        let workspace = workspaces
            .find(&WorkspaceKey::from_coordinates(header.coordinates()))
            .await
            .map_err(display)?
            .ok_or("Schedule workspace is no longer registered")?;
        let sessions = self
            .inner
            .context
            .lookup_local::<SessionContract>()
            .ok_or("Schedule Session service is unavailable")?;
        #[cfg(feature = "test-support")]
        if let Some(probe) = DELIVERY_PHASE.get() {
            probe("before-create", target_session_id);
        }
        let target = sessions
            .create(CreateSession {
                workspace_id: workspace.id,
                session_id: target_session_id.clone(),
                agent_preset_id: Some(header.agent_preset_id().clone()),
                fork: None,
            })
            .await
            .map_err(display)?;
        #[cfg(feature = "test-support")]
        if let Some(probe) = DELIVERY_PHASE.get() {
            probe("before-submit", target_session_id);
        }
        let selection = store
            .read_domain_states(source, None, Some(SessionPermission::DOMAIN))
            .await
            .map_err(display)?;
        let source_permission = selection
            .states
            .first()
            .map(|view| SessionPermission::from_snapshot(&view.snapshot))
            .transpose()
            .map_err(display)?
            .flatten();
        let sandbox = SessionPermission::narrower_sandbox(
            source_permission.map_or(header.settings().sandbox(), |value| value.sandbox),
            target.header().await.map_err(display)?.settings().sandbox(),
        );
        target
            .submit(SubmitInput {
                origin: SubmissionOrigin::Application,
                attribution: Some(schedule_attribution(message_id)),
                message_id: message_id.clone(),
                delivery: MessageDelivery::NextTurn,
                content: vec![SessionInput::Text { text }]
                    .try_into()
                    .map_err(display)?,
                sandbox: Some(sandbox),
                model: None,
                reasoning_effort: None,
            })
            .await
            .map_err(display)?;
        Ok(())
    }
}
