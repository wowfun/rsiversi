use super::{
    Arc, Result, SessionApprovalControl, SessionId, TurnError, TurnService, map_question_error,
    map_turn_error,
};
use futures_util::StreamExt as _;
use rsi_session_protocol::{
    ApprovalSessions, InteractionRetention, InteractionSnapshot, InteractionStream,
};
use rsi_user_questions_protocol::{PendingChanges, UserQuestions};

impl super::LocalSessionHandle {
    pub(super) async fn require_approval_owner(&self, owner: &SessionId) -> Result<()> {
        let sessions = self
            .turns
            .tree_sessions(self.session_id())
            .await
            .map_err(map_turn_error)?;
        if sessions.contains(owner) {
            return Ok(());
        }
        Err(super::SessionError::Invalid(
            "approval owner is outside the attached Session's subtree".into(),
        ))
    }
}

async fn tree_members(turns: &Arc<dyn TurnService>, root: &SessionId) -> Result<ApprovalSessions> {
    match turns.tree_sessions(root).await {
        Ok(members) => ApprovalSessions::new(members),
        Err(TurnError::SessionNotFound(_)) => Ok(ApprovalSessions::default()),
        Err(error) => Err(map_turn_error(error)),
    }
}

async fn collect(
    retention: &InteractionRetention,
    approvals: &Arc<dyn SessionApprovalControl>,
    questions: Option<&Arc<dyn UserQuestions>>,
    root: &SessionId,
    selected: &ApprovalSessions,
) -> Result<InteractionSnapshot> {
    if selected.members().is_empty() {
        return Ok(InteractionSnapshot::default());
    }
    let reservation = retention.reserve_collection().await?;
    let approval_snapshot = approvals.pending_for_sessions(selected).await?;
    let question_snapshot = match questions {
        Some(questions) => questions
            .pending(root.as_str())
            .await
            .map_err(map_question_error)?,
        None => Vec::new(),
    };
    reservation.retain(approval_snapshot, question_snapshot)
}

pub(super) async fn observe(
    root: SessionId,
    tree_root: SessionId,
    turns: Arc<dyn TurnService>,
    approvals: Arc<dyn SessionApprovalControl>,
    questions: Option<Arc<dyn UserQuestions>>,
    retention: InteractionRetention,
) -> Result<InteractionStream> {
    let mut tree = turns
        .watch_tree_membership(&tree_root)
        .map_err(map_turn_error)?;
    let mut members = tree_members(&turns, &root).await?;
    let mut approval_changes = approvals.watch_pending(&members)?;
    let mut question_changes: PendingChanges = match &questions {
        Some(questions) => questions
            .watch_pending(&[root.as_str().to_owned()])
            .map_err(map_question_error)?,
        None => Box::pin(futures_util::stream::pending()),
    };
    let initial = collect(&retention, &approvals, questions.as_ref(), &root, &members).await?;
    Ok(Box::pin(async_stream::try_stream! {
        let mut was_empty = initial.is_empty();
        yield initial;
        loop {
            let membership_changed = tokio::select! {
                next = tree.next() => { if next.is_none() { break; } true }
                next = approval_changes.next() => { if next.is_none() { break; } false }
                next = question_changes.next() => { if next.is_none() { break; } false }
            };
            if membership_changed {
                members = tree_members(&turns, &root).await?;
                // Reuse our slot. The new watch precedes the complete snapshot.
                drop(approval_changes);
                approval_changes = approvals.watch_pending(&members)?;
            }
            // The selected revision has been marked before collecting; changes
            // during collection remain pending for the next iteration.
            let next = collect(&retention, &approvals, questions.as_ref(), &root, &members).await?;
            let empty = next.is_empty();
            if !empty || !was_empty {
                yield next;
            }
            was_empty = empty;
        }
    }))
}
