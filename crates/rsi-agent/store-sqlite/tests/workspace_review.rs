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

async fn append(
    store: &SqliteStore,
    header: &SessionHeader,
    expected: u64,
    values: Vec<Arc<SessionFact>>,
    bodies: Vec<AgentControlRecordBody>,
) {
    let controls = bodies
        .into_iter()
        .zip(expected + 1..)
        .map(|(body, seq)| AgentControlRecord::new(seq, seq, body).unwrap())
        .collect();
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: header.session_id().clone(),
                expected_fact_seq: expected,
                expected_control_seq: expected,
                header: (expected == 0).then(|| header.clone()),
                facts: values,
                controls,
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
}

async fn publish(store: &SqliteStore, header: &SessionHeader, turns: u64) {
    let prepared = store.put_cas(BUNDLE.into()).await.unwrap();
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
    let mut prior = AgentControlRecordBody::DomainStateCommitted { commit: baseline };
    for ordinal in 1..=turns {
        let mut facts = Vec::new();
        let turn_id = TurnId::new(format!("write-{ordinal}")).unwrap();
        facts.push(Arc::new(
            SessionFact::new(
                2 * ordinal - 1,
                2 * ordinal - 1,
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
        ));
        facts.push(Arc::new(
            SessionFact::new(
                2 * ordinal,
                2 * ordinal,
                SessionFactBody::TurnTerminal {
                    turn_id: turn_id.clone(),
                    outcome: TurnOutcome::Completed,
                    result: None,
                },
            )
            .unwrap(),
        ));
        let boundary = AgentControlRecordBody::TurnBoundaryRecorded {
            turn_id: turn_id.clone(),
            terminal_fact_seq: 2 * ordinal,
        };
        append(
            store,
            header,
            2 * (ordinal - 1),
            facts,
            vec![prior, boundary],
        )
        .await;
        let pointer = WorkspaceReviewRef {
            summary: DomainStateValue::new(serde_json::json!({"turn":turn_id})).unwrap(),
            sha256: prepared.sha256.clone(),
            byte_len: prepared.byte_len,
        };
        let commit = DomainStateCommit::new(
            Some(DomainRequestId::new(format!("review-{ordinal}")).unwrap()),
            DomainMutationSource::WorkspaceChangesRecorded { turn_id },
            vec![
                DomainStateUpdate::new(DomainRevision::new(ordinal), pointer.snapshot().unwrap())
                    .unwrap(),
            ],
        )
        .unwrap();
        prior = AgentControlRecordBody::DomainStateCommitted { commit };
    }
    append(store, header, 2 * turns, vec![], vec![prior]).await;
    drop(prepared);
}

#[tokio::test]
async fn review_versions_page_after_restart_without_opening_bundles() {
    #[derive(serde::Deserialize)]
    struct TestSummary {
        turn: TurnId,
    }
    use serde::Deserialize as _;

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("store");
    let header = source();
    let store = SqliteStore::open(&root).unwrap();
    publish(&store, &header, 200).await;
    drop(store);
    let store = SqliteStore::open(&root).unwrap();
    let mut at = None;
    let mut controls = Vec::new();
    loop {
        let rows = store
            .read_domain_versions(header.session_id(), WORKSPACE_REVIEW_DOMAIN, at, 33)
            .await
            .unwrap();
        let visible = rows.len().min(32);
        let page = &rows[..visible];
        for row in page {
            let seq = row.head.control_seq;
            controls.push(seq);
            let review = Option::<WorkspaceReviewRef<TestSummary>>::deserialize(
                row.snapshot.state().value(),
            )
            .unwrap();
            if let Some(review) = review {
                assert_eq!(review.summary.turn.as_str(), format!("write-{}", seq / 2));
                let mut refs = ReferenceCollector::default();
                review.check_references(Some(&mut refs)).unwrap();
                assert_eq!(&refs, row.snapshot.references());
            } else {
                assert_eq!(seq, 1);
            }
        }
        if rows.len() <= visible {
            break;
        }
        assert_eq!(rows.len(), 33);
        at = Some(page.last().unwrap().head.control_seq - 1);
    }
    assert_eq!(controls, (1..=401).rev().step_by(2).collect::<Vec<_>>());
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
    publish(&store, &header, 1).await;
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
