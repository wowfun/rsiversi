//! Interactive deletion never holds the navigation writer across Session cleanup.
use super::{ApiError, CallOrigin, CursorBook, Navigation, Result, SessionError, session_error};
use rsi_navigation_api::{DeleteRefusal, DeleteSessionRequest, DeleteSessionStatus as Status};
use rsi_session_protocol::{CleanupStatus, SessionIngressContract, SessionPurgeReceipt};
use std::collections::VecDeque;

#[derive(Debug, Default)]
pub(super) struct Deletions(VecDeque<(String, DeleteSessionRequest, Status)>);

impl Deletions {
    fn find(&self, caller: &str, request: &DeleteSessionRequest) -> Result<Option<Status>> {
        match self
            .0
            .iter()
            .find(|(_, r, _)| r.operation_id == request.operation_id)
        {
            Some((who, r, status)) if who == caller && r == request => Ok(Some(*status)),
            Some(_) => Err(ApiError::Unauthorized),
            None => Ok(None),
        }
    }
}

fn disposition(receipt: &SessionPurgeReceipt) -> Status {
    if receipt.store.complete
        && receipt.navigation == CleanupStatus::Complete
        && !matches!(
            receipt.spill,
            CleanupStatus::Failed | CleanupStatus::Pending
        )
    {
        Status::Completed
    } else {
        Status::RetiredCleanupPending
    }
}

impl Navigation {
    pub(super) async fn delete_status(
        &self,
        origin: CallOrigin,
        request: &DeleteSessionRequest,
    ) -> Result<Status> {
        if let Some(status) = self
            .deletions
            .lock()
            .expect("delete state")
            .find(&CursorBook::principal(&origin), request)?
        {
            return Ok(status);
        }
        self.durable_deletion(origin, request).await
    }
    async fn durable_deletion(
        &self,
        origin: CallOrigin,
        request: &DeleteSessionRequest,
    ) -> Result<Status> {
        let op = request.operation_id.as_str();
        let maintenance = self.store.maintenance().ok_or(ApiError::Unavailable)?;
        let Some((binding, _)) = maintenance
            .purge_binding(op)
            .await
            .map_err(|_| ApiError::Unavailable)?
        else {
            return Ok(Status::NotAdmitted);
        };
        if !binding
            .targets
            .iter()
            .any(|target| target.session_id == request.session)
        {
            return Err(ApiError::Unauthorized);
        }
        let service = self
            .service::<SessionIngressContract>()
            .ok_or(ApiError::Unavailable)?
            .scoped(origin);
        let receipt = service
            .purge_status(op)
            .await
            .map_err(session_error)?
            .ok_or(ApiError::Unavailable)?;
        Ok(disposition(&receipt))
    }
    pub(super) async fn delete_session(
        &self,
        origin: CallOrigin,
        request: DeleteSessionRequest,
    ) -> Result<Status> {
        let service = self
            .service::<SessionIngressContract>()
            .ok_or(ApiError::Unavailable)?
            .scoped(origin.clone());
        {
            let caller = CursorBook::principal(&origin);
            let mut state = self.deletions.lock().expect("delete state");
            if let Some(status) = state.find(&caller, &request)? {
                return Ok(status);
            }
            if state.0.len() >= 256 {
                let oldest = state
                    .0
                    .iter()
                    .position(|(_, _, s)| *s != Status::InProgress)
                    .ok_or(ApiError::Capacity)?;
                state.0.remove(oldest);
            }
            state
                .0
                .push_back((caller, request.clone(), Status::InProgress));
        }
        let status = match service
            .delete_tree(&request.session, request.operation_id.clone())
            .await
        {
            Ok(receipt) => Ok(disposition(&receipt)),
            Err(error) => match self.durable_deletion(origin, &request).await {
                Ok(Status::NotAdmitted) => Ok(Status::ConfirmedRefusal {
                    reason: if matches!(error, SessionError::Capacity) {
                        DeleteRefusal::Busy
                    } else {
                        DeleteRefusal::Unavailable
                    },
                }),
                other => other,
            },
        };
        let mut state = self.deletions.lock().expect("delete state");
        if let Some(i) = state.0.iter().position(|(_, r, _)| r == &request) {
            if let Ok(refusal @ Status::ConfirmedRefusal { .. }) = status {
                state.0[i].2 = refusal;
            } else {
                state.0.remove(i);
            }
        }
        status
    }
}
