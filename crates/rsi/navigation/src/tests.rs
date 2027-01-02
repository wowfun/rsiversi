use super::*;
use rsi_agent_session_protocol::{
    AgentPresetId, FrozenAgentSettings, SessionFact, SessionFactBody, SessionHeader, TurnId,
};
use rsi_agent_store_protocol::AppendBatch;
use rsi_workspace_protocol::{WorkspaceCursor, WorkspacePage, WorkspaceRecord, WorkspaceStatus};

#[path = "workspace_account_tests.rs"]
mod workspace_account;

mod persistence;

impl Navigation {
    /// Replaces navigation metadata once and retains the write independently of its waiter.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned this owner's state lock.
    fn replace(
        self: &Arc<Self>,
        origin: CallOrigin,
        session: SessionId,
        expected: &str,
        metadata: SessionMetadata,
    ) -> Result<BoxFuture<'static, Result<MetadataReceipt>>> {
        let future = self.edit(origin.clone(), origin, session, expected, metadata, false)?;
        Ok(Box::pin(async move {
            future
                .await?
                .map_err(|_| ApiError::Invalid("Session has running work".into()))
        }))
    }
}

#[tokio::test]
async fn archive_membership_follows_subagent_ancestors_and_stops_at_independent_forks() {
    use rsi_agent_session_protocol::{
        AgentPath, ForkOrigin, ForkPoint, ForkTurnSelection, HistoryOrigin, ModelSelection,
    };
    use rsi_agent_turn_protocol::SessionArchive;
    let owner = owner().await;
    let root_id = SessionId::new("row-001").unwrap();
    let root = owner.store.header(&root_id).await.unwrap();
    let history = |parent: &SessionHeader| HistoryOrigin {
        parent_session_id: parent.session_id().clone(),
        parent_header_fingerprint: parent.fingerprint().to_owned(),
        point: ForkPoint::before(&TurnId::new("turn").unwrap()),
        resolved_after_seq: 0,
        resolved_fact_seq: 0,
        resolved_control_seq: 0,
        requested_turns: ForkTurnSelection::None,
        effective_turns: 0,
    };
    let child = |parent: &SessionHeader, name: &str, depth| {
        parent
            .forked_child(
                SessionId::new(name).unwrap(),
                1000,
                ForkOrigin {
                    parent: history(parent).into(),
                    root_session_id: root_id.clone(),
                    path: AgentPath::new(vec![1; depth]).unwrap(),
                    task_name: name.into(),
                },
                ModelSelection::baseline(parent.settings()),
                None,
            )
            .unwrap()
    };
    let first = child(&root, "first", 1);
    let middle = child(&first, "middle", 2);
    let leaf = child(&middle, "leaf", 3);
    let independent = first
        .forked_independent(SessionId::new("separate").unwrap(), 1001, history(&first))
        .unwrap();
    let first_fact = |header: &SessionHeader| AppendBatch {
        session_id: header.session_id().clone(),
        expected_seq: 0,
        header: Some(header.clone()),
        facts: vec![
            Arc::new(
                SessionFact::new(
                    1,
                    1000,
                    SessionFactBody::TurnAccepted {
                        turn_id: TurnId::new("turn").unwrap(),
                        text: "hello".into(),
                        model: None,
                        reasoning_effort: None,
                        sandbox: rsi_sandbox::SandboxMode::WorkspaceWrite,
                        require_approval: false,
                    },
                )
                .unwrap(),
            ),
            terminal(1000),
        ],
    };
    rsi_agent_testkit::append_history_fixture(owner.store.as_ref(), first_fact(&first))
        .await
        .unwrap();
    rsi_agent_testkit::append_history_fixture(owner.store.as_ref(), first_fact(&middle))
        .await
        .unwrap();
    let change = |id: &SessionId, intent| {
        owner
            .archive_intent(CallOrigin::Local, id.clone(), intent)
            .unwrap()
    };
    change(first.session_id(), ArchiveIntent::Archive)
        .await
        .unwrap();
    assert!(owner.is_archived(&leaf).await.unwrap());
    assert!(!owner.is_archived(&root).await.unwrap());
    assert!(!owner.is_archived(&independent).await.unwrap());
    change(first.session_id(), ArchiveIntent::Restore)
        .await
        .unwrap();
    assert!(!owner.is_archived(&leaf).await.unwrap());
    finish_fixture_turn(&owner, &root_id).await;
    change(&root_id, ArchiveIntent::Archive).await.unwrap();
    assert!(owner.is_archived(&first).await.unwrap());
    assert!(owner.is_archived(&leaf).await.unwrap());
    assert!(!owner.is_archived(&independent).await.unwrap());
}

#[tokio::test]
async fn navigation_query_excludes_delegated_subagents_and_keeps_independent_forks() {
    use rsi_agent_session_protocol::{
        AgentPath, ForkOrigin, ForkPoint, ForkTurnSelection, HistoryOrigin, ModelSelection,
    };
    let owner = owner().await;
    let root_id = SessionId::new("row-001").unwrap();
    let root = owner.store.header(&root_id).await.unwrap();
    let history = |parent: &SessionHeader| HistoryOrigin {
        parent_session_id: parent.session_id().clone(),
        parent_header_fingerprint: parent.fingerprint().to_owned(),
        point: ForkPoint::before(&TurnId::new("turn").unwrap()),
        resolved_after_seq: 0,
        resolved_fact_seq: 0,
        resolved_control_seq: 0,
        requested_turns: ForkTurnSelection::None,
        effective_turns: 0,
    };
    let child = |parent: &SessionHeader, name: &str, depth| {
        parent
            .forked_child(
                SessionId::new(name).unwrap(),
                1000,
                ForkOrigin {
                    parent: history(parent).into(),
                    root_session_id: root_id.clone(),
                    path: AgentPath::new(vec![1; depth]).unwrap(),
                    task_name: name.into(),
                },
                ModelSelection::baseline(parent.settings()),
                None,
            )
            .unwrap()
    };
    let first = child(&root, "subagent-first", 1);
    let nested = child(&first, "subagent-nested", 2);
    let independent = first
        .forked_independent(
            SessionId::new("independent-fork").unwrap(),
            1001,
            history(&first),
        )
        .unwrap();
    let seed = |header: &SessionHeader, at_ms: u64| AppendBatch {
        session_id: header.session_id().clone(),
        expected_seq: 0,
        header: Some(header.clone()),
        facts: vec![
            Arc::new(
                SessionFact::new(
                    1,
                    at_ms,
                    SessionFactBody::TurnAccepted {
                        turn_id: TurnId::new("turn").unwrap(),
                        text: "hello".into(),
                        model: None,
                        reasoning_effort: None,
                        sandbox: rsi_sandbox::SandboxMode::WorkspaceWrite,
                        require_approval: false,
                    },
                )
                .unwrap(),
            ),
            terminal(at_ms),
        ],
    };
    rsi_agent_testkit::append_history_fixture(owner.store.as_ref(), seed(&first, 9_000_000))
        .await
        .unwrap();
    rsi_agent_testkit::append_history_fixture(owner.store.as_ref(), seed(&nested, 9_000_001))
        .await
        .unwrap();
    rsi_agent_testkit::append_history_fixture(owner.store.as_ref(), seed(&independent, 9_000_002))
        .await
        .unwrap();

    let mut after = None;
    let mut ids = Vec::new();
    loop {
        let page = owner
            .query(&CallOrigin::Local, NavigationFilter::default(), after)
            .unwrap()
            .await
            .unwrap();
        ids.extend(page.entries.into_iter().map(|entry| entry.session));
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    assert!(ids.contains(&root_id));
    assert!(ids.contains(independent.session_id()));
    assert!(!ids.contains(first.session_id()));
    assert!(!ids.contains(nested.session_id()));
}

#[tokio::test]
async fn archive_selection_includes_both_partitions_only_when_requested() {
    let owner = owner().await;
    owner.state.lock().unwrap().document = Arc::new(Document {
        counts: Counts {
            pins: 1,
            ..Counts::default()
        },
        revision: 1,
        records: [
            (
                SessionId::new("row-300").unwrap(),
                stored(SessionMetadata {
                    archived: true,
                    ..Default::default()
                }),
            ),
            (
                SessionId::new("row-299").unwrap(),
                stored(SessionMetadata {
                    pinned: true,
                    ..Default::default()
                }),
            ),
        ]
        .into(),
        ..Document::default()
    });
    assert_eq!(NavigationFilter::default().archived, Some(false));
    for (archived, expected, pins) in [(Some(false), 298, 1), (Some(true), 1, 0), (None, 299, 1)] {
        let filter = NavigationFilter {
            archived,
            ..Default::default()
        };
        let mut after = None;
        let mut entries = Vec::new();
        loop {
            let expected_pins = if after.is_some() { 0 } else { pins };
            let page = owner
                .query(&CallOrigin::Local, filter.clone(), after)
                .unwrap()
                .await
                .unwrap();
            assert!(
                page.entries
                    .iter()
                    .all(|entry| filter.matches_archive(entry.metadata.archived))
            );
            assert_eq!(page.pins.len(), expected_pins);
            if archived != Some(true) {
                assert!(page.scanned <= 65, "ordinary rows plus the pin");
            } else if entries.is_empty() {
                assert_eq!(page.scanned, 256);
            }
            entries.extend(page.entries);
            after = page.next;
            if after.is_none() {
                break;
            }
        }
        assert_eq!(entries.len(), expected);
        assert_eq!(
            entries
                .iter()
                .filter(|entry| entry.metadata.archived)
                .count(),
            usize::from(archived != Some(false))
        );
    }
    owner.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn finite_read_tracking_can_be_polled_without_an_entered_tokio_runtime() {
    let owner = owner().await;
    let executor = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        assert!(tokio::runtime::Handle::try_current().is_err());
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        let mut read = owner.run_read(|_| Box::pin(async { Ok(42) })).unwrap();
        match read.as_mut().poll(&mut context) {
            std::task::Poll::Ready(value) => assert_eq!(value.unwrap(), 42),
            std::task::Poll::Pending => assert_eq!(executor.block_on(read).unwrap(), 42),
        }
        let mut pending = owner
            .run_read(|_| Box::pin(std::future::pending::<Result<()>>()))
            .unwrap();
        assert!(pending.as_mut().poll(&mut context).is_pending());
        assert_eq!(owner.admission.slots.available_permits(), 7);
        drop(pending);
        executor.block_on(owner.close());
        assert_eq!(owner.admission.slots.available_permits(), 8);
        assert!(owner.admission.tasks.is_empty());
    })
    .join()
    .unwrap();
}

