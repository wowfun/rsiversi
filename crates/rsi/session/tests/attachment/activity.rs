use super::*;
use rsi_agent_turn_protocol::{
    ActivityRevision, ResidentActivity, ResidentActivityPage, ResidentComposition,
    SessionProjectionChanges, SessionProjections,
};
use rsi_session_protocol::SessionIngress as _;
use rsi_session_protocol::{ActivityRequest, ActivityStatus};

#[derive(Debug)]
struct ReadingPolicy {
    lease: CancellationToken,
    reads: AtomicUsize,
}
impl rsi_session_protocol::SessionProtection for ReadingPolicy {
    fn view(
        &self,
        _: &rsi_agent_session_protocol::SessionProtectionScope,
        _: &rsi_api_protocol::CallOrigin,
    ) -> rsi_session_protocol::Result<CancellationToken> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if self.lease.is_cancelled() {
            Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized))
        } else {
            Ok(self.lease.clone())
        }
    }
}

fn activity_service(
    store: Arc<MemoryStore>,
    roster: Arc<Roster>,
    approvals: Arc<TreeApprovals>,
) -> LocalSessionService {
    LocalSessionService::new(
        rsi_meta::Execution::native(tokio::runtime::Handle::current()),
        Arc::new(UnavailableCommands),
        roster,
        Arc::new(UnavailableTurns::default()),
        store,
        rsi_agent_context::ContextBudget::default(),
        Arc::new(UnavailableComposition),
        Arc::new(UnavailableWorkspace),
        Arc::new(UnavailableSettings),
        Arc::new(UnavailableLanguage),
        Arc::new(UnavailableImage),
        Arc::new(UnavailableMedia),
        approvals,
    )
}

#[tokio::test]
async fn missing_residents_require_neither_interactions_nor_activity_cuts() {
    let store = Arc::new(MemoryStore::new());
    let roster = Roster::new(vec![SessionId::new("missing").unwrap()]);
    let approvals = Arc::new(TreeApprovals::default());
    let service = activity_service(store.clone(), roster, approvals.clone());
    assert!(service.activity().await.unwrap().entries.is_empty());
    assert_eq!(store.activity_read_counts().0, 0);
    assert_eq!(approvals.route_reads.load(Ordering::SeqCst), 0);
    assert_eq!(approvals.reads.load(Ordering::SeqCst), 0);
    service.stop().await.unwrap();
}

#[tokio::test]
async fn a_failed_refresh_expires_only_the_changed_sessions_cut() {
    let store = Arc::new(MemoryStore::new());
    let [a, b] = ["a", "b"].map(|name| SessionId::new(name).unwrap());
    seed_attachment_history(&store, &a).await;
    seed_attachment_history(&store, &b).await;
    let roster = Roster::new(vec![a, b.clone()]);
    let service = activity_service(
        store.clone(),
        roster.clone(),
        Arc::new(TreeApprovals::default()),
    );
    let initial = service.activity().await.unwrap();
    let before = store.activity_read_counts();

    *roster.revision.lock().unwrap() = ActivityRevision {
        number: 2,
        runs: Arc::new([(0, b)].into()),
    };
    store.fail_next_activity_cuts(rsi_agent_store_protocol::StoreError::Io(
        "injected cut failure".into(),
    ));
    let failed = service.activity().await.unwrap();
    assert_eq!(failed.entries[0], initial.entries[0]);
    assert_eq!(failed.entries[1].status, ActivityStatus::Unknown);
    assert_eq!(failed.entries[1].fact_seq, 0);
    assert_eq!(service.activity().await.unwrap().entries, initial.entries);
    assert_eq!(service.activity().await.unwrap().entries, initial.entries);
    assert_eq!(store.activity_read_counts().0 - before.0, 2);

    *roster.revision.lock().unwrap() = ActivityRevision {
        number: 3,
        runs: Arc::new([(2, SessionId::new("outside-roster").unwrap())].into()),
    };
    assert_eq!(service.activity().await.unwrap().entries, initial.entries);
    assert_eq!(
        store.activity_read_counts(),
        (before.0 + 2, before.1, before.2)
    );
    service.stop().await.unwrap();
}

