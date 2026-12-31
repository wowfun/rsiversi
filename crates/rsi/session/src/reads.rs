use super::{HandleState, LocalSessionService, Result, SessionError, map_store_error};
use async_trait::async_trait;
use rsi_agent_session_protocol::SessionPermission;
use rsi_api_protocol::CallOrigin;
use rsi_sandbox::SandboxMode;
use rsi_session_protocol::{SessionId, SessionReadLease, SessionReads};

#[async_trait]
impl SessionReads for LocalSessionService {
    async fn acquire(
        &self,
        origin: CallOrigin,
        session_id: &SessionId,
    ) -> Result<SessionReadLease> {
        let (lease, _) = self.workspace_lease(origin, session_id, false).await?;
        Ok(lease)
    }

    async fn acquire_with_permission(
        &self,
        origin: CallOrigin,
        session_id: &SessionId,
    ) -> Result<(SessionReadLease, Option<SessionPermission>)> {
        self.workspace_lease(origin, session_id, true).await
    }

    async fn acquire_for_workspace_write(
        &self,
        origin: CallOrigin,
        session_id: &SessionId,
    ) -> Result<Option<SessionReadLease>> {
        let (lease, selection) = self.workspace_lease(origin, session_id, true).await?;
        let mode = selection.map_or(lease.header().settings().sandbox(), |value| value.sandbox);
        Ok(
            (SessionPermission::bounded_sandbox(lease.header(), mode) != SandboxMode::ReadOnly)
                .then_some(lease),
        )
    }
}

impl LocalSessionService {
    async fn workspace_lease(
        &self,
        origin: CallOrigin,
        session_id: &SessionId,
        read_permission: bool,
    ) -> Result<(SessionReadLease, Option<SessionPermission>)> {
        let scoped = Self {
            origin,
            ..self.clone()
        };
        let handle = scoped.attach_local(session_id).await?;
        let admission = handle.admit()?;
        let (lifecycle, activity) = handle.begin_read()?;
        let (header, selection) = {
            let state = handle.reconciled_state().await?;
            handle.lifecycle.check()?;
            let header = state.header()?.clone();
            let selection = if read_permission {
                if let HandleState::Fresh(draft) = &*state {
                    selection(draft.baseline().initial_state(SessionPermission::DOMAIN))?
                } else {
                    drop(state);
                    handle.persisted_permission().await?
                }
            } else {
                None
            };
            (header, selection)
        };
        if self.services.projection_stopped.is_cancelled() {
            return Err(SessionError::ShuttingDown);
        }
        let protected = handle.protection_lease_for(&scoped.origin)?;
        let lease = SessionReadLease::new(
            header,
            self.services.projection_stopped.clone(),
            protected,
            (activity, admission),
            lifecycle,
        );
        Ok((lease, selection))
    }
}

impl super::LocalSessionHandle {
    pub(super) async fn persisted_permission(&self) -> Result<Option<SessionPermission>> {
        let page = self
            .services
            .store
            .read_domain_states(&self.session_id, None, Some(SessionPermission::DOMAIN))
            .await
            .map_err(map_store_error)?;
        selection(page.states.first().map(|state| &state.snapshot))
    }
}

fn selection(
    snapshot: Option<&rsi_agent_session_protocol::DomainSnapshot>,
) -> Result<Option<SessionPermission>> {
    snapshot
        .map(SessionPermission::from_snapshot)
        .transpose()
        .map_err(|error| SessionError::Invalid(error.to_string()))
        .map(Option::flatten)
}
