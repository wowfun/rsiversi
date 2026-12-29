use super::log_tamper::{load_raw_records, rewrite_raw_records};
use super::*;
use rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES;

#[test]
fn frame_zero_bounds_the_header_after_sqlite_text_conversion() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "PRAGMA encoding='UTF-16le'; CREATE TABLE sessions(session_id TEXT, header_json TEXT)",
    )
    .unwrap();
    let id = SessionId::new("utf16").unwrap();
    let header = "界".repeat(MAXIMUM_SESSION_HEADER_BYTES / 3 + 1);
    db.execute(
        "INSERT INTO sessions VALUES (?1, ?2)",
        params![id.as_str(), header],
    )
    .unwrap();
    assert!(matches!(
        session_log::read_header_frame(&db, &id),
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn history_pages_read_the_header_only_when_requested() {
    use rusqlite::trace::{TraceEvent, TraceEventCodes};

    static HEADER_QUERIES: AtomicU64 = AtomicU64::new(0);
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "history-header").await;
    trace_readers(
        &store,
        TraceEventCodes::SQLITE_TRACE_STMT,
        Some(|event| {
            if let TraceEvent::Stmt(_, sql) = event
                && sql.contains("header_json")
            {
                HEADER_QUERIES.fetch_add(1, Ordering::Relaxed);
            }
        }),
    );
    assert_eq!(store.header(&id).await.unwrap().session_id(), &id);
    assert_eq!(HEADER_QUERIES.swap(0, Ordering::Relaxed), 1);
    let bytes = MAXIMUM_STORE_FACT_PAGE_BYTES;
    assert_eq!(
        store
            .read_fact_window(&id, 0, 1, bytes)
            .await
            .unwrap()
            .through_seq,
        1
    );
    assert!(
        store
            .read_controls(&id, 0, 1, MAXIMUM_STORE_CONTROL_PAGE_BYTES)
            .await
            .unwrap()
            .records
            .is_empty()
    );
    assert_eq!(HEADER_QUERIES.load(Ordering::Relaxed), 0);
}

fn count_select(event: &TraceEvent<'_>, pattern: &str, counter: &AtomicUsize) {
    if let TraceEvent::Stmt(_, sql) = event
        && sql.trim_start().starts_with("SELECT")
        && sql.contains(pattern)
    {
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn live_log_pins_nested_reads_until_the_row_closes_on_success_or_error() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = runtime.block_on(seed_session(&store, "row-snapshot"));
    let db = open_reader(&root.path().join("sessions.sqlite3")).unwrap();
    for next in 2..=3 {
        let read = session_log::with_live_log(root.path(), &db, &id, |reader, state| {
            assert_eq!(state.durable_seq, next - 1);
            runtime
                .block_on(store.append(AppendBatch {
                    session_id: id.clone(),
                    expected_seq: state.durable_seq,
                    header: None,
                    facts: vec![test_fact(next).into()],
                }))
                .unwrap();
            let nested = session_log::load_live_session_index(reader.connection, &id)?;
            assert_eq!(nested.durable_seq, state.durable_seq);
            if next == 3 {
                return Err(StoreError::Invalid("injected page error".into()));
            }
            Ok(())
        });
        if next == 3 {
            assert!(matches!(read, Err(StoreError::Invalid(_))));
        } else {
            read.unwrap();
        }
        let fresh = session_log::load_live_session_index(&db, &id).unwrap();
        assert_eq!(fresh.durable_seq, next);
    }
}

#[tokio::test]
async fn canonical_replay_reads_the_session_metadata_once() {
    static READS: AtomicUsize = AtomicUsize::new(0);
    struct Observer;
    impl validation::CanonicalObserver for Observer {}

    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "replay-snapshot").await;
    let mut db = open_reader(&root.path().join("sessions.sqlite3")).unwrap();
    db.trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT,
        Some(|event: TraceEvent<'_>| count_select(&event, "meta_json", &READS)),
    )
    .unwrap();
    let snapshot = crate::read_snapshot(&mut db).unwrap();
    validation::audit_session(root.path(), &snapshot, &id, &mut Observer).unwrap();
    assert_eq!(READS.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn ordinary_appends_read_the_session_head_once() {
    static READS: AtomicUsize = AtomicUsize::new(0);
    let root = private_tempdir();
    let store = SqliteStore::initialize(root.path()).unwrap();
    store
        .with_writer(|db| {
            db.trace_v2(
                TraceEventCodes::SQLITE_TRACE_STMT,
                Some(|event: TraceEvent<'_>| count_select(&event, "FROM sessions", &READS)),
            )
            .map_err(sql_error)
        })
        .await
        .unwrap();
    let id = seed_session(&store, "one-head").await;
    let created = READS.swap(0, Ordering::Relaxed);
    store
        .append(AppendBatch {
            session_id: id,
            expected_seq: 1,
            header: None,
            facts: vec![test_fact(2).into()],
        })
        .await
        .unwrap();
    assert_eq!([created, READS.load(Ordering::Relaxed)], [1, 1]);
}

#[tokio::test]
async fn both_writers_resolve_events_in_the_open_turn_index() {
    static OPEN_QUERIES: AtomicUsize = AtomicUsize::new(0);
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "indexed-events").await;
    let index = || {
        let mut writer = store.test_catalog().writer.lock().unwrap();
        session_log::load_live_session_log_state(writer.connection.as_mut().unwrap(), &id)
            .unwrap()
            .index
    };
    let original = index();
    store
        .with_writer(|db| {
            db.trace_v2(
                TraceEventCodes::SQLITE_TRACE_STMT,
                Some(|event: TraceEvent<'_>| count_select(&event, "'ot:'", &OPEN_QUERIES)),
            )
            .map_err(sql_error)
        })
        .await
        .unwrap();
    let events = |start: u64| {
        (start..start + 8)
            .map(|seq| {
                SessionFact::new(
                    seq,
                    seq,
                    SessionFactBody::ModelStarted {
                        turn_id: TurnId::new("turn-1").unwrap(),
                        effect_id: rsi_agent_session_protocol::EffectId::new(format!(
                            "attempt-{seq}"
                        ))
                        .unwrap(),
                    },
                )
                .unwrap()
                .into()
            })
            .collect()
    };
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 1,
            header: None,
            facts: events(2),
        })
        .await
        .unwrap();
    let direct = OPEN_QUERIES.swap(0, Ordering::Relaxed);
    let appended = index();
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: id.clone(),
                expected_fact_seq: 9,
                expected_control_seq: 0,
                header: None,
                facts: events(10),
                controls: vec![],
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    assert_eq!([direct, OPEN_QUERIES.load(Ordering::Relaxed)], [0, 0]);
    assert_eq!(original.stream_ends().unwrap(), (1, 0));
    assert_eq!(appended.stream_ends().unwrap(), (9, 0));
    assert_eq!(index().stream_ends().unwrap(), (17, 0));
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
}

#[tokio::test]
async fn cached_index_must_match_both_watermarks_returned_by_a_page() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "page-watermarks").await;
    let bytes = MAXIMUM_STORE_FACT_PAGE_BYTES;
    let facts = store.read_facts_before(&id, 0, 1, bytes).await.unwrap();
    assert_eq!((facts.durable_seq, facts.durable_control_seq), (1, 0));
    store
        .with_writer(|db| {
            db.execute(
                "UPDATE sessions SET meta_json=json_set(meta_json,'$.cs',1)",
                [],
            )
            .map_err(sql_error)?;
            Ok(())
        })
        .await
        .unwrap();
    let facts = store.read_facts_before(&id, 0, 1, bytes).await;
    store
        .with_writer(|db| {
            db.execute(
                "UPDATE sessions SET meta_json=json_set(meta_json,'$.cs',0,'$.fs',2)",
                [],
            )
            .map_err(sql_error)?;
            Ok(())
        })
        .await
        .unwrap();
    let controls = store.read_controls(&id, 0, 1, bytes).await;
    assert!(matches!(facts, Err(StoreError::Corrupt(_))), "{facts:?}");
    assert!(
        matches!(controls, Err(StoreError::Corrupt(_))),
        "{controls:?}"
    );
}

