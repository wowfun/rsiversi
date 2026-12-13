use rsi_agent_session_protocol::{
    AgentPresetId, FrozenAgentSettings, SessionFact, SessionFactBody, SessionHeader, SessionId,
    TurnId, TurnOutcome,
};
use rsi_agent_store_protocol::{
    AppendBatch, MAXIMUM_STORE_FACT_PAGE_BYTES, SessionStore, StoreError,
};
use rsi_agent_testkit::{MemoryStore, assert_mechanical_store_contract};
use rsi_ai_protocol::ModelRef;
use rsi_sandbox::SandboxMode;

fn header() -> SessionHeader {
    SessionHeader::new_local(
        SessionId::new("memory-session").unwrap(),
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

fn fact(seq: u64) -> SessionFact {
    SessionFact::new(
        seq,
        seq,
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: TurnId::new(format!("turn-{seq}")).unwrap(),
            text: "text".into(),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
    )
    .unwrap()
}

#[tokio::test]
async fn generation_selection_and_active_domains_commit_together() {
    rsi_agent_testkit::assert_generation_store_contract(&MemoryStore::default(), header(), fact(1))
        .await;
}

fn model_delta(seq: u64, turn_id: &TurnId, text: String) -> SessionFact {
    SessionFact::new(
        seq,
        seq,
        SessionFactBody::ModelAttemptSettled {
            purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
            turn_id: turn_id.clone(),
            effect_id: rsi_agent_session_protocol::EffectId::new(format!("model-{seq}")).unwrap(),
            attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
                [
                    rsi_ai_protocol::LanguageEvent::ContentStarted {
                        index: 0,
                        content: rsi_ai_protocol::ContentStart::Text,
                    },
                    rsi_ai_protocol::LanguageEvent::ContentDelta {
                        index: 0,
                        delta: rsi_ai_protocol::ContentDelta::Text(text),
                    },
                    rsi_ai_protocol::LanguageEvent::ContentFinished { index: 0 },
                    rsi_ai_protocol::LanguageEvent::Finished {
                        reason: rsi_ai_protocol::FinishReason::Stop,
                        replay: None,
                    },
                ]
                .into_iter()
                .map(|event| (0, event)),
                true,
            )
            .unwrap(),
        },
    )
    .unwrap()
}

#[tokio::test]
async fn controls_retain_their_atomic_fact_cut_despite_clock_rollback() {
    rsi_agent_testkit::assert_control_fact_order(&MemoryStore::new(), header()).await;
}

#[tokio::test]
async fn memory_domains_preserve_atomic_revisions_receipts_and_history() {
    let accepted = fact(1);
    let event = model_delta(
        2,
        accepted.body().turn_id().expect("turn-owned fixture"),
        "event".into(),
    );
    rsi_agent_testkit::assert_domain_store_contract(&MemoryStore::new(), header(), accepted, event)
        .await;
}

#[tokio::test]
async fn late_commit_failure_restores_the_mailbox_and_allows_the_same_retry() {
    use rsi_agent_session_protocol::{
        AgentControlRecord, AgentControlRecordBody, AgentMessage, AgentMessageContent,
        AgentMessageSource, MessageDelivery, MessageId, MessageOptions, MessageTarget,
    };
    use rsi_agent_store_protocol::{AtomicAgentCommit, AtomicSessionAppend};

    let store = MemoryStore::new();
    let session = header().session_id().clone();
    let missing = SessionId::new("missing-root").unwrap();
    for seq in [1, 2] {
        let id = MessageId::new(format!("pending-{seq}")).unwrap();
        let accepted = AgentControlRecord::new(
            seq,
            seq,
            AgentControlRecordBody::MessageAccepted {
                message: AgentMessage {
                    message_id: id.clone(),
                    source: AgentMessageSource::Human { attribution: None },
                    content: vec![AgentMessageContent::Text {
                        text: "task".into(),
                    }],
                    options: MessageOptions::default(),
                },
                root_session_id: session.clone(),
                delivery: MessageDelivery::NextTurn,
                bound_turn_id: None,
                target: MessageTarget::NextTurn,
                wake_required: true,
            },
        )
        .unwrap();
        let mut commit = AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: session.clone(),
                expected_fact_seq: 0,
                expected_control_seq: seq - 1,
                header: (seq == 1).then(header),
                facts: Vec::new(),
                controls: vec![accepted],
            }],
            required_active_activations: Vec::new(),
            quiescent_descendants_of: Some(missing.clone().into()),
        };
        let result = store.commit_agent(commit.clone()).await;
        assert!(matches!(result, Err(StoreError::NotFound(_))));
        if seq == 1 {
            assert!(matches!(
                store.header(&session).await,
                Err(StoreError::NotFound(_))
            ));
        } else {
            assert!(!store.agent_message_exists(&session, &id).await.unwrap());
        }
        assert_eq!(
            store
                .list_ready_messages(&session, None, 3)
                .await
                .unwrap()
                .messages
                .len() as u64,
            seq - 1
        );
        commit.quiescent_descendants_of = None;
        store.commit_agent(commit).await.unwrap();
        assert!(store.agent_message_exists(&session, &id).await.unwrap());
        assert_eq!(
            store
                .list_ready_messages(&session, None, 3)
                .await
                .unwrap()
                .messages
                .len() as u64,
            seq
        );
    }
}