#[tokio::test]
async fn interleaved_writers_leave_an_unchanged_neighbor_readable_during_a_cut_failure() {
    let store = Arc::new(MemoryStore::new());
    let [a, b, c] = ["a", "b", "c"].map(|id| SessionId::new(id).unwrap());
    for id in [&a, &b, &c] {
        seed_attachment_history(&store, id).await;
    }
    let roster = Roster::new(vec![a.clone(), b, c.clone()]);
    let service = activity_service(
        store.clone(),
        roster.clone(),
        Arc::new(TreeApprovals::default()),
    );
    let baseline = service.activity().await.unwrap();
    let before = store.activity_read_counts();
    *roster.revision.lock().unwrap() = ActivityRevision {
        number: 5,
        runs: Arc::new([(0, a.clone()), (1, c), (4, a)].into()),
    };
    store.fail_next_activity_cuts(rsi_agent_store_protocol::StoreError::Io(
        "unavailable cuts".into(),
    ));
    let page = service.activity().await.unwrap();
    assert_eq!(page.entries[1], baseline.entries[1]);
    for i in [0, 2] {
        assert_eq!(page.entries[i].status, ActivityStatus::Unknown);
        assert_eq!(page.entries[i].fact_seq, 0);
    }
    assert_eq!(service.activity().await.unwrap().entries, baseline.entries);
    assert_eq!(
        store.activity_read_counts(),
        (before.0 + 2, before.1, before.2)
    );
    service.stop().await.unwrap();
}

#[tokio::test]
async fn reminders_filter_one_ordered_batch_without_reading_cuts() {
    let store = Arc::new(MemoryStore::new());
    let [first, missing, last] = ["a", "b", "c"].map(|name| SessionId::new(name).unwrap());
    seed_attachment_history(&store, &first).await;
    seed_attachment_history(&store, &last).await;
    let service = activity_service(
        store.clone(),
        Roster::new(vec![]),
        Arc::new(TreeApprovals::default()),
    );
    let before = store.activity_read_counts();
    assert!(
        service
            .visible_activity_sessions(&[])
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(store.activity_read_counts(), before);
    let sessions = [first.clone(), missing, last.clone()];
    assert_eq!(
        service.visible_activity_sessions(&sessions).await.unwrap(),
        [first, last]
    );
    assert_eq!(
        store.activity_read_counts(),
        (before.0, before.1 + 1, before.2)
    );
    service.stop().await.unwrap();
}

#[tokio::test]
async fn simultaneous_activity_readers_wait_for_capacity_and_recheck_their_access() {
    let store = Arc::new(MemoryStore::new());
    let id = SessionId::new("resident").unwrap();
    seed_attachment_history(&store, &id).await;
    let roster = Roster::new(vec![id]);
    let approvals = Arc::new(TreeApprovals::default());
    let gate = approvals.pending.lock().await;
    let service = activity_service(store.clone(), roster, approvals.clone());
    let revoked = CancellationToken::new();
    let device = service.scoped(rsi_api_protocol::CallOrigin::Device(
        rsi_api_protocol::AuthenticatedDevice::new(
            rsi_api_protocol::DeviceId::from_bytes([1; 16]),
            revoked.clone(),
        ),
    ));
    let mut first = service.activity();
    let mut second = service.activity();
    let mut abandoned = service.activity();
    let mut waiting_device = device.activity();
    let mut last = service.activity();
    for reader in [
        &mut first,
        &mut second,
        &mut abandoned,
        &mut waiting_device,
        &mut last,
    ] {
        assert!(futures_util::poll!(reader).is_pending());
    }
    assert_eq!(approvals.route_reads.load(Ordering::SeqCst), 2);
    assert_eq!(store.activity_read_counts().1, 1);
    drop(abandoned);
    revoked.cancel();
    drop(gate);
    let (first, second, device, last) = tokio::join!(first, second, waiting_device, last);
    assert_eq!(first.unwrap(), second.unwrap());
    assert!(matches!(
        device,
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized))
    ));
    assert!(last.is_ok());
    assert_eq!(approvals.route_reads.load(Ordering::SeqCst), 3);
    assert_eq!(store.activity_read_counts().1, 1);
    service.stop().await.unwrap();
}