#[tokio::test]
async fn append_conflicts_precede_log_index_decoding() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "stale-writer").await;
    store
        .with_writer(|db| {
            db.execute("UPDATE sessions SET log_blob=x'01'", [])
                .map_err(sql_error)?;
            Ok(())
        })
        .await
        .unwrap();
    let batch = |expected_seq| AppendBatch {
        session_id: id.clone(),
        expected_seq,
        header: None,
        facts: vec![test_fact(expected_seq + 1).into()],
    };
    assert!(matches!(
        store.append(batch(0)).await,
        Err(StoreError::Conflict {
            actual: 1,
            expected: 0
        })
    ));
    let atomic = AtomicSessionAppend {
        session_id: id.clone(),
        expected_fact_seq: 1,
        expected_control_seq: 1,
        header: None,
        facts: vec![test_fact(2).into()],
        controls: Vec::new(),
    };
    assert!(matches!(
        store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![atomic],
                required_active_activations: Vec::new(),
                quiescent_descendants_of: None,
            })
            .await,
        Err(StoreError::ControlConflict {
            actual: 0,
            expected: 1,
            ..
        })
    ));
    assert!(matches!(
        store.append(batch(1)).await,
        Err(StoreError::Corrupt(_))
    ));

    // Exercise the writer after preflight succeeded but the row disappeared.
    let absent = SessionId::new("gone-before-write").unwrap();
    store.mark_session_validated(&absent);
    let mut stale = batch(1);
    stale.session_id = absent.clone();
    assert!(
        matches!(store.append(stale).await, Err(StoreError::NotFound(name)) if name == absent.as_str())
    );
}

