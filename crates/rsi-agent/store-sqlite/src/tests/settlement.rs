use super::*;

pub(super) fn append(id: &SessionId, previous: u64) -> AtomicSessionAppend {
    let activation_id = ActivationId::new(format!("activation-{previous}")).unwrap();
    AtomicSessionAppend {
        session_id: id.clone(),
        expected_fact_seq: 1,
        expected_control_seq: previous,
        header: None,
        facts: Vec::new(),
        controls: vec![
            AgentControlRecord::new(
                previous + 1,
                1,
                AgentControlRecordBody::ActivationStarted {
                    activation_id: activation_id.clone(),
                    parent_session_id: None,
                    root_session_id: id.clone(),
                    path: rsi_agent_session_protocol::AgentPath::root(),
                },
            )
            .unwrap(),
            AgentControlRecord::new(
                previous + 2,
                1,
                AgentControlRecordBody::ActivationSettled {
                    activation_id,
                    outcome: rsi_agent_session_protocol::ActivationOutcome::Completed {
                        result: None,
                    },
                },
            )
            .unwrap(),
        ],
    }
}
pub(super) fn commit(sessions: Vec<AtomicSessionAppend>) -> AtomicAgentCommit {
    AtomicAgentCommit {
        sessions,
        required_active_activations: Vec::new(),
        quiescent_descendants_of: None,
    }
}

