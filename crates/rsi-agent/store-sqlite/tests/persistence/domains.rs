use super::{facts, header};
use rsi_agent_session_protocol::{AgentControlRecord, AgentControlRecordBody, SessionId};
use rsi_agent_store_protocol::{
    AtomicAgentCommit, AtomicSessionAppend, MaintenanceOperationId, PurgeRequest, PurgeTarget,
    SessionStore as _, StoreError, StoreMaintenance as _,
};
use rsi_agent_store_sqlite::SqliteStore;
use rusqlite::Connection;
use std::path::Path;

async fn seed(root: &Path) {
    let store = SqliteStore::open(root).unwrap();
    seed_session(&store, "domains").await;
}

async fn seed_session(store: &SqliteStore, name: &str) {
    let [accepted, event, _] = facts();
    rsi_agent_testkit::assert_domain_store_contract(store, header(name), accepted, event).await;
}

#[tokio::test]
async fn sqlite_domains_preserve_atomic_revisions_receipts_and_history() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("store");
    seed(&root).await;
    SqliteStore::verify(&root).unwrap();
}

#[tokio::test]
async fn purging_one_session_preserves_matching_domain_keys_in_another() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("store");
    let store = SqliteStore::open(&root).unwrap();
    for name in ["retired", "retained"] {
        seed_session(&store, name).await;
    }
    let retired = header("retired");
    let retained = SessionId::new("retained").unwrap();
    let current = store
        .read_domain_states(&retained, None, None)
        .await
        .unwrap();
    let previous = store
        .read_domain_states(&retained, Some(1), None)
        .await
        .unwrap();
    let [_, _, terminal] = facts();
    let boundary = AgentControlRecord::new(
        3,
        terminal.timestamp_ms(),
        AgentControlRecordBody::TurnBoundaryRecorded {
            turn_id: terminal.body().turn_id().unwrap().clone(),
            terminal_fact_seq: terminal.seq(),
        },
    )
    .unwrap();
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: retired.session_id().clone(),
                expected_fact_seq: 2,
                expected_control_seq: 2,
                header: None,
                facts: vec![terminal.into()],
                controls: vec![boundary],
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    let operation_id = MaintenanceOperationId::new("purge-domains").unwrap();
    store
        .begin_purge(PurgeRequest {
            operation_id: operation_id.clone(),
            targets: vec![PurgeTarget {
                session_id: retired.session_id().clone(),
                header_sha256: retired.fingerprint().to_owned(),
                fact_seq: 3,
                control_seq: 3,
            }],
        })
        .await
        .unwrap()
        .unwrap();
    assert!(
        store
            .purge_batch(operation_id.as_str())
            .await
            .unwrap()
            .complete
    );
    drop(store);
    SqliteStore::verify(&root).unwrap();
    let reopened = SqliteStore::open(&root).unwrap();
    assert!(matches!(
        reopened.header(retired.session_id()).await,
        Err(StoreError::NotFound(_))
    ));
    assert_eq!(
        reopened
            .read_domain_states(&retained, None, None)
            .await
            .unwrap(),
        current
    );
    assert_eq!(
        reopened
            .read_domain_states(&retained, Some(1), None)
            .await
            .unwrap(),
        previous
    );
}