#[tokio::test]
async fn activity_revocation_during_collection_refuses_protected_and_device_delivery() {
    for revoke_scope in [true, false] {
        let store = Arc::new(MemoryStore::new());
        let id = SessionId::new("protected-activity").unwrap();
        let header = SessionHeader::new_local(
            id.clone(),
            1,
            std::env::current_dir().unwrap().to_str().unwrap(),
            AgentPresetId::new("removed").unwrap(),
            test_settings(),
        )
        .unwrap()
        .with_protection(
            rsi_agent_session_protocol::SessionProtectionScope::new("fixture", "activity").unwrap(),
        )
        .unwrap();
        store
            .append(AppendBatch {
                session_id: id.clone(),
                expected_seq: 0,
                header: Some(header),
                facts: vec![
                    SessionFact::new(
                        1,
                        1,
                        SessionFactBody::TurnAccepted {
                            reasoning_effort: None,
                            turn_id: TurnId::new("protected-turn").unwrap(),
                            text: "protected activity".into(),
                            model: None,
                            sandbox: SandboxMode::WorkspaceWrite,
                            require_approval: false,
                        },
                    )
                    .unwrap()
                    .into(),
                ],
            })
            .await
            .unwrap();
        let roster = Roster::new(vec![id.clone()]);
        let approvals = Arc::new(TreeApprovals::default());
        let policy = Arc::new(ReadingPolicy {
            lease: CancellationToken::new(),
            reads: AtomicUsize::new(0),
        });
        let device_stop = CancellationToken::new();
        let service = activity_service(store.clone(), roster.clone(), approvals.clone())
            .with_protection(policy.clone());
        assert_eq!(service.activity().await.unwrap().entries.len(), 1);
        let gate = approvals.pending.lock().await;
        let scoped = service.scoped(rsi_api_protocol::CallOrigin::Device(
            rsi_api_protocol::AuthenticatedDevice::new(
                rsi_api_protocol::DeviceId::from_bytes([1; 16]),
                device_stop.clone(),
            ),
        ));
        assert_eq!(
            scoped
                .visible_activity_sessions(std::slice::from_ref(&id))
                .await
                .unwrap(),
            vec![id.clone()]
        );
        let before = store.activity_read_counts();
        roster.revision.lock().unwrap().number += 1;
        let mut reading = Box::pin(scoped.activity());
        assert!(futures_util::poll!(&mut reading).is_pending());
        assert_eq!(
            (
                policy.reads.load(Ordering::SeqCst),
                approvals.route_reads.load(Ordering::SeqCst)
            ),
            (3, 2),
            "the local read, reminder lookup and Device refresh each authorize the Session"
        );
        assert_eq!(
            store.activity_read_counts(),
            (before.0 + 1, before.1, before.2)
        );
        if revoke_scope {
            policy.lease.cancel();
        } else {
            device_stop.cancel();
        }
        drop(gate);
        let reply = reading.await;
        let cold = scoped
            .visible_activity_sessions(std::slice::from_ref(&id))
            .await;
        if revoke_scope {
            assert!(cold.unwrap().is_empty());
            assert!(scoped.activity().await.unwrap().entries.is_empty());
            assert_eq!(approvals.route_reads.load(Ordering::SeqCst), 2);
        } else {
            assert!(matches!(
                cold,
                Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized))
            ));
        }
        service.stop().await.unwrap();
        assert!(
            matches!(
                reply,
                Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized))
            ),
            "revoked page leaked: {reply:?}"
        );
    }
}

