use super::claim_admission::{accepted_append, claim_append};
use super::log_tamper::{load_raw_records, mutate_index, rewrite_raw_records};
use super::*;
use rsi_agent_session_protocol::{
    ActivationOutcome, AgentMessageContent, ContributionId, ForkPoint, ForkTurnSelection,
    HistoryOrigin, InputMessageSource, MessageAttribution, MessageOptions, StepOutcome,
    TurnOutcome,
};
use rsi_agent_store_protocol::{
    MAXIMUM_STORE_FACT_PAGE_BYTES, MaintenanceOperationId, PurgeRequest, PurgeTarget,
    StoreMaintenance,
};

fn commit(append: AtomicSessionAppend) -> AtomicAgentCommit {
    AtomicAgentCommit {
        sessions: vec![append],
        required_active_activations: vec![],
        quiescent_descendants_of: None,
    }
}

pub(super) async fn seed(store: &SqliteStore, together: bool) -> (SessionHeader, Vec<SessionFact>) {
    let header = test_header("claim-storage");
    let message = AgentMessage {
        message_id: MessageId::new("input").unwrap(),
        source: AgentMessageSource::Human {
            attribution: Some(MessageAttribution {
                id: "source-ownership".into(),
                source: serde_json::json!({"kind":"plugin:test", "nested":["保留",true]}),
            }),
        },
        content: vec![AgentMessageContent::Text {
            text: format!("ONE_COPY_BODY:{}", "字\n\"\\".repeat(4096)),
        }],
        options: MessageOptions::default(),
    };
    let mut acceptance = accepted_append(header.clone(), &message);
    let mut claim = claim_append(header.session_id(), &message, 3, true);
    claim.facts.push(Arc::new(
        SessionFact::new(
            4,
            2,
            SessionFactBody::InputMessageClaimed {
                turn_id: TurnId::new("turn").unwrap(),
                step_id: StepId::new("step").unwrap(),
                source: InputMessageSource::PluginContext {
                    contribution_id: ContributionId::new("fixture-context").unwrap(),
                    tool: None,
                },
                content: vec![AgentMessageContent::Text {
                    text: "inline context without mailbox acceptance".into(),
                }],
            },
        )
        .unwrap(),
    ));
    let expected = claim
        .facts
        .iter()
        .map(|fact| fact.as_ref().clone())
        .collect();
    if together {
        acceptance.facts = claim.facts;
        acceptance.controls.extend(claim.controls);
        store.commit_agent(commit(acceptance)).await.unwrap();
    } else {
        store.commit_agent(commit(acceptance)).await.unwrap();
        store.commit_agent(commit(claim)).await.unwrap();
    }
    (header, expected)
}

async fn check_reads(store: &SqliteStore, id: &SessionId, expected: &[SessionFact]) {
    let maximum = MAXIMUM_STORE_FACT_PAGE_BYTES;
    assert_eq!(
        store.read_facts(id, 0, 64, maximum).await.unwrap().facts,
        expected
    );
    assert_eq!(
        store
            .read_facts_before(id, 0, 64, maximum)
            .await
            .unwrap()
            .facts,
        expected
    );
    assert_eq!(
        store
            .read_turn_facts(id, &TurnId::new("turn").unwrap(), 0, 64, maximum)
            .await
            .unwrap()
            .facts,
        expected
    );
    assert_eq!(
        store
            .read_fact_window(id, 0, 64, maximum)
            .await
            .unwrap()
            .facts,
        expected
    );
    assert_eq!(
        store.read_fact_suffix(id, 64, maximum).await.unwrap().facts,
        expected
    );
    let bound = expected[2].encoded_len();
    assert_eq!(
        store.read_facts(id, 2, 64, bound).await.unwrap().facts,
        expected[2..3]
    );
    assert!(matches!(
        store.read_facts(id, 2, 64, bound - 1).await,
        Err(StoreError::ReadRequiresCapacity { minimum_bytes }) if minimum_bytes == bound
    ));
    store
        .inner
        .fact_materializations
        .store(0, Ordering::Relaxed);
    let window = store.read_fact_window(id, 2, 64, bound - 1).await.unwrap();
    assert_eq!(window.facts, expected[3..]);
    assert_eq!(window.omitted.len(), 1);
    assert_eq!(
        (window.omitted[0].seq, window.omitted[0].encoded_bytes),
        (3, bound)
    );
    assert_eq!(store.inner.fact_materializations.load(Ordering::Relaxed), 1);
    let suffix = store.read_fact_suffix(id, 64, bound - 1).await.unwrap();
    assert!(suffix.byte_limited);
    assert_eq!(suffix.facts, expected[3..]);
}

