//! Exact Session draft/Workspace ownership behind the Host controller's narrow bridge.

use super::{HandleState, LocalSessionHandle, SessionError, TurnError};
use async_trait::async_trait;
use futures_util::StreamExt;
use rsi_agent_goal::{GOAL_DOMAIN, GoalState, RoundOutcome, RoundSettlement};
use rsi_agent_session_protocol::{
    CommandRevision, ContinuationInput, DomainRequestId, DomainRevision, DomainStateView,
    MessageId, SessionCommandInvocation, SessionCommandReceipt, SessionId,
};
use rsi_agent_turn_protocol::{
    CancelTarget, ContinuationBinding, ContinuationLease, DomainMutationReceipt, MessageReceipt,
    MessageState, SessionContinuations, SubmitSession,
};
use rsi_goal::{GoalError, GoalResult, GoalSession, GoalSnapshot};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

impl LocalSessionHandle {
    pub(super) async fn dispatch_goal(
        &self,
        request: rsi_goal::GoalControl,
        activate_edit: bool,
    ) -> super::Result<rsi_goal::GoalControlReceipt> {
        use rsi_agent_goal::GoalAction;
        if matches!(
            request.action,
            GoalAction::Cancel { .. }
                | GoalAction::Block { .. }
                | GoalAction::Complete {
                    source: rsi_agent_goal::GoalCompleter::Owner
                        | rsi_agent_goal::GoalCompleter::Plugin { .. },
                    ..
                }
        ) {
            self.require_host_owner()?;
        }
        let _admission = self.admit_mutation()?;
        let _activity = self.begin_activity()?;
        let request_id = request.request_id.clone();
        self.services
            .goals
            .as_ref()
            .ok_or_else(|| SessionError::NotFound("Goal controller".into()))?
            .control_with_activation(Arc::new(self.clone()), request, activate_edit)
            .await
            .map_err(|error| match error {
                GoalError::Conflict => SessionError::CommandConflict { request_id },
                other => session_error(other),
            })
    }

    fn continuation_service(&self) -> GoalResult<&Arc<dyn SessionContinuations>> {
        self.services
            .continuations
            .as_ref()
            .ok_or(GoalError::Unavailable)
    }

    async fn goal_snapshot(&self) -> GoalResult<GoalSnapshot> {
        let activity = self.begin_read().map_err(goal_error)?;
        tokio::select! {
            biased;
            () = activity.0.retiring().cancelled() => Err(goal_error(SessionError::ShuttingDown)),
            result = async {
                let state = self.reconciled_state().await.map_err(goal_error)?;
                let header = state.header().map_err(goal_error)?.clone();
                let (revision, domain) = if let HandleState::Fresh(draft) = &*state {
                    let snapshot = draft
                        .baseline()
                        .initial_state(GOAL_DOMAIN).cloned()
                        .ok_or(GoalError::Unavailable)?;
                    (
                        draft.revision(),
                        DomainStateView {
                            revision: DomainRevision::new(0),
                            snapshot,
                        },
                    )
                } else {
                    drop(state);
                    let page = self.services
                        .store
                        .read_domain_states(self.session_id(), None, Some(GOAL_DOMAIN))
                        .await
                        .map_err(backend)?;
                    let state = page
                        .states
                        .into_iter()
                        .next()
                        .ok_or(GoalError::Unavailable)?;
                    (
                        CommandRevision::Durable {
                            control_seq: page.durable_control_seq,
                        },
                        DomainStateView {
                            revision: state.head.revision,
                            snapshot: state.snapshot,
                        },
                    )
                };
                let state = GoalState::decode(&domain.snapshot).map_err(GoalError::Invalid)?;
                Ok(GoalSnapshot {
                    header,
                    revision,
                    domain,
                    state,
                })
            } => result,
        }
    }

    async fn retain_goal(
        &self,
        binding: ContinuationBinding,
        armed: bool,
    ) -> GoalResult<ContinuationLease> {
        let _activity = self.begin_activity().map_err(goal_error)?;
        let state = self.reconciled_state().await.map_err(goal_error)?;
        let session = if let HandleState::Fresh(draft) = &*state {
            SubmitSession::Fresh(draft.freeze())
        } else {
            SubmitSession::Resume(
                self.services
                    .turns
                    .prepare_resume(self.session_id())
                    .await
                    .map_err(turn_error)?,
            )
        };
        let service = self.continuation_service()?;
        if armed {
            let execution = self
                .prepare_workspace(session.header())
                .await
                .map_err(goal_error)?;
            let session = Self::bind_submission(session, execution).map_err(goal_error)?;
            service.arm(session, binding).await.map_err(turn_error)
        } else {
            service
                .retain_for_settlement(session, binding)
                .await
                .map_err(turn_error)
        }
    }

