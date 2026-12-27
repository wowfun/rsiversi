#![cfg(any(unix, windows))]
use rsi_agent_session_protocol::*;
use rsi_agent_store_protocol::{
    AtomicAgentCommit, AtomicSessionAppend, MaintenanceOperationId, PurgeRequest, PurgeTarget,
    SessionStore, StoreError, StoreMaintenance,
};
use rsi_agent_store_sqlite::SqliteStore;
use rsi_ai_protocol::ModelRef;
use rsi_sandbox::SandboxMode;
use std::sync::Arc;

const BUNDLE: &[u8] =
    b"[{\"path\":\"a\",\"previous_path\":null,\"added\":1,\"removed\":0},\"+saved\\n\"]\n";

fn source() -> SessionHeader {
    SessionHeader::new_local(
        SessionId::new("review").unwrap(),
        1,
        "/workspace",
        AgentPresetId::new("test-agent").unwrap(),
        FrozenAgentSettings::new(
            "default",
            "system",
            ModelRef::new("deployment", "model").unwrap(),
            SandboxMode::WorkspaceWrite,
            false,
        )
        .unwrap(),
    )
    .unwrap()
}

async fn publish(store: &SqliteStore, header: &SessionHeader) {
    let prepared = store.put_cas(BUNDLE.into()).await.unwrap();
    let turn_id = TurnId::new("write").unwrap();
    let pointer = WorkspaceReviewRef {
        summary: DomainStateValue::new(serde_json::json!({"turn":turn_id})).unwrap(),
        sha256: prepared.sha256.clone(),
        byte_len: prepared.byte_len,
    };
    let baseline = DomainStateCommit::new(
        None,
        DomainMutationSource::Generation {
            selection: GenerationSelection::new("b".repeat(64)).unwrap(),
            turn_id: None,
        },
        vec![DomainStateUpdate::initial(DomainSnapshot::new(
            DomainIdentity::WORKSPACE_REVIEW,
            DomainStateValue::new(serde_json::Value::Null).unwrap(),
        ))],
    )
    .unwrap();
    let change = DomainStateCommit::new(
        Some(DomainRequestId::new("review-write").unwrap()),
        DomainMutationSource::WorkspaceChangesRecorded {
            turn_id: turn_id.clone(),
        },
        vec![DomainStateUpdate::new(DomainRevision::new(1), pointer.snapshot().unwrap()).unwrap()],
    )
    .unwrap();
    let facts = vec![
        Arc::new(
            SessionFact::new(
                1,
                1,
                SessionFactBody::TurnAccepted {
                    turn_id: turn_id.clone(),
                    text: "write".into(),
                    model: None,
                    reasoning_effort: None,
                    sandbox: SandboxMode::WorkspaceWrite,
                    require_approval: false,
                },
            )
            .unwrap(),
        ),
        Arc::new(
            SessionFact::new(
                2,
                2,
                SessionFactBody::TurnTerminal {
                    turn_id: turn_id.clone(),
                    outcome: TurnOutcome::Completed,
                    result: None,
                },
            )
            .unwrap(),
        ),
    ];
    let controls = [
        AgentControlRecordBody::DomainStateCommitted { commit: baseline },
        AgentControlRecordBody::TurnBoundaryRecorded {
            turn_id,
            terminal_fact_seq: 2,
        },
    ]
    .into_iter()
    .zip(1..)
    .map(|(body, seq)| AgentControlRecord::new(seq, seq, body).unwrap())
    .collect();
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: header.session_id().clone(),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                header: Some(header.clone()),
                facts,
                controls,
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: header.session_id().clone(),
                expected_fact_seq: 2,
                expected_control_seq: 2,
                header: None,
                facts: vec![],
                controls: vec![
                    AgentControlRecord::new(
                        3,
                        3,
                        AgentControlRecordBody::DomainStateCommitted { commit: change },
                    )
                    .unwrap(),
                ],
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    drop(prepared);
}

#[tokio::test]
async fn review_crash_before_commit_then_gc_and_purge_with_reader() {
    const CHILD: &str = "RSI_TEST_REVIEW_STAGING_CHILD";
    if let Some(directory) = std::env::var_os(CHILD) {
        let store = SqliteStore::open(std::path::Path::new(&directory)).unwrap();
        let _staged = store.put_cas(BUNDLE.into()).await.unwrap();
        // Simulate losing the process before domain publication, skipping Drop.
        std::process::exit(76);
    }
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("store");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "review_crash_before_commit_then_gc_and_purge_with_reader",
        ])
        .env(CHILD, &root)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(76));
    let store = SqliteStore::open(&root).unwrap();
    let orphan = store.preview_cas_gc(1).await.unwrap().remove(0);
    assert!(
        store
            .collect_cas("collect-orphan", orphan.clone())
            .await
            .unwrap()
            .complete
    );
    let header = source();
    publish(&store, &header).await;
    drop(store);
    SqliteStore::verify(&root).unwrap();
    let store = SqliteStore::open(&root).unwrap();
    assert!(store.preview_cas_gc(1).await.unwrap().is_empty());
    let reader = store.retain_cas(&orphan.object).await.unwrap();
    let request = PurgeRequest {
        operation_id: MaintenanceOperationId::new("purge-review").unwrap(),
        targets: vec![PurgeTarget {
            session_id: header.session_id().clone(),
            header_sha256: header.fingerprint().to_owned(),
            fact_seq: 2,
            control_seq: 3,
        }],
    };
    let mut receipt = store.begin_purge(request.clone()).await.unwrap().unwrap();
    while !receipt.complete {
        receipt = store
            .purge_batch(request.operation_id.as_str())
            .await
            .unwrap();
    }
    let target = store.preview_cas_gc(1).await.unwrap().remove(0);
    assert!(target.generation > orphan.generation);
    assert!(matches!(
        store.collect_cas("collect-review", target.clone()).await,
        Err(StoreError::ReadCapacity)
    ));
    let bytes = store
        .read_cas(
            reader.reference(),
            rsi_api_protocol::ByteBudget::default().into(),
        )
        .await
        .unwrap();
    assert_eq!(bytes.as_ref(), BUNDLE);
    drop(reader);
    assert!(
        store
            .collect_cas("collect-review", target)
            .await
            .unwrap()
            .complete
    );
    drop(store);
    SqliteStore::verify(&root).unwrap();
}