#[tokio::test]
async fn queued_claims_store_one_body_and_preserve_every_logical_reader() {
    for together in [false, true] {
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        let (header, expected) = seed(&store, together).await;
        let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        let (facts, controls) = load_raw_records(root.path(), &db, header.session_id());
        assert!(facts[2].json.len() < 512);
        assert!(!facts[2].json.contains("content") && !facts[2].json.contains("source"));
        assert_eq!(facts[2].acceptance, 1);
        assert_eq!(facts[2].logical_bytes as usize, expected[2].encoded_len());
        let length = controls[0].encoded_bytes as usize;
        let canonical = controls[0].json.clone();
        assert_eq!(canonical.matches("ONE_COPY_BODY:").count(), 1);
        let total_copies: usize = facts
            .iter()
            .map(|f| f.json.matches("ONE_COPY_BODY:").count())
            .sum::<usize>()
            + controls
                .iter()
                .map(|c| c.json.matches("ONE_COPY_BODY:").count())
                .sum::<usize>();
        assert_eq!(total_copies, 1);
        let sqlite_bytes: i64 = db
            .query_row(
                "SELECT length(session_index) + COALESCE(length(tail_frame), 0) FROM sessions WHERE session_id = ?1",
                [header.session_id().as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            (sqlite_bytes as usize) < length / 2,
            "compressed stream + index must stay compact: {sqlite_bytes} vs {length}"
        );
        let page = store
            .read_controls(header.session_id(), 0, 1, length)
            .await
            .unwrap();
        assert_eq!(serde_json::to_string(&page.records[0]).unwrap(), canonical);
        assert!(
            matches!(store.read_controls(header.session_id(), 0, 1, length - 1).await,
            Err(StoreError::ReadRequiresCapacity {minimum_bytes}) if minimum_bytes == length)
        );
        assert_eq!(facts[3].acceptance, 0);
        assert!(facts[3].json.contains("inline context"));
        drop(db);
        check_reads(&store, header.session_id(), &expected).await;
        let id = header.session_id().clone();
        let root_path = root.path().to_path_buf();
        let point = store
            .with_reader(move |db| session_log::read_fact_at(&root_path, db, &id, 3))
            .await
            .unwrap();
        assert_eq!(point, expected[2]);
        drop(store);
        SqliteStore::verify(root.path()).unwrap();
        SqliteStore::rebuild_reference_index(root.path()).unwrap();
        let reopened = SqliteStore::open(root.path()).unwrap();
        check_reads(&reopened, header.session_id(), &expected).await;
    }
}

async fn finish(store: &SqliteStore, header: &SessionHeader) -> PurgeRequest {
    let turn = TurnId::new("turn").unwrap();
    let step = SessionFact::new(
        5,
        3,
        SessionFactBody::StepEnded {
            turn_id: turn.clone(),
            step_id: StepId::new("step").unwrap(),
            outcome: StepOutcome::Completed,
        },
    )
    .unwrap();
    let terminal = SessionFact::new(
        6,
        3,
        SessionFactBody::TurnTerminal {
            turn_id: turn.clone(),
            outcome: TurnOutcome::Completed,
            result: None,
        },
    )
    .unwrap();
    store
        .commit_agent(commit(AtomicSessionAppend {
            session_id: header.session_id().clone(),
            header: None,
            expected_fact_seq: 4,
            expected_control_seq: 3,
            facts: vec![Arc::new(step), Arc::new(terminal)],
            controls: vec![
                AgentControlRecord::new(
                    4,
                    3,
                    AgentControlRecordBody::ActivationSettled {
                        activation_id: ActivationId::new("activation").unwrap(),
                        outcome: ActivationOutcome::Completed { result: None },
                    },
                )
                .unwrap(),
                AgentControlRecord::new(
                    5,
                    3,
                    AgentControlRecordBody::TurnBoundaryRecorded {
                        turn_id: turn,
                        terminal_fact_seq: 6,
                    },
                )
                .unwrap(),
            ],
        }))
        .await
        .unwrap();
    PurgeRequest {
        operation_id: MaintenanceOperationId::new("purge-claims").unwrap(),
        targets: vec![PurgeTarget {
            session_id: header.session_id().clone(),
            header_sha256: header.fingerprint().unwrap(),
            fact_seq: 6,
            control_seq: 5,
        }],
    }
}

#[tokio::test]
async fn normalized_claim_coverage_survives_purge_and_reopen() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (header, _) = seed(&store, true).await;
    let request = finish(&store, &header).await;
    store.begin_purge(request.clone()).await.unwrap().unwrap();
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(
        store
            .purge_batch(request.operation_id.as_str())
            .await
            .unwrap()
            .complete
    );
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
}

