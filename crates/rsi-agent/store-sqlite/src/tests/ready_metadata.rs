use super::log_tamper::{load_raw_records, rewrite_raw_records};
use super::*;

async fn ready_fixture(store: &SqliteStore) -> SessionId {
    let id = seed_session(store, "ready-metadata").await;
    let controls = (1..=3)
        .map(|seq| {
            AgentControlRecord::new(
                seq,
                seq,
                AgentControlRecordBody::MessageAccepted {
                    message: AgentMessage {
                        message_id: MessageId::new(format!("message-{seq}")).unwrap(),
                        source: AgentMessageSource::Human { attribution: None },
                        content: vec![rsi_agent_session_protocol::AgentMessageContent::Text {
                            text: "ordinary".into(),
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
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: id.clone(),
                expected_fact_seq: 1,
                expected_control_seq: 0,
                header: None,
                facts: vec![],
                controls,
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    id
}

#[tokio::test]
async fn previous_schema_versions_are_refused_without_touching_the_database() {
    for version in [44, 45, 46, 62, 73] {
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        ready_fixture(&store).await;
        drop(store);
        let path = root.path().join("sessions.sqlite3");
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", version).unwrap();
        drop(db);
        let before = std::fs::read(&path).unwrap();
        assert!(matches!(SqliteStore::open(root.path()),
            Err(StoreError::SchemaMismatch { expected: AGENT_STORE_SCHEMA_VERSION, actual }) if actual == version));
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}

#[tokio::test]
async fn indexed_message_reads_query_pending_once_and_reject_a_missing_canonical_acceptance() {
    use rusqlite::trace::{TraceEvent, TraceEventCodes};
    use std::sync::atomic::{AtomicUsize, Ordering};
    static READS: AtomicUsize = AtomicUsize::new(0);
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = ready_fixture(&store).await;
    let mut db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let state = session_log::load_any_session_log_state(&db, &id).unwrap();
    db.trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT,
        Some(|event: rusqlite::trace::TraceEvent<'_>| {
            if matches!(event, TraceEvent::Stmt(..)) {
                READS.fetch_add(1, Ordering::Relaxed);
            }
        }),
    )
    .unwrap();
    let message = MessageId::new("message-1").unwrap();
    READS.store(0, Ordering::Relaxed);
    assert!(
        session_log::ControlReader::new(root.path(), &db, &id)
            .read_message(&state, &[], &message)
            .unwrap()
            .is_some()
    );
    assert_eq!(READS.load(Ordering::Relaxed), 1);
    db.trace_v2(
        TraceEventCodes::empty(),
        None::<fn(rusqlite::trace::TraceEvent<'_>)>,
    )
    .unwrap();
    let (facts, mut controls) = load_raw_records(root.path(), &db, &id);
    // Retain contiguous positions while removing the selected message's acceptance.
    controls[0].json = controls[0].json.replace("message-1", "message-4");
    rewrite_raw_records(root.path(), &db, &id, true, facts.clone(), controls.clone());
    let damaged_state = session_log::load_any_session_log_state(&db, &id).unwrap();
    assert!(matches!(
        session_log::ControlReader::new(root.path(), &db, &id).read_message(
            &damaged_state,
            &[],
            &message
        ),
        Err(StoreError::Corrupt(message)) if message.contains("mailbox identity")
    ));

    controls.remove(0);
    rewrite_raw_records(root.path(), &db, &id, true, facts, controls);
    assert!(matches!(
        session_log::load_any_session_log_state(&db, &id),
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn offline_audit_reuses_replayed_index_and_checks_activity_and_orphan_pages() {
    static LOG_READS: AtomicU64 = AtomicU64::new(0);
    fn count(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(statement, _) = event
            && statement.sql().contains("log_blob")
        {
            LOG_READS.fetch_add(1, Ordering::Relaxed);
        }
    }
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = ready_fixture(&store).await;
    drop(store);
    let mut db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    db.trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(count))
        .unwrap();
    let audit = || validation::validate_database(root.path(), &db);
    audit().unwrap();
    assert_eq!(LOG_READS.load(Ordering::Relaxed), 1);
    db.execute(
        "UPDATE sessions SET last_activity_ms = last_activity_ms + 1",
        [],
    )
    .unwrap();
    assert!(
        matches!(audit(), Err(StoreError::Corrupt(message)) if message.contains("activity index"))
    );
    db.execute(
        "UPDATE sessions SET last_activity_ms = last_activity_ms - 1",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO session_index_pages VALUES (?1, 0, x'00')",
        [id.as_str()],
    )
    .unwrap();
    assert!(
        matches!(audit(), Err(StoreError::Corrupt(message)) if message.contains("session_index_pages"))
    );
}

#[tokio::test]
async fn inspection_reads_only_present_details_in_the_subtree_snapshot() {
    static READS: AtomicI64 = AtomicI64::new(0);
    fn count(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(statement, _) = event
            && statement.sql().contains("SELECT")
        {
            READS.fetch_add(1, Ordering::Relaxed);
        }
    }

    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = ready_fixture(&store).await;
    let active = store.inspect_session(&id).await.unwrap();
    let turn_id = active.active_turn_id.clone().unwrap();
    assert_eq!(
        (active.durable_fact_seq, active.durable_control_seq),
        (1, 3)
    );
    assert_eq!(active.pending.len(), 3);
    trace_readers(&store, TraceEventCodes::SQLITE_TRACE_STMT, Some(count));
    assert_eq!(store.inspect_session(&id).await.unwrap(), active);
    let open_reads = READS.swap(0, Ordering::Relaxed);
    let terminal = SessionFact::new(
        2,
        2,
        SessionFactBody::TurnTerminal {
            turn_id,
            outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
            result: None,
        },
    )
    .unwrap();
    rsi_agent_testkit::append_history_fixture(
        &store,
        AppendBatch {
            session_id: id.clone(),
            expected_seq: 1,
            header: None,
            facts: vec![terminal.into()],
        },
    )
    .await
    .unwrap();
    READS.store(0, Ordering::Relaxed);
    let idle = store.inspect_session(&id).await.unwrap();
    let idle_reads = READS.load(Ordering::Relaxed);
    assert_eq!(idle.durable_fact_seq, 2);
    assert_eq!(idle.pending, active.pending);
    assert!(idle.active_turn_id.is_none() && idle.activation_phase.is_none());
    assert_eq!(
        (open_reads, idle_reads),
        (4, 3),
        "subtree, summary, pending and only present details"
    );
}

#[tokio::test]
async fn inspection_rejects_corrupt_scalar_text_without_filtering_pending_messages() {
    for corruption in [
        "UPDATE store_records SET record_key = substr(record_key, 1, instr(record_key, char(1))) || printf('%1000000s', '') WHERE substr(record_key, 1, 3) = 'pm:' AND substr(record_key, instr(record_key, char(1)) + 1) = 'message-2'",
        "UPDATE store_records SET payload = json_set(payload, '$.d', printf('%1000000s', '')) WHERE substr(record_key, 1, 3) = 'pm:' AND substr(record_key, instr(record_key, char(1)) + 1) = 'message-2'",
        "UPDATE store_records SET payload = json_set(payload, '$.bt', printf('%1000000s', '')) WHERE substr(record_key, 1, 3) = 'pm:' AND substr(record_key, instr(record_key, char(1)) + 1) = 'message-2'",
    ] {
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        let id = ready_fixture(&store).await;
        let before = store.inspect_session(&id).await.unwrap();
        assert_eq!(before.pending.len(), 3);
        assert!(
            before
                .pending
                .iter()
                .all(|message| message.bound_turn_id.is_none())
        );
        let database = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        database
            .execute_batch("PRAGMA foreign_keys = OFF; PRAGMA ignore_check_constraints = ON")
            .unwrap();
        database.execute_batch(corruption).unwrap();
        assert!(
            matches!(
                store.inspect_session(&id).await,
                Err(StoreError::Corrupt(_))
            ),
            "{corruption}"
        );
    }
}

#[tokio::test]
async fn replay_rejects_missing_misrouted_or_reordered_mailbox_entries() {
    for corruption in [
        "DELETE FROM store_records WHERE substr(record_key, 1, 3) = 'pm:' AND substr(record_key, instr(record_key, char(1)) + 1) = 'message-2'",
        "UPDATE store_records SET payload = json_set(payload, '$.r', 'other-root') WHERE substr(record_key, 1, 3) = 'pm:' AND substr(record_key, instr(record_key, char(1)) + 1) = 'message-2'",
        "UPDATE store_records SET payload = json_remove(payload, '$.rt', '$.rc') WHERE substr(record_key, 1, 3) = 'pm:' AND substr(record_key, instr(record_key, char(1)) + 1) = 'message-2'",
        "UPDATE store_records SET payload = json_set(payload, '$.rt', 99) WHERE substr(record_key, 1, 3) = 'pm:' AND substr(record_key, instr(record_key, char(1)) + 1) = 'message-2'",
    ] {
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        ready_fixture(&store).await;
        drop(store);
        Connection::open(root.path().join("sessions.sqlite3"))
            .unwrap()
            .execute_batch(corruption)
            .unwrap();
        assert!(
            matches!(
                SqliteStore::verify(root.path()),
                Err(StoreError::Corrupt(_))
            ),
            "{corruption}"
        );
    }
}

#[tokio::test]
async fn ready_projection_bounds_source_and_rejects_corrupt_lookahead_without_filtering() {
    for corruption in [
        "UPDATE store_records SET payload = json_set(payload, '$.src', 'unknown') WHERE substr(record_key, 1, 3) = 'pm:' AND substr(record_key, instr(record_key, char(1)) + 1) = 'message-2'",
        "UPDATE store_records SET payload = json_set(payload, '$.src', printf('%1000000s', '')) WHERE substr(record_key, 1, 3) = 'pm:' AND substr(record_key, instr(record_key, char(1)) + 1) = 'message-2'",
        "UPDATE store_records SET payload = json_set(payload, '$.rc', -1) WHERE substr(record_key, 1, 3) = 'pm:' AND substr(record_key, instr(record_key, char(1)) + 1) = 'message-2'",
    ] {
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        let id = ready_fixture(&store).await;
        let first = store.list_ready_messages(&id, None, 1).await.unwrap();
        assert!(first.has_more);
        let database = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        database
            .execute_batch("PRAGMA foreign_keys = OFF; PRAGMA ignore_check_constraints = ON")
            .unwrap();
        database.execute_batch(corruption).unwrap();
        for after in [None, Some(first.messages[0].cursor())] {
            let result = store.list_ready_messages(&id, after.as_ref(), 1).await;
            assert!(
                matches!(result, Err(StoreError::Corrupt(_))),
                "{corruption}: {result:?}"
            );
        }
    }
}

#[tokio::test]
async fn ready_projection_classifies_metadata_without_reading_message_bodies() {
    use rsi_agent_session_protocol::AgentMessageSourceKind;
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = ready_fixture(&store).await;
    let database = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let (facts, mut controls) = load_raw_records(root.path(), &database, &id);
    for ctrl in &mut controls {
        ctrl.json = "{}".into();
        ctrl.encoded_bytes = 2;
    }
    rewrite_raw_records(root.path(), &database, &id, true, facts, controls);
    for (encoded, expected) in [
        ("human", AgentMessageSourceKind::Human),
        ("application", AgentMessageSourceKind::Application),
        ("agent", AgentMessageSourceKind::Agent),
        ("completion", AgentMessageSourceKind::Completion),
        ("continuation", AgentMessageSourceKind::Continuation),
    ] {
        database
            .execute(
                "UPDATE store_records SET payload = json_set(payload, '$.src', ?1) WHERE substr(record_key, 1, 3) = 'pm:'",
                [encoded],
            )
            .unwrap();
        let page = store.list_ready_messages(&id, None, 2).await.unwrap();
        assert!(page.has_more);
        assert_eq!(
            page.messages
                .iter()
                .map(|message| message.control_seq)
                .collect::<Vec<_>>(),
            [1, 2]
        );
        assert!(
            page.messages
                .iter()
                .all(|message| message.source_kind == expected)
        );
        let next = store
            .list_ready_messages(&id, Some(&page.messages[1].cursor()), 2)
            .await
            .unwrap();
        assert!(!next.has_more);
        assert_eq!(next.messages[0].control_seq, 3);
        assert_eq!(next.messages[0].source_kind, expected);
    }
    // Metadata is deliberately not a substitute for the canonical validation proof.
    drop(database);
    drop(store);
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(_))
    ));
}

#[test]
fn exact_schema_rejects_missing_or_changed_waiting_predicate() {
    for replace in [false, true] {
        let root = private_tempdir();
        drop(SqliteStore::initialize(root.path()).unwrap());
        let path = root.path().join("sessions.sqlite3");
        let connection = Connection::open(&path).unwrap();
        assert_eq!(
            connection
                .query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))
                .unwrap(),
            rsi_agent_store_protocol::AGENT_STORE_SCHEMA_VERSION
        );
        connection
            .execute_batch("DROP INDEX pending_records")
            .unwrap();
        if replace {
            let (_, sql) = EXPECTED_INDEXES
                .iter()
                .find(|(name, _)| *name == "pending_records")
                .unwrap();
            connection
                .execute_batch(&sql.replace("'waiting'", "'running'"))
                .unwrap();
        }
        drop(connection);
        let before = std::fs::read(&path).unwrap();
        assert!(matches!(
            SqliteStore::open(root.path()),
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(matches!(
            SqliteStore::verify(root.path()),
            Err(StoreError::Corrupt(_))
        ));
    }
}

#[tokio::test]
async fn format_55_program_log_is_refused_without_altering_catalog_log_or_cas() {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::PathBuf;

    fn snapshot(directory: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut bytes = BTreeMap::new();
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                bytes.extend(snapshot(&path));
            } else {
                bytes.insert(path.clone(), fs::read(path).unwrap());
            }
        }
        bytes
    }

    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = ready_fixture(&store).await;
    drop(
        store
            .put_cas(Arc::from(&b"original payload"[..]))
            .await
            .unwrap(),
    );
    drop(store);

    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let (facts, mut controls) = load_raw_records(root.path(), &db, &id);
    // Compact control from the last format-55 contract fixture. Preserve a real
    // compressed record in addition to the catalog's old version markers.
    let control = &mut controls[1];
    control.json = r#"{"seq":2,"timestamp_ms":42,"type":"program_run","run_id":"run","event":{"event":"started"}}"#.into();
    control.encoded_bytes = u32::try_from(control.json.len()).unwrap();
    db.execute(
        "UPDATE sessions SET header_json=json_set(header_json, '$.format_version', 55)",
        [],
    )
    .unwrap();
    rewrite_raw_records(root.path(), &db, &id, true, facts, controls);
    let (_, controls) = load_raw_records(root.path(), &db, &id);
    assert!(controls[1].json.contains("program_run"));
    db.execute_batch("PRAGMA user_version=78; PRAGMA wal_checkpoint(TRUNCATE)")
        .unwrap();
    drop(db);

    let original = snapshot(root.path());
    let refused = |result: Result<()>| {
        assert!(
            matches!(
                result,
                Err(StoreError::SchemaMismatch {
                    expected: AGENT_STORE_SCHEMA_VERSION,
                    actual: 78
                })
            ),
            "{result:?}"
        );
        assert!(snapshot(root.path()) == original, "store files changed");
    };
    refused(SqliteStore::open(root.path()).map(drop));
    refused(SqliteStore::verify(root.path()));
}
