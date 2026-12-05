use super::*;
use rusqlite::{
    StatementStatus,
    trace::{TraceEvent, TraceEventCodes},
};

pub(super) fn trace_readers(
    store: &SqliteStore,
    mask: TraceEventCodes,
    trace: Option<fn(TraceEvent<'_>)>,
) {
    for (_, connection) in store.test_catalog().readers.lock().unwrap().iter_mut() {
        connection.trace_v2(mask, trace).unwrap();
    }
}

static MEASUREMENT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static VM: AtomicU64 = AtomicU64::new(0);
static COMPLETED_QUERIES: AtomicU64 = AtomicU64::new(0);
static ACTIVITY_STATEMENTS: AtomicU64 = AtomicU64::new(0);

fn measured_work() -> u64 {
    let measured = VM.load(Ordering::Relaxed);
    assert!(measured > 0, "query trace must observe work");
    measured
}

fn count_activity_statements(event: TraceEvent<'_>) {
    if let TraceEvent::Profile(_, _) = event {
        ACTIVITY_STATEMENTS.fetch_add(1, Ordering::Relaxed);
    }
}

#[tokio::test]
async fn activity_summaries_use_one_query_preserve_order_and_do_not_read_headers() {
    let _measurement = MEASUREMENT.lock().await;
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let a = seed_session(&store, "a").await;
    let b = seed_session(&store, "b").await;
    Connection::open(root.path().join("sessions.sqlite3"))
        .unwrap()
        .execute("UPDATE sessions SET header_json = 'invalid header'", [])
        .unwrap();
    let mut requested = (0..62)
        .map(|index| SessionId::new(format!("missing-{index}")).unwrap())
        .collect::<Vec<_>>();
    requested.insert(3, b.clone());
    requested.insert(60, a.clone());
    trace_readers(
        &store,
        TraceEventCodes::SQLITE_TRACE_PROFILE,
        Some(count_activity_statements),
    );
    ACTIVITY_STATEMENTS.store(0, Ordering::Relaxed);
    let rows = store.activity_summaries(&requested).await.unwrap();
    assert_eq!(rows.len(), requested.len());
    for (id, row) in requested.iter().zip(&rows) {
        if *id == a || *id == b {
            assert_eq!(&row.as_ref().unwrap().session_id, id);
        } else {
            assert!(row.is_none());
        }
    }
    let queries = ACTIVITY_STATEMENTS.load(Ordering::Relaxed);
    eprintln!(
        "activity summaries: {} identities, {queries} SQLite statements",
        requested.len()
    );
    assert_eq!(
        queries, 1,
        "a bounded summary batch needs one metadata query"
    );
    store.test_catalog().readers.lock().unwrap().reverse();
    ACTIVITY_STATEMENTS.store(0, Ordering::Relaxed);
    assert_eq!(store.activity_summaries(&requested).await.unwrap(), rows);
    assert_eq!(
        ACTIVITY_STATEMENTS.load(Ordering::Relaxed),
        1,
        "the other reader must also be traced"
    );
    ACTIVITY_STATEMENTS.store(0, Ordering::Relaxed);
    assert!(store.activity_summaries(&[]).await.unwrap().is_empty());
    assert!(matches!(
        store.activity_summaries(&[a.clone(), a]).await,
        Err(StoreError::Invalid(_))
    ));
    assert_eq!(ACTIVITY_STATEMENTS.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn validated_activity_cuts_read_all_members_in_one_statement() {
    let _measurement = MEASUREMENT.lock().await;
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let ids = [
        seed_session(&store, "second").await,
        seed_session(&store, "first").await,
    ];
    let expected = store.activity_cuts(&ids).await.unwrap();
    assert!(expected.iter().all(Result::is_ok));
    trace_readers(
        &store,
        TraceEventCodes::SQLITE_TRACE_PROFILE,
        Some(count_activity_statements),
    );
    ACTIVITY_STATEMENTS.store(0, Ordering::Relaxed);
    assert_eq!(store.activity_cuts(&ids).await.unwrap(), expected);
    assert_eq!(ACTIVITY_STATEMENTS.load(Ordering::Relaxed), 1);
}

fn count(event: TraceEvent<'_>) {
    if let TraceEvent::Profile(statement, _) = event {
        VM.fetch_add(
            u64::try_from(statement.get_status(StatementStatus::VmStep)).unwrap(),
            Ordering::Relaxed,
        );
        if statement.sql().contains("terminal_seq IS NOT NULL") {
            COMPLETED_QUERIES.fetch_add(1, Ordering::Relaxed);
        }
    }
}

async fn completed_history(store: &SqliteStore, count: u64) -> (SessionId, TurnId) {
    let header = test_header("history");
    let id = header.session_id().clone();
    for index in 0..count {
        let accepted = test_fact(index * 2 + 1);
        let terminal = SessionFact::new(
            index * 2 + 2,
            1,
            SessionFactBody::TurnTerminal {
                turn_id: accepted
                    .body()
                    .turn_id()
                    .expect("turn-owned fixture fact")
                    .clone(),
                outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
                result: None,
            },
        )
        .unwrap();
        rsi_agent_testkit::append_history_fixture(
            store,
            AppendBatch {
                session_id: id.clone(),
                expected_seq: index * 2,
                header: (index == 0).then(|| header.clone()),
                facts: vec![accepted.into(), terminal.into()],
            },
        )
        .await
        .unwrap();
    }
    let invoking = test_fact(count * 2 + 1);
    let turn = invoking
        .body()
        .turn_id()
        .expect("turn-owned fixture fact")
        .clone();
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: count * 2,
            header: None,
            facts: vec![invoking.into()],
        })
        .await
        .unwrap();
    store.validate_session(&id).await.unwrap();
    (id, turn)
}

#[tokio::test]
async fn warm_fork_selection_work_does_not_grow_with_unselected_history() {
    let _measurement = MEASUREMENT.lock().await;
    let mut work = Vec::new();
    for history_size in [32, 512] {
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        let (id, turn) = completed_history(&store, history_size).await;
        let validated = store.inner.validation_runs.load(Ordering::Relaxed);
        store
            .inner
            .validation_reader()
            .unwrap()
            .as_mut()
            .expect("idle validation reader")
            .trace_v2(TraceEventCodes::SQLITE_TRACE_PROFILE, Some(count))
            .unwrap();
        trace_readers(&store, TraceEventCodes::SQLITE_TRACE_PROFILE, Some(count));
        let mut samples = Vec::new();
        for selection in [
            ForkTurnSelection::None,
            ForkTurnSelection::Last(1),
            ForkTurnSelection::Last(3),
        ] {
            VM.store(0, Ordering::Relaxed);
            COMPLETED_QUERIES.store(0, Ordering::Relaxed);
            let boundary = store
                .resolve_fork_boundary(
                    &id,
                    &rsi_agent_session_protocol::ForkPoint::before(&turn),
                    selection.clone(),
                )
                .await
                .unwrap();
            let vm = measured_work();
            eprintln!("fork completed={history_size} selection={selection:?} vm={vm}");
            if selection == ForkTurnSelection::None {
                assert_eq!(boundary.effective_turns, 0);
                assert_eq!(COMPLETED_QUERIES.load(Ordering::Relaxed), 0);
            }
            samples.push(vm);
        }
        store
            .inner
            .validation_reader()
            .unwrap()
            .as_mut()
            .expect("idle validation reader")
            .trace_v2(
                TraceEventCodes::empty(),
                None::<fn(rusqlite::trace::TraceEvent<'_>)>,
            )
            .unwrap();
        trace_readers(&store, TraceEventCodes::empty(), None);
        assert_eq!(
            store.inner.validation_runs.load(Ordering::Relaxed),
            validated
        );
        assert_eq!(
            store
                .resolve_fork_boundary(
                    &id,
                    &rsi_agent_session_protocol::ForkPoint::before(&turn),
                    ForkTurnSelection::Last(u64::MAX)
                )
                .await
                .unwrap()
                .effective_turns,
            history_size
        );
        assert_eq!(
            store
                .resolve_fork_boundary(
                    &id,
                    &rsi_agent_session_protocol::ForkPoint::before(&turn),
                    ForkTurnSelection::All
                )
                .await
                .unwrap()
                .effective_turns,
            history_size
        );
        work.push(samples);
    }
    for (small, large) in work[0].iter().zip(&work[1]) {
        assert!(
            *large <= small + 64,
            "fixed selection grew: {small} -> {large}"
        );
    }
}

async fn activation(store: &SqliteStore, name: &str, waiting: bool) -> SessionId {
    let id = seed_session(store, name).await;
    let mut append = settlement::append(&id, 0);
    append.controls.pop();
    if waiting {
        append.controls.push(
            AgentControlRecord::new(
                2,
                1,
                AgentControlRecordBody::ActivationWaitingForDescendants {
                    activation_id: ActivationId::new("activation-0").unwrap(),
                },
            )
            .unwrap(),
        );
    }
    store
        .commit_agent(settlement::commit(vec![append]))
        .await
        .unwrap();
    id
}

#[tokio::test]
async fn waiting_selection_work_and_pagination_ignore_unrelated_activations() {
    let _measurement = MEASUREMENT.lock().await;
    let mut work = Vec::new();
    for unrelated in [16, 256] {
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        for index in 0..unrelated {
            activation(&store, &format!("a-{index:04}"), false).await;
        }
        trace_readers(&store, TraceEventCodes::SQLITE_TRACE_PROFILE, Some(count));

        let mut samples = Vec::new();
        let after = SessionId::new("a-0007").unwrap();
        for cursor in [None, Some(&after)] {
            VM.store(0, Ordering::Relaxed);
            let page = store.list_waiting_activations(cursor, 4).await.unwrap();
            samples.push(measured_work());
            assert!(page.sessions.is_empty());
            assert!(!page.has_more);
        }
        let mut waiting = Vec::new();
        for index in 0..9 {
            waiting.push(activation(&store, &format!("z-{index:04}"), true).await);
        }
        for (after, expected, more) in [
            (None, &waiting[..4], true),
            (Some(&waiting[3]), &waiting[4..8], true),
            (Some(&waiting[7]), &waiting[8..], false),
            (Some(&waiting[8]), &waiting[9..], false),
        ] {
            VM.store(0, Ordering::Relaxed);
            let page = store.list_waiting_activations(after, 4).await.unwrap();
            samples.push(measured_work());
            assert_eq!(page.sessions, expected);
            assert_eq!(page.has_more, more);
        }
        trace_readers(&store, TraceEventCodes::empty(), None);
        eprintln!("waiting unrelated={unrelated} vm={samples:?}");
        work.push(samples);
        let readers = store.test_catalog().readers.lock().unwrap();
        let connection = &readers.last().unwrap().1;
        for sql in [
            session_store::LIST_WAITING_ACTIVATIONS_FIRST_SQL,
            LIST_WAITING_ACTIVATIONS_AFTER_SQL,
        ] {
            let mut plan = connection
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap();
            let detail = plan
                .query_map(params!["a", 5], |row| row.get::<_, String>(3))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
                .join("\n");
            assert!(detail.contains("active_activations_waiting"), "{detail}");
            assert!(!detail.contains("TEMP B-TREE"), "{detail}");
        }
    }
    for (small, large) in work[0].iter().zip(&work[1]) {
        assert!(
            *large <= small + 64,
            "waiting selection grew: {small} -> {large}"
        );
    }
}

#[tokio::test]
async fn paused_warm_fork_resolution_leaves_foreground_free_and_survives_waiter_cancellation() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (parent, turn) = completed_history(&store, 32).await;
    let warm = seed_session(&store, "unrelated").await;
    let (entered_tx, entered) = tokio::sync::oneshot::channel();
    let (release, release_rx) = std::sync::mpsc::channel();
    *store.inner.fork_barrier.lock().unwrap() = Some((entered_tx, release_rx));
    let worker = store.clone();
    let id = parent.clone();
    let invoking = turn.clone();
    let first = tokio::spawn(async move {
        worker
            .resolve_fork_boundary(
                &id,
                &rsi_agent_session_protocol::ForkPoint::before(&invoking),
                ForkTurnSelection::All,
            )
            .await
    });
    entered.await.unwrap();
    let foreground = tokio::time::timeout(Duration::from_secs(2), async {
        store
            .read_facts(
                &warm,
                0,
                1,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
            )
            .await
            .unwrap();
        assert_eq!(
            store
                .resolve_fork_boundary(
                    &parent,
                    &rsi_agent_session_protocol::ForkPoint::before(&turn),
                    ForkTurnSelection::None
                )
                .await
                .unwrap()
                .effective_turns,
            0
        );
        store
            .append(AppendBatch {
                session_id: warm.clone(),
                expected_seq: 1,
                header: None,
                facts: vec![test_fact(2).into()],
            })
            .await
            .unwrap();
    })
    .await;
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    let worker = store.clone();
    let id = parent.clone();
    let invoking = turn.clone();
    let second = tokio::spawn(async move {
        worker
            .resolve_fork_boundary(
                &id,
                &rsi_agent_session_protocol::ForkPoint::before(&invoking),
                ForkTurnSelection::All,
            )
            .await
    });
    release.send(()).unwrap();
    assert_eq!(second.await.unwrap().unwrap().effective_turns, 32);
    foreground.expect("historical fork held the foreground reader");
    assert_eq!(store.inner.fork_resolutions.load(Ordering::Relaxed), 1);
    assert_eq!(
        store.inner.pin_admission.available_permits(),
        VALIDATED_SESSION_CACHE_CAPACITY
    );
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "One identity-lifetime scenario follows warm reuse, append and cold reopen without splitting its owners."
)]
async fn fork_boundaries_reuse_exact_identities_across_append_but_not_reopen() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (id, turn) = completed_history(&store, 4).await;
    let all = store
        .resolve_fork_boundary(
            &id,
            &rsi_agent_session_protocol::ForkPoint::before(&turn),
            ForkTurnSelection::All,
        )
        .await
        .unwrap();
    let last = store
        .resolve_fork_boundary(
            &id,
            &rsi_agent_session_protocol::ForkPoint::before(&turn),
            ForkTurnSelection::Last(1),
        )
        .await
        .unwrap();
    for _ in 0..3 {
        assert_eq!(
            store
                .resolve_fork_boundary(
                    &id,
                    &rsi_agent_session_protocol::ForkPoint::before(&turn),
                    ForkTurnSelection::All
                )
                .await
                .unwrap(),
            all
        );
        assert_eq!(
            store
                .resolve_fork_boundary(
                    &id,
                    &rsi_agent_session_protocol::ForkPoint::before(&turn),
                    ForkTurnSelection::Last(1)
                )
                .await
                .unwrap(),
            last
        );
    }
    assert_eq!(store.inner.fork_resolutions.load(Ordering::Relaxed), 2);
    let terminal = SessionFact::new(
        10,
        1,
        SessionFactBody::TurnTerminal {
            turn_id: turn.clone(),
            outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
            result: None,
        },
    )
    .unwrap();
    rsi_agent_testkit::append_history_fixture(
        &store,
        AppendBatch {
            session_id: id.clone(),
            expected_seq: 9,
            header: None,
            facts: vec![terminal.into()],
        },
    )
    .await
    .unwrap();
    assert_eq!(
        store
            .resolve_fork_boundary(
                &id,
                &rsi_agent_session_protocol::ForkPoint::before(&turn),
                ForkTurnSelection::All
            )
            .await
            .unwrap(),
        all
    );
    assert_eq!(store.inner.fork_resolutions.load(Ordering::Relaxed), 2);
    let next = test_fact(11);
    let next_turn = next
        .body()
        .turn_id()
        .expect("turn-owned fixture fact")
        .clone();
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 10,
            header: None,
            facts: vec![next.into()],
        })
        .await
        .unwrap();
    assert_eq!(
        store
            .resolve_fork_boundary(
                &id,
                &rsi_agent_session_protocol::ForkPoint::before(&next_turn),
                ForkTurnSelection::All
            )
            .await
            .unwrap()
            .effective_turns,
        5
    );
    assert_eq!(store.inner.fork_resolutions.load(Ordering::Relaxed), 3);
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    assert_eq!(
        store
            .resolve_fork_boundary(
                &id,
                &rsi_agent_session_protocol::ForkPoint::before(&turn),
                ForkTurnSelection::All
            )
            .await
            .unwrap(),
        all
    );
    assert_eq!(store.inner.fork_resolutions.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn fork_boundary_cache_is_bounded_evicts_and_does_not_hold_pins() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (id, _) = completed_history(&store, 258).await;
    let turn = |index: u64| {
        test_fact(index * 2 + 1)
            .body()
            .turn_id()
            .expect("turn-owned fixture fact")
            .clone()
    };
    for index in 1..=257 {
        store
            .resolve_fork_boundary(
                &id,
                &rsi_agent_session_protocol::ForkPoint::before(&turn(index)),
                ForkTurnSelection::Last(1),
            )
            .await
            .unwrap();
    }
    assert_eq!(store.inner.fork_boundaries.lock().unwrap().0.len(), 256);
    assert_eq!(
        store.inner.pin_admission.available_permits(),
        VALIDATED_SESSION_CACHE_CAPACITY
    );
    let before = store.inner.fork_resolutions.load(Ordering::Relaxed);
    store
        .resolve_fork_boundary(
            &id,
            &rsi_agent_session_protocol::ForkPoint::before(&turn(257)),
            ForkTurnSelection::Last(1),
        )
        .await
        .unwrap();
    assert_eq!(store.inner.fork_resolutions.load(Ordering::Relaxed), before);
    store
        .resolve_fork_boundary(
            &id,
            &rsi_agent_session_protocol::ForkPoint::before(&turn(1)),
            ForkTurnSelection::Last(1),
        )
        .await
        .unwrap();
    assert_eq!(
        store.inner.fork_resolutions.load(Ordering::Relaxed),
        before + 1
    );
    assert_eq!(store.inner.fork_boundaries.lock().unwrap().0.len(), 256);
    assert!(
        store
            .resolve_fork_boundary(
                &id,
                &rsi_agent_session_protocol::ForkPoint::before(&turn(1)),
                ForkTurnSelection::Last(0)
            )
            .await
            .is_err()
    );
    assert!(
        store
            .resolve_fork_boundary(
                &id,
                &rsi_agent_session_protocol::ForkPoint::before(&TurnId::new("missing").unwrap()),
                ForkTurnSelection::All
            )
            .await
            .is_err()
    );
    assert_eq!(store.inner.fork_boundaries.lock().unwrap().0.len(), 256);
}

