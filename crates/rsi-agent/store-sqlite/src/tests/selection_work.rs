use super::*;
use rusqlite::StatementStatus;

static MEASUREMENT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static VM: AtomicI64 = AtomicI64::new(0);
static COMPLETED_QUERIES: AtomicU64 = AtomicU64::new(0);

fn measured_work() -> i64 {
    let measured = VM.load(Ordering::Relaxed);
    assert!(measured > 0, "query trace must observe work");
    measured
}

fn count(event: TraceEvent<'_>) {
    VM.fetch_add(
        sqlite_work_delta(&event, StatementStatus::VmStep),
        Ordering::Relaxed,
    );
    if let TraceEvent::Profile(statement, _) = event
        && statement.sql().contains("terminal_seq IS NOT NULL")
    {
        COMPLETED_QUERIES.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn cas_lookups_seek_deletion_receipts_for_republished_hashes() {
    let mut db = Connection::open_in_memory().unwrap();
    initialize_or_validate_schema(&mut db, true).unwrap();
    db.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<512)
         INSERT INTO store_records
            SELECT 'cd:' || i,
                   json_object('sha',printf('%064x', i),'gen',1,'len',1,'st','deleted')
            FROM n;
         INSERT INTO cas_objects VALUES(2,printf('%064x',512),1);",
    )
    .unwrap();
    for analyzed in [false, true] {
        if analyzed {
            db.execute_batch("ANALYZE").unwrap();
        }
        let mut publication = db.prepare(crate::cas_ownership::PUBLICATION_SQL).unwrap();
        let result = publication
            .query_row([format!("{:064x}", 512)], |row| {
                Ok((
                    row.get::<_, bool>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .unwrap();
        assert_eq!(result, (false, 1, 2));
        assert_eq!(
            publication.get_status(StatementStatus::FullscanStep),
            0,
            "analyzed={analyzed}"
        );
        let mut register = db.prepare(crate::cas_ownership::REGISTER_SQL).unwrap();
        for id in [512, 513] {
            let digest = format!("{id:064x}");
            register.execute(params![&digest, 1]).unwrap();
            assert!(publication.exists([&digest]).unwrap());
        }
        for query in [&publication, &register] {
            assert_eq!(
                query.get_status(StatementStatus::RePrepare),
                0,
                "analyzed={analyzed}"
            );
        }
        db.execute(
            "DELETE FROM cas_objects WHERE sha256=printf('%064x',513)",
            [],
        )
        .unwrap();
        let mut statement = db.prepare(crate::cas_gc::PREVIEW_SQL).unwrap();
        let candidates = statement
            .query_map([256], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(candidates, [format!("{:064x}", 512)]);
        assert_eq!(
            statement.get_status(StatementStatus::FullscanStep),
            0,
            "analyzed={analyzed}"
        );
    }
    db.execute(
        "INSERT INTO store_records VALUES('cd:pending',json_object('sha',printf('%064x',512),'gen',2,'len',1,'st','deleting'))",
        [],
    ).unwrap();
    assert!(
        !db.prepare(crate::cas_gc::PREVIEW_SQL)
            .unwrap()
            .exists([256])
            .unwrap()
    );
    db.execute("DELETE FROM cas_objects", []).unwrap();
    assert!(matches!(
        crate::cas_ownership::publication(&db, &format!("{:064x}", 512)),
        Err(StoreError::ReadCapacity)
    ));
}

#[test]
fn sparse_record_reads_do_not_scan_a_busy_family_after_analyze() {
    fn empty_page(db: &Connection, sql: &str, args: impl rusqlite::Params) -> i32 {
        let mut statement = db.prepare(sql).unwrap();
        assert!(!statement.exists(args).unwrap());
        statement.get_status(StatementStatus::VmStep)
    }
    let samples = [16, 512].map(|size| {
        let mut db = Connection::open_in_memory().unwrap();
        initialize_or_validate_schema(&mut db, true).unwrap();
        db.execute(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<?1)
             INSERT INTO store_records
             SELECT 'an:'||printf('%05d',i),
                    json_object('t',i,'p',CASE WHEN i<=?1*7/8 THEN 'busy' ELSE 'other' END,
                                'r','busy','path',json_array(i))
             FROM n",
            [size],
        )
        .unwrap();
        db.execute_batch("ANALYZE").unwrap();
        empty_page(
            &db,
            session_store::LIST_AGENT_CHILDREN_SQL,
            params!["busy", format!("{:05}", size * 7 / 8), 4],
        )
    });
    let [small, large] = samples;
    assert!(
        small > 0 && large > 0 && large <= small + 64,
        "unrelated rows changed selection work: {samples:?}"
    );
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
async fn repeated_turns_reuse_catalog_writes() {
    static FIRST_RUNS: AtomicU64 = AtomicU64::new(0);
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    store
        .with_writer(|writer| {
            writer
                .trace_v2(
                    TraceEventCodes::SQLITE_TRACE_PROFILE,
                    Some(|event: TraceEvent<'_>| {
                        if let TraceEvent::Profile(stmt, _) = event
                            && stmt.sql().contains("store_records")
                            && (stmt.sql().starts_with("INSERT")
                                || stmt.sql().starts_with("DELETE"))
                            && stmt.get_status(StatementStatus::Run) == 1
                        {
                            FIRST_RUNS.fetch_add(1, Ordering::Relaxed);
                        }
                    }),
                )
                .unwrap();
            Ok(())
        })
        .await
        .unwrap();
    completed_history(&store, 8).await;

    assert_eq!(FIRST_RUNS.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn checkpoint_target_uses_the_indexed_suffix_and_a_terminal_turn() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (id, open) = completed_history(&store, 2).await;
    let closed = test_fact(1).body().turn_id().unwrap().clone();
    let bytes = test_fact(5).encoded_len();
    assert_eq!(
        store.checkpoint_target(&id, &open, 0, 1, 0).await.unwrap(),
        None
    );
    for (after, count, minimum, expected) in [
        (0, 5, usize::MAX, Some(5)),
        (4, 2, bytes + 1, None),
        (4, 2, bytes, Some(5)),
        (4, 1, bytes + 1, Some(5)),
        (5, 0, 0, None),
    ] {
        assert_eq!(
            store
                .checkpoint_target(&id, &closed, after, count, minimum)
                .await
                .unwrap(),
            expected
        );
    }
    assert_eq!(store.inner.fact_materializations.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn cold_validation_rejects_reordered_turns_even_with_matching_fact_ordinals() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (id, _) = completed_history(&store, 2).await;
    drop(store);

    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    super::log_tamper::mutate_index(&db, &id, |index| {
        index.turns.swap(0, 1);
        for meta in index
            .segments
            .iter_mut()
            .flat_map(|segment| &mut segment.facts)
            .chain(&mut index.tail.facts)
        {
            if meta.1 <= 1 {
                meta.1 ^= 1;
            }
        }
    });
    assert!(matches!(
        crate::validation::validate_session(root.path(), &db, &id),
        Err(StoreError::Corrupt(message)) if message.contains("turn index")
    ));
}

#[tokio::test]
async fn a_step_index_cannot_relabel_a_turn_boundary_as_a_conversation_intent() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (id, _) = completed_history(&store, 2).await;
    drop(store);
    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    super::log_tamper::mutate_index(&db, &id, |index| {
        index.conversation_intents.extend([3, 4]);
    });
    drop(db);
    let store = SqliteStore::open(root.path()).unwrap();
    for model_intent_seq in [3, 4] {
        let point = rsi_agent_session_protocol::ForkPoint::BeforeStep {
            turn_id: TurnId::new("turn-3").unwrap(),
            model_intent_seq,
        };
        let result = store
            .resolve_fork_boundary(&id, &point, ForkTurnSelection::All)
            .await;
        assert!(matches!(result, Err(StoreError::Corrupt(_))), "{result:?}");
    }
    assert_eq!(store.inner.fact_materializations.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn interleaved_fork_windows_match_the_memory_store_at_each_cut() {
    use rsi_agent_session_protocol::ForkPoint;
    use rsi_agent_testkit::{MemoryStore, append_history_fixture};
    let root = private_tempdir();
    let sqlite = SqliteStore::open(root.path()).unwrap();
    let memory = MemoryStore::new();
    // Positive entries are acceptance sequences, repeated at terminal.
    // A negative entry is an intervening event from that earlier Turn.
    for (i, order) in [
        &[1_i32, 2, 3, 1, 3, 2][..],
        &[1, 2, 2, 4, -1, 4, 7, 7, 1],
        &[1, 2, 2, 4, 4, 6, 6],
        &[1, 2, 1, 2, 5, 5],
    ]
    .iter()
    .enumerate()
    {
        let id = SessionId::new(format!("interleaved-{i}")).unwrap();
        let mut points = Vec::new();
        let mut facts = Vec::new();
        for (offset, &owner) in order.iter().enumerate() {
            let seq = offset as u64 + 1;
            let turn_id = TurnId::new(format!("turn-{}", owner.unsigned_abs())).unwrap();
            if seq == u64::from(owner.unsigned_abs()) {
                points.push(ForkPoint::before(&turn_id));
                facts.push(Arc::new(test_fact(seq)));
                continue;
            }
            let body = if owner < 0 {
                SessionFactBody::ModelStarted {
                    turn_id,
                    effect_id: rsi_agent_session_protocol::EffectId::new("intervening").unwrap(),
                }
            } else {
                points.push(ForkPoint::through(&turn_id));
                SessionFactBody::TurnTerminal {
                    turn_id,
                    outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
                    result: None,
                }
            };
            facts.push(Arc::new(SessionFact::new(seq, seq, body).unwrap()));
        }
        let seq = facts.len() as u64 + 1;
        let invoking = test_fact(seq);
        let turn_id = invoking.body().turn_id().unwrap().clone();
        let (intent, _) = super::durability_hardening::conversation_intent(&turn_id, seq + 1);
        facts.extend([Arc::new(invoking), Arc::new(intent)]);
        let step = ForkPoint::BeforeStep {
            turn_id,
            model_intent_seq: seq + 1,
        };
        for store in [&memory as &dyn SessionStore, &sqlite] {
            append_history_fixture(
                store,
                AppendBatch {
                    session_id: id.clone(),
                    expected_seq: 0,
                    header: Some(test_header(id.as_str())),
                    facts: facts.clone(),
                },
            )
            .await
            .unwrap();
        }
        for point in points.into_iter().chain([step]) {
            for selection in [
                ForkTurnSelection::All,
                ForkTurnSelection::Last(std::num::NonZeroU64::MIN),
                ForkTurnSelection::Last(std::num::NonZeroU64::new(2).unwrap()),
            ] {
                let expected = memory.resolve_fork_boundary(&id, &point, selection).await;
                let actual = sqlite.resolve_fork_boundary(&id, &point, selection).await;
                // Multiple independent balance violations may be discovered in either order.
                if matches!(point, ForkPoint::BeforeStep { .. })
                    && matches!(expected, Err(StoreError::Invalid(_)))
                {
                    assert!(
                        matches!(actual, Err(StoreError::Invalid(_))),
                        "{order:?} {point:?} {selection:?}"
                    );
                    continue;
                }
                assert_eq!(actual, expected, "{order:?} {point:?} {selection:?}");
            }
        }
    }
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
            .trace_v2(STATEMENT_WORK, Some(count))
            .unwrap();
        trace_readers(&store, STATEMENT_WORK, Some(count));
        let mut samples = Vec::new();
        for selection in [
            ForkTurnSelection::None,
            ForkTurnSelection::Last(std::num::NonZeroU64::MIN),
            ForkTurnSelection::Last(std::num::NonZeroU64::new(3).unwrap()),
        ] {
            VM.store(0, Ordering::Relaxed);
            COMPLETED_QUERIES.store(0, Ordering::Relaxed);
            let boundary = store
                .resolve_fork_boundary(
                    &id,
                    &rsi_agent_session_protocol::ForkPoint::before(&turn),
                    selection,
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
                    ForkTurnSelection::Last(std::num::NonZeroU64::MAX)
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
        trace_readers(&store, STATEMENT_WORK, Some(count));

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
            page.validate(after, 4).unwrap();
            assert_eq!(page.sessions, expected);
            assert_eq!(page.has_more, more);
        }
        trace_readers(&store, TraceEventCodes::empty(), None);
        eprintln!("waiting unrelated={unrelated} vm={samples:?}");
        work.push(samples);
        let slot = store.test_catalog().readers[0].lock().unwrap();
        let connection = slot.as_ref().unwrap();
        let sql = catalog_records::PENDING_KEYS_SQL;
        let mut plan = connection
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap();
        for after in ["", "a"] {
            let detail = plan
                .query_map(params!["aa:", after, "aa;", 5], |row| {
                    row.get::<_, String>(3)
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
                .join("\n");
            assert!(
                detail.contains("INDEX pending_records (record_key>? AND record_key<?)"),
                "{detail}"
            );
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
    let point = rsi_agent_session_protocol::ForkPoint::before(&turn);
    let second = store.resolve_fork_boundary(&parent, &point, ForkTurnSelection::All);
    tokio::pin!(second);
    // Admit the second waiter before the first worker can publish.
    tokio::select! {
        biased;
        _ = &mut second => panic!("resolution passed the occupied validation lane"),
        () = std::future::ready(()) => {}
    }
    release.send(()).unwrap();
    assert_eq!(second.await.unwrap().effective_turns, 32);
    assert_eq!(store.inner.fork_boundaries.0.lock().unwrap().len(), 1);
    foreground.expect("historical fork held the foreground reader");
    assert_eq!(store.inner.fork_resolutions.load(Ordering::Relaxed), 1);
    assert_eq!(store.active_pin_count(), 0);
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
            ForkTurnSelection::Last(std::num::NonZeroU64::MIN),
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
                    ForkTurnSelection::Last(std::num::NonZeroU64::MIN)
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
                ForkTurnSelection::Last(std::num::NonZeroU64::MIN),
            )
            .await
            .unwrap();
    }
    assert_eq!(store.inner.fork_boundaries.0.lock().unwrap().len(), 256);
    assert_eq!(store.active_pin_count(), 0);
    let before = store.inner.fork_resolutions.load(Ordering::Relaxed);
    store
        .resolve_fork_boundary(
            &id,
            &rsi_agent_session_protocol::ForkPoint::before(&turn(257)),
            ForkTurnSelection::Last(std::num::NonZeroU64::MIN),
        )
        .await
        .unwrap();
    assert_eq!(store.inner.fork_resolutions.load(Ordering::Relaxed), before);
    store
        .resolve_fork_boundary(
            &id,
            &rsi_agent_session_protocol::ForkPoint::before(&turn(1)),
            ForkTurnSelection::Last(std::num::NonZeroU64::MIN),
        )
        .await
        .unwrap();
    assert_eq!(
        store.inner.fork_resolutions.load(Ordering::Relaxed),
        before + 1
    );
    assert_eq!(store.inner.fork_boundaries.0.lock().unwrap().len(), 256);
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
    assert_eq!(store.inner.fork_boundaries.0.lock().unwrap().len(), 256);
}

#[tokio::test]
async fn poisoned_fork_cache_falls_back_to_validated_resolution() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (id, turn) = completed_history(&store, 2).await;
    let worker = store.clone();
    assert!(
        std::thread::spawn(move || {
            let _cache = worker.inner.fork_boundaries.0.lock().unwrap();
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

fn ready_control(id: &SessionId, seq: u64, number: u64) -> AgentControlRecord {
    AgentControlRecord::new(
        seq,
        seq,
        AgentControlRecordBody::MessageAccepted {
            message: AgentMessage {
                message_id: MessageId::new(format!("message-{number}")).unwrap(),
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
}

fn ready_append(id: &SessionId, count: u64) -> AtomicSessionAppend {
    let controls = (1..=count).map(|seq| ready_control(id, seq, seq)).collect();
    AtomicSessionAppend {
        session_id: id.clone(),
        expected_fact_seq: 1,
        expected_control_seq: 0,
        header: None,
        facts: vec![],
        controls,
    }
}

fn discard(seq: u64, name: u64) -> AgentControlRecord {
    AgentControlRecord::new(
        seq,
        seq,
        AgentControlRecordBody::MessageDiscarded {
            message_id: MessageId::new(format!("message-{name}")).unwrap(),
            reason: MessageDiscardReason::Cancelled,
        },
    )
    .unwrap()
}

#[tokio::test]
async fn acceptance_runs_share_capacity_and_root_without_per_message_reads() {
    static HISTORY: AtomicU64 = AtomicU64::new(0);
    static HEADERS: AtomicU64 = AtomicU64::new(0);
    static CAPACITY: AtomicU64 = AtomicU64::new(0);
    static PENDING: AtomicU64 = AtomicU64::new(0);
    fn trace(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(statement, _) = event {
            let sql = statement.sql();
            if sql.starts_with("SELECT") {
                if sql.contains("FROM session_index_pages") {
                    HISTORY.fetch_add(1, Ordering::Relaxed);
                }
                if sql.contains("header_json") {
                    HEADERS.fetch_add(1, Ordering::Relaxed);
                }
                if sql.contains("COUNT(*)") && sql.contains("child_records") {
                    CAPACITY.fetch_add(1, Ordering::Relaxed);
                }
                if sql.contains("WHERE record_key = ?1")
                    && statement
                        .expanded_sql()
                        .is_some_and(|text| text.contains("'pm:"))
                {
                    PENDING.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "capacity").await;
    // Settle enough messages to reach immutable history with the production threshold.
    let runs = 20;
    for run in 0..runs {
        let mut batch = ready_append(&id, 0);
        let base = run * 128;
        batch.expected_control_seq = base;
        batch
            .controls
            .extend((1..=64).map(|n| ready_control(&id, base + n, base + n)));
        batch
            .controls
            .extend((1..=64).map(|n| discard(base + 64 + n, base + n)));
        store
            .commit_agent(settlement::commit(vec![batch]))
            .await
            .unwrap();
    }
    store.validate_session(&id).await.unwrap();
    let path = root.path().to_owned();
    assert_eq!(
        store
            .with_writer(move |db| crate::session_log::seal_all_open_tails(db, &path))
            .await
            .unwrap(),
        1
    );
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_mut()
        .unwrap()
        .trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(trace))
        .unwrap();
    let mut batch = ready_append(&id, 0);
    let base = runs * 128;
    batch.expected_control_seq = base;
    batch
        .controls
        .extend((1..=63).map(|n| ready_control(&id, base + n, base + n)));
    batch.controls.push(ready_control(&id, base + 64, 1));
    assert!(matches!(
        store
            .commit_agent(settlement::commit(vec![batch.clone()]))
            .await,
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(HISTORY.swap(0, Ordering::Relaxed), 1);
    HEADERS.store(0, Ordering::Relaxed);
    CAPACITY.store(0, Ordering::Relaxed);
    PENDING.store(0, Ordering::Relaxed);
    batch.controls[63] = ready_control(&id, base + 64, base + 64);
    store
        .commit_agent(settlement::commit(vec![batch]))
        .await
        .unwrap();
    assert_eq!(
        (
            HISTORY.load(Ordering::Relaxed),
            HEADERS.load(Ordering::Relaxed),
            CAPACITY.load(Ordering::Relaxed),
            PENDING.load(Ordering::Relaxed)
        ),
        (1, 0, 1, 0)
    );
}

#[tokio::test]
async fn admission_observes_released_slots_and_rolls_back_late_conflicts() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "runs").await;
    let mut batch = ready_append(&id, 64);
    batch.controls.push(discard(65, 1));
    batch.controls.push(ready_control(&id, 66, 65));
    store
        .commit_agent(settlement::commit(vec![batch]))
        .await
        .unwrap();
    let other = SessionId::new("other").unwrap();
    for (root_id, number) in [(&id, 3), (&id, 1), (&id, 66), (&other, 67)] {
        let mut retry = ready_append(&id, 0);
        retry.expected_control_seq = 66;
        retry.controls = vec![
            discard(67, 2),
            discard(68, 4),
            ready_control(&id, 69, 66),
            ready_control(root_id, 70, number),
        ];
        let result = store.commit_agent(settlement::commit(vec![retry])).await;
        if root_id == &other {
            assert!(matches!(result, Err(StoreError::Invalid(_))));
        } else {
            assert!(matches!(result, Err(StoreError::Corrupt(_))));
        }
    }
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    let page = store.list_ready_messages(&id, None, 64).await.unwrap();
    assert_eq!(page.messages.len(), 64);
    assert_eq!(page.messages[0].message_id.as_str(), "message-2");
    assert_eq!(page.messages[63].message_id.as_str(), "message-65");
}

#[tokio::test]
async fn subtree_returns_session_order_without_sql_sort_or_automatic_index() {
    static SORTS: AtomicI64 = AtomicI64::new(0);
    static INDEX_ROWS: AtomicI64 = AtomicI64::new(0);
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let parent = test_header("middle");
    let child = test_child_header(&parent, "z-child");
    let leaf = test_child_header(&child, "a-leaf");
    for header in [parent.clone(), child, leaf] {
        store
            .append(AppendBatch {
                session_id: header.session_id().clone(),
                expected_seq: 0,
                header: Some(header),
                facts: vec![test_fact(1).into()],
            })
            .await
            .unwrap();
    }
    trace_readers(
        &store,
        STATEMENT_WORK,
        Some(|event| {
            SORTS.fetch_add(
                sqlite_work_delta(&event, StatementStatus::Sort),
                Ordering::Relaxed,
            );
            INDEX_ROWS.fetch_add(
                sqlite_work_delta(&event, StatementStatus::AutoIndex),
                Ordering::Relaxed,
            );
        }),
    );
    let tree = store
        .read_agent_subtree_snapshot(parent.session_id())
        .await
        .unwrap();
    assert_eq!(tree.descendants.len(), 2);
    assert_eq!(tree.descendants[0].status.session_id.as_str(), "a-leaf");
    assert_eq!(tree.descendants[1].status.session_id.as_str(), "z-child");
    assert_eq!(
        (
            SORTS.load(Ordering::Relaxed),
            INDEX_ROWS.load(Ordering::Relaxed)
        ),
        (0, 0)
    );
}

#[tokio::test]
async fn catalog_and_mailbox_reads_reuse_statements_across_roots_and_cursors() {
    use rsi_agent_store_protocol::{ActivityScope, ExecutionLocations};
    static FIRST_RUNS: AtomicU64 = AtomicU64::new(0);
    static REPLANNED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let a = seed_ready_root(&store, "a-root", 3).await;
    let b = seed_ready_root(&store, "b-root", 3).await;
    store
        .with_writer(|db| db.execute_batch("ANALYZE").map_err(sql_error))
        .await
        .unwrap();
    // Let the reader refresh its schema before measuring bound parameters.
    store.header(&a).await.unwrap();
    trace_readers(
        &store,
        TraceEventCodes::SQLITE_TRACE_PROFILE,
        Some(|event| {
            if let TraceEvent::Profile(stmt, _) = event {
                if stmt.get_status(StatementStatus::Run) == 1 {
                    FIRST_RUNS.fetch_add(1, Ordering::Relaxed);
                }
                if stmt.get_status(StatementStatus::RePrepare) != 0 {
                    REPLANNED.get_or_init(|| stmt.sql().into_owned());
                }
            }
        }),
    );
    for id in [&a, &b] {
        let mut after = None;
        for seq in 1..=3 {
            let page = store
                .list_ready_messages(id, after.as_ref(), 1)
                .await
                .unwrap();
            assert_eq!(page.messages.len(), 1);
            assert_eq!(&page.messages[0].session_id, id);
            assert_eq!(page.messages[0].control_seq, seq);
            assert_eq!(page.has_more, seq != 3);
            after = Some(page.messages[0].cursor());
        }
    }
    assert_eq!(FIRST_RUNS.load(Ordering::Relaxed), 2);
    let local =
        ExecutionLocations::only([rsi_agent_session_protocol::ExecutionLocation::Local].into())
            .unwrap();
    for (id, limit) in [(&a, 1), (&b, 2)] {
        let after = (limit == 2).then_some(id);
        store.list_open_sessions(after, limit).await.unwrap();
        store.list_waiting_activations(after, limit).await.unwrap();
        store
            .list_edited_domain_sessions("domain", after, limit)
            .await
            .unwrap();
        store.list_history_sources(after, limit).await.unwrap();
        store.list_sessions(after, limit).await.unwrap();
        store
            .list_session_activity(&local, ActivityScope::All, None, limit)
            .await
            .unwrap();
        store.list_ready_roots(Some(id), limit).await.unwrap();
        store.list_agent_children(id, None, limit).await.unwrap();
        store.read_inbox_control_state(id, true).await.unwrap();
        store.inspect_session(id).await.unwrap();
    }
    assert_eq!(REPLANNED.get(), None);
}

#[tokio::test]
async fn open_turn_pages_pin_the_watermark_while_walking_the_index() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "page").await;
    seed_session(&store, "page-next").await;
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 1,
            header: None,
            facts: vec![test_fact(2).into(), test_fact(3).into()],
        })
        .await
        .unwrap();
    let writer = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let key = catalog_records::ot_key(id.as_str(), 1);
    let work = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = Arc::clone(&work);
    let mut selects = 0;
    store.test_catalog().readers[0]
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .trace_v2(
            STATEMENT_WORK,
            Some(move |event: TraceEvent<'_>| match event {
                TraceEvent::Stmt(_, sql) if sql.starts_with("SELECT") => {
                    selects += 1;
                    if selects == 2 {
                        // Commit between the watermark read and the first index step.
                        writer
                            .execute("DELETE FROM store_records WHERE record_key = ?1", [&key])
                            .unwrap();
                    }
                }
                TraceEvent::Profile(stmt, _) => captured.lock().unwrap().push((
                    stmt.get_status(StatementStatus::Run),
                    stmt.get_status(StatementStatus::Sort),
                    stmt.get_status(StatementStatus::RePrepare),
                )),
                _ => {}
            }),
        )
        .unwrap();
    for (cursor, limit, expected, more) in [
        (0, 2, &[1, 2][..], true),
        (2, 1, &[3], false),
        (
            3,
            rsi_agent_session_protocol::MAXIMUM_FACTS_PER_READ,
            &[],
            false,
        ),
    ] {
        let page = store.list_open_turns(&id, cursor, limit).await.unwrap();
        assert_eq!((page.durable_seq, page.durable_control_seq), (3, 0));
        assert_eq!(page.has_more, more);
        assert_eq!(
            page.turns
                .iter()
                .map(|t| t.accepted_seq)
                .collect::<Vec<_>>(),
            expected
        );
        if expected.is_empty() {
            assert_eq!(page.turns.capacity(), 0);
        }
    }
    let fresh = store.list_open_turns(&id, 0, 2).await.unwrap();
    assert_eq!(fresh.turns[0].accepted_seq, 2);
    let expected: Vec<_> = (1..=4).flat_map(|n| [(n, 0, 0); 2]).collect();
    assert_eq!(*work.lock().unwrap(), expected);
    assert!(matches!(
        store.list_open_turns(&id, 4, 1).await,
        Err(StoreError::Invalid(_))
    ));
}

#[tokio::test]
async fn empty_ready_root_pages_do_not_allocate_slots_for_unseen_roots() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    store.test_catalog();
    let id = SessionId::new("idle").unwrap();
    for after in [None, Some(&id)] {
        let page = store
            .list_ready_roots(after, rsi_agent_store_protocol::MAXIMUM_SESSIONS_PER_READ)
            .await
            .unwrap();
        page.validate(after, rsi_agent_store_protocol::MAXIMUM_SESSIONS_PER_READ)
            .unwrap();
        assert!(!page.has_more);
        assert_eq!(page.sessions.capacity(), 0);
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
                    .connection
                    .as_ref()
                    .unwrap()
                    .execute_batch("ANALYZE")
                    .unwrap();
            }
            let explain = |sql: &str, after: Option<&str>| {
                let slot = store.test_catalog().readers[0].lock().unwrap();
                let reader = slot.as_ref().unwrap();
                reader
                    .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                    .unwrap()
                    .query_map(rusqlite::params_from_iter(after), |row| {
                        row.get::<_, String>(3)
                    })
                    .unwrap()
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .unwrap()
                    .join("; ")
            };
            let plan = explain(session_store::LIST_READY_ROOTS_AFTER_SQL, Some("a-root"));
            assert!(
                plan.contains("INDEX ready_by_root") && plan.contains("<expr>>?"),
                "{plan}"
            );
            eprintln!("ready roots statistics={statistics} duplicates={duplicates} plan={plan}");
            let first_plan = explain(session_store::LIST_READY_ROOTS_FIRST_SQL, None);
            eprintln!(
                "ready roots first statistics={statistics} duplicates={duplicates} plan={first_plan}"
            );
            trace_readers(&store, STATEMENT_WORK, Some(count));
            VM.store(0, Ordering::Relaxed);
            let first = store.list_ready_roots(None, 1).await.unwrap();
            work.push(measured_work());
            first.validate(None, 1).unwrap();
            assert_eq!(first.sessions, ids[..1]);
            assert!(first.has_more);
            assert!(first.validate(Some(&ids[0]), 1).is_err());
            VM.store(0, Ordering::Relaxed);
            let rest = store.list_ready_roots(Some(&ids[0]), 2).await.unwrap();
            continuation_work.push(measured_work());
            rest.validate(Some(&ids[0]), 2).unwrap();
            assert_eq!(rest.sessions, ids[1..]);
            assert!(!rest.has_more);
            let empty = store.list_ready_roots(Some(&ids[2]), 1).await.unwrap();
            assert!(empty.sessions.is_empty());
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
        && statement.sql() == session_store::LIST_READY_ROOTS_FIRST_SQL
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
    tokio::time::timeout(std::time::Duration::from_secs(10), entered.notified())
        .await
        .expect("reader must reach the first ready root");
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
    assert_eq!(page.sessions, [a.clone(), c.clone()]);
    assert!(
        !page.has_more,
        "later root must not enter the captured page"
    );
    trace_readers(&store, TraceEventCodes::empty(), None);
    assert_eq!(
        store.list_ready_roots(None, 3).await.unwrap().sessions,
        [a, b, c]
    );
}

#[tokio::test]
async fn through_turn_accepts_only_determinate_settlements_including_after_reopen() {
    use rsi_agent_session_protocol::{ForkPoint, TurnOutcome::*};
    use rsi_agent_testkit::{MemoryStore, append_history_fixture};
    use rsi_media_protocol::{MediaId, MediaRef};
    let root = private_tempdir();
    let sqlite = SqliteStore::open(root.path()).unwrap();
    let memory = MemoryStore::new();
    let mut cases = Vec::new();
    for (n, (outcome, expected)) in [
        (None, false),
        (Some(Completed), true),
        (Some(Cancelled), true),
        (Some(MaxTokens), true),
        (Some(Blocked), true),
        (
            Some(Failed {
                code: "provider.server".into(),
                message: "failed".into(),
            }),
            true,
        ),
        (
            Some(PartialFailed {
                code: "image.failure".into(),
                message: "partial".into(),
                media: vec![
                    MediaRef::new(MediaId::new("a".repeat(64)).unwrap(), "image/png", 1, 1, 1)
                        .unwrap(),
                ],
            }),
            true,
        ),
        (
            Some(Interrupted {
                effect: None,
                reason: "restart".into(),
            }),
            false,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let id = SessionId::new(format!("branch-cut-{n}")).unwrap();
        let first = test_fact(1);
        let turn = first.body().turn_id().unwrap().clone();
        let mut facts = vec![Arc::new(first)];
        if let Some(outcome) = outcome {
            assert_eq!(outcome.branchable(), expected);
            facts.push(Arc::new(
                SessionFact::new(
                    2,
                    2,
                    SessionFactBody::TurnTerminal {
                        turn_id: turn.clone(),
                        outcome,
                        result: None,
                    },
                )
                .unwrap(),
            ));
        }
        for store in [&memory as &dyn SessionStore, &sqlite] {
            append_history_fixture(
                store,
                AppendBatch {
                    session_id: id.clone(),
                    expected_seq: 0,
                    header: Some(test_header(id.as_str())),
                    facts: facts.clone(),
                },
            )
            .await
            .unwrap();
        }
        cases.push((id, ForkPoint::through(&turn), expected));
    }
    drop(sqlite);
    let sqlite = SqliteStore::open(root.path()).unwrap();
    for (id, point, expected) in cases {
        for store in [&sqlite as &dyn SessionStore, &memory] {
            let selected = store
                .resolve_fork_boundary(&id, &point, ForkTurnSelection::All)
                .await;
            if expected {
                assert!(selected.is_ok(), "{id}: {selected:?}");
            } else {
                assert!(
                    matches!(selected, Err(StoreError::Invalid(_))),
                    "{id}: {selected:?}"
                );
            }
        }
    }
}