    async fn goal_round_outcome(&self, message: &MessageId) -> GoalResult<Option<RoundSettlement>> {
        let receipt = self
            .services
            .turns
            .message_status(self.session_id(), message)
            .await
            .map_err(turn_error)?;
        match receipt.state {
            MessageState::Pending => Ok(None),
            MessageState::Discarded {
                reason: rsi_agent_session_protocol::MessageDiscardReason::ContinuationDisarmed,
                ..
            } => Ok(Some(RoundSettlement::ContinuationDisarmed)),
            MessageState::Discarded { .. } => Ok(Some(RoundSettlement::Discarded)),
            MessageState::Claimed { turn_id, .. } => {
                let outcome = self
                    .services
                    .turns
                    .outcome(self.session_id(), &turn_id)
                    .await
                    .map_err(turn_error)?;
                Ok(outcome.map(|outcome| RoundSettlement::Turn {
                    turn_id,
                    outcome: RoundOutcome::from(&outcome),
                }))
            }
        }
    }
}

#[async_trait]
impl GoalSession for LocalSessionHandle {
    fn session_id(&self) -> &SessionId {
        self.session_id()
    }

    async fn snapshot(&self) -> GoalResult<GoalSnapshot> {
        deadline(self.goal_snapshot()).await
    }

    async fn application_command(
        &self,
        invocation: SessionCommandInvocation,
    ) -> GoalResult<SessionCommandReceipt> {
        self.dispatch_command(invocation).await.map_err(goal_error)
    }

    async fn command_status(
        &self,
        request: &DomainRequestId,
    ) -> GoalResult<Option<SessionCommandReceipt>> {
        rsi_session_protocol::SessionHandle::command_status(self, request)
            .await
            .map_err(goal_error)
    }

    async fn arm(&self, binding: ContinuationBinding) -> GoalResult<ContinuationLease> {
        deadline(self.retain_goal(binding, true)).await
    }
    async fn retain_for_settlement(
        &self,
        binding: ContinuationBinding,
    ) -> GoalResult<ContinuationLease> {
        deadline(self.retain_goal(binding, false)).await
    }

    async fn wait_idle(
        &self,
        lease: &ContinuationLease,
        cancellation: CancellationToken,
    ) -> GoalResult<()> {
        self.continuation_service()?
            .wait_idle(lease, cancellation)
            .await
            .map_err(turn_error)
    }
    async fn reserve_initial(
        &self,
        lease: &ContinuationLease,
        invocation: SessionCommandInvocation,
        input: ContinuationInput,
    ) -> GoalResult<MessageReceipt> {
        let _activity = self.begin_activity().map_err(goal_error)?;
        let header = self.reconciled_header().await.map_err(goal_error)?;
        let selected = self.current_model_selection().await.map_err(goal_error)?;
        self.validate_model_selection(&selected)
            .map_err(goal_error)?;
        let mut state = rsi_counters::observe!(Locking, self.state.lock().await);
        let HandleState::Fresh(draft) = &*state else {
            return Err(GoalError::Busy);
        };
        if draft.revision() != invocation.expected_revision {
            return Err(GoalError::Busy);
        }
        self.validate_workspace(&header, lease.execution())
            .await
            .map_err(goal_error)?;
        let result = self
            .continuation_service()?
            .reserve_initial(lease, draft.freeze(), invocation, input)
            .await;
        let enrollment = self
            .reconcile_fresh_submission(&mut state, result.is_ok())
            .await;
        let receipt = result.map_err(turn_error)?;
        enrollment.map_err(goal_error)?;
        Ok(receipt)
    }

    async fn internal_command(
        &self,
        lease: &ContinuationLease,
        invocation: SessionCommandInvocation,
        input: Option<ContinuationInput>,
    ) -> GoalResult<DomainMutationReceipt> {
        let prepared = self
            .services
            .turns
            .prepare_resume(self.session_id())
            .await
            .map_err(turn_error)?;
        self.continuation_service()?
            .execute(
                lease,
                prepared,
                invocation,
                input.map_or(
                    rsi_agent_turn_protocol::ContinuationAction::Settle,
                    rsi_agent_turn_protocol::ContinuationAction::Reserve,
                ),
            )
            .await
            .map_err(turn_error)
    }

    async fn internal_status(
        &self,
        lease: &ContinuationLease,
        request: &DomainRequestId,
    ) -> GoalResult<Option<DomainMutationReceipt>> {
        self.continuation_service()?
            .query(lease, request)
            .await
            .map_err(turn_error)
    }

    async fn message_status(&self, message: &MessageId) -> GoalResult<Option<MessageReceipt>> {
        match self
            .services
            .turns
            .message_status(self.session_id(), message)
            .await
        {
            Ok(receipt) => Ok(Some(receipt)),
            Err(TurnError::MessageNotFound { .. } | TurnError::SessionNotFound(_)) => Ok(None),
            Err(error) => Err(turn_error(error)),
        }
    }