#[tokio::test]
async fn memory_store_is_compare_and_append_and_failure_injection_is_precommit() {
    let store = MemoryStore::new();
    let session = SessionId::new("memory-session").unwrap();
    store.fail_next_appends(1);
    assert!(matches!(
        store
            .append(AppendBatch {
                session_id: session.clone(),
                expected_seq: 0,
                header: Some(header()),
                facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
            })
            .await,
        Err(StoreError::Io(_))
    ));
    assert!(matches!(
        store.header(&session).await,
        Err(StoreError::NotFound(_))
    ));
    store
        .append(AppendBatch {
            session_id: session.clone(),
            expected_seq: 0,
            header: Some(header()),
            facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
        })
        .await
        .unwrap();
    assert_eq!(
        store
            .header(&session)
            .await
            .unwrap()
            .agent_preset_id()
            .as_str(),
        "test-agent"
    );
    assert_eq!(
        store
            .read_facts(
                &session,
                0,
                8,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
            )
            .await
            .unwrap()
            .facts,
        vec![fact(1)]
    );
}

#[tokio::test]
async fn memory_store_rejects_a_terminal_fact_for_an_unknown_turn_at_atomic_append() {
    let store = MemoryStore::new();
    let session = SessionId::new("memory-session").unwrap();
    let unknown = TurnId::new("unknown-turn").unwrap();

    let result = rsi_agent_testkit::append_history_fixture(
        &store,
        AppendBatch {
            session_id: session,
            expected_seq: 0,
            header: Some(header()),
            facts: (vec![
                SessionFact::new(
                    1,
                    1,
                    SessionFactBody::TurnTerminal {
                        turn_id: unknown,
                        outcome: TurnOutcome::Completed,
                        result: None,
                    },
                )
                .unwrap(),
            ])
            .into_iter()
            .map(Into::into)
            .collect(),
        },
    )
    .await;

    assert!(matches!(result, Err(StoreError::Corrupt(_))));
}

