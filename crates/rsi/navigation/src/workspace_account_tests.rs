use super::*;
use rsi_navigation_api::{OrderMembership, OrderScope, SummaryRequest};

async fn exact(owner: &Arc<Navigation>, sessions: Vec<SessionId>) -> Vec<Option<WorkspaceId>> {
    let page = owner
        .summaries(
            &CallOrigin::Local,
            SummaryRequest {
                sessions,
                metadata_revision: None,
            },
        )
        .unwrap()
        .await
        .unwrap();
    page.entries
        .into_iter()
        .map(|entry| entry.unwrap().workspace)
        .collect()
}

#[tokio::test]
async fn attachment_enrolls_only_the_named_session_once() {
    use std::sync::atomic::Ordering::SeqCst;
    let mut owner = owner().await;
    let record = workspace_record(
        ExecutionCoordinates::new(
            rsi_agent_session_protocol::ExecutionLocation::Local,
            "/unregistered",
        )
        .unwrap(),
    );
    let workspace = record.id.clone();
    let other = workspace_record(
        ExecutionCoordinates::new(
            rsi_agent_session_protocol::ExecutionLocation::Local,
            "/other",
        )
        .unwrap(),
    );
    let other_id = other.id.clone();
    let workspaces = Arc::new(Workspaces {
        records: [(workspace.clone(), record), (other_id.clone(), other)].into(),
        ..Default::default()
    });
    Arc::get_mut(&mut owner).unwrap().workspace = workspaces.clone();
    let first = SessionId::new("row-001").unwrap();
    let sibling = SessionId::new("row-002").unwrap();
    assert!(!owner.workspace_contains(&workspace, &first));
    let mut directory = owner.directory_changes();
    let archive = owner.archive_changes();
    for first_attachment in [true, false] {
        owner
            .attach_workspace_session(CallOrigin::Local, workspace.clone(), first.clone())
            .unwrap()
            .await
            .unwrap();
        assert!(owner.workspace_contains(&workspace, &first));
        assert_eq!(owner.document().revision, 1);
        assert_eq!(directory.has_changed().unwrap(), first_attachment);
        directory.borrow_and_update();
        assert!(!archive.has_changed().unwrap());
    }
    assert!(!owner.workspace_contains(&workspace, &sibling));
    assert!(
        owner
            .attach_workspace_session(CallOrigin::Local, other_id.clone(), first.clone())
            .unwrap()
            .await
            .is_err()
    );
    assert!(!owner.workspace_contains(&other_id, &first));
    workspaces.calls.store(0, SeqCst);
    assert_eq!(
        exact(&owner, vec![sibling, first.clone()]).await,
        [None, Some(workspace.clone())]
    );
    assert_eq!(workspaces.calls.swap(0, SeqCst), 1);
    assert_eq!(account(&owner, &workspace).await, [first]);
    assert_eq!(workspaces.calls.swap(0, SeqCst), 1);
    assert!(account(&owner, &other_id).await.is_empty());
    assert!(owner.document().workspace_orders[&workspace].updated_at_ms > 0);
    assert_eq!(owner.document().revision, 1);
    owner.close().await;
}

#[tokio::test]
async fn enrollment_extends_an_exclusive_index_and_preserves_a_retained_read() {
    let mut owner = owner().await;
    let record = workspace_record(
        ExecutionCoordinates::new(
            rsi_agent_session_protocol::ExecutionLocation::Local,
            "/unregistered",
        )
        .unwrap(),
    );
    let workspace = record.id.clone();
    Arc::get_mut(&mut owner).unwrap().workspace = Arc::new(Workspaces {
        records: [(workspace.clone(), record)].into(),
        ..Default::default()
    });
    let attach = |session: &SessionId| {
        owner
            .attach_workspace_session(
                CallOrigin::Local,
                WorkspaceId::parse(workspace.to_string()).unwrap(),
                session.clone(),
            )
            .unwrap()
    };
    let [one, two, three] = [1, 2, 3].map(|n| SessionId::new(format!("row-{n:03}")).unwrap());

    attach(&one).await.unwrap();
    assert!(owner.workspace_contains(&workspace, &one));
    let index = Arc::as_ptr(owner.document().members.get().unwrap());
    attach(&two).await.unwrap();
    let pair = owner.document();
    assert_eq!(
        Arc::as_ptr(pair.members.get().expect("retained index")),
        index
    );
    assert_eq!(
        account(&owner, &workspace).await,
        [two.clone(), one.clone()]
    );

    let (key, _) = pair.workspace_orders.get_key_value(&workspace).unwrap();
    assert!(std::ptr::eq(
        pair.membership(&two).unwrap().as_str(),
        key.as_str()
    ));
    attach(&three).await.unwrap();
    assert!(pair.account_member(&three).is_none());
    assert_eq!(
        pair.workspace_orders[&workspace].members,
        [two.clone(), one.clone()]
    );
    assert_eq!(account(&owner, &workspace).await, [three, two, one]);
    owner.close().await;
}

