use super::*;
use rsi_agent_store_protocol::{Result as StoreResult, *};
use rsi_session_protocol::SessionError;
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn unpublished_draft_supports_every_section_combination_in_both_formats() {
    let sections = [
        ExportInclude::Header,
        ExportInclude::Messages,
        ExportInclude::Reasoning,
        ExportInclude::ProviderInputEvidence,
        ExportInclude::LastProviderRequest,
        ExportInclude::LastProviderResponse,
    ];
    let store = Arc::new(MemoryStore::new());
    for mask in 1..64 {
        for format in [ExportFormat::Json, ExportFormat::Markdown] {
            let mut include = sections
                .into_iter()
                .enumerate()
                .filter_map(|(index, section)| (mask & (1 << index) != 0).then_some(section))
                .collect::<std::collections::BTreeSet<_>>();
            if include.contains(&ExportInclude::Reasoning) {
                include.insert(ExportInclude::Messages);
            }
            let options = ExportOptions {
                format,
                include: include.try_into().unwrap(),
            };
            let header = header();
            let mut source = export(
                store.clone(),
                ExportSession::Draft(Arc::new(header.clone())),
                options.clone(),
                CancellationToken::new(),
                rsi_agent_context::ContextBudget::default(),
            )
            .await
            .unwrap();
            let start = source.next().await.unwrap().unwrap();
            assert!(
                matches!(&start, ExportEvent::Start {through_seq, session_id, options: accepted, ..}
                if through_seq == "0" && session_id == header.session_id() && *accepted == options)
            );
            let source = Box::pin(futures_util::stream::once(async { Ok(start) }).chain(source));
            let mut bytes = Vec::new();
            write_stream(source, &mut bytes).await.unwrap();
            let text = String::from_utf8(bytes).unwrap();
            assert!(!text.contains("hidden instructions"));
            if format == ExportFormat::Json {
                let value: Value = serde_json::from_str(&text).unwrap();
                for (section, key) in [
                    (ExportInclude::Header, "header"),
                    (ExportInclude::Messages, "messages"),
                    (
                        ExportInclude::ProviderInputEvidence,
                        "provider_input_evidence",
                    ),
                    (ExportInclude::LastProviderRequest, "last_provider_request"),
                    (
                        ExportInclude::LastProviderResponse,
                        "last_provider_response",
                    ),
                ] {
                    assert_eq!(value.get(key).is_some(), options.has(section));
                }
                if options.has(ExportInclude::Messages) {
                    assert_eq!(value["messages"], json!([]));
                }
                if options.has(ExportInclude::ProviderInputEvidence) {
                    assert_eq!(value["provider_input_evidence"], json!([]));
                }
                for key in ["last_provider_request", "last_provider_response"] {
                    if let Some(diagnostic) = value.get(key) {
                        assert_eq!(diagnostic["reason"], "no_completed_conversation");
                    }
                }
            } else {
                assert_eq!(
                    text.contains("# messages"),
                    options.has(ExportInclude::Messages)
                );
                assert_eq!(
                    text.contains("no_completed_conversation"),
                    options.has(ExportInclude::LastProviderRequest)
                        || options.has(ExportInclude::LastProviderResponse)
                );
            }
        }
    }
}

#[tokio::test]
async fn cancellation_emits_one_error_then_eof_and_releases_pending_read_and_lease() {
    let store = Arc::new(PausedStore {
        inner: MemoryStore::new(),
        entered: tokio::sync::Notify::default(),
        pending: Arc::default(),
        leases: Arc::default(),
    });
    let header = header();
    append(&store.inner, &header, 0, vec![accepted("never returned")]).await;
    let stop = CancellationToken::new();
    let mut source = export(
        store.clone(),
        ExportSession::Published(Arc::new(header)),
        ExportOptions::default(),
        stop.clone(),
        rsi_agent_context::ContextBudget::default(),
    )
    .await
    .unwrap();
    assert!(matches!(
        source.next().await.unwrap().unwrap(),
        ExportEvent::Start { .. }
    ));
    // Poll until the producer is suspended inside an actual Store read.
    let next = async {
        loop {
            let event = source.next().await.expect("read pending before EOF");
            assert!(matches!(event.unwrap(), ExportEvent::Chunk { .. }));
        }
    };
    tokio::select! {
        biased;
        () = store.entered.notified() => {},
        () = next => panic!("blocked read unexpectedly completed"),
    }
    assert_eq!(store.pending.load(Ordering::SeqCst), 1);
    assert_eq!(store.leases.load(Ordering::SeqCst), 1);
    stop.cancel();
    assert!(
        matches!(source.next().await, Some(Err(SessionError::Backend(message))) if message == "Session export stopped")
    );
    assert!(source.next().await.is_none());
    assert_eq!(store.pending.load(Ordering::SeqCst), 0);
    assert_eq!(store.leases.load(Ordering::SeqCst), 0);
    let stop = CancellationToken::new();
    stop.cancel();
    let mut draft = export(
        store.clone(),
        ExportSession::Draft(Arc::new(super::header())),
        ExportOptions::default(),
        stop,
        rsi_agent_context::ContextBudget::default(),
    )
    .await
    .unwrap();
    assert!(matches!(draft.next().await, Some(Err(_))));
    assert!(draft.next().await.is_none());
}

