use super::log_tamper::{RawControlRow, load_raw_records, mutate_index, rewrite_raw_records};
use super::*;
use rsi_agent_testkit::assert_program_store_contract;

async fn program_contract(
    store: &dyn SessionStore,
) -> (SessionId, rsi_agent_session_protocol::ProgramRunId) {
    assert_program_store_contract(store, &test_header("template"), &test_fact(1)).await
}

#[tokio::test]
async fn program_records_share_memory_sqlite_bounds_and_survive_reopen() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (id, run) = program_contract(&store).await;
    let before = store.read_program_records(&id, &run).await.unwrap();
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
    let reopened = SqliteStore::open(root.path()).unwrap();
    assert_eq!(
        reopened.read_program_records(&id, &run).await.unwrap(),
        before
    );
}

#[tokio::test]
async fn history_correlates_one_active_id_per_session_snapshot() {
    static READS: AtomicI64 = AtomicI64::new(0);
    fn record(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(statement, _) = event
            && statement
                .sql()
                .contains("FROM store_records WHERE record_key = ")
            && !statement.sql().contains("'st:'")
        {
            READS.fetch_add(1, Ordering::Relaxed);
        }
    }
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    program_contract(&store).await;
    let session = SessionId::new("program-history-pages").unwrap();
    let seed = store
        .read_watermarks(&session)
        .await
        .unwrap()
        .durable_control_seq;
    trace_readers(&store, TraceEventCodes::SQLITE_TRACE_STMT, Some(record));
    let page = store
        .list_program_history(&session, seed, None, 16)
        .await
        .unwrap();
    trace_readers(&store, TraceEventCodes::empty(), None);
    assert_eq!(page.runs.len(), 6);
    assert_eq!(READS.load(Ordering::Relaxed), 1);
    {
        let slot = store.test_catalog().writer.lock().unwrap();
        mutate_index(slot.connection.as_ref().unwrap(), &session, |index| {
            index.program_runs.last_mut().unwrap().head.encoded_bytes += 1;
        });
    }
    assert!(matches!(
        store.list_program_history(&session, seed, None, 16).await,
        Err(StoreError::Corrupt(_))
    ));
    {
        let mut slot = store.test_catalog().writer.lock().unwrap();
        mutate_index(slot.connection.as_ref().unwrap(), &session, |index| {
            index.program_runs.last_mut().unwrap().head.encoded_bytes -= 1;
        });
        slot.connection
            .as_mut()
            .unwrap()
            .execute(
                "INSERT INTO store_records VALUES ('ap:program-history-pages', 'history-new')",
                [],
            )
            .unwrap();
    }
    assert!(matches!(
        store.list_program_history(&session, seed, None, 16).await,
        Err(StoreError::Corrupt(_))
    ));
    drop(store);
    assert!(SqliteStore::verify(root.path()).is_err());
}

#[tokio::test]
async fn program_index_corruption_is_rejected_before_selected_record_read() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (id, run) = program_contract(&store).await;
    let first = store
        .read_program_records(&id, &run)
        .await
        .unwrap()
        .unwrap()
        .head
        .first_control_seq;
    drop(store);
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    mutate_index(&connection, &id, |idx| {
        for seg in &mut idx.segments {
            if seg.first_control_seq <= first
                && first < seg.first_control_seq + seg.controls.len() as u64
            {
                let pos = (first - seg.first_control_seq) as usize;
                seg.controls[pos].1 += 1;
            }
        }
        if idx.tail.first_control_seq > 0
            && idx.tail.first_control_seq <= first
            && first < idx.tail.first_control_seq + idx.tail.controls.len() as u64
        {
            let pos = (first - idx.tail.first_control_seq) as usize;
            idx.tail.controls[pos].1 += 1;
        }
    });
    drop(connection);
    assert!(SqliteStore::verify(root.path()).is_err());
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(store.read_program_records(&id, &run).await.is_err());
}