async fn seed_members(
    owner: &Navigation,
    domain: &TestDomain,
    workspace: &WorkspaceId,
    members: Vec<SessionId>,
) {
    let mut document = Document::default();
    document.workspace_orders.insert(
        workspace.clone(),
        Arc::new(WorkspaceAccount {
            updated_at_ms: 1,
            members,
        }),
    );
    document.validate().unwrap();
    domain.seed_document(&document).await;
    owner.state.lock().unwrap().document = Arc::new(document);
}

#[tokio::test]
async fn purging_the_last_member_keeps_the_workspace_clock_after_reopen() {
    use rsi_agent_store_protocol::StoreMaintenance;
    use rsi_session_protocol::SessionPurgeCleanup;
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(rsi_agent_store_sqlite::SqliteStore::open(root.path()).unwrap());
    let mut navigation = owner().await;
    let member = SessionId::new("row-001").unwrap();
    let header = navigation.store.header(&member).await.unwrap();
    let workspace = fixture_workspace_id(header.coordinates());
    let request = seed_purge_cleanup(&store, header).await;
    let domain = TestDomain::new(navigation.domain.spec().clone()).await;
    let owner = Arc::get_mut(&mut navigation).unwrap();
    owner.domain = domain.domain.clone();
    owner.store = store.clone();
    seed_members(&navigation, &domain, &workspace, vec![member.clone()]).await;
    let cleanup = PurgeCleanup(Arc::downgrade(&navigation));
    store.begin_purge(request).await.unwrap().unwrap();
    assert!(store.purge_batch("cleanup").await.unwrap().complete);
    cleanup.cleanup("cleanup").await.unwrap();
    let changed = navigation.document().workspace_orders[&workspace].updated_at_ms;
    assert!(changed > 1);
    cleanup.cleanup("cleanup").await.unwrap();
    assert_eq!(domain.writes(), 1);
    let reopened = load_document(&domain.domain).unwrap();
    assert_eq!(reopened.workspace_orders[&workspace].updated_at_ms, changed);
    assert!(reopened.workspace_orders[&workspace].members.is_empty());
    assert!(
        !serde_json::to_string(&reopened)
            .unwrap()
            .contains(member.as_str())
    );
    assert_eq!(reopened.workspace_orders.len(), 1);
}

#[tokio::test]
async fn remount_discards_retired_accounts_and_preserves_registered_empty_clocks() {
    use rsi_workspace_protocol::WorkspaceRegistrationCleanup;
    let mut navigation = owner().await;
    let live = workspace_record(
        ExecutionCoordinates::new(
            rsi_agent_session_protocol::ExecutionLocation::Local,
            "/live",
        )
        .unwrap(),
    );
    let retired = WorkspaceId::from_bytes([7; 32]);
    let domain = TestDomain::new(navigation.domain.spec().clone()).await;
    let owner = Arc::get_mut(&mut navigation).unwrap();
    owner.workspace = Arc::new(Workspaces {
        records: [(live.id.clone(), live.clone())].into(),
        ..Default::default()
    });
    owner.domain = domain.domain.clone();
    let mut saved = Document::default();
    for id in [&live.id, &retired] {
        saved.workspace_orders.insert(
            id.clone(),
            Arc::new(WorkspaceAccount {
                updated_at_ms: 9,
                members: vec![],
            }),
        );
    }
    saved.validate().unwrap();
    domain.seed_document(&saved).await;
    owner.state.lock().unwrap().document = Arc::new(saved);
    navigation.reconcile_accounts().await.unwrap();
    let reopened = load_document(&domain.domain).unwrap();
    assert_eq!(reopened.workspace_orders.len(), 1);
    assert_eq!(reopened.workspace_orders[&live.id].updated_at_ms, 9);
    let cleanup = PurgeCleanup(Arc::downgrade(&navigation));
    cleanup.forget(&retired).await.unwrap();
    assert_eq!(domain.writes(), 1);
    cleanup.forget(&live.id).await.unwrap();
    assert!(
        load_document(&domain.domain)
            .unwrap()
            .workspace_orders
            .is_empty()
    );
}