async fn damaged_store(
    tamper: impl FnOnce(&Path, &Connection, &SessionId),
) -> (tempfile::TempDir, SqliteStore, SessionId) {
    let root = private_tempdir();
    let header = test_header("canonical-pages");
    let id = header.session_id().clone();
    let store = SqliteStore::open(root.path()).unwrap();
    rsi_agent_testkit::assert_control_fact_order(&store, header.clone()).await;
    drop(store);
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    connection
        .pragma_update(None, "foreign_keys", false)
        .unwrap();
    tamper(root.path(), &connection, &id);
    drop(connection);
    let store = SqliteStore::open(root.path()).unwrap();
    (root, store, id)
}

#[tokio::test]
async fn metadata_reads_use_the_header_while_execution_and_audit_check_streams() {
    let (root, store, id) = damaged_store(|root, db, id| {
        let (facts, mut controls) = load_raw_records(root, db, id);
        controls[0].fact_seq = 3;
        rewrite_raw_records(root, db, id, true, facts, controls);
    })
    .await;
    let summary = store.session_summary(&id).await.unwrap();
    assert_eq!(store.header(&id).await.unwrap(), summary.header);
    let page = store
        .list_recent_sessions(
            &rsi_agent_store_protocol::ExecutionLocations::all(),
            None,
            1,
            None,
        )
        .await
        .unwrap();
    assert_eq!(page.sessions, [summary]);
    assert!(matches!(
        store.prepare_session(&id).await,
        Err(StoreError::Corrupt(message)) if message.contains("control Fact anchors")
    ));
    drop(store);
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(message)) if message.contains("control Fact anchors")
    ));
}

