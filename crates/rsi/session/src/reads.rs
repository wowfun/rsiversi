use super::{LocalSessionService, Result, SessionError};
use async_trait::async_trait;
use rsi_session_protocol::SessionReadTarget;

#[async_trait]
impl rsi_session_protocol::SessionReads for LocalSessionService {
    async fn acquire(
        &self,
        origin: rsi_api_protocol::CallOrigin,
        target: SessionReadTarget<'_>,
    ) -> Result<rsi_session_protocol::SessionReadLease> {
        let session_id = match target {
            SessionReadTarget::Bound(id) => id,
            SessionReadTarget::Observed(observed) => {
                observed.validate()?;
                &observed.session_id
            }
        };
        let scoped = Self {
            origin,
            ..self.clone()
        };
        scoped.check_origin()?;
        scoped.drafts.accepting()?;
        let handle = scoped.attach_local(session_id).await?;
        let admission = handle.admit()?;
        let activity = handle.begin_draft_activity()?;
        let lifecycle = handle.lifecycle.read()?;
        handle.reconcile_fresh_read().await?;
        let header = handle.header_snapshot().await?;
        let matches = header.session_id() == session_id
            && match target {
                SessionReadTarget::Bound(_) => true,
                SessionReadTarget::Observed(observed) => {
                    header
                        .fingerprint()
                        .map_err(|error| SessionError::Backend(error.to_string()))?
                        == observed.header_key
                }
            };
        if !matches {
            return Err(SessionError::NotFound(
                "Session Header no longer matches".into(),
            ));
        }
        if self.projection_stopped.is_cancelled() {
            return Err(SessionError::ShuttingDown);
        }
        let protected = handle.protection_lease_for(&scoped.origin)?;
        // Scope revocation propagates synchronously to the published read token.
        let retiring = protected.child_token();
        let owner_retiring = self.projection_stopped.clone();
        let session_retiring = lifecycle.retiring().clone();
        let retiring_task = retiring.clone();
        drop(self.execution.spawn(async move {tokio::select!{()=retiring_task.cancelled()=>{},()=owner_retiring.cancelled()=>retiring_task.cancel(),()=session_retiring.cancelled()=>retiring_task.cancel()}}));
        Ok(rsi_session_protocol::SessionReadLease::new(
            header,
            retiring,
            (activity, admission),
            lifecycle,
        ))
    }
}
