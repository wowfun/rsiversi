use super::{LocalSessionService, Result, SessionError};
use async_trait::async_trait;
use rsi_session_protocol::SessionId;

#[async_trait]
impl rsi_session_protocol::SessionReads for LocalSessionService {
    async fn acquire(
        &self,
        origin: rsi_api_protocol::CallOrigin,
        session_id: &SessionId,
    ) -> Result<rsi_session_protocol::SessionReadLease> {
        let scoped = Self {
            origin,
            ..self.clone()
        };
        let handle = scoped.attach_local(session_id).await?;
        let admission = handle.admit()?;
        let activity = handle.begin_draft_activity()?;
        let lifecycle = handle.lifecycle.read()?;
        let header = handle.reconciled_header().await?;
        if self.projection_stopped.is_cancelled() {
            return Err(SessionError::ShuttingDown);
        }
        let protected = handle.protection_lease_for(&scoped.origin)?;
        Ok(rsi_session_protocol::SessionReadLease::new(
            header,
            self.projection_stopped.clone(),
            protected,
            (activity, admission),
            lifecycle,
        ))
    }
}