#[tokio::test]
async fn cold_replay_compares_one_activation_row_against_canonical_lineage() {
    static READS: AtomicI64 = AtomicI64::new(0);
    fn trace(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(statement, _) = event
            && statement.sql().starts_with("SELECT")
            && statement
                .expanded_sql()
                .is_some_and(|sql| sql.contains("'aa:cold-active'"))
        {
            READS.fetch_add(1, Ordering::Relaxed);
        }
    }

    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "cold-active").await;
    let mut started = append(&id, 0);
    started.controls.truncate(1);
    store.commit_agent(commit(vec![started])).await.unwrap();
    let active = store.active_activation(&id).await.unwrap().unwrap();
    assert_eq!(active.phase, StoreActivationPhase::Running);
    let mut overlap = append(&id, 1);
    overlap.controls.truncate(1);
    assert!(matches!(
        store.commit_agent(commit(vec![overlap])).await,
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(store.active_activation(&id).await.unwrap().unwrap(), active);
    drop(store);
    let mut db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    db.trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(trace))
        .unwrap();
    validation::validate_session(root.path(), &db, &id).unwrap();
    assert_eq!(READS.load(Ordering::Relaxed), 1);
    let payload: String = db
        .query_row(
            "SELECT payload FROM store_records WHERE record_key = 'aa:cold-active'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(payload, r#"{"a":"activation-0","ph":"running"}"#);
    db.execute(
        "UPDATE store_records SET payload = json_set(payload, '$.p', 'other')
         WHERE record_key = 'aa:cold-active'",
        [],
    )
    .unwrap();
    assert!(matches!(
        validation::validate_session(root.path(), &db, &id),
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn inspection_rejects_invalid_durable_activation_fields() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "invalid-activation").await;
    let mut started = append(&id, 0);
    started.controls.truncate(1);
    store.commit_agent(commit(vec![started])).await.unwrap();
    assert_eq!(
        store.inspect_session(&id).await.unwrap().activation_phase,
        Some(StoreActivationPhase::Running)
    );
    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    for invalid in [
        r#"{"a":"bad id","ph":"running"}"#,
        r#"{"a":"activation-0","ph":"Running"}"#,
        r#"{"a":"activation-0","ph":"parked","t":""}"#,
        r#"{"a":"activation-0","ph":"waiting","rb":0}"#,
        r#"{"a":"activation-0","ph":"waiting","rb":65537}"#,
    ] {
        db.execute(
            "UPDATE store_records SET payload = ?1 WHERE record_key = 'aa:invalid-activation'",
            [invalid],
        )
        .unwrap();
        assert!(
            matches!(
                store.inspect_session(&id).await,
                Err(StoreError::Corrupt(_))
            ),
            "{invalid}"
        );
    }
}

#[tokio::test]
async fn settlement_projection_is_atomic_persistent_and_validated() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "settlement").await;
    let other = seed_session(&store, "conflict").await;
    assert_eq!(
        store
            .read_agent_subtree_snapshot(&id)
            .await
            .unwrap()
            .session
            .last_settled_control_seq,
        0
    );
    store
        .commit_agent(commit(vec![append(&id, 0)]))
        .await
        .unwrap();
    let captured = store.read_agent_subtree_snapshot(&id).await.unwrap();
    assert_eq!(captured.session.last_settled_control_seq, 2);
    let mut conflict = append(&other, 0);
    conflict.expected_fact_seq = 0;
    assert!(matches!(
        store
            .commit_agent(commit(vec![append(&id, 2), conflict]))
            .await,
        Err(StoreError::Conflict { .. })
    ));
    assert_eq!(
        store.read_agent_subtree_snapshot(&id).await.unwrap(),
        captured,
        "rollback must not publish the derived sequence"
    );
    let reader = Connection::open_with_flags(
        root.path().join("sessions.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    reader.execute_batch("BEGIN").unwrap();
    assert_eq!(
        session_store::read_agent_subtree(&reader, &id).unwrap(),
        captured
    );
    store
        .commit_agent(commit(vec![append(&id, 2)]))
        .await
        .unwrap();
    assert_eq!(
        session_store::read_agent_subtree(&reader, &id).unwrap(),
        captured,
        "an active WAL reader must keep both watermarks at its captured horizon"
    );
    reader.execute_batch("COMMIT").unwrap();
    let fresh = session_store::read_agent_subtree(&reader, &id).unwrap();
    assert_eq!(fresh.session.durable_control_seq, 4);
    assert_eq!(fresh.session.last_settled_control_seq, 4);
    drop(reader);
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    let mut current = store.read_agent_subtree_snapshot(&id).await.unwrap();
    assert_eq!(current.session.last_settled_control_seq, 4);
    current.session.last_settled_control_seq = current.session.durable_control_seq + 1;
    assert!(matches!(current.validate(), Err(StoreError::Corrupt(_))));
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    connection
        .execute(
            "UPDATE sessions SET meta_json = json_set(meta_json, '$.ls', 0) WHERE session_id = ?1",
            [id.as_str()],
        )
        .unwrap();
    drop(connection);
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(
        matches!(store.read_agent_subtree_snapshot(&id).await, Err(StoreError::Corrupt(message)) if message.contains("last settlement"))
    );
    drop(store);
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn control_reader_follows_adjacent_skipped_and_earlier_sealed_frames() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "sealed-reads").await;
    let mut expected = Vec::new();
    for previous in [0, 2, 4] {
        let group = append(&id, previous);
        expected.extend(group.controls.iter().cloned());
        store.commit_agent(commit(vec![group])).await.unwrap();
        let path = store.inner.root.clone();
        store
            .with_writer(move |db| session_log::seal_all_open_tails(db, &path))
            .await
            .unwrap();
    }
    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let state = session_log::load_live_session_log_state(&db, &id).unwrap();
    let mut reader = session_log::ControlReader::new(root.path(), &db, &id);
    for index in [0, 2, 5, 0, 4, 2, 4] {
        let record = &expected[index];
        assert_eq!(
            reader
                .read(&state, record.seq(), record.encoded_len())
                .unwrap(),
            *record
        );
    }
}

#[tokio::test]
async fn control_pages_cross_a_sealed_frame_only_for_admitted_records() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "control-slots").await;
    let first = append(&id, 0);
    let second = append(&id, 2);
    let boundary = [first.controls[1].clone(), second.controls[0].clone()];
    let bytes = boundary
        .iter()
        .map(AgentControlRecord::encoded_len)
        .sum::<usize>();
    store.commit_agent(commit(vec![first])).await.unwrap();
    let path = store.inner.root.clone();
    store
        .with_writer(move |db| session_log::seal_all_open_tails(db, &path))
        .await
        .unwrap();
    store.commit_agent(commit(vec![second])).await.unwrap();
    let limited = store.read_controls(&id, 1, 3, bytes - 1).await.unwrap();
    assert_eq!(limited.records, boundary[..1]);
    assert_eq!(limited.fact_cursors, [1]);
    let exact = store.read_controls(&id, 1, 3, bytes).await.unwrap();
    assert_eq!(exact.records, boundary);
    assert_eq!(exact.fact_cursors, [1, 1]);
    assert_eq!(exact.durable_seq, 4);
}