async fn account(owner: &Arc<Navigation>, workspace: &WorkspaceId) -> Vec<SessionId> {
    let seed = owner
        .order_seed(
            &CallOrigin::Local,
            OrderScope::Coordinates {
                coordinates: ExecutionCoordinates::new(
                    rsi_agent_session_protocol::ExecutionLocation::Local,
                    "/unregistered",
                )
                .unwrap(),
            },
        )
        .unwrap()
        .await
        .unwrap();
    let OrderMembership::Available {
        groups,
        mut members,
    } = seed.membership
    else {
        panic!("bounded fixture");
    };
    members
        .retain(|member| groups[usize::from(member.group)].workspace.as_ref() == Some(workspace));
    members.sort_by_key(|member| member.account_position);
    members.into_iter().map(|member| member.session).collect()
}

async fn account_owner() -> (FixtureOwner, Arc<TestDomain>, WorkspaceRecord) {
    let mut owner = owner().await;
    let domain = TestDomain::new(owner.domain.spec().clone()).await;
    let row = workspace_record(
        ExecutionCoordinates::new(
            rsi_agent_session_protocol::ExecutionLocation::Local,
            "/unregistered",
        )
        .unwrap(),
    );
    let editable = Arc::get_mut(&mut owner).unwrap();
    editable.domain = domain.domain.clone();
    editable.workspace = Arc::new(Workspaces {
        records: [(row.id.clone(), row.clone())].into(),
        ..Default::default()
    });
    (owner, domain, row)
}

#[tokio::test]
async fn workspace_account_moves_survive_activity_partitions_and_restore() {
    let (owner, domain, row) = account_owner().await;
    let workspace = row.id.clone();
    let id = |n| SessionId::new(format!("row-{n:03}")).unwrap();
    let move_to = |session, before| {
        owner
            .insert_workspace_session_before(CallOrigin::Local, workspace.clone(), session, before)
            .unwrap()
    };
    let mut expected = (1..=300).rev().map(id).collect::<Vec<_>>();
    seed_members(&owner, &domain, &workspace, expected.clone()).await;
    assert_eq!(account(&owner, &workspace).await, expected);
    assert_eq!(
        move_to(id(1), Some(id(299))).await.unwrap(),
        WorkspaceMoveOutcome::Applied(row.clone())
    );
    expected.retain(|entry| entry != &id(1));
    expected.insert(1, id(1));
    assert_eq!(account(&owner, &workspace).await, expected);
    let persisted = domain.take_document().unwrap();
    for (session, before) in [(id(1), Some(id(1))), (id(1), Some(id(299))), (id(2), None)] {
        assert_eq!(
            move_to(session, before).await.unwrap(),
            WorkspaceMoveOutcome::Applied(row.clone())
        );
    }
    assert_eq!(owner.document().revision, 1);
    assert!(domain.document().is_none());
    append_member(&owner, 999, "/foreign").await;
    for (session, before) in [(id(999), None), (id(1), Some(id(999))), (id(998), None)] {
        assert_eq!(
            move_to(session, before).await.unwrap(),
            WorkspaceMoveOutcome::InvalidMember
        );
    }
    assert_eq!(owner.document().revision, 1);
    owner
        .store
        .append(AppendBatch {
            session_id: id(2),
            expected_seq: 1,
            header: None,
            facts: vec![Arc::new(
                SessionFact::new(
                    2,
                    10_000,
                    SessionFactBody::CancelRequested {
                        turn_id: TurnId::new("turn").unwrap(),
                        reason: None,
                    },
                )
                .unwrap(),
            )],
        })
        .await
        .unwrap();
    assert_eq!(account(&owner, &workspace).await, expected);
    owner
        .set_pin(CallOrigin::Local, id(1), true)
        .unwrap()
        .await
        .unwrap();
    finish_fixture_turn(&owner, &id(299)).await;
    owner
        .archive_intent(CallOrigin::Local, id(299), ArchiveIntent::Archive)
        .unwrap()
        .await
        .unwrap();
    let revision = owner.document().revision;
    for (session, anchor) in [(1, 300), (300, 299), (299, 1)] {
        assert_eq!(
            move_to(id(session), Some(id(anchor))).await.unwrap(),
            WorkspaceMoveOutcome::InvalidMember
        );
    }
    assert_eq!(owner.document().revision, revision);
    assert_eq!(account(&owner, &workspace).await, expected);
    let mut restored: Document = serde_json::from_value(persisted).unwrap();
    restored.validate().unwrap();
    owner.state.lock().unwrap().document = Arc::new(restored);
    assert_eq!(account(&owner, &workspace).await, expected);
    append_member(&owner, 301, "/unregistered").await;
    assert_eq!(account(&owner, &workspace).await, expected);
    owner
        .attach_workspace_session(CallOrigin::Local, workspace.clone(), id(301))
        .unwrap()
        .await
        .unwrap();
    expected.insert(0, id(301));
    assert_eq!(account(&owner, &workspace).await, expected);
    move_to(id(300), None).await.unwrap();
    expected.retain(|entry| entry != &id(300));
    expected.push(id(300));
    assert_eq!(account(&owner, &workspace).await, expected);
    owner.close().await;
}