#[tokio::test]
async fn read_abandonment_and_retirement_release_slots_without_dispatching_more_work() {
    let owner = owner().await;
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let work = {
        let calls = calls.clone();
        move |_: Arc<Navigation>| -> BoxFuture<'static, Result<()>> {
            Box::pin(async move {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::future::pending::<()>().await;
                Ok(())
            })
        }
    };
    let mut read = owner.run_read(work.clone()).unwrap();
    assert!(futures_util::poll!(&mut read).is_pending());
    assert_eq!(owner.admission.slots.available_permits(), 7);
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while calls.load(std::sync::atomic::Ordering::SeqCst) != 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    drop(read);
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while !owner.admission.tasks.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(owner.admission.slots.available_permits(), 8);
    assert!(owner.admission.tasks.is_empty());
    let mut unpolled = owner.run_read(work.clone()).unwrap();
    let mut active = owner.run_read(work).unwrap();
    assert!(futures_util::poll!(&mut active).is_pending());
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while calls.load(std::sync::atomic::Ordering::SeqCst) != 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    let mut retiring = Box::pin(owner.close());
    assert!(futures_util::poll!(&mut retiring).is_pending());
    retiring.await;
    assert_eq!(active.await, Err(ApiError::ShuttingDown));
    assert!(matches!(
        futures_util::poll!(&mut unpolled),
        std::task::Poll::Ready(Err(ApiError::ShuttingDown))
    ));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert_eq!(owner.admission.slots.available_permits(), 8);
    assert!(owner.admission.tasks.is_empty());
}

