use super::*;
use rsi_agent_session_protocol::{
    AgentMessageContent, AgentMessageSourceKind, MessageDelivery, MessageOptions,
};
use rusqlite::trace::{TraceEvent, TraceEventCodes};

async fn validation_mailbox() -> (tempfile::TempDir, SqliteStore, SessionId) {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("mailbox-validation");
    let id = header.session_id().clone();
    let mut controls = Vec::new();
    for (seq, name) in [(1, "pending"), (2, "discarded")] {
        controls.push(
            AgentControlRecord::new(
                seq,
                seq,
                AgentControlRecordBody::MessageAccepted {
                    message: AgentMessage {
                        message_id: MessageId::new(name).unwrap(),
                        source: AgentMessageSource::Human { attribution: None },
                        content: vec![AgentMessageContent::Text {
                            text: "input".repeat(200_000),
                        }],
                        options: MessageOptions::default(),
                    },
                    root_session_id: id.clone(),
                    delivery: MessageDelivery::NextTurn,
                    bound_turn_id: None,
                    target: MessageTarget::NextTurn,
                    wake_required: true,
                },
            )
            .unwrap(),
        );
    }
    controls.push(
        AgentControlRecord::new(
            3,
            3,
            AgentControlRecordBody::MessageDiscarded {
                message_id: MessageId::new("discarded").unwrap(),
                reason: MessageDiscardReason::Cancelled,
            },
        )
        .unwrap(),
    );
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: id.clone(),
                header: Some(header),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                facts: vec![],
                controls,
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    (root, store, id)
}

#[tokio::test]
async fn cold_mailbox_validation_does_not_reload_acceptance_bodies() {
    let (root, store, id) = validation_mailbox().await;
    let mut writer = store.inner.connections.writer.lock().unwrap();
    let writer = writer.as_mut().unwrap();
    crate::session_log::ADMITTED_CONTROL_DECODES.set(0);
    validation::validate_session(root.path(), writer, &id).unwrap();
    assert_eq!(
        crate::session_log::ADMITTED_CONTROL_DECODES.get(),
        0,
        "pending and settled index checks reuse the canonical acceptance already replayed"
    );
}

#[tokio::test]
async fn mailbox_index_check_rejects_each_changed_coordinate_and_state() {
    let (root, store, id) = validation_mailbox().await;
    let mut writer = store.inner.connections.writer.lock().unwrap();
    let writer = writer.as_mut().unwrap();
    let expected = validation::read_indexed_agent_message(
        root.path(),
        writer,
        &id,
        &MessageId::new("discarded").unwrap(),
    )
    .unwrap();
    let base_state = session_log::load_any_session_log_state(writer, &id).unwrap();
    validation::validate_indexed_message(root.path(), writer, &id, &base_state, &expected).unwrap();
    for case in 0..14_u8 {
        let mut mutated = base_state.clone();
        let settled = &mut mutated.index.settled_messages[0];
        match case {
            0 => settled.message_id = "different".into(),
            1 => settled.message_source = "application".into(),
            2 => settled.root_session_id = "foreign".into(),
            3 => settled.target = "next_step".into(),
            4 => settled.wake_required = false,
            5 => settled.accepted_control_seq = 3,
            6 => settled.delivery = "next_step".into(),
            7 => settled.bound_turn_id = Some("other-turn".into()),
            8 => settled.accepted_timestamp_ms = 9,
            9 => settled.queue_slot_id = "different".into(),
            10 => settled.queue_timestamp_ms = 9,
            11 => settled.queue_control_seq = 1,
            12 => settled.has_turn_options = true,
            _ => settled.settled_control_seq = 2,
        }
        assert!(
            matches!(
                validation::validate_indexed_message(
                    root.path(),
                    writer,
                    &id,
                    &mutated,
                    &expected
                ),
                Err(StoreError::Corrupt(_))
            ),
            "case {case}"
        );
    }
    let pending_expected = validation::read_indexed_agent_message(
        root.path(),
        writer,
        &id,
        &MessageId::new("pending").unwrap(),
    )
    .unwrap();
    writer
        .execute_batch("PRAGMA ignore_check_constraints = ON")
        .unwrap();
    for change in [
        "message_source = 'application'",
        "root_session_id = 'foreign'",
        "target = 'next_step'",
        "wake_required = 0",
        "accepted_control_seq = 3",
        "delivery = 'next_step'",
        "bound_turn_id = 'other-turn'",
        "accepted_timestamp_ms = 9",
        "queue_slot_id = 'different'",
        "queue_timestamp_ms = 9",
        "queue_control_seq = 2",
        "has_turn_options = 1",
    ] {
        let transaction = writer.transaction().unwrap();
        transaction
            .execute(
                &format!(
                    "UPDATE pending_messages SET {change} WHERE session_id = ?1 AND message_id = 'pending'"
                ),
                [id.as_str()],
            )
            .unwrap();
        assert!(
            matches!(
                validation::validate_indexed_message(
                    root.path(),
                    &transaction,
                    &id,
                    &base_state,
                    &pending_expected,
                ),
                Err(StoreError::Corrupt(_))
            ),
            "{change}"
        );
        transaction.rollback().unwrap();
    }
    let mut oversized = expected;
    oversized.encoded_message_bytes = MAXIMUM_STORE_MAILBOX_PAGE_BYTES + 1;
    assert!(matches!(
        validation::validate_indexed_message(root.path(), writer, &id, &base_state, &oversized),
        Err(StoreError::Corrupt(_))
    ));
}

