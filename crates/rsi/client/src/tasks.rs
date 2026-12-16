use super::{Arc, BoxFuture, ObservationCursor, Result, SessionController, SessionError};
use rsi_agent_session_protocol::{DomainRequestId, SessionCommandReceipt};
use rsi_goal::{GoalControl, GoalLiveState};
use rsi_session_protocol::{JobsSnapshot, ProjectionSnapshot};

/// An explicit control or a receipt check bound to the rendered request.
#[derive(Debug)]
pub enum GoalOperation {
    /// Send this new control once.
    Submit(GoalControl),
    /// Query only the matching pending control.
    Check(DomainRequestId),
}

/// Latest explicitly admitted Goal control and its retained feedback.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GoalControlState {
    /// No unresolved control or retained rejection.
    Idle,
    /// Original request retained until its outcome is known; never implicitly replayed.
    Pending(GoalControl),
    /// Known rejection retained across ordinary observation refreshes.
    Rejected {
        /// Identity of the rejected request.
        request_id: DomainRequestId,
        /// UTF-8 diagnostic bounded by the Session diagnostic limit.
        diagnostic: String,
    },
}

fn rejection_diagnostic(error: &SessionError) -> String {
    let mut diagnostic = error.to_string();
    let mut length = diagnostic
        .len()
        .min(rsi_agent_session_protocol::MAXIMUM_AGENT_DIAGNOSTIC_BYTES);
    while !diagnostic.is_char_boundary(length) {
        length -= 1;
    }
    diagnostic.truncate(length);
    diagnostic
}

impl SessionController {
    pub(super) fn publish_goal(&self, value: Option<Result<GoalLiveState>>) {
        self.goal.send_if_modified(|previous| {
            if *previous == value {
                return false;
            }
            *previous = value;
            true
        });
    }
    /// Shares the current retained projection without opening a watch.
    pub fn projection_snapshot(&self) -> Option<ProjectionSnapshot> {
        self.projections.borrow().clone()
    }
    /// Borrows the latest live driver reading for synchronous display.
    pub fn goal_state(&self) -> tokio::sync::watch::Ref<'_, Option<Result<GoalLiveState>>> {
        self.goal.borrow()
    }
    /// Borrows the current control acknowledgement for synchronous display.
    pub fn goal_control_state(&self) -> tokio::sync::watch::Ref<'_, GoalControlState> {
        self.goal_control.borrow()
    }
    /// Shares the already owned projection stream's latest retained snapshot.
    pub fn projection_changes(&self) -> tokio::sync::watch::Receiver<Option<ProjectionSnapshot>> {
        self.projections.subscribe()
    }
    /// Observes process-local driving, independently of durable Goal state.
    pub fn goal_changes(&self) -> tokio::sync::watch::Receiver<Option<Result<GoalLiveState>>> {
        self.goal.subscribe()
    }
    /// Observes exact pending identity and known rejection independently of live/projection updates.
    pub fn goal_control_changes(&self) -> tokio::sync::watch::Receiver<GoalControlState> {
        self.goal_control.subscribe()
    }

    /// Reads one current-Turn page; an absent active Turn has no process-local Jobs.
    pub async fn jobs(
        &self,
        page: Option<rsi_agent_turn_protocol::TurnJobsRequest>,
    ) -> Result<Option<JobsSnapshot>> {
        if self.stop.is_cancelled() {
            return Err(SessionError::ShuttingDown);
        }
        let _permit = self
            .submissions
            .clone()
            .try_acquire_owned()
            .map_err(|_| SessionError::Capacity)?;
        tokio::select! { biased;
            () = self.stop.cancelled() => Err(SessionError::ShuttingDown),
            result = async {
                let request = if let Some(request) = page { request } else {
                        let inspection = crate::read_with_capacity_retry(&self.execution, || self.handle.inspect()).await?;
                        let Some(turn_id) = inspection.active_turn_id else { return Ok(None); };
                        rsi_agent_turn_protocol::TurnJobsRequest { turn_id, generation: None, after: None, limit: 16 }
                };
                crate::read_with_capacity_retry(&self.execution, || self.handle.read_jobs(request.clone())).await.map(Some)
            } => result,
        }
    }

    /// Submits once or checks an exact command receipt without consulting the driver.
    ///
    /// # Panics
    /// Panics if a prior panic poisoned controller admission.
    pub fn goal_operation(
        self: &Arc<Self>,
        operation: GoalOperation,
    ) -> BoxFuture<'static, Result<SessionCommandReceipt>> {
        let _admission = self
            .admission
            .lock()
            .expect("controller admission poisoned");
        if self.stop.is_cancelled() {
            return Box::pin(async { Err(SessionError::ShuttingDown) });
        }
        let Ok(permit) = self.submissions.clone().try_acquire_owned() else {
            return Box::pin(async { Err(SessionError::Capacity) });
        };
        let (request, check) = match operation {
            GoalOperation::Submit(request) => {
                if !self.goal_control.send_if_modified(|state| {
                    if matches!(state, GoalControlState::Pending(_)) {
                        return false;
                    }
                    *state = GoalControlState::Pending(request.clone());
                    true
                }) {
                    return Box::pin(async {
                        Err(SessionError::Invalid(
                            "Reconcile the unresolved Goal control first".into(),
                        ))
                    });
                }
                (request, false)
            }
            GoalOperation::Check(id) => match &*self.goal_control.borrow() {
                GoalControlState::Pending(request) if request.request_id == id => {
                    (request.clone(), true)
                }
                _ => {
                    return Box::pin(async {
                        Err(SessionError::Invalid(
                            "This Goal control is no longer pending".into(),
                        ))
                    });
                }
            },
        };
        let controller = self.clone();
        let request_id = request.request_id.clone();
        let fallback = SessionError::CommandOutcomeUnknown {
            request_id: request_id.clone(),
        };
        let task = self.execution.spawn(self.tasks.track_future(async move {
            let _permit = permit;
            let work = async {
                if check {
                    let invocation = request.invocation().map_err(|error| SessionError::Invalid(error.to_string()))?;
                    crate::query_command_result(controller.handle.as_ref(), &invocation).await
                } else {
                    controller.handle.control_goal(request).await.map(|receipt| receipt.command)
                }
            };
            let result = tokio::select! { biased;
                () = controller.stop.cancelled() => return Err(SessionError::CommandOutcomeUnknown { request_id }),
                result = work => result,
            };
            let uncertain = matches!(&result, Err(SessionError::CommandOutcomeUnknown { .. } | SessionError::Api(rsi_api_protocol::ApiError::OutcomeUnknown)));
            if !uncertain {
                controller.goal_control.send_if_modified(|state| {
                    if !matches!(state, GoalControlState::Pending(request) if request.request_id == request_id) {
                        return false;
                    }
                    *state = match &result {
                        Ok(_) => GoalControlState::Idle,
                        Err(error) => GoalControlState::Rejected { request_id, diagnostic: rejection_diagnostic(error) },
                    };
                    true
                });
            }
            if result.is_ok() || uncertain { controller.start_observing(ObservationCursor::default()); }
            result
        }));
        Box::pin(async move { task.await.unwrap_or(Err(fallback)) })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rejection_diagnostic_preserves_utf8_within_the_session_bound() {
        let error = super::SessionError::Invalid("证".repeat(4096));
        let diagnostic = super::rejection_diagnostic(&error);
        assert!(diagnostic.len() <= rsi_agent_session_protocol::MAXIMUM_AGENT_DIAGNOSTIC_BYTES);
        assert!(error.to_string().starts_with(&diagnostic));
        assert!(diagnostic.ends_with('证'));
    }
}
