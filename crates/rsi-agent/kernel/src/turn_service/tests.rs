use super::*;
use rsi_agent_store_protocol::{
    StoreAgentDescendantStatus, StoreAgentSessionStatus, StoreAgentSubtreeSnapshot,
};

fn status(id: &str) -> StoreAgentSessionStatus {
    StoreAgentSessionStatus {
        inbox_paused: false,
        session_id: SessionId::new(id).unwrap(),
        durable_control_seq: 0,
        last_settled_control_seq: 0,
        has_open_turn: false,
        has_active_activation: false,
        has_waking_message: false,
    }
}

fn descendant(id: &str, parent: &SessionId, segments: Vec<u16>) -> StoreAgentDescendantStatus {
    StoreAgentDescendantStatus {
        status: status(id),
        execution_owner: rsi_agent_session_protocol::ExecutionOwner::TurnActivation {
            session_id: parent.clone(),
            turn_id: TurnId::new("turn").unwrap(),
        },
        parent_session_id: parent.clone(),
        task_name: id.into(),
        path: AgentPath::new(segments).unwrap(),
    }
}

#[test]
fn sparse_sibling_paths_reuse_the_first_gap_without_ignoring_high_task_names() {
    let parent = AgentPath::new(vec![7]).unwrap();
    let first = AgentPath::new(vec![7, 1]).unwrap();
    let high = AgentPath::new(vec![7, u16::MAX]).unwrap();
    let siblings = [("sparse", &high), ("first", &first)];
    assert_eq!(
        next_child_path(&parent, "next", siblings.into_iter())
            .unwrap()
            .segments(),
        &[7, 2]
    );
    assert!(matches!(
        next_child_path(&parent, "sparse", siblings.into_iter()),
        Err(TurnError::Invalid(_))
    ));
}

#[test]
fn live_limit_counts_each_busy_descendant_once_and_paths_only_use_siblings() {
    let limits = SubagentLimits {
        max_depth: 3,
        max_live: 2,
        default_model: None,
        allowed_models: None,
    };
    let mut session = status("root");
    session.has_open_turn = true;
    let mut first = descendant("a", &session.session_id, vec![1]);
    first.status.has_open_turn = true;
    first.status.has_active_activation = true;
    let nested = descendant("b", &first.status.session_id, vec![1, 2]);
    let idle = descendant("c", &session.session_id, vec![3]);
    let mut tree = StoreAgentSubtreeSnapshot {
        session,
        descendants: vec![first, nested, idle],
    };
    let next = |snapshot: &StoreAgentSubtreeSnapshot| {
        limits.child_path(
            snapshot,
            &snapshot.session.session_id,
            &AgentPath::root(),
            "b",
        )
    };
    assert_eq!(next(&tree).unwrap().segments(), &[2]);
    tree.descendants[1].status.has_waking_message = true;
    assert!(matches!(next(&tree), Err(TurnError::Capacity)));
    tree.descendants[1].status.has_waking_message = false;
    tree.descendants[1].status.has_active_activation = true;
    assert!(matches!(next(&tree), Err(TurnError::Capacity)));
    tree.descendants[0].status = status("a");
    assert_eq!(next(&tree).unwrap().segments(), &[2]);
}

#[tokio::test(start_paused = true)]
async fn nested_admission_orders_shared_tree_and_sibling_keys_without_relocking() {
    let admission = SubmissionAdmission::new();
    let root = SessionId::new("root").unwrap();
    let parent = SessionId::new("a").unwrap();
    let child = SessionId::new("b").unwrap();
    let lease = admission
        .acquire_until(&mut [&root, &child, &parent], &admission.closed)
        .await
        .unwrap();
    let other = SessionId::new("other").unwrap();
    let second = SessionId::new("second").unwrap();
    let mut keys = [&second, &other, &root];
    let competing = admission.acquire_until(&mut keys, &admission.closed);
    tokio::pin!(competing);
    assert!(futures_util::poll!(&mut competing).is_pending());
    drop(lease);
    drop(competing.await.unwrap());
    assert!(admission.acquire_pair(&root, Some(&root)).await.is_ok());
}

#[test]
fn subagent_allowed_models_controls_explicit_child_overrides() {
    let allowed_route = rsi_ai_protocol::ModelRef::new("fixture", "fast").unwrap();
    let other_route = rsi_ai_protocol::ModelRef::new("fixture", "slow").unwrap();

    // Unset allowed_models leaves explicit model selection unrestricted.
    assert!(
        SubagentLimits::DURABLE
            .authorize_explicit_model(Some(&other_route))
            .is_ok()
    );

    // Explicit empty allowlist forbids explicit overrides while still allowing omitted model.
    let forbid_all = SubagentLimits {
        max_depth: 3,
        max_live: 4,
        default_model: Some(allowed_route.clone()),
        allowed_models: Some(vec![]),
    };
    assert!(forbid_all.authorize_explicit_model(None).is_ok());
    assert!(matches!(
        forbid_all.authorize_explicit_model(Some(&allowed_route)),
        Err(TurnError::Invalid(_))
    ));

    // Non-empty allowlist admits listed routes and rejects unlisted routes.
    let restricted = SubagentLimits {
        max_depth: 3,
        max_live: 4,
        default_model: None,
        allowed_models: Some(vec![allowed_route.clone()]),
    };
    assert!(
        restricted
            .authorize_explicit_model(Some(&allowed_route))
            .is_ok()
    );
    assert!(matches!(
        restricted.authorize_explicit_model(Some(&other_route)),
        Err(TurnError::Invalid(_))
    ));
}