async fn summary_mailbox() -> (tempfile::TempDir, SqliteStore, SessionId) {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("wait-summary");
    let id = header.session_id().clone();
    let acceptance = |seq, message_id: &str, source, delivery, target, text: String| {
        AgentControlRecord::new(
            seq,
            seq,
            AgentControlRecordBody::MessageAccepted {
                message: AgentMessage {
                    message_id: MessageId::new(message_id).unwrap(),
                    source,
                    content: vec![AgentMessageContent::Text { text }],
                    options: MessageOptions::default(),
                },
                root_session_id: id.clone(),
                delivery,
                bound_turn_id: None,
                target,
                wake_required: target == MessageTarget::NextTurn,
            },
        )
        .unwrap()
    };
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: id.clone(),
                header: Some(header),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                facts: vec![],
                controls: vec![
                    acceptance(
                        1,
                        "turn",
                        AgentMessageSource::Human { attribution: None },
                        MessageDelivery::NextTurn,
                        MessageTarget::NextTurn,
                        "queued turn".into(),
                    ),
                    acceptance(
                        2,
                        "z-first",
                        AgentMessageSource::Human { attribution: None },
                        MessageDelivery::NextStep,
                        MessageTarget::NextStep,
                        "x".repeat(1024 * 1024),
                    ),
                    acceptance(
                        3,
                        "a-second",
                        AgentMessageSource::Application { attribution: None },
                        MessageDelivery::NextStep,
                        MessageTarget::NextStep,
                        "later input".into(),
                    ),
                ],
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    (root, store, id)
}

#[tokio::test]
async fn summary_observes_pending_step_order_without_materializing_bodies() {
    static SELECTS: AtomicU64 = AtomicU64::new(0);
    static BODY_SELECTS: AtomicU64 = AtomicU64::new(0);
    let (root, store, id) = summary_mailbox().await;
    store.validate_session(&id).await.unwrap();
    for (_, connection) in store.inner.connections.readers.lock().unwrap().iter_mut() {
        connection
            .trace_v2(
                TraceEventCodes::SQLITE_TRACE_STMT,
                Some(|event: rusqlite::trace::TraceEvent<'_>| {
                    if let TraceEvent::Stmt(_, sql) = event
                        && sql.trim_start().starts_with("SELECT")
                    {
                        SELECTS.fetch_add(1, Ordering::Relaxed);
                        if ["session_index", "tail_frame", "header_json"]
                            .iter()
                            .any(|column| sql.contains(column))
                        {
                            BODY_SELECTS.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }),
            )
            .unwrap();
    }
    for _ in 0..3 {
        let summary = store.read_agent_mailbox_summary(&id).await.unwrap();
        assert_eq!(
            summary.first_pending_step_source,
            Some(AgentMessageSourceKind::Human)
        );
        assert_eq!(summary.pending_count, 3);
        assert_eq!(
            (summary.durable_fact_seq, summary.durable_control_seq),
            (0, 3)
        );
    }
    assert_eq!(
        SELECTS.load(Ordering::Relaxed),
        6,
        "source lookup stays in the existing summary query"
    );
    assert_eq!(BODY_SELECTS.load(Ordering::Relaxed), 0);
    for (_, connection) in store.inner.connections.readers.lock().unwrap().iter_mut() {
        connection
            .trace_v2(
                TraceEventCodes::empty(),
                None::<fn(rusqlite::trace::TraceEvent<'_>)>,
            )
            .unwrap();
    }
    for (seq, message_id, expected) in [
        (4, "z-first", Some(AgentMessageSourceKind::Application)),
        (5, "a-second", None),
    ] {
        store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: id.clone(),
                    header: None,
                    expected_fact_seq: 0,
                    expected_control_seq: seq - 1,
                    facts: vec![],
                    controls: vec![
                        AgentControlRecord::new(
                            seq,
                            seq,
                            AgentControlRecordBody::MessageDiscarded {
                                message_id: MessageId::new(message_id).unwrap(),
                                reason: MessageDiscardReason::Cancelled,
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
        let summary = store.read_agent_mailbox_summary(&id).await.unwrap();
        assert_eq!(summary.first_pending_step_source, expected);
        assert_eq!(summary.pending_count, usize::try_from(6 - seq).unwrap());
        assert_eq!(summary.durable_control_seq, seq);
    }
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
    let reopened = SqliteStore::open(root.path()).unwrap();
    let summary = reopened.read_agent_mailbox_summary(&id).await.unwrap();
    assert_eq!(summary.first_pending_step_source, None);
    assert_eq!(
        summary.pending_count, 1,
        "next-Turn input does not resume a waiting Tool"
    );
}