    async fn wait_round(
        &self,
        message: &MessageId,
        cancellation: CancellationToken,
    ) -> GoalResult<RoundSettlement> {
        let mut changes = self
            .services
            .projection_service
            .watch_projection_changes(self.session_id())
            .map_err(turn_error)?;
        loop {
            let outcome = tokio::select! {
                biased;
                () = cancellation.cancelled() => return Err(GoalError::ShuttingDown),
                outcome = deadline(self.goal_round_outcome(message)) => outcome?,
            };
            if let Some(outcome) = outcome {
                return Ok(outcome);
            }
            tokio::select! {
                biased;
                () = cancellation.cancelled() => return Err(GoalError::ShuttingDown),
                update = changes.next() => if update.is_none() { return Err(GoalError::Backend("Goal outcome observation ended".into())); },
            }
        }
    }

    async fn discard_if_pending(
        &self,
        lease: &ContinuationLease,
        message: &MessageId,
    ) -> GoalResult<Option<MessageReceipt>> {
        match self
            .continuation_service()?
            .discard_if_pending(lease, message)
            .await
        {
            Ok(receipt) => Ok(Some(receipt)),
            Err(TurnError::MessageNotFound { .. } | TurnError::SessionNotFound(_)) => Ok(None),
            Err(error) => Err(turn_error(error)),
        }
    }

    async fn cancel(&self, message: &MessageId) -> GoalResult<()> {
        self.services
            .turns
            .cancel_target(
                self.session_id(),
                CancelTarget::Message(message.clone()),
                None,
            )
            .await
            .map_err(turn_error)?;
        Ok(())
    }
}

async fn deadline<T>(future: impl std::future::Future<Output = GoalResult<T>>) -> GoalResult<T> {
    tokio::time::timeout(std::time::Duration::from_secs(30), future)
        .await
        .map_err(|_| GoalError::Backend("Goal state read or preparation deadline elapsed".into()))?
}

fn backend(error: impl std::fmt::Display) -> GoalError {
    GoalError::Backend(error.to_string())
}

fn goal_error(error: SessionError) -> GoalError {
    match error {
        SessionError::Invalid(message) => GoalError::Invalid(message),
        SessionError::NotFound(_) => GoalError::Unavailable,
        SessionError::CommandRevisionConflict { expected, actual } => {
            GoalError::RevisionConflict { expected, actual }
        }
        SessionError::CommandConflict { .. } | SessionError::MessageConflict { .. } => {
            GoalError::Conflict
        }
        SessionError::CommandOutcomeUnknown { request_id } => {
            GoalError::OutcomeUnknown(request_id.to_string())
        }
        SessionError::Capacity => GoalError::Capacity,
        SessionError::ShuttingDown => GoalError::ShuttingDown,
        other => backend(other),
    }
}

fn turn_error(error: TurnError) -> GoalError {
    match error {
        TurnError::ContinuationDisarmed | TurnError::ExecutionUnavailable => GoalError::Disarmed,
        TurnError::SessionBusy => GoalError::Busy,
        TurnError::ExecutionOutcomeUnknown => GoalError::ExecutionOutcomeUnknown,
        TurnError::DomainOutcomeUnknown { request_id } => GoalError::OutcomeUnknown(request_id),
        TurnError::CommandRevisionConflict { expected, actual } => {
            GoalError::RevisionConflict { expected, actual }
        }
        TurnError::DomainRequestConflict { .. } | TurnError::MessageConflict { .. } => {
            GoalError::Conflict
        }
        TurnError::Invalid(message) => GoalError::Invalid(message),
        TurnError::Capacity | TurnError::ObserverCapacity | TurnError::ProjectionCapacity => {
            GoalError::Capacity
        }
        TurnError::ShuttingDown => GoalError::ShuttingDown,
        other => backend(other),
    }
}

pub(super) fn session_error(error: GoalError) -> SessionError {
    match error {
        GoalError::Unavailable => SessionError::NotFound("Goal controller or state".into()),
        GoalError::ExecutionOutcomeUnknown => {
            SessionError::Api(rsi_api_protocol::ApiError::OutcomeUnknown)
        }
        GoalError::Capacity | GoalError::Busy => SessionError::Capacity,
        GoalError::ShuttingDown => SessionError::ShuttingDown,
        GoalError::Invalid(message) => SessionError::Invalid(message),
        GoalError::RevisionConflict { expected, actual } => {
            SessionError::CommandRevisionConflict { expected, actual }
        }
        GoalError::OutcomeUnknown(request_id) => match DomainRequestId::new(request_id) {
            Ok(request_id) => SessionError::CommandOutcomeUnknown { request_id },
            Err(error) => SessionError::Backend(error.to_string()),
        },
        other => SessionError::Backend(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn execution_uncertainty_survives_goal_and_session_projection() {
        assert!(matches!(
            super::session_error(super::turn_error(
                rsi_agent_turn_protocol::TurnError::ExecutionOutcomeUnknown
            )),
            rsi_session_protocol::SessionError::Api(rsi_api_protocol::ApiError::OutcomeUnknown)
        ));
    }

    #[test]
    fn goal_contention_remains_a_retryable_session_error() {
        assert!(matches!(
            super::session_error(rsi_goal::GoalError::Busy),
            rsi_session_protocol::SessionError::Capacity
        ));
    }
}
