use super::*;
use rsi_agent_store_protocol::{AgentActivationGuard, AgentQuiescenceGuard};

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

fn guarded_pair(
    id: &SessionId,
    previous: u64,
) -> (
    AtomicSessionAppend,
    AtomicSessionAppend,
    AgentActivationGuard,
) {
    let mut start = append(id, previous);
    let finish = AtomicSessionAppend {
        expected_control_seq: previous + 1,
        controls: start.controls.split_off(1),
        ..start.clone()
    };
    let guard = AgentActivationGuard {
        session_id: id.clone(),
        activation_id: ActivationId::new(format!("activation-{previous}")).unwrap(),
    };
    (start, finish, guard)
}

#[tokio::test]
async fn activation_guards_follow_session_identity_across_write_order() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let a = seed_session(&store, "first").await;
    let b = seed_session(&store, "second").await;
    store
        .commit_agent(commit(vec![append(&b, 0)]))
        .await
        .unwrap();
    let (start_a, finish_a, guard_a) = guarded_pair(&a, 0);
    let (start_b, finish_b, guard_b) = guarded_pair(&b, 2);
    store
        .commit_agent(commit(vec![start_a, start_b]))
        .await
        .unwrap();

    let mut finish = commit(vec![finish_a, finish_b]);
    finish.required_active_activations = vec![guard_b, guard_a];
    store.commit_agent(finish).await.unwrap();
    for id in [&a, &b] {
        assert_eq!(store.active_activation(id).await.unwrap(), None);
    }
}

#[tokio::test]
async fn guarded_leaf_settlement_reads_one_activation_and_no_recursive_tree() {
    static ACTIVATIONS: AtomicI64 = AtomicI64::new(0);
    static TREES: AtomicI64 = AtomicI64::new(0);
    fn trace(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(statement, _) = event {
            if statement.sql().contains("WITH RECURSIVE subtree") {
                TREES.fetch_add(1, Ordering::Relaxed);
            } else if statement.sql().starts_with("SELECT")
                && statement
                    .expanded_sql()
                    .is_some_and(|sql| sql.contains("'aa:leaf'"))
            {
                ACTIVATIONS.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "leaf").await;
    let (start, settled, guard) = guarded_pair(&id, 0);
    store.commit_agent(commit(vec![start])).await.unwrap();
    let mut finish = commit(vec![settled]);
    finish.quiescent_descendants_of = Some(AgentQuiescenceGuard::activation(id.clone()));
    finish.required_active_activations.push(guard);
    store
        .with_writer(|db| {
            db.trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(trace))
                .unwrap();
            Ok(())
        })
        .await
        .unwrap();
    store.commit_agent(finish).await.unwrap();
    assert_eq!(
        (
            ACTIVATIONS.load(Ordering::Relaxed),
            TREES.load(Ordering::Relaxed)
        ),
        (1, 0)
    );
    assert_eq!(store.active_activation(&id).await.unwrap(), None);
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
    assert!(matches!(
        store.commit_agent(commit(vec![append(&id, 1)])).await,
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

#[cfg(any(unix, windows))]
fn child_lifetime(parent: &SessionId, child: SessionHeader) -> AtomicSessionAppend {
    let id = child.session_id().clone();
    let activation_id = ActivationId::new("activation-0").unwrap();
    let mut suffix = append(&id, 0);
    suffix.expected_fact_seq = 0;
    suffix.controls[0] = AgentControlRecord::new(
        1,
        1,
        AgentControlRecordBody::ActivationStarted {
            activation_id,
            parent_session_id: Some(parent.clone()),
            root_session_id: parent.clone(),
            path: child.agent_path().clone(),
        },
    )
    .unwrap();
    suffix.header = Some(child);
    suffix
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn plugin_owned_child_settles_without_a_kernel_completion() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let owner = test_header("plugin-owner");
    let parent = seed_session(&store, owner.session_id().as_str()).await;
    let child = test_child_header(&owner, "plugin-owned-child")
        .with_execution_owner(rsi_agent_session_protocol::ExecutionOwner::Plugin {
            session_id: parent.clone(),
            plugin: "@example/reviewer".into(),
            tool: None,
        })
        .unwrap();
    store
        .commit_agent(commit(vec![child_lifetime(&parent, child)]))
        .await
        .unwrap();
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn settlement_requires_the_child_completion_sink_during_append_and_replay() {
    use super::log_tamper::{load_raw_records, rewrite_raw_records};
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let owner = test_header("activation-owner");
    let parent = seed_session(&store, owner.session_id().as_str()).await;
    let child = test_child_header(&owner, "owned-child");
    let id = child.session_id().clone();
    let activation_id = ActivationId::new("activation-0").unwrap();
    let mut suffix = child_lifetime(&parent, child);
    let missing = AgentControlRecord::new(
        2,
        1,
        AgentControlRecordBody::ActivationWaitingForDescendants {
            activation_id: activation_id.clone(),
        },
    )
    .unwrap();
    suffix.controls[1] = AgentControlRecord::new(3, 1, suffix.controls[1].body().clone()).unwrap();
    suffix.controls.insert(1, missing.clone());
    assert!(matches!(
        store.commit_agent(commit(vec![suffix.clone()])).await,
        Err(StoreError::Corrupt(_))
    ));
    suffix.controls[1] = AgentControlRecord::new(
        2,
        1,
        AgentControlRecordBody::CompletionReserved {
            activation_id,
            parent_session_id: parent,
            maximum_bytes: 512,
        },
    )
    .unwrap();
    store.commit_agent(commit(vec![suffix])).await.unwrap();
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let (facts, mut controls) = load_raw_records(root.path(), &db, &id);
    controls[1].json = serde_json::to_string(&missing).unwrap();
    controls[1].encoded_bytes = u32::try_from(controls[1].json.len()).unwrap();
    rewrite_raw_records(root.path(), &db, &id, true, facts, controls);
    let source = format!("{}\x01c0000000000000002", id.as_str());
    assert_eq!(
        db.execute(
            "DELETE FROM reference_edges WHERE source_key = ?1",
            [source]
        )
        .unwrap(),
        1
    );
    drop(db);
    let error = SqliteStore::verify(root.path()).unwrap_err();
    assert!(
        matches!(&error, StoreError::Corrupt(message) if message.contains("reservation")),
        "{error}"
    );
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
                .read(state.view(), record.seq(), record.encoded_len())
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