#[tokio::test]
async fn program_notice_graph_rejects_canonical_control_corruption() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (id, _) = program_contract(&store).await;
    drop(store);
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let (facts, mut controls) = load_raw_records(root.path(), &connection, &id);
    let last = controls.last_mut().unwrap();
    let mut value: serde_json::Value = serde_json::from_str(&last.json).unwrap();
    value["message"]["source"]["source"]["run_id"] = serde_json::json!("missing-run");
    let notice: AgentControlRecord = serde_json::from_value(value).unwrap();
    last.json = serde_json::to_string(&notice).unwrap();
    last.encoded_bytes = last.json.len() as u32;
    rewrite_raw_records(root.path(), &connection, &id, true, facts, controls);
    drop(connection);
    let error = SqliteStore::verify(root.path()).unwrap_err().to_string();
    assert!(error.contains("Program graph"), "{error}");
    let reopened = SqliteStore::open(root.path()).unwrap();
    assert!(reopened.prepare_session(&id).await.is_err());
}

#[tokio::test]
async fn activation_counterpart_lookup_work_is_independent_of_control_history() {
    use rsi_agent_session_protocol::ProgramRunId;
    use rsi_agent_store_protocol::{ProgramGraphQuery, ProgramGraphRead};
    let mut decodes = Vec::new();
    for history in [1_u64, 500] {
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        let header = test_header("counterpart-history");
        let id = header.session_id().clone();
        store
            .append(AppendBatch {
                session_id: id.clone(),
                expected_seq: 0,
                header: Some(header),
                facts: vec![test_fact(1).into()],
            })
            .await
            .unwrap();
        let slot = store.test_catalog().writer.lock().unwrap();
        let connection = slot.connection.as_ref().unwrap();
        let (facts, _) = load_raw_records(root.path(), connection, &id);
        let mut controls = Vec::with_capacity(history as usize);
        let mut activation_map = BTreeMap::new();
        for seq in 1..=history {
            let act = format!("activation-{seq}");
            let record = AgentControlRecord::new(
                seq,
                1,
                AgentControlRecordBody::ProgramCompletionReserved {
                    activation_id: ActivationId::new(act.clone()).unwrap(),
                    run_id: ProgramRunId::new("run").unwrap(),
                    ordinal: 1,
                },
            )
            .unwrap();
            let json = serde_json::to_string(&record).unwrap();
            controls.push(RawControlRow {
                seq,
                fact_seq: 0,
                encoded_bytes: json.len() as u32,
                json,
            });
            activation_map.insert(act, vec![seq]);
        }
        rewrite_raw_records(root.path(), connection, &id, true, facts, controls);
        mutate_index(connection, &id, |idx| {
            idx.activation_controls = activation_map;
        });
        connection
            .execute(
                "UPDATE sessions SET meta_json = json_set(meta_json, '$.cs', ?1) WHERE session_id = ?2",
                params![history as i64, id.as_str()],
            )
            .unwrap();
        let activation = ActivationId::new(format!("activation-{history}")).unwrap();
        crate::session_log::ADMITTED_CONTROL_DECODES.set(0);
        assert_eq!(
            crate::program_graph::Graph {
                root: root.path(),
                connection,
            }
            .control(&id, ProgramGraphQuery::Sink(&activation))
            .unwrap()
            .seq(),
            history
        );
        decodes.push(crate::session_log::ADMITTED_CONTROL_DECODES.get());
    }
    eprintln!("activation counterpart controls=1/500 decodes={decodes:?}");
    assert_eq!(decodes, [1, 1]);
}

#[tokio::test]
async fn workflow_history_rejects_acceptance_projection_corruption() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (id, run) = program_contract(&store).await;
    drop(store);
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    mutate_index(&connection, &id, |idx| {
        let entry = idx
            .program_runs
            .iter_mut()
            .find(|r| r.head.run_id == run)
            .unwrap();
        entry.head.first_control_seq += 1;
    });
    drop(connection);
    assert!(SqliteStore::verify(root.path()).is_err());
    let reopened = SqliteStore::open(root.path()).unwrap();
    assert!(
        reopened
            .list_program_history(&id, 10000, None, 8)
            .await
            .is_err()
    );
}
