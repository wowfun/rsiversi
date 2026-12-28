use super::*;
use rsi_acp_protocol::{
    observation::{Capabilities, ConversationId, Snapshot},
    service::{self, Endpoint, Resident, Setup, View},
};
use rsi_session_protocol::SessionService;
use rsi_session_protocol::{CreateSession, RecentSessionCursor, RecentSessionPage, SessionHandle};
#[derive(Clone, Debug)]
struct Sources(
    Arc<Mutex<ExternalStatus>>,
    Arc<std::sync::atomic::AtomicUsize>,
    Arc<Mutex<Vec<CallOrigin>>>,
    Vec<rsi_session_protocol::SessionActivity>,
    Arc<Mutex<Vec<usize>>>,
);
#[async_trait]
impl SessionIngress for Sources {
    async fn device_drafts(
        &self,
        _: &rsi_api_protocol::AuthenticatedDevice,
        _: Option<&rsi_workspace_protocol::WorkspaceId>,
    ) -> rsi_session_protocol::Result<Vec<rsi_session_protocol::DeviceDraft>> {
        Ok(Vec::new())
    }
    fn scoped(&self, origin: CallOrigin) -> Arc<dyn SessionService> {
        self.2.lock().unwrap().push(origin);
        Arc::new(self.clone())
    }
}
#[async_trait]
impl SessionService for Sources {
    async fn read_summary(
        &self,
        _: &rsi_agent_session_protocol::SessionId,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionSummary> {
        Err(rsi_session_protocol::SessionError::Api(
            ApiError::Unauthorized,
        ))
    }
    async fn create(
        &self,
        _: CreateSession,
    ) -> rsi_session_protocol::Result<Arc<dyn SessionHandle>> {
        unreachable!()
    }
    async fn attach(
        &self,
        _: &rsi_agent_session_protocol::SessionId,
    ) -> rsi_session_protocol::Result<Arc<dyn SessionHandle>> {
        unreachable!()
    }
    async fn list_recent(
        &self,
        _: Option<&RecentSessionCursor>,
        _: usize,
    ) -> rsi_session_protocol::Result<RecentSessionPage> {
        unreachable!()
    }
    async fn visible_activity_sessions(
        &self,
        ids: &[rsi_agent_session_protocol::SessionId],
    ) -> rsi_session_protocol::Result<Vec<rsi_agent_session_protocol::SessionId>> {
        self.4.lock().unwrap().push(ids.len());
        assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
        Ok(ids
            .iter()
            .filter(|id| id.as_str() == "visible" || id.as_str().starts_with("cold-"))
            .cloned()
            .collect())
    }
    async fn activity(
        &self,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionActivityPage> {
        self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(rsi_session_protocol::SessionActivityPage {
            entries: self.3.clone(),
            truncated: false,
        })
    }
}
#[async_trait]
impl ExternalConversations for Sources {
    async fn residents(&self) -> service::Result<Vec<Resident>> {
        self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let status = *self.0.lock().unwrap();
        Ok(vec![Resident {
            snapshot: Snapshot {
                id: ConversationId::new("external").unwrap(),
                endpoint: "test".into(),
                cwd: "/workspace".into(),
                remote: None,
                generation: 1,
                epoch: 2,
                status,
                completion: None,
                capabilities: Capabilities::default(),
            },
            sequence: "2".into(),
            failed: status == ExternalStatus::Failed,
            connected: status != ExternalStatus::Closed,
            permissions: vec![],
        }])
    }
    async fn endpoints(&self) -> service::Result<Vec<Endpoint>> {
        unreachable!()
    }
    async fn list(&self, _: Option<ConversationId>) -> service::Result<Vec<Snapshot>> {
        unreachable!()
    }
    async fn view(&self, _: &ConversationId) -> service::Result<View> {
        unreachable!()
    }
    async fn start(&self, _: ConversationId, _: &str) -> service::Result<Snapshot> {
        unreachable!()
    }
    async fn reconnect(&self, _: &ConversationId, _: Setup) -> service::Result<Snapshot> {
        unreachable!()
    }
    async fn submit(&self, _: &ConversationId, _: &str) -> service::Result<Snapshot> {
        unreachable!()
    }
    async fn cancel(&self, _: &ConversationId) -> service::Result<Snapshot> {
        unreachable!()
    }
    async fn close(&self, _: &ConversationId) -> service::Result<Snapshot> {
        unreachable!()
    }
    async fn answer(&self, _: &ConversationId, _: u64, _: &str, _: &str) -> service::Result<()> {
        unreachable!()
    }
    async fn page(
        &self,
        _: &ConversationId,
        _: u64,
        _: u64,
    ) -> service::Result<rsi_acp_protocol::observation::Page> {
        unreachable!()
    }
    async fn window(
        &self,
        _: &ConversationId,
        _: u64,
        _: u64,
        _: usize,
    ) -> service::Result<Vec<u8>> {
        unreachable!()
    }
}
fn fixture() -> Attention {
    fixture_with(Vec::new())
}
fn fixture_with(native: Vec<rsi_session_protocol::SessionActivity>) -> Attention {
    recording_fixture(native, Arc::default())
}
fn recording_fixture(
    native: Vec<rsi_session_protocol::SessionActivity>,
    batches: Arc<Mutex<Vec<usize>>>,
) -> Attention {
    let sources = Arc::new(Sources(
        Arc::new(Mutex::new(ExternalStatus::Ready)),
        Arc::default(),
        Arc::default(),
        native,
        batches,
    ));
    Attention {
        session: sources.clone(),
        external: sources,
        epoch: HostEpoch::generate().unwrap(),
        records: Arc::default(),
        admission: Admission::new(
            2,
            rsi_meta::Execution::native(tokio::runtime::Handle::current()),
        ),
    }
}

#[test]
fn reminders_preserve_manual_intent_and_exact_cuts() {
    use rsi_agent_session_protocol::SessionId;
    let records = Records::default();
    let mut changes = records.changes.subscribe();
    records.handle(&SessionActivityEvent::TurnStarted { first_fact: false });
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    assert!(records.rows.lock().unwrap().is_empty());
    let session = SessionId::new("visible").unwrap();
    let id = ConversationIdentity::Native(session.clone());
    for (sequence, failed) in [(8, false), (12, true), (8, false)] {
        records.handle(&SessionActivityEvent::TurnEnded {
            session: session.clone(),
            sequence,
            failed,
        });
    }
    {
        let mut rows = records.rows.lock().unwrap();
        let record = rows.get_mut(&id).unwrap();
        assert_eq!(record.completed, 12);
        record.mark(ReadAction::Unread, 0);
        record.mark(ReadAction::Acknowledge, 12);
        assert_eq!(
            record.reading(),
            Reading {
                unseen: false,
                manual: true,
                failed: true
            }
        );
        record.mark(ReadAction::Read, 8);
        assert!(!record.reading().unread());
        assert_eq!(record.read, 12);
    }
    records.handle(&SessionActivityEvent::Retired(session));
    assert!(records.rows.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn follow_wakes_for_visible_changes_and_coalesces_private_and_repeated_events() {
    use futures_util::{StreamExt as _, poll};
    use rsi_api_protocol::{
        ApiContext, ApiHandler as _, ApiOutput, ApiResponseCapacity, ByteBudget,
    };
    let owner = Arc::new(fixture());
    let follow = Follow {
        owner: owner.clone(),
        execution: rsi_meta::Execution::native(tokio::runtime::Handle::current()),
    };
    let budget = ByteBudget::default();
    let retiring = tokio_util::sync::CancellationToken::new();
    let ApiOutput::Stream(mut updates) = follow
        .invoke(
            ApiContext {
                origin: CallOrigin::Local,
                retiring: retiring.clone(),
            },
            budget.encode(&(), 16).unwrap(),
            ApiResponseCapacity::Subscription {
                budget,
                maximum: Operation::Follow.spec().maximum_response_bytes,
            },
        )
        .await
        .unwrap()
    else {
        panic!("missing stream")
    };
    let initial = updates.next().await.unwrap().unwrap();
    let baseline: Page = serde_json::from_slice(initial.json.as_bytes()).unwrap();
    let complete = |name, sequence| {
        owner.records.handle(&SessionActivityEvent::TurnEnded {
            session: rsi_agent_session_protocol::SessionId::new(name).unwrap(),
            sequence,
            failed: false,
        });
    };
    complete("private", 7);
    assert!(poll!(updates.next()).is_pending());
    complete("visible", 3);
    complete("visible", 5);
    let update = updates.next().await.unwrap().unwrap();
    let now: Page = serde_json::from_slice(update.json.as_bytes()).unwrap();
    assert_eq!(now.entries.len(), baseline.entries.len() + 1);
    assert!(
        now.entries
            .iter()
            .any(|entry| entry.position.sequence == "5" && entry.reading.unseen)
    );
    complete("visible", 3);
    assert!(poll!(updates.next()).is_pending());
    retiring.cancel();
    assert!(updates.next().await.is_none());
}

fn pending(index: usize, escapes: usize) -> rsi_session_protocol::SessionActivity {
    use rsi_agent_session_protocol::{SessionId, TurnId};
    rsi_session_protocol::SessionActivity {
        session: SessionId::new(format!("{index:0256}")).unwrap(),
        fact_seq: 1,
        status: ActivityStatus::Running,
        running_subagents: 0,
        requests: (0..32)
            .map(|id| rsi_session_protocol::ActivityRequest::Approval {
                turn: TurnId::new("t".repeat(256)).unwrap(),
                request: format!("{id:02}{}", "\\".repeat(escapes)),
            })
            .collect(),
        truncated: false,
    }
}

#[tokio::test]
async fn idle_roots_with_running_children_and_waiting_kind_survive_projection() {
    use rsi_agent_session_protocol::TurnId;
    use rsi_navigation_api::attention::WaitingKind;
    let mut waiting = pending(1, 1);
    waiting.requests = vec![rsi_session_protocol::ActivityRequest::Question {
        turn: TurnId::new("turn").unwrap(),
        request: "question".into(),
    }];
    let mut root = pending(2, 1);
    root.requests.clear();
    root.status = ActivityStatus::Idle;
    root.running_subagents = 2;
    let owner = fixture_with(vec![root, waiting]);
    let mut page = owner.read(&CallOrigin::Local).await.unwrap();
    page.validate().unwrap();
    assert_eq!(page.entries[0].waiting_kind, Some(WaitingKind::Question));
    assert_eq!(page.entries[1].status, Status::Running);
    assert_eq!(page.entries[1].running_subagents.unwrap().get(), 2);
    page.entries[0].waiting_kind = Some(WaitingKind::Approval);
    assert!(page.validate().is_err());
}

#[tokio::test]
async fn attention_keeps_the_last_whole_row_within_the_wire_limit() {
    // Ten rows with maximum-width Session and Turn identities and escaped requests.
    for (padding, expected) in [(0, 11), (75, 11), (76, 10), (256, 10), (257, 9)] {
        let mut rows: Vec<_> = (0..10)
            .map(|n| pending(n, if n < 5 { 237 } else { 238 }))
            .collect();
        for target in rows[9]
            .requests
            .iter_mut()
            .take(padding / 16 + 1)
            .enumerate()
        {
            let (index, rsi_session_protocol::ActivityRequest::Approval { request, .. }) = target
            else {
                unreachable!()
            };
            request.push_str(&"a".repeat((padding - index * 16).min(16)));
        }
        let owner = fixture_with(rows);
        let page = owner.read(&CallOrigin::Local).await.unwrap();
        page.validate().unwrap();
        let bytes = serde_json::to_vec(&page).unwrap().len();
        assert!(bytes <= MAXIMUM_PAGE_BYTES);
        assert_eq!(
            page.entries.len(),
            expected,
            "{padding} padding bytes, {bytes} encoded"
        );
        assert_eq!(page.truncated, expected < 11);
        if matches!(padding, 75 | 256) {
            assert_eq!(bytes, MAXIMUM_PAGE_BYTES);
        }

        assert!(
            page.entries
                .iter()
                .take(expected.min(10))
                .all(|entry| entry.status == Status::Waiting && entry.targets.len() == 32)
        );
    }
}

#[tokio::test]
async fn maximum_width_sparse_attention_fits_without_dropping_targets() {
    use rsi_agent_session_protocol::SessionId;
    let owner = fixture();
    let mut entries = owner
        .residents((0..3).map(|n| pending(n, 254)).collect(), Vec::new())
        .unwrap();
    entries.extend((3..MAXIMUM_ENTRIES).map(|index| {
        native_entry(
            ConversationIdentity::Native(SessionId::new(format!("{index:0256}")).unwrap()),
            Record {
                completed: u64::MAX,
                ..Record::default()
            },
            Status::Unknown,
            0,
            Vec::new(),
        )
    }));
    let page = owner.page(entries, false).unwrap();
    page.validate().unwrap();
    assert_eq!(page.entries.len(), MAXIMUM_ENTRIES);
    assert!(!page.truncated);
    assert!(serde_json::to_vec(&page).unwrap().len() <= MAXIMUM_PAGE_BYTES);
}

#[tokio::test]
async fn seven_maximally_escaped_approvals_fit_a_full_attention_page() {
    use rsi_session_protocol::ActivityRequest;
    let owner = fixture();
    let rows = (0..MAXIMUM_ENTRIES)
        .map(|index| {
            let mut row = pending(index, 0);
            row.requests.truncate(usize::from(index < 7));
            if let Some(ActivityRequest::Approval { request, .. }) = row.requests.first_mut() {
                *request = "\0".repeat(4096);
            }
            row
        })
        .collect();
    let mut entries = owner.residents(rows, Vec::new()).unwrap();
    for row in &mut entries {
        row.position.sequence = u64::MAX.to_string();
    }
    assert!(page_fits(&entries));
    let page = owner.page(entries, false).unwrap();
    page.validate().unwrap();
    assert!(!page.truncated);
    assert_eq!(page.entries.len(), MAXIMUM_ENTRIES);
    assert_eq!(
        page.entries
            .iter()
            .map(|row| row.targets.len())
            .sum::<usize>(),
        7
    );
    assert!(serde_json::to_vec(&page).unwrap().len() <= MAXIMUM_PAGE_BYTES);
}

#[tokio::test]
async fn approval_targets_preserve_composite_ids_and_a_prefix_of_an_oversized_first_row() {
    use rsi_session_protocol::ActivityRequest;
    let mut row = pending(1, 0);
    let composite = format!("{}:{}", "t".repeat(256), "e".repeat(256));
    for (n, target) in row.requests.iter_mut().enumerate() {
        let ActivityRequest::Approval { request, .. } = target else {
            unreachable!()
        };
        *request = if n == 0 {
            composite.clone()
        } else {
            format!("{n:02}{}", "\0".repeat(4094))
        };
    }
    let expected = row.requests.clone();
    let page = fixture_with(vec![row])
        .read(&CallOrigin::Local)
        .await
        .unwrap();
    assert!(page.truncated);
    assert_eq!(page.entries.len(), 1);
    let encoded = serde_json::to_vec(&page).unwrap();
    assert!(encoded.len() <= MAXIMUM_PAGE_BYTES);
    let mut received: Page = serde_json::from_slice(&encoded).unwrap();
    received.validate().unwrap();
    let targets = &mut received.entries[0].targets;
    assert!(!targets.is_empty() && targets.len() < 32);
    for (target, request) in targets.iter().zip(&expected) {
        assert_eq!(
            *target,
            Target::Native {
                request: request.clone()
            }
        );
    }
    targets.push(Target::Native {
        request: expected[targets.len()].clone(),
    });
    assert!(serde_json::to_vec(&received).unwrap().len() > MAXIMUM_PAGE_BYTES);
}

#[tokio::test]
async fn first_page_orders_cold_and_managed_reminders_together() {
    use rsi_agent_session_protocol::SessionId;
    let managed: Vec<_> = (0..16)
        .map(|n| rsi_session_protocol::SessionActivity {
            session: SessionId::new(format!("managed-{n}")).unwrap(),
            fact_seq: 1,
            status: ActivityStatus::Idle,
            running_subagents: 0,
            requests: Vec::new(),
            truncated: false,
        })
        .collect();
    let owner = fixture_with(managed.clone());
    for session in managed
        .into_iter()
        .map(|row| row.session)
        .chain((0..150).map(|n| SessionId::new(format!("cold-{n:03}")).unwrap()))
    {
        owner.records.handle(&SessionActivityEvent::TurnEnded {
            session,
            sequence: 1,
            failed: false,
        });
    }
    let page = owner.read(&CallOrigin::Local).await.unwrap();
    assert!(page.truncated);
    assert_eq!(page.entries.len(), 136);
    for (n, row) in page.entries.iter().enumerate() {
        assert_eq!(
            row.position.conversation,
            ConversationIdentity::Native(SessionId::new(format!("cold-{n:03}")).unwrap())
        );
    }
}

#[tokio::test]
async fn high_priority_activity_leaves_only_the_visible_remainder_to_check() {
    use rsi_agent_session_protocol::SessionId;
    let managed = (0..64)
        .map(|n| rsi_session_protocol::SessionActivity {
            session: SessionId::new(format!("busy-{n}")).unwrap(),
            fact_seq: 1,
            status: ActivityStatus::Running,
            running_subagents: 0,
            requests: Vec::new(),
            truncated: false,
        })
        .collect();
    let batches = Arc::default();
    let owner = recording_fixture(managed, Arc::clone(&batches));
    for index in 0..200 {
        owner.records.handle(&SessionActivityEvent::TurnEnded {
            session: SessionId::new(format!("cold-{index:03}")).unwrap(),
            sequence: 1,
            failed: false,
        });
    }
    let page = owner.read(&CallOrigin::Local).await.unwrap();
    page.validate().unwrap();
    assert!(page.truncated);
    assert_eq!(page.entries.len(), MAXIMUM_ENTRIES);
    assert_eq!(*batches.lock().unwrap(), [64, 9]);

    // A short final slice can be entirely private. Resume full batches
    // across it and keep the later authorized reminder.
    batches.lock().unwrap().clear();
    for index in 64..200 {
        owner.records.handle(&SessionActivityEvent::Retired(
            SessionId::new(format!("cold-{index:03}")).unwrap(),
        ));
    }
    for id in (0..75)
        .map(|n| format!("private-{n}"))
        .chain(["visible".to_owned()])
    {
        owner.records.handle(&SessionActivityEvent::TurnEnded {
            session: SessionId::new(id).unwrap(),
            sequence: 1,
            failed: false,
        });
    }
    let page = owner.read(&CallOrigin::Local).await.unwrap();
    assert!(!page.truncated);
    assert!(page.entries.iter().any(|row| row.position.conversation
        == ConversationIdentity::Native(SessionId::new("visible").unwrap())));
    assert_eq!(*batches.lock().unwrap(), [64, 9, 64, 3]);
}

#[tokio::test]
async fn cold_reminders_are_filtered_at_the_callers_session_boundary() {
    let owner = fixture();
    for id in ["visible", "private"] {
        owner.records.handle(&SessionActivityEvent::TurnEnded {
            session: rsi_agent_session_protocol::SessionId::new(id).unwrap(),
            sequence: 12,
            failed: false,
        });
    }
    let origin = CallOrigin::Device(rsi_api_protocol::AuthenticatedDevice::new(
        rsi_api_protocol::DeviceId::from_bytes([9; 16]),
        tokio_util::sync::CancellationToken::new(),
    ));
    let page = owner.read(&origin).await.unwrap();
    page.validate().unwrap();
    let native = page
        .entries
        .iter()
        .filter(|entry| matches!(entry.position.conversation, ConversationIdentity::Native(_)))
        .collect::<Vec<_>>();
    assert_eq!(native.len(), 1);
    assert_eq!(
        native[0].position.conversation,
        ConversationIdentity::Native(
            rsi_agent_session_protocol::SessionId::new("visible").unwrap()
        )
    );
    assert!(native[0].reading.unseen);
    assert!(!page.truncated);
    let request = Mark {
        host_epoch: owner.epoch.clone(),
        position: Position {
            conversation: ConversationIdentity::Native(
                rsi_agent_session_protocol::SessionId::new("private").unwrap(),
            ),
            epoch: "0".into(),
            sequence: "12".into(),
        },
        action: ReadAction::Read,
    };
    assert!(matches!(
        owner.mark(origin, request).await,
        Err(ApiError::Unauthorized)
    ));
}

#[tokio::test]
async fn an_empty_reading_cut_only_retains_an_explicit_reminder() {
    let owner = fixture();
    let mut changes = owner.records.changes.subscribe();
    let mut mark = Mark {
        host_epoch: owner.epoch.clone(),
        position: Position {
            conversation: ConversationIdentity::External(ConversationId::new("external").unwrap()),
            epoch: "2".into(),
            sequence: "0".into(),
        },
        action: ReadAction::Read,
    };
    for action in [ReadAction::Read, ReadAction::Acknowledge] {
        mark.action = action;
        owner.mark(CallOrigin::Local, mark.clone()).await.unwrap();
        assert!(owner.records.rows.lock().unwrap().is_empty());
        assert!(!changes.has_changed().unwrap());
    }
    mark.action = ReadAction::Unread;
    owner.mark(CallOrigin::Local, mark.clone()).await.unwrap();
    changes.borrow_and_update();
    assert!(owner.records.rows.lock().unwrap()[&mark.position.conversation].manual);
    mark.action = ReadAction::Read;
    owner.mark(CallOrigin::Local, mark.clone()).await.unwrap();
    assert!(changes.has_changed().unwrap());
    assert!(owner.records.rows.lock().unwrap().is_empty());
    let remaining = owner.read(&CallOrigin::Local).await.unwrap();
    assert!(remaining.entries[0].reading.unseen);
    assert!(!remaining.entries[0].reading.manual);
    // A positive cut remains shared even when it marks every completion read.
    mark.position.sequence = "2".into();
    owner.mark(CallOrigin::Local, mark).await.unwrap();
    assert!(
        owner
            .read(&CallOrigin::Local)
            .await
            .unwrap()
            .entries
            .is_empty()
    );
}

#[tokio::test]
async fn external_marks_are_shared_and_keep_their_epoch_fence() {
    let owner = fixture();
    let row = owner
        .read(&CallOrigin::Local)
        .await
        .unwrap()
        .entries
        .remove(0);
    let device = CallOrigin::Device(rsi_api_protocol::AuthenticatedDevice::new(
        rsi_api_protocol::DeviceId::from_bytes([1; 16]),
        tokio_util::sync::CancellationToken::new(),
    ));
    let mut mark = Mark {
        host_epoch: owner.epoch.clone(),
        action: ReadAction::Read,
        position: row.position,
    };
    owner.mark(device.clone(), mark.clone()).await.unwrap();
    assert!(
        owner
            .read(&CallOrigin::Local)
            .await
            .unwrap()
            .entries
            .is_empty()
    );
    mark.action = ReadAction::Unread;
    owner.mark(CallOrigin::Local, mark.clone()).await.unwrap();
    assert!(owner.read(&device).await.unwrap().entries[0].reading.manual);
    mark.position.epoch = "3".into();
    assert!(matches!(
        owner.mark(device, mark).await,
        Err(ApiError::Invalid(_))
    ));
}