#[tokio::test]
async fn normalized_claim_preserves_selected_fork_history_after_reopen() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (header, expected) = seed(&store, true).await;
    finish(&store, &header).await;
    let point = ForkPoint::through(&TurnId::new("turn").unwrap());
    let boundary = store
        .resolve_fork_boundary(header.session_id(), &point, ForkTurnSelection::Last(1))
        .await
        .unwrap();
    let facts = store
        .read_facts(header.session_id(), 0, 64, MAXIMUM_STORE_FACT_PAGE_BYTES)
        .await
        .unwrap()
        .facts;
    assert_eq!(
        boundary.terminal_prefix_sha256,
        rsi_agent_session_protocol::fact_prefix_sha256(&facts).unwrap()
    );
    let child = header
        .forked_independent(
            SessionId::new("selected-fork").unwrap(),
            4,
            HistoryOrigin {
                parent_session_id: header.session_id().clone(),
                parent_header_fingerprint: header.fingerprint().unwrap(),
                point,
                resolved_after_seq: boundary.resolved_after_seq,
                resolved_terminal_seq: boundary.resolved_terminal_seq,
                terminal_prefix_sha256: boundary.terminal_prefix_sha256,
                resolved_terminal_control_seq: boundary.resolved_terminal_control_seq,
                requested_turns: ForkTurnSelection::Last(1),
                effective_turns: boundary.effective_turns,
            },
        )
        .unwrap();
    store
        .commit_agent(commit(AtomicSessionAppend {
            session_id: child.session_id().clone(),
            header: Some(child.clone()),
            expected_fact_seq: 0,
            expected_control_seq: 0,
            facts: vec![Arc::new(test_fact(1))],
            controls: vec![],
        }))
        .await
        .unwrap();
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    let child = store.header(child.session_id()).await.unwrap();
    let inherited = rsi_agent_store_protocol::capture_inherited_intervals(&store, &child)
        .await
        .unwrap();
    assert_eq!(inherited.len(), 1);
    let interval = &inherited[0];
    let origin = interval.source.history_origin().unwrap();
    let page = store
        .read_facts(
            &origin.parent_session_id,
            origin.resolved_after_seq,
            64,
            MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(page.facts, facts);
    assert_eq!(page.facts[2], expected[2]);
    assert_eq!(
        page.facts.last().unwrap().seq(),
        origin.resolved_terminal_seq
    );
}

#[tokio::test]
async fn normalized_claim_rejects_broken_references_and_false_byte_projections() {
    for case in 0..7_u8 {
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        let (header, _) = seed(&store, true).await;
        let id = header.session_id();
        drop(store);
        let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        let (mut facts, mut controls) = load_raw_records(root.path(), &db, id);
        match case {
            0 => {
                facts[2].acceptance = 2;
                rewrite_raw_records(root.path(), &db, id, true, facts, controls);
            }
            1 => {
                facts[2].logical_bytes -= 1;
                rewrite_raw_records(root.path(), &db, id, true, facts, controls);
            }
            2 => {
                let mut f3: serde_json::Value = serde_json::from_str(&facts[2].json).unwrap();
                f3["accepted_control_seq"] = serde_json::json!(2);
                facts[2].json = serde_json::to_string(&f3).unwrap();
                rewrite_raw_records(root.path(), &db, id, true, facts, controls);
            }
            3 => {
                controls.remove(0);
                rewrite_raw_records(root.path(), &db, id, true, facts, controls);
            }
            4 => {
                controls[0].json = "\0".repeat(controls[0].json.len());
                rewrite_raw_records(root.path(), &db, id, true, facts, controls);
            }
            5 => {
                rewrite_raw_records(root.path(), &db, id, true, facts, controls);
                mutate_index(&db, id, |idx| {
                    for seg in &mut idx.segments {
                        if seg.first_control_seq == 1 {
                            seg.raw_len += 1;
                        }
                    }
                });
            }
            _ => {
                let mut c1: serde_json::Value = serde_json::from_str(&controls[0].json).unwrap();
                c1["wake_required"] = serde_json::json!(false);
                controls[0].json = serde_json::to_string(&c1).unwrap();
                controls[0].encoded_bytes = controls[0].json.len() as u32;
                rewrite_raw_records(root.path(), &db, id, true, facts, controls);
            }
        }
        drop(db);
        assert!(
            matches!(
                SqliteStore::verify(root.path()),
                Err(StoreError::Corrupt(_))
            ),
            "case {case}"
        );
        let store = SqliteStore::open(root.path()).unwrap();
        let page = store
            .read_facts(id, 0, 64, MAXIMUM_STORE_FACT_PAGE_BYTES)
            .await;
        if case == 6 {
            // Routing is execution state; changing it does not change the claimed payload.
            assert_eq!(page.unwrap().facts.len(), 4);
            assert!(
                matches!(
                    store.prepare_session(id).await,
                    Err(StoreError::Corrupt(_))
                ),
                "prepared case {case}"
            );
        } else {
            assert!(matches!(page, Err(StoreError::Corrupt(_))), "case {case}");
        }
    }
}