#[tokio::test]
async fn cold_domain_reads_and_offline_verify_reject_corrupted_canonical_indexes() {
    for case in 0..17_u8 {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("store");
        seed(&root).await;
        let connection = Connection::open(root.join("sessions.sqlite3")).unwrap();
        connection
            .pragma_update(None, "foreign_keys", false)
            .unwrap();
        match case {
            0 => {
                connection
                    .execute_batch(
                        "UPDATE store_records SET payload = json_set(payload, '$[4]', json_extract(payload, '$[4]') + 1) WHERE record_key = 'dh:domains' || char(1) || 'a'",
                    )
                    .unwrap();
            }
            1 => {
                connection
                    .execute_batch(
                        "UPDATE store_records SET payload = json_set(payload, '$[2]', 2) WHERE record_key = 'dh:domains' || char(1) || 'a'",
                    )
                    .unwrap();
            }
            2 => {
                connection
                    .execute_batch(
                        "UPDATE store_records SET payload = json_set(payload, '$[1]', 1) WHERE record_key = 'dh:domains' || char(1) || 'a'",
                    )
                    .unwrap();
            }
            3 => {
                connection
                    .execute_batch(
                        "UPDATE store_records SET payload = json_set(payload, '$[0]', 3) WHERE record_key = 'dh:domains' || char(1) || 'a'",
                    )
                    .unwrap();
            }
            4 => {
                connection
                    .execute_batch(
                        "DELETE FROM store_records WHERE record_key = 'dh:domains' || char(1) || 'a'",
                    )
                    .unwrap();
            }
            5 => super::log_tamper::mutate_index_json(&connection, "domains", |idx| {
                let v = &mut idx["domain_versions"]["a"][0];
                v["snapshot_bytes"] = serde_json::json!(v["snapshot_bytes"].as_u64().unwrap() + 1);
            }),
            6 => super::log_tamper::mutate_index_json(&connection, "domains", |idx| {
                idx["domain_versions"]["a"][0]["update_index"] = serde_json::json!(1);
            }),
            7 => super::log_tamper::mutate_index_json(&connection, "domains", |idx| {
                idx["domain_versions"]["a"]
                    .as_array_mut()
                    .unwrap()
                    .remove(0);
            }),
            8 => super::log_tamper::mutate_index_json(&connection, "domains", |idx| {
                for (_, req) in idx["domain_requests"].as_object_mut().unwrap().iter_mut() {
                    req["control_seq"] = serde_json::json!(1);
                }
            }),
            9 => super::log_tamper::mutate_index_json(&connection, "domains", |idx| {
                let map = idx["domain_requests"].as_object_mut().unwrap();
                let first_key = map.keys().next().unwrap().clone();
                let val = map.remove(&first_key).unwrap();
                map.insert("renamed".into(), val);
            }),
            10 => super::log_tamper::mutate_index_json(&connection, "domains", |idx| {
                idx.as_object_mut().unwrap().remove("domain_requests");
            }),
            11 => super::log_tamper::mutate_index_json(&connection, "domains", |idx| {
                idx["domain_requests"].as_object_mut().unwrap().insert(
                    "fabricated".into(),
                    serde_json::json!({"control_seq": 99, "control_bytes": 1}),
                );
            }),
            12 => super::log_tamper::mutate_index_json(&connection, "domains", |idx| {
                for (_, req) in idx["domain_requests"].as_object_mut().unwrap().iter_mut() {
                    req.as_object_mut().unwrap().remove("source_turn_id");
                }
            }),
            13 => super::log_tamper::mutate_index_json(&connection, "domains", |idx| {
                for (_, req) in idx["domain_requests"].as_object_mut().unwrap().iter_mut() {
                    req["control_bytes"] =
                        serde_json::json!(req["control_bytes"].as_u64().unwrap() + 1);
                }
            }),
            14 => {
                let (facts, mut controls) =
                    super::log_tamper::load_raw_records(&root, &connection, "domains");
                let mut c2: serde_json::Value = serde_json::from_str(&controls[1].json).unwrap();
                c2["commit"]["updates"][0]["snapshot"]["state"] = serde_json::json!("changed");
                controls[1].json = serde_json::to_string(&c2).unwrap();
                controls[1].encoded_bytes = controls[1].json.len() as u32;
                super::log_tamper::rewrite_raw_records(
                    &root,
                    &connection,
                    "domains",
                    true,
                    facts,
                    controls,
                );
            }
            15 => {
                let (facts, mut controls) =
                    super::log_tamper::load_raw_records(&root, &connection, "domains");
                let mut c2: serde_json::Value = serde_json::from_str(&controls[1].json).unwrap();
                c2["commit"]["fact_span"]["first_seq"] = serde_json::json!(1);
                controls[1].json = serde_json::to_string(&c2).unwrap();
                controls[1].encoded_bytes = controls[1].json.len() as u32;
                super::log_tamper::rewrite_raw_records(
                    &root,
                    &connection,
                    "domains",
                    true,
                    facts,
                    controls,
                );
            }
            _ => {
                connection
                    .execute_batch(
                        "UPDATE store_records SET record_key = 'dh:domains' || char(1) || printf('%0500000d', 1) WHERE record_key = 'dh:domains' || char(1) || 'a'",
                    )
                    .unwrap();
            }
        }
        drop(connection);
        let reopened = SqliteStore::open(&root).unwrap();
        assert!(
            matches!(
                reopened
                    .read_domain_states(&SessionId::new("domains").unwrap(), None, None)
                    .await,
                Err(StoreError::Corrupt(_))
            ),
            "cold read accepted case {case}"
        );
        drop(reopened);
        assert!(
            matches!(SqliteStore::verify(&root), Err(StoreError::Corrupt(_))),
            "offline verify accepted case {case}"
        );
    }
}