async fn append_member(owner: &Navigation, number: u64, path: &str) {
    let session = SessionId::new(format!("row-{number:03}")).unwrap();
    let template = owner
        .store
        .header(&SessionId::new("row-001").unwrap())
        .await
        .unwrap();
    let new_header = SessionHeader::new_local(
        session.clone(),
        number,
        path,
        template.agent_preset_id().clone(),
        template.settings().clone(),
    )
    .unwrap();
    owner
        .store
        .append(AppendBatch {
            session_id: session.clone(),
            expected_seq: 0,
            header: Some(new_header),
            facts: vec![Arc::new(
                SessionFact::new(
                    1,
                    number,
                    SessionFactBody::TurnAccepted {
                        turn_id: TurnId::new("turn").unwrap(),
                        text: "new".into(),
                        model: None,
                        reasoning_effort: None,
                        sandbox: rsi_sandbox::SandboxMode::WorkspaceWrite,
                        require_approval: false,
                    },
                )
                .unwrap(),
            )],
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn workspace_account_commit_failure_and_concurrent_moves_preserve_published_state() {
    let (owner, domain, row) = account_owner().await;
    let workspace = row.id.clone();
    let id = |n| SessionId::new(format!("row-{n:03}")).unwrap();
    let move_to = |session, before| {
        owner
            .insert_workspace_session_before(CallOrigin::Local, workspace.clone(), session, before)
            .unwrap()
    };
    seed_members(
        &owner,
        &domain,
        &workspace,
        (1..=300).rev().map(id).collect(),
    )
    .await;
    domain
        .backend
        .state
        .reject_write
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let original = account(&owner, &workspace).await;
    assert!(move_to(id(1), Some(id(300))).await.is_err());
    assert_eq!(account(&owner, &workspace).await, original);
    assert_eq!(owner.document().revision, 0);
    assert!(domain.document().is_none());

    domain
        .backend
        .state
        .reject_write
        .store(false, std::sync::atomic::Ordering::SeqCst);
    // Disjoint moves commute; both must survive regardless of writer arrival order.
    let before = owner.document();
    assert_eq!(
        before.account_member(&id(1)).unwrap().1,
        std::cmp::Reverse(0)
    );
    let (first, second) =
        tokio::join!(move_to(id(1), Some(id(300))), move_to(id(2), Some(id(299))));
    assert_eq!(first.unwrap(), WorkspaceMoveOutcome::Applied(row.clone()));
    assert_eq!(second.unwrap(), WorkspaceMoveOutcome::Applied(row));
    let moved = owner.document();
    assert_eq!(moved.revision, 2);
    assert_eq!(
        moved.account_member(&id(1)).unwrap().1,
        std::cmp::Reverse(299)
    );
    assert_eq!(
        before.account_member(&id(1)).unwrap().1,
        std::cmp::Reverse(0)
    );
    let orders = domain.domain.table::<WorkspaceAccount>("orders").unwrap();
    assert!(Arc::ptr_eq(
        &moved.workspace_orders[&workspace],
        &orders.get(workspace.as_str()).unwrap().unwrap()
    ));
    let mut expected = vec![id(1), id(300), id(2)];
    expected.extend((3..=299).rev().map(id));
    assert_eq!(account(&owner, &workspace).await, expected);
    let persisted = domain.take_document().unwrap();
    let mut restored: Document = serde_json::from_value(persisted).unwrap();
    restored.validate().unwrap();
    assert_eq!(restored.workspace_orders[&workspace].members, expected);
    owner.close().await;
}

#[test]
fn workspace_orders_preserve_membership_bounds_through_edits() {
    let a = fixture_workspace_id(
        &ExecutionCoordinates::new(rsi_agent_session_protocol::ExecutionLocation::Local, "/a")
            .unwrap(),
    );
    let b = fixture_workspace_id(
        &ExecutionCoordinates::new(rsi_agent_session_protocol::ExecutionLocation::Local, "/b")
            .unwrap(),
    );
    let id = SessionId::new("only").unwrap();
    let mut document = Document::default();
    for ids in [
        vec![id.clone()],
        vec![
            id.clone(),
            SessionId::new("AZaz09._-:").unwrap(),
            SessionId::new("x".repeat(rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES))
                .unwrap(),
        ],
        vec![],
    ] {
        document.edit_order(&a, ids).unwrap();
        assert_eq!(
            document.counts.order_members,
            document
                .workspace_orders
                .values()
                .map(|row| row.members.len())
                .sum::<usize>()
        );
    }
    let row = |members| {
        Arc::new(WorkspaceAccount {
            updated_at_ms: 42,
            members,
        })
    };
    document.workspace_orders = [(
        a.clone(),
        row((0..1025)
            .map(|n| SessionId::new(format!("{n}")).unwrap())
            .collect()),
    )]
    .into();
    document.validate().unwrap();
    for orders in [
        [(a.clone(), row(vec![id.clone(), id.clone()]))].into(),
        [
            (a.clone(), row(vec![id.clone()])),
            (b, row(vec![id.clone()])),
        ]
        .into(),
        [(
            a.clone(),
            Arc::new(WorkspaceAccount {
                updated_at_ms: u64::MAX,
                members: vec![],
            }),
        )]
        .into(),
        [(
            a,
            row((0..8193)
                .map(|n| SessionId::new(format!("{n}")).unwrap())
                .collect()),
        )]
        .into(),
    ] {
        document.workspace_orders = orders;
        assert!(document.validate().is_err());
    }
}

#[tokio::test]
async fn recreated_workspace_cannot_inherit_or_duplicate_deleted_account() {
    let mut old = owner().await;
    let old_domain = TestDomain::new(old.domain.spec().clone()).await;
    Arc::get_mut(&mut old).unwrap().domain = old_domain.domain.clone();
    let mut record = workspace_record(
        ExecutionCoordinates::new(
            rsi_agent_session_protocol::ExecutionLocation::Local,
            "/unregistered",
        )
        .unwrap(),
    );
    let old_id = record.id.clone();
    Arc::get_mut(&mut old).unwrap().workspace = Arc::new(Workspaces {
        records: [(old_id.clone(), record.clone())].into(),
        ..Default::default()
    });
    let first = SessionId::new("row-001").unwrap();
    let last = SessionId::new("row-300").unwrap();
    seed_members(
        &old,
        &old_domain,
        &old_id,
        vec![last.clone(), first.clone()],
    )
    .await;
    old.insert_workspace_session_before(
        CallOrigin::Local,
        old_id.clone(),
        first.clone(),
        Some(last.clone()),
    )
    .unwrap()
    .await
    .unwrap();
    let saved = serde_json::to_value(old.document().as_ref()).unwrap();
    old.close().await;

    let mut current = owner().await;
    record.id = WorkspaceId::parse("f".repeat(64)).unwrap();
    let current_id = record.id.clone();
    let current_domain = TestDomain::new(current.domain.spec().clone()).await;
    let editable = Arc::get_mut(&mut current).unwrap();
    editable.domain = current_domain.domain.clone();
    editable.workspace = Arc::new(Workspaces {
        records: [(current_id.clone(), record)].into(),
        ..Default::default()
    });
    let mut restored: Document = serde_json::from_value(saved).unwrap();
    restored.validate().unwrap();
    current_domain.seed_document(&restored).await;
    editable.state.lock().unwrap().document = Arc::new(restored);
    assert!(account(&current, &current_id).await.is_empty());
    assert_eq!(exact(&current, vec![first.clone()]).await, [None]);
    assert_eq!(
        current
            .insert_workspace_session_before(CallOrigin::Local, old_id.clone(), first.clone(), None)
            .unwrap()
            .await
            .unwrap(),
        WorkspaceMoveOutcome::UnknownWorkspace
    );
    for member in [&first, &last] {
        current
            .attach_workspace_session(CallOrigin::Local, current_id.clone(), member.clone())
            .unwrap()
            .await
            .unwrap();
        if member == &first {
            assert_eq!(
                current.document().workspace_orders[&old_id].members,
                std::slice::from_ref(&last)
            );
        }
    }
    current
        .insert_workspace_session_before(
            CallOrigin::Local,
            current_id.clone(),
            first.clone(),
            Some(last),
        )
        .unwrap()
        .await
        .unwrap();
    assert_eq!(account(&current, &current_id).await[0], first);
    assert_eq!(current.document().revision, 4);
    assert!(!current.document().workspace_orders.contains_key(&old_id));
    assert_eq!(current.document().workspace_orders.len(), 1);
    let mut durable: Document =
        serde_json::from_value(serde_json::to_value(current.document().as_ref()).unwrap()).unwrap();
    durable.validate().unwrap();
    assert_eq!(durable.workspace_orders[&current_id].members.len(), 2);
    current.close().await;
}

#[tokio::test]
async fn registration_lookup_failure_stops_unpolled_account_groups() {
    let mut current = owner().await;
    let mut document = Document::default();
    for offset in 0_u8..20 {
        let number = 400 + u64::from(offset);
        append_member(&current, number, &format!("/group-{number}")).await;
        document.workspace_orders.insert(
            WorkspaceId::from_bytes([offset; 32]),
            Arc::new(WorkspaceAccount {
                members: vec![SessionId::new(format!("row-{number}")).unwrap()],
                updated_at_ms: 1,
            }),
        );
    }
    document.validate().unwrap();
    current.state.lock().unwrap().document = Arc::new(document);
    let workspaces = Arc::new(Workspaces {
        fail: true,
        ..Default::default()
    });
    Arc::get_mut(&mut current).unwrap().workspace = workspaces.clone();
    assert!(matches!(
        current
            .order_seed(&CallOrigin::Local, OrderScope::All)
            .unwrap()
            .await,
        Err(ApiError::Unavailable)
    ));
    let calls = workspaces.calls.load(std::sync::atomic::Ordering::SeqCst);
    assert!(
        (1..=4).contains(&calls),
        "failed lookup must not drain the other coordinate groups: {calls}"
    );
    current.close().await;
}

#[tokio::test]
async fn concurrent_workspace_attachments_coalesce_commits_and_isolate_invalid_siblings() {
    let mut current = owner().await;
    let domain = TestDomain::new(current.domain.spec().clone()).await;
    let valid_record = workspace_record(
        ExecutionCoordinates::new(
            rsi_agent_session_protocol::ExecutionLocation::Local,
            "/unregistered",
        )
        .unwrap(),
    );
    let wrong_record = workspace_record(
        ExecutionCoordinates::new(
            rsi_agent_session_protocol::ExecutionLocation::Local,
            "/elsewhere",
        )
        .unwrap(),
    );
    let workspace = valid_record.id.clone();
    let former = WorkspaceId::from_bytes([17; 32]);
    let mut former_record = valid_record.clone();
    former_record.id = former.clone();
    let wrong_workspace = wrong_record.id.clone();
    let editable = Arc::get_mut(&mut current).unwrap();
    editable.domain = domain.domain.clone();
    editable.workspace = Arc::new(Workspaces {
        records: [
            (workspace.clone(), valid_record),
            (former.clone(), former_record),
            (wrong_workspace.clone(), wrong_record),
        ]
        .into(),
        ..Default::default()
    });

    let held = current.writer.acquire().await.unwrap();
    let valid_ids: Vec<_> = (1..=4)
        .map(|n| SessionId::new(format!("row-{n:03}")).unwrap())
        .collect();
    let invalid_id = SessionId::new("row-006").unwrap();
    seed_members(&current, &domain, &former, vec![valid_ids[0].clone()]).await;

    let mut futs = Vec::new();
    // Resolve the first member's return trip in arrival order. A duplicate at
    // the end must leave that member behind all later enrollments.
    for (target, id) in [(&workspace, &valid_ids[0]), (&former, &valid_ids[0])]
        .into_iter()
        .chain(valid_ids.iter().map(|id| (&workspace, id)))
        .chain([(&workspace, &valid_ids[0])])
    {
        futs.push(
            current
                .attach_workspace_session(CallOrigin::Local, target.clone(), id.clone())
                .unwrap(),
        );
        wait_for_pending_attaches(&current, futs.len()).await;
    }
    let bad_fut = current
        .attach_workspace_session(CallOrigin::Local, wrong_workspace, invalid_id.clone())
        .unwrap();

    wait_for_pending_attaches(&current, futs.len() + 1).await;
    drop(held);

    let (valid_results, bad_result) = tokio::join!(futures_util::future::join_all(futs), bad_fut);
    for res in valid_results {
        assert!(res.is_ok(), "valid sibling must succeed: {res:?}");
    }
    assert!(
        matches!(bad_result, Err(ApiError::Invalid(_))),
        "mismatched-directory sibling must fail cleanly: {bad_result:?}"
    );
    assert_eq!(
        domain.writes(),
        1,
        "all concurrent valid attaches must coalesce into one durable write"
    );
    let reopened = load_document(&domain.domain).unwrap();
    assert!(!reopened.workspace_orders.contains_key(&former));
    let members = &reopened.workspace_orders[&workspace].members;
    assert!(members.iter().eq(valid_ids.iter().rev()));
    assert!(!members.contains(&invalid_id));
    current.close().await;
}

async fn wait_for_pending_attaches(owner: &Navigation, count: usize) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while owner.pending_attaches.lock().unwrap().len() != count {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("admitted attachments queued behind the held writer");
}

#[tokio::test]
async fn closing_navigation_settles_all_queued_attaches() {
    let owner = owner().await;
    let held = owner.writer.acquire().await.unwrap();
    let workspace = WorkspaceId::from_bytes([8; 32]);
    let mut callers = Vec::new();
    for id in ["row-001", "row-002", "row-003"] {
        callers.push(
            owner
                .attach_workspace_session(
                    CallOrigin::Local,
                    workspace.clone(),
                    SessionId::new(id).unwrap(),
                )
                .unwrap(),
        );
    }
    wait_for_pending_attaches(&owner, 3).await;
    drop(callers.remove(0));
    tokio::time::timeout(std::time::Duration::from_secs(5), owner.close())
        .await
        .expect("closing the writer wakes its pending batch");
    drop(held);
    for result in futures_util::future::join_all(callers).await {
        assert_eq!(result, Err(ApiError::ShuttingDown));
    }
}

async fn pin_and_name_session(owner: &Arc<Navigation>, session: &SessionId) {
    let mut changes = owner.directory_changes();
    assert_eq!(
        owner
            .set_pin(CallOrigin::Local, session.clone(), true)
            .unwrap()
            .await
            .unwrap(),
        rsi_navigation_api::PinOutcome::Applied
    );
    changes.changed().await.unwrap();
    let shown_title = owner
        .summaries(
            &CallOrigin::Local,
            SummaryRequest {
                sessions: vec![session.clone()],
                metadata_revision: None,
            },
        )
        .unwrap()
        .await
        .unwrap()
        .entries[0]
        .as_ref()
        .unwrap()
        .metadata
        .title
        .clone();
    assert_eq!(
        owner
            .rename(
                CallOrigin::Local,
                rsi_navigation_api::RenameRequest {
                    session: session.clone(),
                    expected_title: shown_title,
                    title: "Kept Title".into(),
                },
            )
            .unwrap()
            .await
            .unwrap(),
        rsi_navigation_api::RenameOutcome::Applied
    );
    changes.changed().await.unwrap();
}

#[tokio::test]
async fn archive_workspace_commits_all_enrolled_sessions_atomically_and_wakes_observers() {
    let mut owner = owner().await;
    let first_record = workspace_record(
        ExecutionCoordinates::new(
            rsi_agent_session_protocol::ExecutionLocation::Local,
            "/unregistered",
        )
        .unwrap(),
    );
    let first_ws = first_record.id.clone();
    let workspaces = Arc::new(Workspaces {
        records: [(first_ws.clone(), first_record)].into(),
        ..Default::default()
    });
    Arc::get_mut(&mut owner).unwrap().workspace = workspaces;
    let s1 = SessionId::new("row-001").unwrap();
    let s2 = SessionId::new("row-002").unwrap();
    let s3 = SessionId::new("row-003").unwrap();
    for session in [&s1, &s2] {
        owner
            .attach_workspace_session(CallOrigin::Local, first_ws.clone(), session.clone())
            .unwrap()
            .await
            .unwrap();
    }
    pin_and_name_session(&owner, &s1).await;
    let mut changes = owner.directory_changes();
    let archive = |origin, stop_activity| {
        owner.archive_workspace(
            origin,
            rsi_navigation_api::ArchiveWorkspaceRequest {
                workspace: first_ws.clone(),
                stop_activity,
            },
        )
    };

    // Unauthorized ordinary device cannot bulk-archive.
    let device = rsi_api_protocol::AuthenticatedDevice::new(
        rsi_api_protocol::DeviceId::from_bytes([9; 16]),
        tokio_util::sync::CancellationToken::new(),
    );
    assert!(matches!(
        archive(CallOrigin::Device(device), false),
        Err(ApiError::Unauthorized)
    ));

    // Unconfirmed bulk archive detects active work and leaves metadata unchanged.
    let before_rev = owner.document().revision;
    let conflicts = archive(CallOrigin::Local, false)
        .unwrap()
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(conflicts.len(), 2);
    assert_eq!(owner.document().revision, before_rev);

    // Confirmed stop-and-archive commits both enrolled sessions in first_ws in one revision advance.
    let receipt = archive(CallOrigin::Local, true)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(receipt.archived_count, 2);
    assert_eq!(receipt.revision, (before_rev + 1).to_string());
    changes.changed().await.unwrap();

    let doc = owner.document();
    assert!(doc.records.get(&s1).unwrap().archived);
    assert!(!doc.records.get(&s1).unwrap().pinned);
    assert_eq!(
        doc.records.get(&s1).unwrap().title.as_deref(),
        Some("Kept Title")
    );
    assert!(doc.records.get(&s2).unwrap().archived);
    assert!(!doc.records.get(&s3).is_some_and(|row| row.archived));

    // Re-running on an already archived workspace is a no-op with zero revision bump.
    let again = archive(CallOrigin::Local, false)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again.archived_count, 0);
    assert_eq!(again.revision, receipt.revision);
    owner.close().await;
}

#[tokio::test]
async fn editing_the_main_folder_preserves_existing_members_and_order_by_id() {
    let mut current = owner().await;
    let mut record = workspace_record(
        ExecutionCoordinates::new(
            rsi_agent_session_protocol::ExecutionLocation::Local,
            "/unregistered",
        )
        .unwrap(),
    );
    let id = record.id.clone();
    let first = SessionId::new("row-001").unwrap();
    let last = SessionId::new("row-002").unwrap();
    let domain = TestDomain::new(current.domain.spec().clone()).await;
    seed_members(&current, &domain, &id, vec![first.clone(), last.clone()]).await;
    let updated = ExecutionCoordinates::new(
        rsi_agent_session_protocol::ExecutionLocation::Local,
        "/new-main",
    )
    .unwrap();
    record.coordinates = updated.clone();
    record.environment_revision += 1;
    let editable = Arc::get_mut(&mut current).unwrap();
    editable.domain = domain.domain.clone();
    editable.workspace = Arc::new(Workspaces {
        records: [(id.clone(), record)].into(),
        ..Default::default()
    });
    assert_eq!(
        exact(&current, vec![first.clone(), last.clone()]).await,
        [Some(id.clone()), Some(id.clone())]
    );
    current
        .insert_workspace_session_before(
            CallOrigin::Local,
            id.clone(),
            last.clone(),
            Some(first.clone()),
        )
        .unwrap()
        .await
        .unwrap();
    assert_eq!(account(&current, &id).await, [last, first]);
    let seed = current
        .order_seed(&CallOrigin::Local, OrderScope::All)
        .unwrap()
        .await
        .unwrap();
    let OrderMembership::Available { groups, .. } = seed.membership else {
        panic!("bounded fixture")
    };
    assert!(
        groups
            .iter()
            .any(|g| g.coordinates == updated && g.workspace.as_ref() == Some(&id))
    );
    current.close().await;
}