#[tokio::test]
async fn canonical_pages_ignore_unused_indexes_but_execution_refuses_them() {
    let (_root, store, id) = damaged_store(|_, db, id| {
        db.execute(
            "INSERT INTO store_records (record_key, payload) VALUES (?1, 'invented')",
            [format!("ot:{}\x01{:016x}", id.as_str(), 99_u64)],
        )
        .unwrap();
    })
    .await;
    let bytes = MAXIMUM_STORE_FACT_PAGE_BYTES;
    assert_eq!(
        store
            .read_facts(&id, 0, 2, bytes)
            .await
            .unwrap()
            .facts
            .len(),
        2
    );
    assert_eq!(
        store
            .read_controls(&id, 0, 3, bytes)
            .await
            .unwrap()
            .fact_cursors,
        [1, 1, 2]
    );
    assert_eq!(
        store
            .read_facts_before(&id, 0, 2, bytes)
            .await
            .unwrap()
            .facts
            .len(),
        2
    );
    assert_eq!(
        store
            .read_fact_window(&id, 0, 2, bytes)
            .await
            .unwrap()
            .through_seq,
        2
    );
    assert_eq!(
        store
            .read_fact_suffix(&id, 2, bytes)
            .await
            .unwrap()
            .facts
            .len(),
        2
    );
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 0);
    assert!(matches!(
        store.prepare_session(&id).await,
        Err(StoreError::Corrupt(_))
    ));
    assert!(matches!(
        store.list_open_turns(&id, 0, 1).await,
        Err(StoreError::Corrupt(_))
    ));
    assert!(matches!(
        store
            .commit_agent(rsi_agent_store_protocol::AtomicAgentCommit {
                sessions: vec![rsi_agent_store_protocol::AtomicSessionAppend {
                    session_id: id,
                    expected_fact_seq: 2,
                    expected_control_seq: 3,
                    header: None,
                    facts: vec![test_fact(3).into()],
                    controls: vec![],
                }],
                required_active_activations: vec![],
                quiescent_descendants_of: None,
            })
            .await,
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn canonical_pages_decode_only_selected_history() {
    let (_root, store, id) = damaged_store(|root, db, id| {
        let (mut facts, mut controls) = load_raw_records(root, db, id);
        let mut f2: serde_json::Value = serde_json::from_str(&facts[1].json).unwrap();
        f2["timestamp_ms"] = serde_json::json!("broken");
        facts[1].replace_json(serde_json::to_string(&f2).unwrap());
        let mut c3: serde_json::Value = serde_json::from_str(&controls[2].json).unwrap();
        c3["timestamp_ms"] = serde_json::json!("broken");
        controls[2].replace_json(serde_json::to_string(&c3).unwrap());
        rewrite_raw_records(root, db, id, true, facts, controls);
    })
    .await;
    let bytes = MAXIMUM_STORE_FACT_PAGE_BYTES;
    assert_eq!(
        store.read_facts(&id, 0, 1, bytes).await.unwrap().facts[0].seq(),
        1
    );
    assert_eq!(
        store
            .read_controls(&id, 0, 2, bytes)
            .await
            .unwrap()
            .records
            .len(),
        2
    );
    assert!(matches!(
        store.read_facts(&id, 1, 1, bytes).await,
        Err(StoreError::Corrupt(_))
    ));
    assert!(matches!(
        store.read_controls(&id, 2, 1, bytes).await,
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 0);
}

async fn damaged_envelope(prefix: &[u8]) -> (tempfile::TempDir, SqliteStore, SessionId) {
    damaged_store(|_, db, id| {
        let state = session_log::load_live_session_log_state(db, id).unwrap();
        let Some(session_log::TailFrame::Stored(tail)) = state.tail_frame else {
            panic!("expected one mixed tail");
        };
        let mut raw =
            session_log::decompress_frame(&tail, state.index.tail.raw_len as usize).unwrap();
        let pos = memchr::memmem::find(&raw, prefix).unwrap();
        raw[pos + 2] = b'x';
        let frame = session_log::compress_frame(&raw).unwrap();
        let blob = super::log_tamper::catalog_blob(&frame, &state.index);
        db.execute(
            "UPDATE sessions SET log_blob = ?1 WHERE session_id = ?2",
            params![blob, id.as_str()],
        )
        .unwrap();
    })
    .await
}

#[tokio::test]
async fn ordered_pages_pass_over_unrelated_envelopes_before_the_requested_interval() {
    let (root, store, id) = damaged_envelope(br#"{"k":"c","s":2,"#).await;
    let bytes = MAXIMUM_STORE_FACT_PAGE_BYTES;
    let facts = store.read_facts(&id, 1, 1, bytes).await.unwrap();
    assert_eq!(facts.facts[0].seq(), 2);
    let controls = store.read_controls(&id, 2, 1, bytes).await.unwrap();
    assert_eq!(controls.records[0].seq(), 3);
    assert_eq!(controls.fact_cursors, [2]);
    assert!(matches!(
        store.read_controls(&id, 1, 1, bytes).await,
        Err(StoreError::Corrupt(_))
    ));
    drop(store);
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(_))
    ));
}

async fn assert_two_ordered_facts(store: &SqliteStore, id: &SessionId) {
    let bytes = MAXIMUM_STORE_FACT_PAGE_BYTES;
    let facts = store.read_facts(id, 0, 2, bytes).await.unwrap();
    assert_eq!(facts.facts.len(), 2);
    let history = store
        .read_history_fact_windows(vec![(id.clone(), 0)], 2, bytes)
        .await
        .unwrap();
    let window = history[0].as_ref().unwrap();
    assert_eq!(window.through_seq, 2);
    assert_eq!(window.facts, facts.facts[..1]);
}

#[tokio::test]
async fn ordered_facts_pass_over_unreferenced_interleaved_controls() {
    // Break the comma after control 2's sequence, keeping its control tag intact.
    let (root, store, id) = damaged_envelope(br#":2,"fs":"#).await;
    let bytes = MAXIMUM_STORE_FACT_PAGE_BYTES;
    assert_two_ordered_facts(&store, &id).await;
    assert!(matches!(
        store.read_controls(&id, 1, 1, bytes).await,
        Err(StoreError::Corrupt(_))
    ));
    drop(store);
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn ordered_controls_pass_over_unreferenced_interleaved_facts() {
    // Keep the Fact tag intact but break the comma after Fact 2's sequence.
    let (root, store, id) = damaged_envelope(br#":2,"ms":"#).await;
    let bytes = MAXIMUM_STORE_FACT_PAGE_BYTES;
    let controls = store.read_controls(&id, 0, 3, bytes).await.unwrap();
    assert_eq!(controls.fact_cursors, [1, 1, 2]);
    assert!(matches!(
        store.read_facts(&id, 1, 1, bytes).await,
        Err(StoreError::Corrupt(_))
    ));
    drop(store);
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn ordered_pages_stop_before_an_unselected_envelope_in_the_same_frame() {
    let (root, store, id) = damaged_envelope(br#"{"k":"c","s":3,"#).await;
    let bytes = MAXIMUM_STORE_FACT_PAGE_BYTES;
    assert_two_ordered_facts(&store, &id).await;
    let controls = store.read_controls(&id, 0, 2, bytes).await.unwrap();
    assert_eq!(controls.fact_cursors, [1, 1]);
    assert!(matches!(
        store.read_controls(&id, 2, 1, bytes).await,
        Err(StoreError::Corrupt(_))
    ));
    drop(store);
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn canonical_control_pages_check_physical_coordinates_and_previous_anchor() {
    for case in 0..3_u8 {
        let (_root, store, id) = damaged_store(|root, db, id| {
            let (facts, mut controls) = load_raw_records(root, db, id);
            match case {
                0 => {
                    controls.pop();
                    controls[1].seq = 3;
                }
                1 => {
                    controls[1].fact_seq = 0;
                }
                _ => {
                    controls.remove(0);
                }
            }
            rewrite_raw_records(root, db, id, true, facts, controls);
        })
        .await;
        assert!(
            matches!(
                store
                    .read_controls(&id, 1, 1, MAXIMUM_STORE_FACT_PAGE_BYTES)
                    .await,
                Err(StoreError::Corrupt(_))
            ),
            "accepted case {case}"
        );
        assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 0);
    }
}

#[tokio::test]
async fn canonical_pages_reject_missing_selected_coordinates() {
    let (_root, store, id) = damaged_store(|root, db, id| {
        let (mut facts, mut controls) = load_raw_records(root, db, id);
        facts.remove(1);
        controls.remove(2);
        rewrite_raw_records(root, db, id, true, facts, controls);
    })
    .await;
    let bytes = MAXIMUM_STORE_FACT_PAGE_BYTES;
    for after in [0, 1] {
        assert!(matches!(
            store.read_facts(&id, after, 3, bytes).await,
            Err(StoreError::Corrupt(_))
        ));
        assert!(matches!(
            store.read_fact_window(&id, after, 3, bytes).await,
            Err(StoreError::Corrupt(_))
        ));
    }
    for after in [0, 2] {
        assert!(matches!(
            store.read_controls(&id, after, 4, bytes).await,
            Err(StoreError::Corrupt(_))
        ));
    }
    assert!(matches!(
        store.read_facts_before(&id, 0, 3, bytes).await,
        Err(StoreError::Corrupt(_))
    ));
    assert!(matches!(
        store.read_fact_suffix(&id, 3, bytes).await,
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 0);
}