#[tokio::test]
async fn producer_rejects_changed_header_before_emitting_start() {
    let store = Arc::new(MemoryStore::new());
    let header = header();
    append(&store, &header, 0, vec![accepted("private")]).await;
    let changed = SessionHeader::new_local(
        header.session_id().clone(),
        2,
        "/changed",
        header.agent_preset_id().clone(),
        header.settings().clone(),
    )
    .unwrap();
    store.take_fact_read_cursors();
    assert!(
        matches!(export(store.clone(), ExportSession::Published(Arc::new(changed)), ExportOptions::default(), CancellationToken::new(), rsi_agent_context::ContextBudget::default()).await,
        Err(SessionError::Invalid(message)) if message == "export Header changed")
    );
    assert!(store.take_fact_read_cursors().is_empty());
}

#[tokio::test]
async fn unpublished_fork_exports_its_captured_prefix_without_creating_the_child() {
    let store = Arc::new(MemoryStore::new());
    let parent = header();
    let point = ForkPoint::through(&turn());
    let mut later = accepted("outside the fork");
    if let SessionFactBody::TurnAccepted { turn_id, .. } = &mut later {
        *turn_id = TurnId::new("later").unwrap();
    }
    append(
        &store,
        &parent,
        0,
        vec![
            accepted("inside the fork"),
            prepared(turn(), &[1]),
            SessionFactBody::TurnTerminal {
                turn_id: turn(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
            later,
        ],
    )
    .await;
    let boundary = store
        .resolve_fork_boundary(parent.session_id(), &point, ForkTurnSelection::All)
        .await
        .unwrap();
    let child = parent
        .forked_independent(
            SessionId::new("unpublished").unwrap(),
            2,
            HistoryOrigin {
                parent_session_id: parent.session_id().clone(),
                parent_header_fingerprint: parent.fingerprint().to_owned(),
                point,
                resolved_after_seq: boundary.resolved_after_seq,
                resolved_terminal_seq: boundary.resolved_terminal_seq,
                resolved_terminal_control_seq: boundary.resolved_terminal_control_seq,
                requested_turns: ForkTurnSelection::All,
                effective_turns: boundary.effective_turns,
            },
        )
        .unwrap();
    let child_id = child.session_id().clone();
    let stream = export(
        store.clone(),
        ExportSession::Draft(Arc::new(child)),
        options("m", ExportFormat::Json),
        CancellationToken::new(),
        rsi_agent_context::ContextBudget::default(),
    )
    .await
    .unwrap();
    let mut bytes = Vec::new();
    write_stream(stream, &mut bytes).await.unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains("inside the fork"), "{text}");
    assert!(!text.contains("outside the fork"));
    assert!(matches!(
        store.header(&child_id).await,
        Err(StoreError::NotFound(_))
    ));
}

#[tokio::test]
async fn producer_rejects_each_changed_inherited_binding_before_emitting_start() {
    let store = Arc::new(MemoryStore::new());
    let parent = header();
    let invoking = TurnId::new("spawn").unwrap();
    let mut spawn = accepted("not inherited");
    if let SessionFactBody::TurnAccepted { turn_id, .. } = &mut spawn {
        *turn_id = invoking.clone();
    }
    append(
        &store,
        &parent,
        0,
        vec![
            accepted("inherited"),
            SessionFactBody::TurnTerminal {
                turn_id: turn(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
            spawn,
        ],
    )
    .await;
    let boundary = store
        .resolve_fork_boundary(
            parent.session_id(),
            &rsi_agent_session_protocol::ForkPoint::before(&invoking),
            ForkTurnSelection::All,
        )
        .await
        .unwrap();
    for field in 0..5 {
        let mut origin = ForkOrigin {
            parent: rsi_agent_session_protocol::HistoryOrigin {
                parent_session_id: parent.session_id().clone(),
                parent_header_fingerprint: parent.fingerprint().to_owned(),
                point: rsi_agent_session_protocol::ForkPoint::BeforeTurn {
                    turn_id: invoking.clone(),
                },
                resolved_after_seq: boundary.resolved_after_seq,
                resolved_terminal_seq: boundary.resolved_terminal_seq,
                resolved_terminal_control_seq: boundary.resolved_terminal_control_seq,
                requested_turns: ForkTurnSelection::All,
                effective_turns: boundary.effective_turns,
            }
            .into(),
            root_session_id: parent.session_id().clone(),
            path: AgentPath::new(vec![field + 1]).unwrap(),
            task_name: format!("child-{field}"),
        };
        let rsi_agent_session_protocol::AgentParent::History(history) = &mut origin.parent else {
            panic!("expected inherited history")
        };
        match field {
            0 => history.parent_header_fingerprint = "b".repeat(64),
            1 => history.resolved_after_seq += 1,
            2 => history.resolved_terminal_seq += 1,
            3 => history.resolved_terminal_control_seq += 1,
            _ => history.effective_turns += 1,
        }
        let child = parent
            .forked_child(
                SessionId::new(format!("child-{field}")).unwrap(),
                2,
                origin,
                ModelSelection::baseline(parent.settings()),
                None,
            )
            .unwrap();
        append(&store, &child, 0, vec![accepted("child")]).await;
        assert!(
            matches!(export(store.clone(), ExportSession::Published(Arc::new(child)), ExportOptions::default(), CancellationToken::new(), rsi_agent_context::ContextBudget::default()).await,
            Err(SessionError::Invalid(message)) if message == "export inherited history binding changed"),
            "field {field}"
        );
    }
}

#[derive(Debug)]
struct PausedStore {
    inner: MemoryStore,
    entered: tokio::sync::Notify,
    pending: Arc<AtomicUsize>,
    leases: Arc<AtomicUsize>,
}
struct Released(Arc<AtomicUsize>);
impl Drop for Released {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
#[async_trait::async_trait]
impl SessionStore for PausedStore {
    async fn read_message_feedback(
        &self,
        id: &SessionId,
        message: std::num::NonZeroU64,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreMessageFeedback> {
        self.inner.read_message_feedback(id, message).await
    }
    async fn read_domain_admission(
        &self,
        id: &SessionId,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreDomainAdmissionSnapshot>
    {
        self.inner.read_domain_admission(id).await
    }

    async fn session_summary(
        &self,
        session_id: &SessionId,
    ) -> StoreResult<rsi_agent_store_protocol::StoreRecentSession> {
        self.inner.session_summary(session_id).await
    }
    async fn session_access(
        &self,
        sessions: &[SessionId],
    ) -> rsi_agent_store_protocol::Result<
        Vec<rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreSessionAccess>>,
    > {
        self.inner.session_access(sessions).await
    }

    async fn session_activity_cuts(
        &self,
        sessions: &[SessionId],
    ) -> rsi_agent_store_protocol::Result<
        Vec<rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreActivityCut>>,
    > {
        self.inner.session_activity_cuts(sessions).await
    }

    async fn session_activity_summaries(
        &self,
        sessions: &[SessionId],
    ) -> rsi_agent_store_protocol::Result<Vec<Option<rsi_agent_store_protocol::StoreActivityRow>>>
    {
        self.inner.session_activity_summaries(sessions).await
    }

    async fn list_session_activity(
        &self,
        locations: &rsi_agent_store_protocol::ExecutionLocations,
        scope: rsi_agent_store_protocol::ActivityScope<'_>,
        after: Option<&rsi_agent_store_protocol::StoreActivityCursor>,
        limit: usize,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreActivityPage> {
        self.inner
            .list_session_activity(locations, scope, after, limit)
            .await
    }
    async fn session_order_seed(
        &self,
        locations: &rsi_agent_store_protocol::ExecutionLocations,
        coordinates: Option<&rsi_agent_session_protocol::ExecutionCoordinates>,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreOrderSeed> {
        self.inner.session_order_seed(locations, coordinates).await
    }

    async fn list_program_notices(
        &self,
        after: Option<&rsi_agent_store_protocol::StoreProgramNotice>,
        limit: usize,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreProgramNoticePage> {
        self.inner.list_program_notices(after, limit).await
    }

    async fn read_program_records(
        &self,
        session: &SessionId,
        run: &rsi_agent_session_protocol::ProgramRunId,
    ) -> rsi_agent_store_protocol::Result<Option<rsi_agent_store_protocol::StoreProgramRecords>>
    {
        self.inner.read_program_records(session, run).await
    }
    async fn program_run_for_creator(
        &self,
        session: &SessionId,
        turn: &TurnId,
    ) -> rsi_agent_store_protocol::Result<Option<rsi_agent_session_protocol::ProgramRunId>> {
        self.inner.program_run_for_creator(session, turn).await
    }
    async fn read_program_records_after(
        &self,
        session: &SessionId,
        run: &rsi_agent_session_protocol::ProgramRunId,
        after: u64,
    ) -> rsi_agent_store_protocol::Result<Option<rsi_agent_store_protocol::StoreProgramRecords>>
    {
        self.inner
            .read_program_records_after(session, run, after)
            .await
    }
    async fn list_active_program_runs(
        &self,
        after: Option<&rsi_agent_store_protocol::StoreProgramCursor>,
        limit: usize,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreProgramPage> {
        self.inner.list_active_program_runs(after, limit).await
    }

    async fn prepare_session(&self, session_id: &SessionId) -> StoreResult<SessionValidationLease> {
        let lease = self.inner.prepare_session(session_id).await?;
        self.leases.fetch_add(1, Ordering::SeqCst);
        Ok(SessionValidationLease::new(Arc::new((
            lease,
            Released(self.leases.clone()),
        ))))
    }
    async fn read_watermarks(&self, session_id: &SessionId) -> StoreResult<StoreSessionWatermarks> {
        self.inner.read_watermarks(session_id).await
    }
    async fn read_fact_suffix(
        &self,
        session_id: &SessionId,
        limit: usize,
        maximum_bytes: usize,
    ) -> StoreResult<StoreFactSuffix> {
        self.inner
            .read_fact_suffix(session_id, limit, maximum_bytes)
            .await
    }
    async fn append(&self, batch: AppendBatch) -> StoreResult<AppendCommit> {
        self.inner.append(batch).await
    }
    async fn validate_session(&self, session_id: &SessionId) -> StoreResult<()> {
        self.inner.validate_session(session_id).await
    }
    async fn header(&self, session_id: &SessionId) -> StoreResult<SessionHeader> {
        self.inner.header(session_id).await
    }
    async fn read_facts(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> StoreResult<StoreFactPage> {
        let _ = (session_id, after_seq, limit, maximum_bytes);
        let _read = Released(self.pending.clone());
        self.pending.fetch_add(1, Ordering::SeqCst);
        self.entered.notify_one();
        std::future::pending().await
    }
    async fn read_conversation_facts_before(
        &self,
        session_id: &SessionId,
        exclusive_before_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreConversationFactWindow>
    {
        self.inner
            .read_conversation_facts_before(session_id, exclusive_before_seq, limit, maximum_bytes)
            .await
    }

    async fn read_facts_before(
        &self,
        session_id: &SessionId,
        exclusive_before_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> StoreResult<StoreBackwardFactPage> {
        self.inner
            .read_facts_before(session_id, exclusive_before_seq, limit, maximum_bytes)
            .await
    }
    async fn read_turn_facts(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> StoreResult<StoreTurnFactPage> {
        self.inner
            .read_turn_facts(session_id, turn_id, after_seq, limit, maximum_bytes)
            .await
    }
    async fn read_turn_boundary(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
    ) -> StoreResult<StoreTurnBoundary> {
        self.inner.read_turn_boundary(session_id, turn_id).await
    }
    async fn list_open_turns(
        &self,
        session_id: &SessionId,
        after_accepted_seq: u64,
        limit: usize,
    ) -> StoreResult<StoreOpenTurnPage> {
        self.inner
            .list_open_turns(session_id, after_accepted_seq, limit)
            .await
    }
    async fn list_sessions(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> StoreResult<StoreSessionPage> {
        self.inner.list_sessions(after, limit).await
    }
    async fn list_recent_sessions(
        &self,
        locations: &rsi_agent_store_protocol::ExecutionLocations,
        after: Option<&StoreRecentSessionCursor>,
        limit: usize,
        edited_domain: Option<&str>,
    ) -> StoreResult<StoreRecentSessionPage> {
        self.inner
            .list_recent_sessions(locations, after, limit, edited_domain)
            .await
    }
    async fn list_open_sessions(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> StoreResult<StoreSessionPage> {
        self.inner.list_open_sessions(after, limit).await
    }
    async fn retain_cas(
        &self,
        object: &CasObjectRef,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::PreparedCasObject> {
        self.inner.retain_cas(object).await
    }
    async fn put_cas(
        &self,
        bytes: Arc<[u8]>,
    ) -> StoreResult<rsi_agent_store_protocol::PreparedCasObject> {
        self.inner.put_cas(bytes).await
    }
    async fn read_cas(
        &self,
        object: &CasObjectRef,
        admission: rsi_api_protocol::ByteAdmission,
    ) -> StoreResult<rsi_api_protocol::RetainedBytes> {
        self.inner.read_cas(object, admission).await
    }
}