#[tokio::test]
async fn poisoned_fork_cache_falls_back_to_validated_resolution() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (id, turn) = completed_history(&store, 2).await;
    let worker = store.clone();
    assert!(
        std::thread::spawn(move || {
            let _cache = worker.inner.fork_boundaries.lock().unwrap();
            panic!("test cache poison");
        })
        .join()
        .is_err()
    );
    assert_eq!(
        store
            .resolve_fork_boundary(
                &id,
                &rsi_agent_session_protocol::ForkPoint::before(&turn),
                ForkTurnSelection::All
            )
            .await
            .unwrap()
            .effective_turns,
        2
    );
}

async fn seed_ready_root(store: &SqliteStore, name: &str, count: u64) -> SessionId {
    let id = seed_session(store, name).await;
    store
        .commit_agent(settlement::commit(vec![ready_append(&id, count)]))
        .await
        .unwrap();
    store.validate_session(&id).await.unwrap();
    id
}

fn ready_append(id: &SessionId, count: u64) -> AtomicSessionAppend {
    let controls = (1..=count)
        .map(|seq| {
            AgentControlRecord::new(
                seq,
                seq,
                AgentControlRecordBody::MessageAccepted {
                    message: AgentMessage {
                        message_id: MessageId::new(format!("message-{seq}")).unwrap(),
                        source: AgentMessageSource::Human { attribution: None },
                        content: vec![rsi_agent_session_protocol::AgentMessageContent::Text {
                            text: "work".into(),
                        }],
                        options: rsi_agent_session_protocol::MessageOptions::default(),
                    },
                    delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
                    bound_turn_id: None,
                    root_session_id: id.clone(),
                    target: MessageTarget::NextTurn,
                    wake_required: true,
                },
            )
            .unwrap()
        })
        .collect();
    AtomicSessionAppend {
        session_id: id.clone(),
        expected_fact_seq: 1,
        expected_control_seq: 0,
        header: None,
        facts: vec![],
        controls,
    }
}

