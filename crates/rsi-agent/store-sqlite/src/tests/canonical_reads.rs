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

#[tokio::test]
async fn ordinary_appends_read_the_session_head_once() {
    static READS: AtomicUsize = AtomicUsize::new(0);
    fn trace(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(_, sql) = event
            && sql.trim_start().starts_with("SELECT")
            && sql.contains("FROM sessions")
        {
            READS.fetch_add(1, Ordering::Relaxed);
        }
    }
    let root = private_tempdir();
    let store = SqliteStore::initialize(root.path()).unwrap();
    store
        .with_writer(|db| {
            db.trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(trace))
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
async fn append_conflicts_precede_log_index_decoding() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "stale-writer").await;
    store
        .with_writer(|db| {
            db.execute("UPDATE sessions SET session_index=x'01'", [])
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
    store.mark_session_validated(absent.clone());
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
    for (case, label) in [(0_u8, "Fact-prefix digest"), (1_u8, "control Fact anchors")] {
        let (root, store, id) = damaged_store(|root, db, id| {
            if case == 0 {
                db.execute("UPDATE sessions SET fact_prefix_sha256 = 'bad'", [])
                    .unwrap();
            } else {
                let (facts, mut controls) = load_raw_records(root, db, id);
                controls[0].fact_seq = 3;
                rewrite_raw_records(root, db, id, true, facts, controls);
            }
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
            Err(StoreError::Corrupt(message)) if message.contains(label)
        ));
        drop(store);
        assert!(matches!(
            SqliteStore::verify(root.path()),
            Err(StoreError::Corrupt(message)) if message.contains(label)
        ));
    }
}

#[tokio::test]
async fn canonical_pages_ignore_unused_indexes_but_execution_refuses_them() {
    let (_root, store, id) = damaged_store(|_, db, id| {
        db.execute(
            "INSERT INTO open_turns (session_id, accepted_seq, turn_id) VALUES (?1, 99, 'invented')",
            [id.as_str()],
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
        facts[1].json = serde_json::to_string(&f2).unwrap();
        facts[1].logical_bytes = facts[1].json.len() as u32;
        let mut c3: serde_json::Value = serde_json::from_str(&controls[2].json).unwrap();
        c3["timestamp_ms"] = serde_json::json!("broken");
        controls[2].json = serde_json::to_string(&c3).unwrap();
        controls[2].encoded_bytes = controls[2].json.len() as u32;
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