#[tokio::test]
async fn memory_store_fact_pages_stop_before_the_aggregate_byte_bound() {
    let store = MemoryStore::new();
    let session = SessionId::new("memory-session").unwrap();
    let turn = TurnId::new("turn-1").unwrap();
    store
        .append(AppendBatch {
            session_id: session.clone(),
            expected_seq: 0,
            header: Some(header()),
            facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
        })
        .await
        .unwrap();
    for seq in 2..=4 {
        store
            .append(AppendBatch {
                session_id: session.clone(),
                expected_seq: seq - 1,
                header: None,
                facts: (vec![model_delta(seq, &turn, "x".repeat(23 * 1024 * 1024))])
                    .into_iter()
                    .map(Into::into)
                    .collect(),
            })
            .await
            .unwrap();
    }

    let page = store
        .read_facts(
            &session,
            0,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(page.facts.len(), 3);
    assert!(!page.caught_up());
    assert!(
        page.facts
            .iter()
            .map(SessionFact::encoded_len)
            .sum::<usize>()
            <= MAXIMUM_STORE_FACT_PAGE_BYTES
    );
}

#[tokio::test]
async fn memory_store_passes_the_shared_mechanical_contract() {
    let turn = TurnId::new("turn-1").unwrap();
    Box::pin(assert_mechanical_store_contract(
        &MemoryStore::new(),
        header(),
        fact(1),
        SessionFact::new(
            2,
            2,
            SessionFactBody::CancelRequested {
                turn_id: turn.clone(),
                reason: Some("stop".into()),
            },
        )
        .unwrap(),
        SessionFact::new(
            3,
            3,
            SessionFactBody::TurnTerminal {
                turn_id: turn,
                outcome: TurnOutcome::Completed,
                result: None,
            },
        )
        .unwrap(),
    ))
    .await;
}

#[tokio::test]
async fn append_retry_and_atomic_staging_retain_the_same_immutable_fact_allocations() {
    use rsi_agent_store_protocol::{AtomicAgentCommit, AtomicSessionAppend};
    use std::sync::Arc;

    let store = MemoryStore::new();
    let accepted = Arc::new(fact(1));
    let payload = Arc::new(model_delta(
        2,
        accepted.body().turn_id().expect("turn-owned fixture"),
        "x".repeat(8 * 1024 * 1024),
    ));
    let payload_identity = Arc::downgrade(&payload);
    let batch = AppendBatch {
        session_id: header().session_id().clone(),
        expected_seq: 0,
        header: Some(header()),
        facts: vec![accepted, payload],
    };
    store.fail_next_appends(1);
    assert!(store.append(batch.clone()).await.is_err());
    assert_eq!(payload_identity.strong_count(), 1);
    store.append(batch).await.unwrap();
    assert_eq!(
        payload_identity.strong_count(),
        1,
        "the Store retains the submitted allocation"
    );

    let terminal = Arc::new(
        SessionFact::new(
            3,
            3,
            SessionFactBody::TurnTerminal {
                turn_id: TurnId::new("turn-1").unwrap(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
        )
        .unwrap(),
    );
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: header().session_id().clone(),
                expected_fact_seq: 2,
                expected_control_seq: 0,
                header: None,
                facts: vec![terminal],
                controls: vec![
                    rsi_agent_session_protocol::AgentControlRecord::new(
                        1,
                        3,
                        rsi_agent_session_protocol::AgentControlRecordBody::TurnBoundaryRecorded {
                            turn_id: TurnId::new("turn-1").unwrap(),
                            terminal_fact_seq: 3,
                        },
                    )
                    .unwrap(),
                ],
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    assert_eq!(
        payload_identity.strong_count(),
        1,
        "transaction staging shares retained history"
    );
    let page = store
        .read_facts(
            header().session_id(),
            1,
            1,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(
        page.facts[0].encoded_len(),
        payload_identity.upgrade().unwrap().encoded_len()
    );
    drop(store);
    assert!(payload_identity.upgrade().is_none());
}

#[tokio::test]
async fn inbox_pause_preserves_messages_and_gates_readiness_atomically() {
    let store = MemoryStore::new();
    rsi_agent_testkit::assert_inbox_pause_store_contract(&store, header()).await;
}

#[tokio::test]
async fn queue_store_atomic_order_and_receipt_contract() {
    let store = MemoryStore::new();
    rsi_agent_testkit::assert_queue_store_contract(&store, header()).await;
}

#[tokio::test]
async fn memory_activity_is_indexed_isolated_and_atomic() {
    let store = MemoryStore::new();
    rsi_agent_testkit::assert_activity_store_contract(&store, &header()).await;
}

#[tokio::test]
async fn memory_activity_membership_is_complete_at_64_65_and_1024_and_rejects_1025() {
    let store = MemoryStore::new();
    rsi_agent_testkit::assert_activity_membership_bounds(&store, &header()).await;
}

#[tokio::test]
async fn checkpoint_reads_share_backing_and_keep_independent_admission() {
    let store = MemoryStore::new();
    let header = header();
    let session = header.session_id().clone();
    let accepted = fact(1);
    store
        .append(AppendBatch {
            session_id: session.clone(),
            expected_seq: 0,
            header: Some(header.clone()),
            facts: vec![std::sync::Arc::new(accepted.clone())],
        })
        .await
        .unwrap();
    let bytes = rsi_api_protocol::ByteBudget::default()
        .copy(b"shared-checkpoint")
        .unwrap();
    let pointer = bytes.as_ptr();
    let length = bytes.len();
    store
        .write_context_checkpoint(rsi_agent_store_protocol::WriteContextCheckpoint {
            session_id: session.clone(),
            expected_durable_seq: 1,
            checkpoint: rsi_agent_store_protocol::StoredContextCheckpoint {
                header_fingerprint: header.fingerprint().to_owned(),
                through_seq: 1,

                bytes,
            },
        })
        .await
        .unwrap();
    let budget = rsi_api_protocol::ByteBudget::new(length * 2).unwrap();
    let first = store
        .read_context_checkpoint(&session, budget.clone().into())
        .await
        .unwrap()
        .unwrap();
    let second = store
        .read_context_checkpoint(&session, budget.clone().into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.bytes.as_ptr(), pointer);
    assert_eq!(second.bytes.as_ptr(), pointer);
    assert_eq!(budget.used(), length * 2);
    let slice = first.bytes.slice(0..1).unwrap();
    drop(first);
    drop(second);
    assert_eq!(budget.used(), length);
    drop(slice);
    assert_eq!(budget.used(), 0);
}