#[derive(Debug)]
struct Roster {
    ids: Vec<SessionId>,
    present: std::sync::atomic::AtomicBool,
    revision: std::sync::Mutex<ActivityRevision>,
    revision_reads: AtomicUsize,
}

impl Roster {
    fn new(ids: Vec<SessionId>) -> Arc<Self> {
        Arc::new(Self {
            ids,
            present: true.into(),
            revision: std::sync::Mutex::default(),
            revision_reads: 0.into(),
        })
    }
}

#[tokio::test]
async fn maximum_activity_roster_uses_one_access_and_two_cut_batches() {
    let store = Arc::new(MemoryStore::new());
    let ids = (0..129)
        .map(|index| SessionId::new(format!("activity-{index:03}")).unwrap())
        .collect::<Vec<_>>();
    for id in &ids {
        let header = SessionHeader::new_local(
            id.clone(),
            1,
            std::env::current_dir().unwrap().to_str().unwrap(),
            AgentPresetId::new("removed-preset").unwrap(),
            test_settings(),
        )
        .unwrap();
        store
            .append(AppendBatch {
                session_id: id.clone(),
                expected_seq: 0,
                header: Some(header),
                facts: vec![Arc::new(
                    SessionFact::new(
                        1,
                        1,
                        SessionFactBody::TurnAccepted {
                            reasoning_effort: None,
                            turn_id: TurnId::new("turn").unwrap(),
                            text: "accepted".into(),
                            model: None,
                            sandbox: SandboxMode::WorkspaceWrite,
                            require_approval: false,
                        },
                    )
                    .unwrap(),
                )],
            })
            .await
            .unwrap();
    }
    let roster = Roster::new(ids[65..].to_vec());
    let service = activity_service(
        store.clone(),
        roster.clone(),
        Arc::new(TreeApprovals::default()),
    );
    for id in ids[1..65].iter().rev() {
        drop(service.attach(id).await.unwrap());
    }
    let before = store.activity_read_counts();
    let open_reads = store.open_turn_read_count();
    let page = service.activity().await.unwrap();
    assert_eq!(page.entries.len(), 128);
    assert!(page.entries.iter().all(|row| row.fact_seq == 1));
    let after = store.activity_read_counts();
    assert_eq!(
        (after.0 - before.0, after.1 - before.1, after.2 - before.2),
        (2, 1, 0)
    );
    assert_eq!(store.open_turn_read_count(), open_reads);
    roster.revision_reads.store(0, Ordering::Relaxed);
    service.activity().await.unwrap();
    assert_eq!(roster.revision_reads.load(Ordering::Relaxed), 1);
    assert_eq!(store.activity_read_counts(), after);
    roster.revision.lock().unwrap().number += 1;
    service.activity().await.unwrap();
    assert_eq!(
        store.activity_read_counts(),
        (after.0 + 2, after.1, after.2)
    );
    service.activity().await.unwrap();
    assert_eq!(store.activity_read_counts().0, after.0 + 2);
    roster.revision.lock().unwrap().number += 1;
    let (entered, release) = store.pause_next_activity_cuts();
    let mut reading = Box::pin(service.activity());
    assert!(futures_util::poll!(reading.as_mut()).is_pending());
    entered.await.unwrap();
    roster.revision.lock().unwrap().number += 1;
    release.send(()).unwrap();
    reading.await.unwrap();
    let raced = store.activity_read_counts().0;
    service.activity().await.unwrap();
    assert_eq!(
        store.activity_read_counts().0,
        raced + 2,
        "a revision race must not populate cut cache"
    );
    roster.revision.lock().unwrap().number += 1;
    store.fail_next_activity_cuts(rsi_agent_store_protocol::StoreError::Io(
        "injected cut failure".into(),
    ));
    let failed = service.activity().await.unwrap();
    assert_eq!(
        failed
            .entries
            .iter()
            .filter(|entry| entry.fact_seq == 0 && entry.status == ActivityStatus::Unknown)
            .count(),
        64
    );
    let before_retry = store.activity_read_counts().0;
    let recovered = service.activity().await.unwrap();
    assert_eq!(recovered.entries, page.entries);
    assert_eq!(store.activity_read_counts().0, before_retry + 1);

    // The outgoing managed Session is 064. Session 001 still needs its cached cut.
    drop(service.attach(&ids[0]).await.unwrap());
    let before_replace = store.activity_read_counts().0;
    let changed = service.activity().await.unwrap();
    assert_eq!(changed.entries.len(), 128);
    assert_eq!(changed.entries[0].session, ids[0]);
    assert!(changed.entries.iter().all(|row| row.session != ids[64]));
    for _ in 0..3 {
        assert_eq!(service.activity().await.unwrap().entries, changed.entries);
    }
    assert_eq!(
        store.activity_read_counts().0 - before_replace,
        1,
        "replacing one managed Session must not evict retained cuts"
    );
    service.stop().await.unwrap();
}
#[async_trait]
impl SessionProjections for Roster {
    fn running_count(&self) -> usize {
        panic!("attention uses the resident roster")
    }
    fn running_sessions(
        &self,
        _: &[SessionId],
    ) -> TurnResult<std::collections::BTreeSet<SessionId>> {
        panic!("attention uses the resident roster")
    }
    fn activity_revision(&self) -> Option<ActivityRevision> {
        self.revision_reads.fetch_add(1, Ordering::Relaxed);
        Some(self.revision.lock().unwrap().clone())
    }
    fn resident_activity(&self) -> TurnResult<ResidentActivityPage> {
        Ok(ResidentActivityPage {
            entries: if self.present.load(Ordering::SeqCst) {
                self.ids
                    .iter()
                    .map(|id| ResidentActivity {
                        session: id.clone(),
                        root: None,
                        running: true,
                    })
                    .collect()
            } else {
                vec![]
            },
            has_more: false,
        })
    }
    fn resident_composition(&self, _: &SessionId) -> TurnResult<ResidentComposition> {
        panic!("attention cannot resolve a composition")
    }
    fn watch_projection_changes(&self, _: &SessionId) -> TurnResult<SessionProjectionChanges> {
        panic!("attention cannot create a session observer")
    }
    async fn projection_snapshot(
        &self,
        _: &SessionId,
        _: Option<rsi_agent_turn_protocol::ObservationCursor>,
    ) -> TurnResult<rsi_agent_session_protocol::SessionProjectionSnapshot> {
        panic!("attention cannot hydrate history")
    }
}
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "One causal owner-loss scenario verifies discovery, exact targets and absence of hydration"
)]
async fn activity_distinguishes_current_owner_from_durable_open_turn_and_bounds_exact_targets() {
    let store = Arc::new(MemoryStore::new());
    let id = SessionId::new("attention-running").unwrap();
    let abandoned = SessionId::new("attention-abandoned").unwrap();
    let cwd = rsi_workspace_protocol::canonical_native_path(
        std::env::current_dir().unwrap().canonicalize().unwrap(),
    );
    for session in [&id, &abandoned] {
        let header = SessionHeader::new_local(
            session.clone(),
            1,
            cwd.to_str().unwrap(),
            AgentPresetId::new("removed-preset").unwrap(),
            test_settings(),
        )
        .unwrap();
        store
            .append(AppendBatch {
                session_id: session.clone(),
                expected_seq: 0,
                header: Some(header),
                facts: vec![Arc::new(
                    SessionFact::new(
                        1,
                        1,
                        SessionFactBody::TurnAccepted {
                            reasoning_effort: None,
                            turn_id: TurnId::new("exact-turn").unwrap(),
                            text: "accepted".into(),
                            model: None,
                            sandbox: SandboxMode::WorkspaceWrite,
                            require_approval: true,
                        },
                    )
                    .unwrap(),
                )],
            })
            .await
            .unwrap();
    }
    let roster = Roster::new(vec![id.clone()]);
    let approvals = Arc::new(TreeApprovals::default());
    approvals.pending.lock().await.insert(
        id.clone(),
        (0..33)
            .map(|index| {
                ApprovalRequest::new(
                    ApprovalSubject::new(id.as_str(), "exact-turn", format!("effect-{index}"))
                        .unwrap(),
                    format!("approval-{index}"),
                    "write".into(),
                    "bounded attention".into(),
                    None,
                )
                .unwrap()
            })
            .collect(),
    );
    let service = activity_service(store.clone(), roster.clone(), approvals.clone());
    let mut page = service.activity().await.unwrap();
    let reads = store.activity_read_counts();
    for _ in 0..16 {
        service.activity().await.unwrap();
    }
    assert_eq!(approvals.route_reads.load(Ordering::SeqCst), 17);
    assert_eq!(
        approvals.reads.load(Ordering::SeqCst),
        0,
        "activity must not fetch full approval payloads"
    );
    assert_eq!(
        store.activity_read_counts(),
        reads,
        "idle attention must not revisit Store metadata"
    );
    roster.revision.lock().unwrap().number += 1;
    service.activity().await.unwrap();
    assert_eq!(
        store.activity_read_counts(),
        (reads.0 + 1, reads.1, reads.2),
        "a changed commit revision invalidates the cut and preserves the immutable route"
    );

    assert_eq!(
        page.entries.len(),
        1,
        "Only the actual resident is discovered"
    );
    assert_eq!(page.entries[0].status, ActivityStatus::Running);
    assert_eq!(page.entries[0].requests.len(), 32);
    assert!(page.truncated);
    assert_eq!(
        page.entries[0].requests[0],
        ActivityRequest::Approval {
            turn: TurnId::new("exact-turn").unwrap(),
            request: "approval-0".into()
        }
    );
    drop(service.attach(&abandoned).await.unwrap());
    drop(service.attach(&id).await.unwrap());
    page = service.activity().await.unwrap();
    assert_eq!(
        page.entries
            .iter()
            .find(|row| row.session == abandoned)
            .unwrap()
            .status,
        ActivityStatus::Unknown
    );
    roster.present.store(false, Ordering::SeqCst);
    approvals.pending.lock().await.clear();
    page = service.activity().await.unwrap();
    assert!(
        page.entries
            .iter()
            .all(|row| row.status == ActivityStatus::Unknown && row.requests.is_empty())
    );
    assert!(!page.truncated);

    rsi_agent_testkit::append_history_fixture(
        store.as_ref(),
        AppendBatch {
            session_id: id.clone(),
            expected_seq: 1,
            header: None,
            facts: vec![Arc::new(
                SessionFact::new(
                    2,
                    2,
                    SessionFactBody::TurnTerminal {
                        turn_id: TurnId::new("exact-turn").unwrap(),
                        outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
                        result: None,
                    },
                )
                .unwrap(),
            )],
        },
    )
    .await
    .unwrap();
    roster.present.store(true, Ordering::SeqCst);
    roster.revision.lock().unwrap().number += 1;
    page = service.activity().await.unwrap();
    let completed = page.entries.iter().find(|row| row.session == id).unwrap();
    assert_eq!(completed.fact_seq, 2);
    assert_eq!(
        completed.status,
        ActivityStatus::Idle,
        "a closed durable cut takes precedence over a running resident sample"
    );
    assert!(completed.requests.is_empty());
    assert!(!page.truncated);
}
