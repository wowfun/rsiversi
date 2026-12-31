use super::{
    Arc, Result, SessionApprovalControl, SessionId, TurnError, TurnService, map_question_error,
    map_turn_error,
};
use futures_util::StreamExt as _;
use rsi_session_protocol::{
    ApprovalSessions, InteractionRetention, InteractionSnapshot, InteractionStream,
};
use rsi_user_questions_protocol::{PendingChanges, UserQuestions};

pub(super) fn rule_invocation(
    answer: rsi_session_protocol::RememberApproval,
    request: &rsi_approval_protocol::ApprovalRequest,
) -> Option<rsi_agent_session_protocol::SessionCommandInvocation> {
    use rsi_agent_session_protocol::{
        CommandArguments, CommandRevision, ContributionId, SessionCommandInvocation,
        SessionPermission,
    };
    let tool = request.action().strip_prefix("run tool ")?;
    let review = request.review()?;
    let execution = review.execution.as_ref();
    let location = execution.map_or(&rsi_execution::ExecutionLocation::Local, |e| {
        e.binding().location()
    });
    let workspace = execution
        .map(rsi_execution::ExecutionReview::workspace)
        .filter(|root| *root != review.cwd);
    let arguments = serde_json::json!({
        "action":"save",
        "rule":{
            "allow": answer.decision == rsi_approval_protocol::ApprovalDecision::AllowOnce,
            "scope":{
                "tool_name":tool, "request_sha256":review.request_sha256, "sandbox":review.sandbox,
                "coordinates":{"location":location, "path":review.cwd},
                "target_revision":execution.map(|e| e.binding().target_revision()),
                "workspace":workspace,
            },
        },
    });
    Some(SessionCommandInvocation {
        command: ContributionId::new(SessionPermission::REMEMBER)
            .expect("permission command identity"),
        request_id: answer.request_id,
        expected_revision: CommandRevision::Durable {
            control_seq: answer.control_seq,
        },
        arguments: CommandArguments::new(arguments).ok()?,
    })
}

impl super::LocalSessionHandle {
    pub(super) async fn require_approval_owner(&self, owner: &SessionId) -> Result<()> {
        let sessions = self
            .services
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
    host_owner: bool,
) -> Result<InteractionSnapshot> {
    if selected.members().is_empty() {
        return Ok(InteractionSnapshot::default());
    }
    let reservation = retention.reserve_collection().await?;
    let (approval_snapshot, response) = approvals
        .pending_for_sessions(selected, host_owner.then_some(root))
        .await?;
    let question_snapshot = match questions {
        Some(questions) => questions
            .pending(root.as_str())
            .await
            .map_err(map_question_error)?,
        None => Vec::new(),
    };
    reservation.retain(approval_snapshot, question_snapshot, response)
}

pub(super) async fn observe(
    root: SessionId,
    tree_root: SessionId,
    turns: Arc<dyn TurnService>,
    approvals: Arc<dyn SessionApprovalControl>,
    questions: Option<Arc<dyn UserQuestions>>,
    retention: InteractionRetention,
    host_owner: bool,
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
    let initial = collect(
        &retention,
        &approvals,
        questions.as_ref(),
        &root,
        &members,
        host_owner,
    )
    .await?;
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
            let next = collect(&retention, &approvals, questions.as_ref(), &root, &members, host_owner).await?;
            let empty = next.is_empty();
            if !empty || !was_empty {
                yield next;
            }
            was_empty = empty;
        }
    }))
}

#[test]
fn remembered_rule_uses_the_accepted_local_or_ssh_review() {
    use rsi_agent_session_protocol::{
        CommandRevision, DomainRequestId, PermissionRule, SessionPermission,
    };
    use rsi_approval_protocol::{
        ApprovalDecision, ApprovalRequest, ApprovalReview, ApprovalSubject,
    };
    use rsi_execution::{
        ExecutionBinding, ExecutionLocation, ExecutionReview, ExecutionTargetId, HostEpoch,
    };
    use serde_json::json;

    let ssh = ExecutionLocation::Ssh {
        target: ExecutionTargetId::parse("1".repeat(32)).unwrap(),
    };
    let binding =
        ExecutionBinding::new(HostEpoch::from_bytes([1; 16]), ssh.clone(), 22, 3, 4, 5).unwrap();
    let remote = ExecutionReview::new(binding, None, "/w".into()).unwrap();
    for (execution, location, decision) in [
        (Some(remote), ssh, ApprovalDecision::Deny),
        (None, ExecutionLocation::Local, ApprovalDecision::AllowOnce),
    ] {
        let answer = rsi_session_protocol::RememberApproval {
            id: "one".into(),
            decision,
            request_sha256: "a".repeat(64),
            request_id: DomainRequestId::new("remember").unwrap(),
            control_seq: 19,
        };
        let request = ApprovalRequest::new(
            ApprovalSubject::new("child", "turn", "effect").unwrap(),
            answer.id.clone(),
            "run tool bash".into(),
            "continue?".into(),
            Some(ApprovalReview {
                can_remember: true,
                arguments: json!({"command":"cat README"}),
                request_sha256: answer.request_sha256.clone(),
                cwd: "/w/dir".into(),
                sandbox: "read-only".into(),
                execution,
            }),
        )
        .unwrap();
        let command = rule_invocation(answer, &request).unwrap();
        assert_eq!(command.command.as_str(), SessionPermission::REMEMBER);
        assert_eq!(
            command.expected_revision,
            CommandRevision::Durable { control_seq: 19 }
        );
        let rule: PermissionRule =
            serde_json::from_value(command.arguments.value()["rule"].clone()).unwrap();
        rule.scope.validate().unwrap();
        assert_eq!(rule.allow, decision == ApprovalDecision::AllowOnce);
        assert!(rule.scope.matches(
            "bash",
            &"a".repeat(64),
            &rsi_execution::ExecutionCoordinates::new(location, "/w/dir").unwrap(),
            rsi_sandbox::SandboxMode::ReadOnly,
            request.review().unwrap().execution.as_ref()
        ));
    }
}