#[derive(Debug, Default)]
struct ReadConcurrency {
    active: std::sync::atomic::AtomicUsize,
    peak: std::sync::atomic::AtomicUsize,
}
#[derive(Debug, Default)]
struct Workspaces {
    fail: bool,
    reads: ReadConcurrency,
    calls: std::sync::atomic::AtomicUsize,
    records: BTreeMap<WorkspaceId, WorkspaceRecord>,
}
#[async_trait]
impl WorkspaceRegistry for Workspaces {
    async fn display_order(
        &self,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceDisplayOrder> {
        unreachable!("display ordering is not used by this fixture")
    }
    async fn insert_before(
        &self,
        _: &rsi_workspace_protocol::WorkspaceId,
        _: Option<&rsi_workspace_protocol::WorkspaceId>,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceDisplayOrder> {
        unreachable!("display ordering is not used by this fixture")
    }

    async fn check_folders(
        &self,
        _: &rsi_workspace_protocol::WorkspaceId,
        _: Vec<String>,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceFolderCheck> {
        unreachable!("folder checks are not used by this fixture")
    }
    async fn update(
        &self,
        _id: &rsi_workspace_protocol::WorkspaceId,
        _name: Option<rsi_workspace_protocol::WorkspaceName>,
        _: Option<Vec<String>>,
        _: Vec<String>,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceRecord> {
        unreachable!("updates are not used by this fixture")
    }
    async fn order_seed(
        &self,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceOrderSeed> {
        unreachable!("workspace order membership is not used by this fixture")
    }
    async fn find(
        &self,
        key: &rsi_workspace_protocol::WorkspaceKey,
    ) -> rsi_workspace_protocol::Result<Option<WorkspaceRecord>> {
        use std::sync::atomic::Ordering::SeqCst;
        self.calls.fetch_add(1, SeqCst);
        let active = self.reads.active.fetch_add(1, SeqCst) + 1;
        self.reads.peak.fetch_max(active, SeqCst);
        tokio::task::yield_now().await;
        self.reads.active.fetch_sub(1, SeqCst);
        if self.fail {
            return Err(WorkspaceError::Storage("injected lookup failure".into()));
        }
        Ok(self
            .records
            .values()
            .find(|record| {
                &rsi_workspace_protocol::WorkspaceKey::from_coordinates(&record.coordinates) == key
            })
            .cloned())
    }
    async fn get(&self, id: &WorkspaceId) -> rsi_workspace_protocol::Result<WorkspaceRecord> {
        use std::sync::atomic::Ordering::SeqCst;
        self.calls.fetch_add(1, SeqCst);
        let active = self.reads.active.fetch_add(1, SeqCst) + 1;
        self.reads.peak.fetch_max(active, SeqCst);
        tokio::task::yield_now().await;
        self.reads.active.fetch_sub(1, SeqCst);
        if self.fail {
            return Err(WorkspaceError::Storage("injected lookup failure".into()));
        }
        self.records
            .get(id)
            .cloned()
            .ok_or_else(|| WorkspaceError::Unknown(id.clone()))
    }
    async fn list(
        &self,
        _: Option<WorkspaceCursor>,
        _: usize,
    ) -> rsi_workspace_protocol::Result<WorkspacePage> {
        panic!("grouping uses exact identity")
    }
    async fn register_at(
        &self,
        _location: &rsi_workspace_protocol::ExecutionLocation,
        _: &std::path::Path,
        _: Vec<String>,
    ) -> rsi_workspace_protocol::Result<WorkspaceRecord> {
        panic!("navigation cannot register workspaces")
    }
    async fn status(&self, _: &WorkspaceId) -> rsi_workspace_protocol::Result<WorkspaceStatus> {
        panic!("navigation cannot probe filesystem")
    }
    async fn delete_registration(&self, _: &WorkspaceId) -> rsi_workspace_protocol::Result<bool> {
        panic!("navigation cannot delete workspaces")
    }
}
mod storage;
use storage::{FixtureOwner, TestDomain};
fn terminal(at: u64) -> Arc<SessionFact> {
    Arc::new(
        SessionFact::new(
            2,
            at,
            SessionFactBody::TurnTerminal {
                turn_id: TurnId::new("turn").unwrap(),
                outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
                result: None,
            },
        )
        .unwrap(),
    )
}
async fn finish_fixture_turn(owner: &Navigation, id: &SessionId) {
    let header = owner.store.header(id).await.unwrap();
    rsi_agent_testkit::append_history_fixture(
        owner.store.as_ref(),
        AppendBatch {
            session_id: id.clone(),
            expected_seq: 1,
            header: None,
            facts: vec![terminal(header.created_at_ms())],
        },
    )
    .await
    .unwrap();
}
async fn owner() -> FixtureOwner {
    owner_with_store(Arc::new(rsi_agent_testkit::MemoryStore::new())).await
}
async fn owner_with_store(store: Arc<dyn SessionStore>) -> FixtureOwner {
    let settings = FrozenAgentSettings::new(
        "default",
        "system",
        rsi_ai_protocol::ModelRef::new("fixture", "model").unwrap(),
        rsi_sandbox::SandboxMode::WorkspaceWrite,
        false,
    )
    .unwrap();
    for id in (1..=300).rev() {
        let header = SessionHeader::new_local(
            SessionId::new(format!("row-{id:03}")).unwrap(),
            id,
            "/unregistered",
            AgentPresetId::new("fixture").unwrap(),
            settings.clone(),
        )
        .unwrap();
        store
            .append(AppendBatch {
                session_id: header.session_id().clone(),
                expected_seq: 0,
                header: Some(header),
                facts: vec![Arc::new(
                    SessionFact::new(
                        1,
                        id,
                        SessionFactBody::TurnAccepted {
                            turn_id: TurnId::new("turn").unwrap(),
                            text: "input".into(),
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
    let storage = TestDomain::new(domain_spec("fixture".into())).await;
    let mut document = Document::default();
    document.validate().unwrap();
    let owner = Arc::new(Navigation {
        archive_host: None,
        domain: storage.domain.clone(),
        resolver: Arc::new(Visibility),
        store,
        protection: None,
        cursors: Mutex::new(CursorBook::default()),
        workspace: Arc::new(Workspaces::default()),
        epoch: HostEpoch::generate().unwrap(),
        state: Mutex::new(State {
            document: Arc::new(document),
        }),
        directory_changes: tokio::sync::watch::channel(DirectoryChange::Metadata).0,
        archive_changes: tokio::sync::watch::channel(()).0,
        writer: Arc::new(Semaphore::new(1)),
        pending_attaches: Mutex::new(Vec::new()),
        deletions: Mutex::default(),
        admission: Admission::new(
            8,
            rsi_meta::Execution::native(tokio::runtime::Handle::current()),
        ),
    });
    FixtureOwner { owner, storage }
}
#[tokio::test]
async fn provisional_members_remain_discoverable_in_pages_pins_and_exact_order() {
    use rsi_navigation_api::{OrderMembership, OrderScope, SummaryRequest};
    let owner = owner().await;
    let started = SessionId::new("row-300").unwrap();
    let root = owner.store.header(&started).await.unwrap();
    let blank = SessionId::new("blank").unwrap();
    let header = SessionHeader::new_local(
        blank.clone(),
        301,
        root.canonical_cwd(),
        root.agent_preset_id().clone(),
        root.settings().clone(),
    )
    .unwrap();
    owner.store.save_blank(header, None).await.unwrap();
    let local = CallOrigin::Local;
    let page = owner
        .query(&local, NavigationFilter::default(), None)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(page.entries[0].session, blank);
    assert!(page.entries[0].blank);
    assert_eq!(page.entries[1].session, started);
    assert!(!page.entries[1].blank);
    let search = NavigationFilter {
        query: "blank".into(),
        ..Default::default()
    };
    let matches = owner
        .query(&local, search.clone(), None)
        .unwrap()
        .await
        .unwrap();
    assert!(matches.entries.is_empty());
    owner
        .replace(
            local.clone(),
            blank.clone(),
            "0",
            SessionMetadata {
                pinned: true,
                ..Default::default()
            },
        )
        .unwrap()
        .await
        .unwrap();
    let page = owner
        .query(&local, NavigationFilter::default(), None)
        .unwrap()
        .await
        .unwrap();
    assert!(
        matches!(&page.pins[..], [PinnedEntry::Available { entry }] if entry.session == blank && entry.blank)
    );
    assert!(
        owner
            .query(&local, search, None)
            .unwrap()
            .await
            .unwrap()
            .pins
            .is_empty()
    );
    let seed = owner
        .order_seed(&local, OrderScope::All)
        .unwrap()
        .await
        .unwrap();
    let OrderMembership::Available { members, .. } = seed.membership else {
        panic!("complete membership")
    };
    assert_eq!(members.iter().filter(|member| member.blank).count(), 1);
    assert!(
        members
            .iter()
            .any(|member| member.session == blank && member.blank && member.pinned)
    );
    let exact = owner
        .summaries(
            &local,
            SummaryRequest {
                sessions: vec![started, blank],
                metadata_revision: Some(seed.metadata_revision),
            },
        )
        .unwrap()
        .await
        .unwrap();
    assert!(
        matches!(&exact.entries[..], [Some(started), Some(blank)] if !started.blank && blank.blank)
    );
}

#[tokio::test]
async fn pages_pins_summaries_and_order_resolve_only_enrolled_registrations() {
    for enrolled in [false, true] {
        check_membership_lookups(enrolled).await;
    }
}
fn account_document(workspace: WorkspaceId, enrolled: bool) -> Document {
    let mut document = Document::default();
    document.workspace_orders.insert(
        workspace,
        Arc::new(WorkspaceAccount {
            members: if enrolled {
                vec![SessionId::new("row-300").unwrap()]
            } else {
                vec![]
            },
            updated_at_ms: 1,
        }),
    );
    document.validate().unwrap();
    document
}
async fn check_membership_lookups(enrolled: bool) {
    use std::sync::atomic::Ordering::SeqCst;
    let store = Arc::new(rsi_agent_testkit::MemoryStore::new());
    let mut owner = owner_with_store(store.clone()).await;
    let record = workspace_record(
        ExecutionCoordinates::new(
            rsi_agent_session_protocol::ExecutionLocation::Local,
            "/unregistered",
        )
        .unwrap(),
    );
    let workspace = record.id.clone();
    let workspaces = Arc::new(Workspaces {
        records: [(workspace.clone(), record)].into(),
        ..Default::default()
    });
    Arc::get_mut(&mut owner).unwrap().workspace = workspaces.clone();
    let document = account_document(workspace.clone(), enrolled);
    owner.state.lock().unwrap().document = Arc::new(document);
    let page = owner
        .query(&CallOrigin::Local, NavigationFilter::default(), None)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(page.entries.len(), 64);
    assert_eq!(store.activity_read_counts(), (0, 1, 0));
    assert_eq!(workspaces.calls.swap(0, SeqCst), usize::from(enrolled));
    let sessions = page.entries[..3]
        .iter()
        .map(|row| row.session.clone())
        .collect::<Vec<_>>();
    {
        let mut state = owner.state.lock().unwrap();
        let document = Arc::make_mut(&mut state.document);
        for session in &sessions {
            document.records.insert(
                session.clone(),
                stored(SessionMetadata {
                    pinned: true,
                    ..Default::default()
                }),
            );
        }
        document.validate().unwrap();
    }
    let page = owner
        .query(&CallOrigin::Local, NavigationFilter::default(), None)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(page.pins.len(), 3);
    assert_eq!(page.entries.len(), 64);
    assert_eq!(page.scanned, 67);
    assert_eq!(store.activity_read_counts(), (0, 2, 0));
    assert_eq!(workspaces.calls.swap(0, SeqCst), usize::from(enrolled));
    let page = owner
        .summaries(
            &CallOrigin::Local,
            rsi_navigation_api::SummaryRequest {
                sessions: sessions.clone(),
                metadata_revision: Some("0".into()),
            },
        )
        .unwrap()
        .await
        .unwrap();
    assert_eq!(
        page.entries
            .iter()
            .map(|row| row.as_ref().unwrap().session.clone())
            .collect::<Vec<_>>(),
        sessions
    );
    assert_eq!(workspaces.calls.swap(0, SeqCst), usize::from(enrolled));
    assert_eq!(store.activity_read_counts(), (0, 3, 0));
    let order = owner
        .order_seed(&CallOrigin::Local, rsi_navigation_api::OrderScope::All)
        .unwrap()
        .await
        .unwrap();
    let rsi_navigation_api::OrderMembership::Available { groups, members } = order.membership
    else {
        panic!("bounded fixture")
    };
    assert_eq!(members.len(), 300);
    assert_eq!(
        groups
            .iter()
            .filter_map(|group| group.workspace.as_ref())
            .collect::<Vec<_>>(),
        enrolled.then_some(&workspace).as_slice()
    );
    assert_eq!(workspaces.calls.swap(0, SeqCst), usize::from(enrolled));
}
#[tokio::test]
async fn workspace_lookup_prefetch_is_bounded_ordered_shared_and_lazy() {
    use futures_util::TryStreamExt;
    use std::sync::atomic::Ordering::SeqCst;
    let mut owner = owner().await;
    let coordinates = (0..12)
        .map(|i| {
            ExecutionCoordinates::new(
                rsi_agent_session_protocol::ExecutionLocation::Local,
                format!("/workspace-{i}"),
            )
            .unwrap()
        })
        .collect::<Vec<_>>();
    let workspaces = Arc::new(Workspaces {
        records: coordinates
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 2 == 0)
            .map(|(_, coordinates)| {
                let record = workspace_record(coordinates.clone());
                (record.id.clone(), record)
            })
            .collect(),
        ..Default::default()
    });
    Arc::get_mut(&mut owner).unwrap().workspace = workspaces.clone();
    let ids = coordinates
        .iter()
        .map(fixture_workspace_id)
        .collect::<Vec<_>>();
    let repeated = [None, Some(&ids[0]), Some(&ids[1]), Some(&ids[0])];
    let selected = repeated
        .into_iter()
        .chain(ids.iter().map(Some))
        .chain(repeated);
    let document = account_document(fixture_workspace_id(&coordinates[0]), true);
    let lookups = owner.workspace_lookups(&document, selected.clone().enumerate());
    assert_eq!(workspaces.calls.load(SeqCst), 0);
    let rows = lookups
        .map(|(_, workspace)| workspace.map(|record| record.map(|record| record.id.clone())))
        .try_collect::<Vec<_>>()
        .await
        .unwrap();
    assert_eq!(
        rows,
        selected
            .map(|id| id
                .filter(|id| workspaces.records.contains_key(*id))
                .cloned())
            .collect::<Vec<_>>()
    );
    assert_eq!(workspaces.calls.swap(0, SeqCst), 12);
    assert_eq!(workspaces.reads.peak.load(SeqCst), 4);
    let prepared = std::sync::atomic::AtomicUsize::new(0);
    let input = ids.iter().map(Some).inspect(|_| {
        prepared.fetch_add(1, SeqCst);
    });
    let mut lookups = owner.workspace_lookups(&document, input.enumerate());
    assert_eq!(prepared.load(SeqCst), 0);
    lookups.next().await.unwrap().1.unwrap();
    drop(lookups);
    assert!(prepared.load(SeqCst) <= 4);
    assert!(workspaces.calls.load(SeqCst) <= 4);

    // A cached registration and a missing membership can both precede
    // another read that has to yield before it completes.
    let first = Some(&ids[0]);
    let input = [first, None, first, first, Some(&ids[1])];
    let mut lookups = owner.workspace_lookups(&document, input.into_iter().enumerate());
    let record = lookups.next().await.unwrap().1.unwrap().unwrap();
    assert!(matches!(
        futures_util::poll!(lookups.next()),
        std::task::Poll::Ready(Some((1, Ok(None))))
    ));
    for index in [2, 3] {
        let std::task::Poll::Ready(Some((row, Ok(Some(found))))) =
            futures_util::poll!(lookups.next())
        else {
            panic!("cached row blocked by a later lookup");
        };
        assert_eq!(row, index);
        assert!(Arc::ptr_eq(&record, &found));
    }
    assert!(matches!(lookups.next().await, Some((4, Ok(None)))));
}
#[tokio::test]
async fn directory_search_uses_first_prompt_until_a_manual_title_is_set() {
    let owner = owner().await;
    let search = |query: &str| {
        owner
            .query(
                &CallOrigin::Local,
                NavigationFilter {
                    query: query.into(),
                    ..Default::default()
                },
                None,
            )
            .unwrap()
    };
    let first = search("input").await.unwrap();
    let row = &first.entries[0];
    assert_eq!(row.metadata.title.as_deref(), Some("input"));
    let id = row.session.clone();
    assert_eq!(
        owner
            .set_pin(CallOrigin::Local, id.clone(), true)
            .unwrap()
            .await
            .unwrap(),
        PinOutcome::Applied
    );
    assert_eq!(owner.document().records[&id].title, None);
    owner
        .set_pin(CallOrigin::Local, id.clone(), false)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(
        owner
            .rename(
                CallOrigin::Local,
                rsi_navigation_api::RenameRequest {
                    session: id.clone(),
                    expected_title: row.metadata.title.clone(),
                    title: "Manual label".into(),
                },
            )
            .unwrap()
            .await
            .unwrap(),
        rsi_navigation_api::RenameOutcome::Applied
    );
    let manual = search("Manual label").await.unwrap();
    assert_eq!(manual.entries[0].session, id);
    owner
        .set_pin(CallOrigin::Local, id.clone(), true)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(
        owner.document().records[&id].title.as_deref(),
        Some("Manual label")
    );
    owner
        .set_pin(CallOrigin::Local, id.clone(), false)
        .unwrap()
        .await
        .unwrap();
    assert!(
        !search("input")
            .await
            .unwrap()
            .entries
            .iter()
            .any(|row| row.session == id)
    );
    owner
        .replace(
            CallOrigin::Local,
            id.clone(),
            &owner.document().revision.to_string(),
            SessionMetadata::default(),
        )
        .unwrap()
        .await
        .unwrap();
    assert!(
        search("input")
            .await
            .unwrap()
            .entries
            .iter()
            .any(|row| row.session == id && row.metadata.title.as_deref() == Some("input"))
    );
}

#[tokio::test]
async fn empty_search_page_advances_last_scanned_position_and_fences_query_and_epochs() {
    let owner = owner().await;
    let filter = NavigationFilter {
        query: "row-001".into(),
        ..Default::default()
    };
    let first = owner
        .query(&CallOrigin::Local, filter.clone(), None)
        .unwrap()
        .await
        .unwrap();
    assert!(first.entries.is_empty());
    assert_eq!(first.scanned, 256);
    let cursor = first.next.unwrap();
    assert_eq!(cursor.token.len(), 32);
    assert!(cursor.after.is_none());
    assert_eq!(
        owner
            .cursors
            .lock()
            .unwrap()
            .read(&CallOrigin::Local, &cursor)
            .unwrap()
            .session_id
            .as_str(),
        "row-045"
    );
    let last = owner
        .query(&CallOrigin::Local, filter.clone(), Some(cursor.clone()))
        .unwrap()
        .await
        .unwrap();
    assert_eq!(last.scanned, 44);
    assert_eq!(last.entries[0].session.as_str(), "row-001");
    assert!(last.entries[0].workspace.is_none());
    assert!(last.next.is_none());
    for wrong in [
        {
            let mut c = cursor.clone();
            c.host_epoch = HostEpoch::generate().unwrap();
            c
        },
        {
            let mut c = cursor.clone();
            c.metadata_revision = "1".into();
            c
        },
        {
            let mut c = cursor.clone();
            c.filter.archived = Some(true);
            c
        },
    ] {
        assert!(matches!(
            owner
                .query(&CallOrigin::Local, filter.clone(), Some(wrong))
                .unwrap()
                .await,
            Err(ApiError::Invalid(_))
        ));
    }
    owner.close().await;
    assert!(matches!(
        owner.query(&CallOrigin::Local, filter, None),
        Err(ApiError::ShuttingDown)
    ));
}
#[tokio::test]
async fn match_limit_continues_after_64_not_after_entire_scanned_store_page() {
    let owner = owner().await;
    let mut after = None;
    let mut found = Vec::new();
    loop {
        let page = owner
            .query(&CallOrigin::Local, NavigationFilter::default(), after)
            .unwrap()
            .await
            .unwrap();
        assert!(page.entries.len() <= 64);
        assert_eq!(page.scanned as usize, page.entries.len());
        found.extend(page.entries.into_iter().map(|row| row.session));
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    assert_eq!(found.len(), 300);
    assert_eq!(
        found
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        300
    );
    owner.close().await;
}

#[tokio::test]
async fn activity_moving_ahead_of_a_live_cursor_is_exposed_on_refresh() {
    let owner = owner().await;
    let filter = NavigationFilter::default();
    let first = owner
        .query(&CallOrigin::Local, filter.clone(), None)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(
        first.newest.as_ref().unwrap().session_id.as_str(),
        "row-300"
    );
    let cursor = first.next.unwrap();
    let session = SessionId::new("row-001").unwrap();
    owner
        .store
        .append(AppendBatch {
            session_id: session.clone(),
            expected_seq: 1,
            header: None,
            facts: vec![Arc::new(
                SessionFact::new(
                    2,
                    1000,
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
    let continued = owner
        .query(&CallOrigin::Local, filter.clone(), Some(cursor))
        .unwrap()
        .await
        .unwrap();
    assert_eq!(continued.newest.as_ref().unwrap().session_id, session);
    assert!(
        !continued
            .entries
            .iter()
            .any(|entry| entry.session == session)
    );
    let refreshed = owner
        .query(&CallOrigin::Local, filter, None)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(refreshed.entries[0].session, session);
    assert_eq!(refreshed.entries[0].created_at_ms, "1");
    assert_eq!(refreshed.entries[0].last_activity_ms, "1000");
    let absent = owner
        .query(
            &CallOrigin::Local,
            NavigationFilter {
                workspace: WorkspaceFilter::Registered {
                    id: WorkspaceId::parse("f".repeat(64)).unwrap(),
                },
                ..Default::default()
            },
            None,
        )
        .unwrap()
        .await
        .unwrap();
    assert_eq!(absent.scanned, 0);
    assert!(absent.entries.is_empty() && absent.next.is_none());
    owner.close().await;
}

#[tokio::test]
async fn manual_seed_is_complete_before_ordered_64_65_summary_reads() {
    use rsi_navigation_api::{OrderMembership, OrderScope, SummaryRequest};
    let store = Arc::new(rsi_agent_testkit::MemoryStore::new());
    let owner = owner_with_store(store.clone()).await;
    owner.state.lock().unwrap().document = Arc::new(Document {
        revision: 1,
        records: [(
            SessionId::new("row-065").unwrap(),
            stored(SessionMetadata {
                pinned: true,
                ..Default::default()
            }),
        )]
        .into(),
        ..Document::default()
    });
    let seed = owner
        .order_seed(&CallOrigin::Local, OrderScope::All)
        .unwrap()
        .await
        .unwrap();
    seed.validate().unwrap();
    let OrderMembership::Available { members, .. } = seed.membership else {
        panic!("bounded seed")
    };
    assert_eq!(members.len(), 300);
    assert_eq!(members[64].session.as_str(), "row-065");
    assert!(members[64].pinned);
    let ids: Vec<_> = members
        .iter()
        .rev()
        .map(|member| member.session.clone())
        .collect();
    for page in ids.chunks(64) {
        let read = owner
            .summaries(
                &CallOrigin::Local,
                SummaryRequest {
                    sessions: page.to_vec(),
                    metadata_revision: Some("1".into()),
                },
            )
            .unwrap()
            .await
            .unwrap();
        assert_eq!(
            read.entries
                .into_iter()
                .map(|row| row.unwrap().session)
                .collect::<Vec<_>>(),
            page
        );
    }
    assert!(
        owner
            .summaries(
                &CallOrigin::Local,
                SummaryRequest {
                    sessions: ids[..65].to_vec(),
                    metadata_revision: Some("1".into())
                }
            )
            .is_err()
    );
    assert!(
        owner
            .summaries(
                &CallOrigin::Local,
                SummaryRequest {
                    sessions: ids[..64].to_vec(),
                    metadata_revision: Some("0".into())
                }
            )
            .unwrap()
            .await
            .is_err()
    );
    let absent = owner
        .summaries(
            &CallOrigin::Local,
            SummaryRequest {
                sessions: vec![SessionId::new("absent").unwrap()],
                metadata_revision: None,
            },
        )
        .unwrap()
        .await
        .unwrap();
    assert_eq!(absent.entries, [None]);
    assert_eq!(absent.metadata_revision, "1");
    // Two membership batches and five exact pages. The missing row needs no access read.
    let (_, access, individual) = store.activity_read_counts();
    assert_eq!((access, individual), (7, 0));
    owner.close().await;
}
#[test]
fn metadata_bounds_reject_durable_and_external_oversize_or_control_titles() {
    for title in [String::new(), "中".repeat(86), "line\nbreak".into()] {
        assert!(
            SessionMetadata {
                pinned: false,
                title: Some(title),
                archived: false
            }
            .validate()
            .is_err()
        );
    }
    let records = (0..8193)
        .map(|id| (SessionId::new(format!("row-{id}")).unwrap(), Arc::default()))
        .collect();
    assert!(
        Document {
            revision: 1,
            records,
            ..Document::default()
        }
        .validate()
        .is_err()
    );
}

#[tokio::test]
async fn pins_without_authorizable_headers_are_hidden_and_metadata_is_retained() {
    let owner = owner().await;
    let metadata = SessionMetadata {
        title: Some("Pinned project".into()),
        archived: false,
        pinned: true,
    };
    let records = ["row-001", "row-300", "gone"]
        .map(|id| (SessionId::new(id).unwrap(), stored(metadata.clone())))
        .into();
    owner.state.lock().unwrap().document = Arc::new(Document {
        counts: Counts {
            pins: 3,
            ..Counts::default()
        },
        revision: 7,
        records,
        ..Document::default()
    });
    let page = owner
        .query(&CallOrigin::Local, NavigationFilter::default(), None)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(page.metadata_revision, "7");
    assert_eq!(page.pins.len(), 2);
    assert!(
        matches!(&page.pins[0], PinnedEntry::Available {entry} if entry.session.as_str()=="row-300")
    );
    assert!(
        matches!(&page.pins[1], PinnedEntry::Available {entry} if entry.session.as_str()=="row-001")
    );
    assert!(
        owner
            .state
            .lock()
            .unwrap()
            .document
            .records
            .contains_key(&SessionId::new("gone").unwrap())
    );
    let mut filter = NavigationFilter {
        workspace: WorkspaceFilter::Unregistered,
        ..Default::default()
    };
    let unregistered = owner
        .query(&CallOrigin::Local, filter.clone(), None)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(unregistered.pins.len(), 2);
    filter.query = "row-001".into();
    assert_eq!(
        owner
            .query(&CallOrigin::Local, filter.clone(), None)
            .unwrap()
            .await
            .unwrap()
            .pins
            .len(),
        1
    );
    assert!(
        owner
            .query(&CallOrigin::Local, filter, None)
            .unwrap()
            .await
            .unwrap()
            .entries
            .is_empty()
    );
    let page = owner
        .query(&CallOrigin::Local, NavigationFilter::default(), None)
        .unwrap()
        .await
        .unwrap();
    assert!(!page.entries.iter().any(|entry| entry.metadata.pinned));
    assert_eq!(
        owner.state.lock().unwrap().document.records.len(),
        3,
        "queries never remove missing pins"
    );
    owner.close().await;
}
#[test]
fn legacy_metadata_and_pin_capacity_have_explicit_durable_semantics() {
    let legacy: Document = serde_json::from_value(
        serde_json::json!({"workspace_orders":{},"revision":1,"records":{"old":{"title":null,"archived":false}}}),
    )
    .unwrap();
    assert!(!legacy.records.values().next().unwrap().pinned);
    assert_eq!(
        serde_json::to_value(&legacy).unwrap()["records"]["old"]["pinned"],
        false
    );
    let mut document = Document::default();
    for id in 0..64 {
        document.records.insert(
            SessionId::new(format!("pin-{id}")).unwrap(),
            stored(SessionMetadata {
                pinned: true,
                ..Default::default()
            }),
        );
    }
    assert!(document.validate().is_ok());
    document.records.insert(
        SessionId::new("pin-65").unwrap(),
        stored(SessionMetadata {
            pinned: true,
            ..Default::default()
        }),
    );
    assert!(document.validate().is_err());
    assert!(
        SessionMetadata {
            pinned: true,
            archived: true,
            ..Default::default()
        }
        .validate()
        .is_err()
    );
}

#[tokio::test]
async fn pinned_summaries_preserve_sorted_order_without_attaching_sessions() {
    let owner = owner().await;
    owner.state.lock().unwrap().document = Arc::new(Document {
        counts: Counts {
            pins: 64,
            ..Counts::default()
        },
        revision: 1,
        records: (1..=64)
            .map(|id| {
                (
                    SessionId::new(format!("row-{id:03}")).unwrap(),
                    stored(SessionMetadata {
                        pinned: true,
                        ..Default::default()
                    }),
                )
            })
            .collect(),
        ..Document::default()
    });
    let page = owner
        .query(&CallOrigin::Local, NavigationFilter::default(), None)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(page.pins.len(), 64);
    for (offset, entry) in page.pins.iter().enumerate() {
        assert!(
            matches!(entry, PinnedEntry::Available {entry} if entry.session.as_str() == format!("row-{:03}", 64-offset))
        );
    }
    owner.close().await;
}

#[tokio::test]
#[ignore = "report-only measurement; requires a new RSI_NAVIGATION_EVIDENCE file"]
async fn measure_near_capacity_metadata_writes() {
    use std::io::Write as _;
    let mut owner = owner().await;
    let domain = TestDomain::new(owner.domain.spec().clone()).await;
    Arc::get_mut(&mut owner).unwrap().domain = domain.domain.clone();
    let mut document = Document {
        revision: 1,
        records: (0..8192)
            .map(|n| {
                (
                    SessionId::new(format!("row-{n:04}")).unwrap(),
                    stored(SessionMetadata {
                        title: Some(format!("session {n}")),
                        ..Default::default()
                    }),
                )
            })
            .collect(),
        ..Default::default()
    };
    document.validate().unwrap();
    domain.seed_document(&document).await;
    owner.state.lock().unwrap().document = Arc::new(document);
    let session = SessionId::new("row-0001").unwrap();
    let mut reports = Vec::new();
    for (operation, metadata) in [
        (
            "rename",
            SessionMetadata {
                title: Some("renamed".into()),
                ..Default::default()
            },
        ),
        (
            "pin",
            SessionMetadata {
                title: Some("renamed".into()),
                pinned: true,
                ..Default::default()
            },
        ),
        ("remove_metadata", SessionMetadata::default()),
    ] {
        let records_before = owner.document().records.len();
        let start = std::time::Instant::now();
        let published = owner.write_metadata(&session, &metadata).await.unwrap();
        let elapsed = start.elapsed();
        let mutations = domain.backend.state.last_write.lock().unwrap();
        let encoded_bytes: usize = mutations
            .iter()
            .filter_map(|change| change.value.as_ref())
            .map(rsi_storage::EncodedValue::encoded_len)
            .sum();
        reports.push(serde_json::json!({
            "operation": operation, "records_before": records_before,
            "encoded_value_bytes": encoded_bytes, "domain_batches": 1, "changed_records": mutations.len(),
            "elapsed_micros": elapsed.as_micros(),
        }));
        drop(published);
    }
    let path = std::env::var_os("RSI_NAVIGATION_EVIDENCE").expect("explicit evidence file");
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .unwrap()
        .write_all(&serde_json::to_vec_pretty(&reports).unwrap())
        .unwrap();
    owner.close().await;
}

#[tokio::test]
async fn racing_titles_wait_for_the_writer_and_only_one_commits() {
    let owner = owner().await;
    let id = SessionId::new("row-001").unwrap();
    let writer = owner.writer.acquire().await.unwrap();
    let rename = |title: &str| {
        owner
            .replace(
                CallOrigin::Local,
                id.clone(),
                "0",
                SessionMetadata {
                    title: Some(title.into()),
                    ..Default::default()
                },
            )
            .expect("a busy writer must accept an admitted edit")
    };
    let first = rename("First");
    let second = rename("Second");
    drop(writer);
    let results = tokio::join!(first, second);
    let (receipt, error) = match results {
        (Ok(receipt), Err(error)) | (Err(error), Ok(receipt)) => (receipt, error),
        other => panic!("expected one commit and one conflict, got {other:?}"),
    };
    assert!(matches!(error, ApiError::Invalid(message) if message.contains("revision conflict")));
    assert_eq!(receipt.revision, "1");
    assert_eq!(owner.document().records[&id].title, receipt.metadata.title);
    owner.close().await;
}

#[tokio::test]
async fn rename_compares_only_the_visible_title_and_preserves_pin_and_archive() {
    use rsi_navigation_api::{RenameOutcome, RenameRequest};
    let owner = owner().await;
    let id = SessionId::new("row-001").unwrap();
    let displayed = owner.store.session_summary(&id).await.unwrap().prompt_title;
    let rename = |expected: Option<&str>, title: &str| {
        owner
            .rename(
                CallOrigin::Local,
                RenameRequest {
                    session: id.clone(),
                    expected_title: expected.map(str::to_owned),
                    title: title.into(),
                },
            )
            .unwrap()
    };
    owner
        .set_pin(CallOrigin::Local, id.clone(), true)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(
        rename(displayed.as_deref(), "Pinned title").await.unwrap(),
        RenameOutcome::Applied
    );
    assert!(owner.document().records[&id].pinned);
    let revision = owner.document().revision;
    assert_eq!(
        rename(displayed.as_deref(), "Overwritten").await.unwrap(),
        RenameOutcome::Conflict
    );
    assert_eq!(
        rename(displayed.as_deref(), "Pinned title").await.unwrap(),
        RenameOutcome::Applied
    );
    assert_eq!(owner.document().revision, revision);
    finish_fixture_turn(&owner, &id).await;
    owner
        .archive_intent(CallOrigin::Local, id.clone(), ArchiveIntent::Archive)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(
        rename(Some("Pinned title"), "Archived title")
            .await
            .unwrap(),
        RenameOutcome::Applied
    );
    let document = owner.document();
    assert!(document.records[&id].archived);
    assert!(!document.records[&id].pinned);
    assert_eq!(
        document.records[&id].title.as_deref(),
        Some("Archived title")
    );
    owner.close().await;
}

#[tokio::test]
async fn pin_intents_keep_pin_order_and_skip_redundant_writes() {
    let mut owner = owner().await;
    let domain = TestDomain::new(owner.domain.spec().clone()).await;
    Arc::get_mut(&mut owner).unwrap().domain = domain.domain.clone();
    let newer = SessionId::new("row-300").unwrap();
    let older = SessionId::new("row-001").unwrap();
    let pin = |id: &SessionId, pinned| {
        owner
            .set_pin(CallOrigin::Local, id.clone(), pinned)
            .unwrap()
    };
    let (first, retry) = tokio::join!(pin(&newer, true), pin(&newer, true));
    assert_eq!(
        (first.unwrap(), retry.unwrap()),
        (PinOutcome::Applied, PinOutcome::Applied)
    );
    assert_eq!(owner.document().revision, 1);
    assert_eq!(pin(&older, true).await.unwrap(), PinOutcome::Applied);
    let page = owner
        .query(&CallOrigin::Local, NavigationFilter::default(), None)
        .unwrap()
        .await
        .unwrap();
    assert!(
        matches!(&page.pins[..], [PinnedEntry::Available{entry:a},PinnedEntry::Available{entry:b}] if a.session==older && b.session==newer)
    );
    let mut saved: Document = serde_json::from_value(domain.take_document().unwrap()).unwrap();
    saved.validate().unwrap();
    assert_eq!(saved.records[&older].partition_revision, Some(2));
    let absent = SessionId::new("missing").unwrap();
    assert_eq!(pin(&older, true).await.unwrap(), PinOutcome::Applied);
    assert_eq!(pin(&absent, false).await.unwrap(), PinOutcome::Applied);
    assert_eq!(pin(&absent, true).await.unwrap(), PinOutcome::Unknown);
    assert!(domain.document().is_none());
    assert_eq!(pin(&newer, false).await.unwrap(), PinOutcome::Applied);
    assert_eq!(pin(&newer, true).await.unwrap(), PinOutcome::Applied);
    owner
        .replace(
            CallOrigin::Local,
            newer.clone(),
            "4",
            SessionMetadata {
                pinned: true,
                title: Some("kept".into()),
                archived: false,
            },
        )
        .unwrap()
        .await
        .unwrap();
    assert_eq!(owner.document().records[&newer].partition_revision, Some(4));
    finish_fixture_turn(&owner, &newer).await;
    owner
        .replace(
            CallOrigin::Local,
            newer.clone(),
            "5",
            SessionMetadata {
                pinned: true,
                title: None,
                archived: true,
            },
        )
        .unwrap()
        .await
        .unwrap();
    assert_eq!(pin(&newer, true).await.unwrap(), PinOutcome::Archived);
    assert_eq!(owner.document().records[&newer].partition_revision, Some(6));
    owner.close().await;
}
#[test]
fn retired_pin_revision_is_not_a_v4_rank() {
    let old = serde_json::json!({"pinned":true, "archived":false, "title":null, "pin_revision":3});
    assert!(serde_json::from_value::<StoredMetadata>(old).is_err());
}

#[test]
fn existing_pin_ranks_and_unranked_archives_survive_a_title_edit() {
    let mut stored: Document = serde_json::from_value(serde_json::json!({
        "workspace_orders": {}, "revision": 4, "records": {
            "pin": {"pinned": true, "archived": false, "title": null, "rank": 3},
            "archive": {"pinned": false, "archived": true, "title": null}
        }
    }))
    .unwrap();
    stored.validate().unwrap();
    for (id, rank) in [("pin", Some(3)), ("archive", None)] {
        let id = SessionId::new(id).unwrap();
        let mut metadata = stored.records[&id].metadata.clone();
        metadata.title = Some("renamed".into());
        stored.edit(&id, &metadata).unwrap();
        assert_eq!(stored.records[&id].partition_revision, rank);
    }
}

#[tokio::test]
async fn unprotected_navigation_reads_retain_no_revocation_leases() {
    let owner = owner().await;
    let mut leases = Vec::new();
    let ids: Vec<_> = (1..=300)
        .map(|n| SessionId::new(format!("row-{n:03}")).unwrap())
        .collect();
    for batch in ids.chunks(rsi_agent_store_protocol::MAXIMUM_ACCESS_SESSIONS) {
        let visible = owner
            .visible_batch(batch, &CallOrigin::Local, &mut leases)
            .await
            .unwrap();
        assert_eq!(visible.len(), batch.len());
        assert!(visible.iter().all(Option::is_some));
    }
    assert!(
        leases.is_empty(),
        "retained {} revocation leases",
        leases.len()
    );
    owner.close().await;
}

#[tokio::test]
async fn archive_admission_preserves_title_clears_pin_and_repeats_without_a_write() {
    let mut owner = owner().await;
    let domain = TestDomain::new(owner.domain.spec().clone()).await;
    Arc::get_mut(&mut owner).unwrap().domain = domain.domain.clone();
    let id = SessionId::new("row-001").unwrap();
    let mut changes = owner.archive_changes();
    let apply = |id: &SessionId, intent| {
        owner
            .archive_intent(CallOrigin::Local, id.clone(), intent)
            .unwrap()
    };
    assert_eq!(
        apply(&SessionId::new("unknown").unwrap(), ArchiveIntent::Archive)
            .await
            .unwrap(),
        ArchiveOutcome::Unknown
    );
    owner
        .replace(
            CallOrigin::Local,
            id.clone(),
            "0",
            SessionMetadata {
                title: Some("keep".into()),
                pinned: true,
                archived: false,
            },
        )
        .unwrap()
        .await
        .unwrap();
    let running = vec![rsi_navigation_api::ArchiveActivity::Turn];
    assert_eq!(
        apply(&id, ArchiveIntent::Archive).await.unwrap(),
        ArchiveOutcome::Ready(running.clone())
    );
    let metadata = SessionMetadata {
        archived: true,
        ..Default::default()
    };
    assert_eq!(
        owner
            .edit(
                CallOrigin::Local,
                CallOrigin::Local,
                id.clone(),
                "1",
                metadata,
                false
            )
            .unwrap()
            .await
            .unwrap(),
        Err(running)
    );
    assert!(!changes.has_changed().unwrap());
    assert_eq!(owner.document().revision, 1);
    finish_fixture_turn(&owner, &id).await;
    assert_eq!(
        apply(&id, ArchiveIntent::Inspect).await.unwrap(),
        ArchiveOutcome::Ready(vec![])
    );
    for (intent, changed) in [
        (ArchiveIntent::Archive, true),
        (ArchiveIntent::Inspect, false),
        (ArchiveIntent::Archive, false),
    ] {
        assert!(!changes.has_changed().unwrap());
        assert_eq!(
            apply(&id, intent).await.unwrap(),
            ArchiveOutcome::Applied {
                changed,
                ids: vec![id.clone()]
            }
        );
        assert!(owner.archived_sessions().contains(&id));
        assert_eq!(changes.has_changed().unwrap(), changed);
        changes.borrow_and_update();
    }
    let document = owner.document();
    assert_eq!(document.revision, 2);
    assert_eq!(document.records[&id].title.as_deref(), Some("keep"));
    let sessions = [
        SessionId::new("row-002").unwrap(),
        id.clone(),
        SessionId::new("row-003").unwrap(),
    ];
    assert_eq!(
        owner.labels_for_visible_sessions(&sessions).await,
        [
            (Some("input".into()), false),
            (Some("keep".into()), true),
            (Some("input".into()), false)
        ]
    );
    assert!(!document.records[&id].pinned);
    owner.close().await;
}

#[tokio::test]
async fn unarchive_returns_visible_archives_in_entry_order_and_preserves_other_metadata() {
    let mut owner = owner().await;
    let domain = TestDomain::new(owner.domain.spec().clone()).await;
    Arc::get_mut(&mut owner).unwrap().domain = domain.domain.clone();
    let ids = ["row-300", "row-001", "row-002"].map(|id| SessionId::new(id).unwrap());
    for (index, id) in ids.iter().enumerate() {
        finish_fixture_turn(&owner, id).await;
        owner
            .replace(
                CallOrigin::Local,
                id.clone(),
                &index.to_string(),
                SessionMetadata {
                    title: Some("keep".into()),
                    archived: true,
                    pinned: false,
                },
            )
            .unwrap()
            .await
            .unwrap();
    }
    domain.take_document();
    let undo = |id: &SessionId| {
        owner
            .archive_intent(CallOrigin::Local, id.clone(), ArchiveIntent::Restore)
            .unwrap()
    };
    let applied = |changed, ids| ArchiveOutcome::Applied { changed, ids };
    assert_eq!(
        undo(&SessionId::new("unknown").unwrap()).await.unwrap(),
        applied(false, ids.to_vec())
    );
    assert!(domain.document().is_none());
    let (one, two) = tokio::join!(undo(&ids[1]), undo(&ids[1]));
    let kept = vec![ids[0].clone(), ids[2].clone()];
    let pair = [one.unwrap(), two.unwrap()];
    assert!(pair.contains(&applied(true, kept.clone())));
    assert!(pair.contains(&applied(false, kept.clone())));
    let snapshot = owner.document();
    assert_eq!(snapshot.revision, 4);
    assert_eq!(snapshot.records[&ids[1]].title.as_deref(), Some("keep"));
    assert!(!snapshot.records[&ids[1]].archived);
    assert_eq!(snapshot.records[&ids[1]].partition_revision, None);
    let gone = SessionId::new("gone").unwrap();
    let mut stale = (*snapshot).clone();
    stale
        .edit(
            &gone,
            &SessionMetadata {
                archived: true,
                title: Some("retained title".into()),
                pinned: false,
            },
        )
        .unwrap();
    owner.state.lock().unwrap().document = Arc::new(stale);
    assert_eq!(undo(&gone).await.unwrap(), applied(true, kept));
    assert_eq!(
        owner.document().records[&gone].title.as_deref(),
        Some("retained title")
    );
    owner.close().await;
}

#[tokio::test]
async fn missing_unpinned_metadata_can_be_cleared_with_revision_cas() {
    let mut owner = owner().await;
    let domain = TestDomain::new(owner.domain.spec().clone()).await;
    Arc::get_mut(&mut owner).unwrap().domain = domain.domain.clone();
    let missing = SessionId::new("gone").unwrap();
    owner.state.lock().unwrap().document = Arc::new(Document {
        revision: 7,
        records: [(
            missing.clone(),
            stored(SessionMetadata {
                title: Some("Old archived conversation".into()),
                archived: true,
                pinned: false,
            }),
        )]
        .into(),
        ..Document::default()
    });
    Arc::make_mut(&mut owner.state.lock().unwrap().document)
        .validate()
        .unwrap();
    let seeded = owner.document();
    domain.seed_document(&seeded).await;
    drop(seeded);
    assert!(
        owner
            .replace(
                CallOrigin::Local,
                missing.clone(),
                "6",
                SessionMetadata::default()
            )
            .unwrap()
            .await
            .is_err()
    );
    assert!(domain.document().is_none());
    assert_eq!(owner.document().revision, 7);
    owner
        .replace(
            CallOrigin::Local,
            missing.clone(),
            "7",
            SessionMetadata::default(),
        )
        .unwrap()
        .await
        .unwrap();
    assert!(owner.state.lock().unwrap().document.records.is_empty());
    assert_eq!(owner.document().revision, 8);
    let saved: Document = serde_json::from_value(domain.document().unwrap()).unwrap();
    assert!(saved.records.is_empty());
    assert_eq!(saved.revision, 8);
    assert!(
        owner
            .replace(
                CallOrigin::Local,
                missing,
                "8",
                SessionMetadata {
                    title: Some("fabricated".into()),
                    ..Default::default()
                }
            )
            .unwrap()
            .await
            .is_err()
    );
    owner.close().await;
}

#[derive(Debug, Default)]
struct Visibility;
impl rsi_execution::ExecutionResolver for Visibility {
    fn visibility(&self, origin: &CallOrigin) -> Result<rsi_execution::ExecutionVisibility> {
        let permit = self.admit(origin, &rsi_execution::ExecutionLocation::Local)?;
        let locations = match origin {
            CallOrigin::Local => rsi_execution::ExecutionLocations::all(),
            CallOrigin::Device(_) | CallOrigin::Ingress(_) => {
                rsi_execution::ExecutionLocations::only(std::collections::BTreeSet::from([
                    rsi_execution::ExecutionLocation::Local,
                ]))
                .unwrap()
            }
        };
        Ok(rsi_execution::ExecutionVisibility::new(locations, permit))
    }
    fn admit_for(
        &self,
        origin: &CallOrigin,
        location: &rsi_execution::ExecutionLocation,
        _: rsi_execution::ExecutionAdmissionKind,
    ) -> Result<rsi_execution::ExecutionOperation> {
        if matches!(origin, CallOrigin::Device(device) if device.revoked.is_cancelled() || *location != rsi_execution::ExecutionLocation::Local)
        {
            return Err(ApiError::Unauthorized);
        }
        Ok(rsi_execution::ExecutionOperation::new(()))
    }
    fn lease(
        &self,
        _: CallOrigin,
        _: &rsi_execution::ExecutionLocation,
    ) -> Result<rsi_execution::ExecutionLease> {
        panic!("Navigation opened an execution connection")
    }
}

#[tokio::test]
async fn visibility_filters_before_order_capacity_cursors_pins_and_exact_summaries() {
    use rsi_execution::ExecutionLocation;
    use rsi_navigation_api::{OrderMembership, OrderScope, SummaryRequest};
    let owner = owner().await;
    let hidden = hidden_sessions(&owner).await;
    let origin = CallOrigin::Device(rsi_api_protocol::AuthenticatedDevice::new(
        rsi_api_protocol::DeviceId::from_bytes([1; 16]),
        tokio_util::sync::CancellationToken::new(),
    ));
    let page = owner
        .query(&origin, NavigationFilter::default(), None)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(page.entries.len(), 64);
    assert_eq!(page.newest.unwrap().session_id.as_str(), "row-300");
    assert_eq!(page.next.unwrap().token.len(), 32);
    let seed = owner
        .order_seed(&origin, OrderScope::All)
        .unwrap()
        .await
        .unwrap();
    let OrderMembership::Available { members, groups } = seed.membership else {
        panic!("hidden rows consumed the seed budget");
    };
    assert_eq!(members.len(), 300);
    assert!(
        groups
            .iter()
            .all(|group| *group.coordinates.location() == ExecutionLocation::Local)
    );
    let summaries = owner
        .summaries(
            &origin,
            SummaryRequest {
                metadata_revision: None,
                sessions: vec![hidden[0].clone(), SessionId::new("row-001").unwrap()],
            },
        )
        .unwrap()
        .await
        .unwrap();
    assert!(summaries.entries[0].is_none());
    assert!(summaries.entries[1].is_some());
    {
        let mut state = owner.state.lock().unwrap();
        let mut document = (*state.document).clone();
        document.records.insert(
            hidden[0].clone(),
            stored(SessionMetadata {
                pinned: true,
                ..Default::default()
            }),
        );
        document.validate().unwrap();
        state.document = Arc::new(document);
    }
    assert!(
        owner
            .query(&origin, NavigationFilter::default(), None)
            .unwrap()
            .await
            .unwrap()
            .pins
            .is_empty()
    );
    owner.close().await;
}

async fn hidden_sessions(owner: &Navigation) -> Vec<SessionId> {
    use rsi_execution::{ExecutionCoordinates, ExecutionLocation, ExecutionTargetId};
    let mut hidden = Vec::new();
    for index in 0..1025 {
        let header = SessionHeader::new(
            SessionId::new(format!("hidden-{index:04}")).unwrap(),
            400 + index,
            ExecutionCoordinates::new(
                ExecutionLocation::Ssh {
                    target: ExecutionTargetId::parse("a".repeat(32)).unwrap(),
                },
                "/secret-remote",
            )
            .unwrap(),
            AgentPresetId::new("fixture").unwrap(),
            FrozenAgentSettings::new(
                "fixture",
                "system",
                rsi_ai_protocol::ModelRef::new("fixture", "model").unwrap(),
                rsi_sandbox::SandboxMode::ReadOnly,
                false,
            )
            .unwrap(),
        )
        .unwrap();
        owner
            .store
            .append(AppendBatch {
                session_id: header.session_id().clone(),
                expected_seq: 0,
                header: Some(header.clone()),
                facts: vec![Arc::new(
                    SessionFact::new(
                        1,
                        header.created_at_ms(),
                        SessionFactBody::TurnAccepted {
                            turn_id: TurnId::new("turn").unwrap(),
                            text: "hidden".into(),
                            model: None,
                            reasoning_effort: None,
                            sandbox: rsi_sandbox::SandboxMode::ReadOnly,
                            require_approval: false,
                        },
                    )
                    .unwrap(),
                )],
            })
            .await
            .unwrap();
        hidden.push(header.session_id().clone());
    }
    hidden
}

#[test]
fn edits_preserve_pin_limits_and_revision_on_rejection() {
    let mut document = Document {
        workspace_orders: BTreeMap::new(),
        revision: 8,
        ..Document::default()
    };
    for (id, title, pinned) in [
        ("one", Some("中文\n\"escaped"), true),
        ("two", Some("other"), true),
        ("one", Some("short"), false),
        ("two", None, false),
        ("absent", None, false),
    ] {
        let metadata = SessionMetadata {
            title: title.map(str::to_owned),
            pinned,
            archived: false,
        };
        document
            .edit(&SessionId::new(id).unwrap(), &metadata)
            .unwrap();
        assert_eq!(
            document.counts.pins,
            document.records.values().filter(|row| row.pinned).count()
        );
    }
    let pinned = SessionMetadata {
        pinned: true,
        ..Default::default()
    };
    for id in 0..64 {
        document
            .edit(&SessionId::new(format!("pin-{id}")).unwrap(), &pinned)
            .unwrap();
    }
    let before = serde_json::to_value(&document).unwrap();
    assert!(
        document
            .edit(&SessionId::new("overflow").unwrap(), &pinned)
            .is_err()
    );
    assert_eq!(before, serde_json::to_value(&document).unwrap());
    document.revision = u64::MAX;
    assert!(
        document
            .edit(
                &SessionId::new("pin-0").unwrap(),
                &SessionMetadata::default()
            )
            .is_err()
    );
    assert_eq!(document.counts.pins, 64);
}

#[derive(Debug)]
struct ProtectedView;
impl rsi_session_protocol::SessionProtection for ProtectedView {
    fn view(
        &self,
        _: &rsi_agent_session_protocol::SessionProtectionScope,
        origin: &CallOrigin,
    ) -> rsi_session_protocol::Result<tokio_util::sync::CancellationToken> {
        if matches!(origin, CallOrigin::Local) {
            Ok(tokio_util::sync::CancellationToken::new())
        } else {
            Err(SessionError::Api(ApiError::Unauthorized))
        }
    }
}
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "Exercise all protected navigation surfaces in one authorization scenario"
)]
async fn protected_scope_is_hidden_in_pages_pins_order_membership_and_exact_summaries() {
    #[derive(Debug)]
    struct Unavailable;
    impl rsi_session_protocol::SessionProtection for Unavailable {
        fn view(
            &self,
            _: &rsi_agent_session_protocol::SessionProtectionScope,
            _: &CallOrigin,
        ) -> rsi_session_protocol::Result<tokio_util::sync::CancellationToken> {
            Err(SessionError::Api(ApiError::Unavailable))
        }
    }
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(rsi_agent_store_sqlite::SqliteStore::open(root.path()).unwrap());
    let mut owner = owner_with_store(store).await;
    Arc::get_mut(&mut owner).unwrap().protection = Some(Arc::new(ProtectedView));
    let header = SessionHeader::new_local(
        SessionId::new("protected").unwrap(),
        1000,
        "/protected-only-workspace",
        AgentPresetId::new("fixture").unwrap(),
        FrozenAgentSettings::new(
            "fixture",
            "system",
            rsi_ai_protocol::ModelRef::new("fixture", "model").unwrap(),
            rsi_sandbox::SandboxMode::ReadOnly,
            false,
        )
        .unwrap(),
    )
    .unwrap()
    .with_protection(
        rsi_agent_session_protocol::SessionProtectionScope::new("automation", "source:rule")
            .unwrap(),
    )
    .unwrap();
    owner
        .store
        .append(AppendBatch {
            session_id: header.session_id().clone(),
            expected_seq: 0,
            header: Some(header.clone()),
            facts: vec![Arc::new(
                SessionFact::new(
                    1,
                    1000,
                    SessionFactBody::TurnAccepted {
                        turn_id: TurnId::new("turn").unwrap(),
                        text: "hidden".into(),
                        model: None,
                        reasoning_effort: None,
                        sandbox: rsi_sandbox::SandboxMode::ReadOnly,
                        require_approval: false,
                    },
                )
                .unwrap(),
            )],
        })
        .await
        .unwrap();
    let device = CallOrigin::Device(rsi_api_protocol::AuthenticatedDevice::new(
        rsi_api_protocol::DeviceId::from_bytes([9; 16]),
        tokio_util::sync::CancellationToken::new(),
    ));
    let local = owner
        .query(&CallOrigin::Local, NavigationFilter::default(), None)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(local.entries[0].session, header.session_id().clone());
    let hidden = owner
        .query(&device, NavigationFilter::default(), None)
        .unwrap()
        .await
        .unwrap();
    assert!(
        !hidden
            .entries
            .iter()
            .any(|row| row.session == *header.session_id())
    );
    assert!(hidden.newest.is_none());
    let summaries = owner
        .summaries(
            &device,
            rsi_navigation_api::SummaryRequest {
                sessions: vec![header.session_id().clone()],
                metadata_revision: Some("0".into()),
            },
        )
        .unwrap()
        .await
        .unwrap();
    assert_eq!(summaries.entries, vec![None]);
    // Protected coordinate strings alone exceed the wire limit before admission.
    let fact = Arc::new(
        owner
            .store
            .read_facts(header.session_id(), 0, 1, 8192)
            .await
            .unwrap()
            .facts
            .pop()
            .unwrap(),
    );
    for index in 0..9 {
        let protected = SessionHeader::new_local(
            SessionId::new(format!("protected-{index}")).unwrap(),
            1000,
            format!("/protected-{index}-{}", "p".repeat(15_000)),
            header.agent_preset_id().clone(),
            header.settings().clone(),
        )
        .unwrap()
        .with_protection(header.protection().unwrap().clone())
        .unwrap();
        owner
            .store
            .append(AppendBatch {
                session_id: protected.session_id().clone(),
                expected_seq: 0,
                header: Some(protected),
                facts: vec![fact.clone()],
            })
            .await
            .unwrap();
    }
    let seed = owner
        .order_seed(&device, rsi_navigation_api::OrderScope::All)
        .unwrap()
        .await
        .unwrap();
    assert!(
        matches!(&seed.membership, rsi_navigation_api::OrderMembership::Available { members, .. } if members.len() == 300),
        "protected coordinates suppressed the visible manual order"
    );
    let encoded = serde_json::to_string(&seed).unwrap();
    assert!(!encoded.contains("protected"));
    owner.state.lock().unwrap().document = Arc::new(Document {
        workspace_orders: BTreeMap::new(),
        records: BTreeMap::from([(
            header.session_id().clone(),
            stored(SessionMetadata {
                pinned: true,
                ..Default::default()
            }),
        )]),
        counts: Counts {
            pins: 1,
            ..Counts::default()
        },
        ..Default::default()
    });
    assert!(
        owner
            .query(&device, NavigationFilter::default(), None)
            .unwrap()
            .await
            .unwrap()
            .pins
            .is_empty()
    );
    owner.state.lock().unwrap().document = Arc::new(Document {
        workspace_orders: BTreeMap::new(),
        records: BTreeMap::from([(
            header.session_id().clone(),
            stored(SessionMetadata {
                archived: true,
                ..Default::default()
            }),
        )]),
        ..Default::default()
    });
    for id in [
        SessionId::new("unknown").unwrap(),
        header.session_id().clone(),
    ] {
        assert!(matches!(
            owner.archive_intent(device.clone(), id, ArchiveIntent::Restore),
            Err(ApiError::Unauthorized)
        ));
    }
    assert!(owner.document().records[header.session_id()].archived);
    Arc::get_mut(&mut owner).unwrap().protection = Some(Arc::new(Unavailable));
    assert!(matches!(
        owner
            .query(&CallOrigin::Local, NavigationFilter::default(), None)
            .unwrap()
            .await,
        Err(ApiError::Unavailable)
    ));
    owner.close().await;
}

#[tokio::test]
async fn scan_cursors_hide_store_cuts_and_reject_forgery_foreign_callers_and_eviction() {
    let owner = owner().await;
    let page = owner
        .query(&CallOrigin::Local, NavigationFilter::default(), None)
        .unwrap()
        .await
        .unwrap();
    let cursor = page.next.unwrap();
    assert_eq!(cursor.token.len(), 32);
    let foreign = CallOrigin::Device(rsi_api_protocol::AuthenticatedDevice::new(
        rsi_api_protocol::DeviceId::from_bytes([8; 16]),
        tokio_util::sync::CancellationToken::new(),
    ));
    assert!(
        owner
            .query(&foreign, cursor.filter.clone(), Some(cursor.clone()))
            .unwrap()
            .await
            .is_err()
    );
    let mut forged = cursor.clone();
    forged.token = "f".repeat(32);
    assert!(
        owner
            .query(&CallOrigin::Local, forged.filter.clone(), Some(forged))
            .unwrap()
            .await
            .is_err()
    );
    for _ in 0..128 {
        owner
            .query(&CallOrigin::Local, NavigationFilter::default(), None)
            .unwrap()
            .await
            .unwrap();
    }
    assert!(
        owner
            .query(&CallOrigin::Local, cursor.filter.clone(), Some(cursor))
            .unwrap()
            .await
            .is_err()
    );
    owner.close().await;
}

#[tokio::test]
async fn one_principal_cannot_evict_another_principals_scan() {
    let owner = owner().await;
    let cursor = owner
        .query(&CallOrigin::Local, NavigationFilter::default(), None)
        .unwrap()
        .await
        .unwrap()
        .next
        .unwrap();
    let foreign = CallOrigin::Device(rsi_api_protocol::AuthenticatedDevice::new(
        rsi_api_protocol::DeviceId::from_bytes([8; 16]),
        tokio_util::sync::CancellationToken::new(),
    ));
    for _ in 0..130 {
        owner
            .query(&foreign, NavigationFilter::default(), None)
            .unwrap()
            .await
            .unwrap();
    }
    owner
        .query(&CallOrigin::Local, cursor.filter.clone(), Some(cursor))
        .unwrap()
        .await
        .expect("foreign scans must preserve this caller's continuation");
    owner.close().await;
}

#[tokio::test(start_paused = true)]
async fn a_linear_scan_replaces_its_cut_and_expires_after_five_minutes() {
    let mut book = CursorBook::default();
    let owner = owner().await;
    let cursor = owner
        .query(&CallOrigin::Local, NavigationFilter::default(), None)
        .unwrap()
        .await
        .unwrap()
        .next
        .unwrap();
    let cut = owner
        .cursors
        .lock()
        .unwrap()
        .read(&CallOrigin::Local, &cursor)
        .unwrap();
    let mut current = book
        .issue(
            &CallOrigin::Local,
            cursor.filter.clone(),
            cursor.host_epoch.clone(),
            cursor.metadata_revision.clone(),
            cut.clone(),
            None,
            None,
        )
        .unwrap();
    for _ in 0..130 {
        let previous = current.clone();
        current = book
            .issue(
                &CallOrigin::Local,
                cursor.filter.clone(),
                cursor.host_epoch.clone(),
                cursor.metadata_revision.clone(),
                cut.clone(),
                None,
                Some(&previous),
            )
            .unwrap();
        assert!(book.read(&CallOrigin::Local, &previous).is_err());
        assert_eq!(book.cuts.len(), 1);
    }
    tokio::time::advance(std::time::Duration::from_secs(299)).await;
    assert!(book.read(&CallOrigin::Local, &current).is_ok());
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    assert!(book.read(&CallOrigin::Local, &current).is_err());
    owner.close().await;
}

#[test]
fn header_failure_is_not_silently_treated_as_a_protection_denial() {
    use rsi_agent_store_protocol::StoreError;
    assert!(matches!(
        visible_summary::<()>(Err(StoreError::NotFound("missing".into()))),
        Ok(None)
    ));
    assert!(matches!(
        visible_summary::<()>(Err(StoreError::ValidationBusy)),
        Err(ApiError::Capacity)
    ));
}

#[tokio::test(start_paused = true)]
async fn cursor_successors_and_refreshes_preserve_both_caps_at_global_capacity() {
    let mut book = CursorBook::default();
    let owner = CallOrigin::Local;
    let issue =
        |book: &mut CursorBook, origin: &CallOrigin, previous: Option<&NavigationCursor>| {
            book.issue(
                origin,
                NavigationFilter::default(),
                HostEpoch::from_bytes([1; 16]),
                "0".into(),
                rsi_agent_store_protocol::StoreActivityCursor {
                    last_activity_ms: 1,
                    session_id: SessionId::new("hidden").unwrap(),
                },
                None,
                previous,
            )
        };
    for _ in 0..8 {
        issue(&mut book, &owner, None).unwrap();
    }
    for id in 1..=120 {
        issue(
            &mut book,
            &CallOrigin::Device(rsi_api_protocol::AuthenticatedDevice::new(
                rsi_api_protocol::DeviceId::from_bytes([id; 16]),
                tokio_util::sync::CancellationToken::new(),
            )),
            None,
        )
        .unwrap();
    }
    assert_eq!(book.cuts.len(), 128);
    let first = book.cuts.front().unwrap().issued.clone();
    let foreign = book.cuts.back().unwrap().issued.clone();
    let successor = issue(&mut book, &owner, Some(&first)).unwrap();
    assert_eq!(book.cuts.len(), 128);
    assert_eq!(
        book.cuts.iter().filter(|c| c.principal == "local").count(),
        8
    );
    assert!(book.read(&owner, &first).is_err());
    issue(&mut book, &owner, None).unwrap();
    assert_eq!(book.cuts.len(), 128);
    assert!(book.read(&owner, &successor).is_ok());
    assert!(book.cuts.iter().any(|c| c.issued == foreign));
}

#[tokio::test]
async fn purge_cleanup_requires_completion_preserves_other_records_and_retries_capacity() {
    use rsi_agent_store_protocol::StoreMaintenance;
    use rsi_session_protocol::{CleanupStatus, SessionPurgeCleanup};
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(rsi_agent_store_sqlite::SqliteStore::open(root.path()).unwrap());
    let mut navigation = owner().await;
    let selected = SessionId::new("row-001").unwrap();
    let other = SessionId::new("row-002").unwrap();
    let header = navigation.store.header(&selected).await.unwrap();
    let workspace = fixture_workspace_id(header.coordinates());
    let request = seed_purge_cleanup(&store, header).await;
    let domain = TestDomain::new(navigation.domain.spec().clone()).await;
    let owner = Arc::get_mut(&mut navigation).unwrap();
    owner.store = store.clone();
    owner.domain = domain.domain.clone();
    let metadata = SessionMetadata {
        title: Some("Keep".into()),
        archived: false,
        pinned: true,
    };
    owner.state.lock().unwrap().document = Arc::new(Document {
        workspace_orders: [(
            workspace.clone(),
            Arc::new(WorkspaceAccount {
                updated_at_ms: 1,
                members: vec![selected.clone(), other.clone()],
            }),
        )]
        .into(),
        revision: 7,
        records: [
            (selected.clone(), stored(metadata.clone())),
            (other.clone(), stored(metadata.clone())),
        ]
        .into(),
        ..Document::default()
    });
    Arc::make_mut(&mut owner.state.lock().unwrap().document)
        .validate()
        .unwrap();
    let seeded = owner.document();
    domain.seed_document(&seeded).await;
    drop(seeded);
    let cleanup = PurgeCleanup(Arc::downgrade(&navigation));
    store.begin_purge(request.clone()).await.unwrap().unwrap();
    assert_eq!(
        cleanup.status("cleanup").await.unwrap(),
        CleanupStatus::Pending
    );
    assert!(matches!(
        cleanup.cleanup("cleanup").await,
        Err(SessionError::Invalid(_))
    ));
    assert_eq!(domain.writes(), 0);
    assert!(store.purge_batch("cleanup").await.unwrap().complete);
    let busy = navigation.writer.clone().acquire_owned().await.unwrap();
    assert!(matches!(
        cleanup.cleanup("cleanup").await,
        Err(SessionError::Capacity)
    ));
    assert_eq!(
        cleanup.status("cleanup").await.unwrap(),
        CleanupStatus::Pending
    );
    drop(busy);
    cleanup.cleanup("cleanup").await.unwrap();
    assert_eq!(
        cleanup.status("cleanup").await.unwrap(),
        CleanupStatus::Complete
    );
    cleanup.cleanup("cleanup").await.unwrap();
    assert_eq!(domain.writes(), 1);
    let state = navigation.state.lock().unwrap();
    assert_eq!(state.document.records.len(), 1);
    assert_eq!(
        state.document.workspace_orders[&workspace].members,
        vec![other.clone()]
    );
    assert_eq!(
        state.document.records.get(&other).map(|row| &row.metadata),
        Some(&metadata)
    );
}

async fn seed_purge_cleanup(
    store: &rsi_agent_store_sqlite::SqliteStore,
    header: SessionHeader,
) -> rsi_agent_store_protocol::PurgeRequest {
    use rsi_agent_store_protocol::{PurgeRequest, PurgeTarget};
    let turn = TurnId::new("complete").unwrap();
    store
        .commit_agent(rsi_agent_store_protocol::AtomicAgentCommit {
            sessions: vec![rsi_agent_store_protocol::AtomicSessionAppend {
                session_id: header.session_id().clone(),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                header: Some(header.clone()),
                facts: vec![
                    Arc::new(
                        SessionFact::new(
                            1,
                            1,
                            SessionFactBody::TurnAccepted {
                                turn_id: turn.clone(),
                                text: "fixture".into(),
                                model: None,
                                reasoning_effort: None,
                                sandbox: rsi_sandbox::SandboxMode::WorkspaceWrite,
                                require_approval: false,
                            },
                        )
                        .unwrap(),
                    ),
                    Arc::new(
                        SessionFact::new(
                            2,
                            2,
                            SessionFactBody::TurnTerminal {
                                turn_id: turn.clone(),
                                outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
                                result: None,
                            },
                        )
                        .unwrap(),
                    ),
                ],
                controls: vec![
                    rsi_agent_session_protocol::AgentControlRecord::new(
                        1,
                        2,
                        rsi_agent_session_protocol::AgentControlRecordBody::TurnBoundaryRecorded {
                            turn_id: turn,
                            terminal_fact_seq: 2,
                        },
                    )
                    .unwrap(),
                ],
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    PurgeRequest {
        operation_id: rsi_agent_store_protocol::MaintenanceOperationId::new("cleanup").unwrap(),
        targets: vec![PurgeTarget {
            session_id: header.session_id().clone(),
            header_sha256: header.fingerprint().to_owned(),
            fact_seq: 2,
            control_seq: 1,
        }],
    }
}

fn stored(metadata: SessionMetadata) -> Arc<StoredMetadata> {
    Arc::new(StoredMetadata {
        metadata,
        partition_revision: None,
        title_attempt: None,
    })
}

fn workspace_record(
    coordinates: rsi_workspace_protocol::ExecutionCoordinates,
) -> rsi_workspace_protocol::WorkspaceRecord {
    let key = rsi_workspace_protocol::WorkspaceKey::from_coordinates(&coordinates);
    rsi_workspace_protocol::WorkspaceRecord::new(
        rsi_workspace_protocol::WorkspaceId::parse(key.as_str()).unwrap(),
        coordinates,
    )
}

fn fixture_workspace_id(coordinates: &ExecutionCoordinates) -> WorkspaceId {
    WorkspaceId::parse(rsi_workspace_protocol::WorkspaceKey::from_coordinates(coordinates).as_str())
        .unwrap()
}

#[tokio::test]
async fn lost_title_result_survives_reopen_without_a_second_dispatch() {
    let owner = owner().await;
    let session = SessionId::new("row-001").unwrap();
    let turn = TurnId::new("turn").unwrap();
    let domain = owner.domain.spec().clone();
    let backend = owner.storage.backend.clone();
    {
        let (start, mut started) = tokio::sync::oneshot::channel();
        let work = owner.generate_title(&session, &turn, async {
            start.send(()).unwrap();
            std::future::pending().await
        });
        tokio::select! {
            _ = work => panic!("title settled prematurely"),
            result = &mut started => result.unwrap(),
        }
        assert_eq!(owner.storage.writes(), 1, "claim must precede dispatch");
    }
    owner.close().await;
    let storage = TestDomain::open(domain, backend).await.unwrap();
    let mut second = self::owner().await;
    Arc::get_mut(&mut second).unwrap().domain = storage.domain.clone();
    let restored = load_document(&storage.domain).unwrap();
    assert_eq!(
        restored.records[&session].title_attempt,
        Some(TitleAttempt::Claimed {
            turn_id: turn.clone()
        })
    );
    second.state.lock().unwrap().document = Arc::new(restored);
    let before = storage.writes();
    assert!(
        !second
            .generate_title(&session, &turn, async { panic!("second dispatch") })
            .await
            .unwrap()
    );
    assert_eq!(storage.writes(), before);
    second.close().await;
}

#[tokio::test]
async fn title_settlement_preserves_pin_manual_edit_and_failure() {
    use rsi_navigation_api::{RenameOutcome, RenameRequest};
    let owner = owner().await;
    let turn = TurnId::new("turn").unwrap();
    let session = SessionId::new("row-001").unwrap();
    assert!(
        owner
            .generate_title(&session, &turn, async {
                owner
                    .set_pin(CallOrigin::Local, session.clone(), true)
                    .unwrap()
                    .await
                    .unwrap();
                Some("Short title".into())
            })
            .await
            .unwrap()
    );
    let saved = load_document(&owner.domain).unwrap();
    assert!(saved.records[&session].pinned);
    assert_eq!(
        saved.records[&session].title.as_deref(),
        Some("Short title")
    );
    assert_eq!(
        saved.records[&session].title_attempt,
        Some(TitleAttempt::Settled)
    );
    let renamed = SessionId::new("row-002").unwrap();
    assert!(
        !owner
            .generate_title(&renamed, &turn, async {
                assert_eq!(
                    owner
                        .rename(
                            CallOrigin::Local,
                            RenameRequest {
                                session: renamed.clone(),
                                expected_title: Some("input".into()),
                                title: "My title".into(),
                            }
                        )
                        .unwrap()
                        .await
                        .unwrap(),
                    RenameOutcome::Applied
                );
                Some("Late result".into())
            })
            .await
            .unwrap()
    );
    assert_eq!(
        owner.document().records[&renamed].title.as_deref(),
        Some("My title")
    );
    let failed = SessionId::new("row-003").unwrap();
    assert!(
        !owner
            .generate_title(&failed, &turn, async { None })
            .await
            .unwrap()
    );
    let saved = load_document(&owner.domain).unwrap();
    assert!(saved.records[&failed].title.is_none());
    assert_eq!(
        saved.records[&failed].title_attempt,
        Some(TitleAttempt::Settled)
    );
    assert!(
        !owner
            .generate_title(&failed, &turn, async { panic!("retried") })
            .await
            .unwrap()
    );
    owner.close().await;
}