#[tokio::test]
async fn ready_root_pages_seek_past_duplicates_with_and_without_statistics() {
    let _measurement = MEASUREMENT.lock().await;
    for statistics in [false, true] {
        let mut work = Vec::new();
        let mut continuation_work = Vec::new();
        for duplicates in [1_u64, 64] {
            let root = private_tempdir();
            let store = SqliteStore::open(root.path()).unwrap();
            let mut ids = Vec::new();
            for (name, count) in [
                ("a-root", duplicates),
                ("b-root", duplicates),
                ("c-root", duplicates),
            ] {
                ids.push(seed_ready_root(&store, name, count).await);
            }
            if statistics {
                store
                    .test_catalog()
                    .writer
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .execute_batch("ANALYZE")
                    .unwrap();
            }
            let plan = store
                .test_catalog()
                .readers
                .lock()
                .unwrap()
                .last_mut()
                .unwrap()
                .1
                .prepare(&format!("EXPLAIN QUERY PLAN {LIST_READY_ROOTS_AFTER_SQL}"))
                .unwrap()
                .query_map(params!["a-root", 1_i64], |row| row.get::<_, String>(3))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
                .join("; ");
            assert!(
                plan.contains("COVERING INDEX ready_messages_by_root")
                    && plan.contains("root_session_id>?"),
                "{plan}"
            );
            eprintln!("ready roots statistics={statistics} duplicates={duplicates} plan={plan}");
            let first_plan = store
                .test_catalog()
                .readers
                .lock()
                .unwrap()
                .last_mut()
                .unwrap()
                .1
                .prepare(&format!(
                    "EXPLAIN QUERY PLAN {}",
                    crate::session_store::LIST_READY_ROOTS_FIRST_SQL
                ))
                .unwrap()
                .query_map(params![None::<String>, 1_i64], |row| {
                    row.get::<_, String>(3)
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
                .join("; ");
            eprintln!(
                "ready roots first statistics={statistics} duplicates={duplicates} plan={first_plan}"
            );
            trace_readers(&store, TraceEventCodes::SQLITE_TRACE_PROFILE, Some(count));
            VM.store(0, Ordering::Relaxed);
            let first = store.list_ready_roots(None, 1).await.unwrap();
            work.push(measured_work());
            assert_eq!(first.roots, ids[..1]);
            assert!(first.has_more);
            VM.store(0, Ordering::Relaxed);
            let rest = store.list_ready_roots(Some(&ids[0]), 2).await.unwrap();
            continuation_work.push(measured_work());
            assert_eq!(rest.roots, ids[1..]);
            assert!(!rest.has_more);
            let empty = store.list_ready_roots(Some(&ids[2]), 1).await.unwrap();
            assert!(empty.roots.is_empty());
            assert!(!empty.has_more);
            trace_readers(&store, TraceEventCodes::empty(), None);
        }
        eprintln!("ready roots statistics={statistics} duplicates=1/64 vm_steps={work:?}");
        assert!(
            work[1] <= work[0] + 16,
            "root seek work grew with duplicate messages: {work:?}"
        );
        eprintln!(
            "ready roots statistics={statistics} continuation vm_steps={continuation_work:?}"
        );
        // Compare cardinalities on the same linked SQLite build, not an absolute
        // opcode golden. Small planner bookkeeping variation is allowed; scanning
        // the 64 duplicate rows per root is not.
        assert!(
            continuation_work[1] <= continuation_work[0] + 16,
            "continuation work grew with duplicate messages: {continuation_work:?}"
        );
    }
}

static READY_READ_GATE: std::sync::Mutex<
    Option<(Arc<tokio::sync::Notify>, std::sync::mpsc::Receiver<()>)>,
> = std::sync::Mutex::new(None);
fn pause_ready_read(event: TraceEvent<'_>) {
    if let TraceEvent::Profile(statement, _) = event
        && statement.sql().contains("ready_messages")
        && let Some((entered, release)) = READY_READ_GATE.lock().unwrap().take()
    {
        entered.notify_one();
        release
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
    }
}

#[tokio::test]
async fn ready_root_page_keeps_one_snapshot_while_wal_writer_commits() {
    let _measurement = MEASUREMENT.lock().await;
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let a = seed_ready_root(&store, "a", 4).await;
    let b = seed_session(&store, "b").await;
    let c = seed_ready_root(&store, "c", 4).await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let (release, waiter) = std::sync::mpsc::channel();
    *READY_READ_GATE.lock().unwrap() = Some((entered.clone(), waiter));
    trace_readers(
        &store,
        TraceEventCodes::SQLITE_TRACE_PROFILE,
        Some(pause_ready_read),
    );
    let reading = tokio::spawn({
        let store = store.clone();
        async move { store.list_ready_roots(None, 2).await }
    });
    entered.notified().await;
    let committed = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        store.commit_agent(settlement::commit(vec![ready_append(&b, 1)])),
    )
    .await;
    release.send(()).unwrap();
    committed
        .expect("writer must commit while the reader holds its snapshot")
        .unwrap();
    let page = reading.await.unwrap().unwrap();
    assert_eq!(page.roots, [a.clone(), c.clone()]);
    assert!(
        !page.has_more,
        "later root must not enter the captured page"
    );
    trace_readers(&store, TraceEventCodes::empty(), None);
    assert_eq!(
        store.list_ready_roots(None, 3).await.unwrap().roots,
        [a, b, c]
    );
}
