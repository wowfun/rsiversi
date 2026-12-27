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
    let mut writer = store.test_catalog().writer.lock().unwrap();
    let writer = writer.connection.as_mut().unwrap();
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
    let mut writer = store.test_catalog().writer.lock().unwrap();
    let writer = writer.connection.as_mut().unwrap();
    let expected = validation::read_indexed_agent_message(
        root.path(),
        writer,
        &id,
        &MessageId::new("discarded").unwrap(),
    )
    .unwrap();
    let base_state = session_log::load_any_session_log_state(writer, &id).unwrap();
    let check = |entry: &session_log::SettledMessageEntry, message: &StoreAgentMessage| {
        validation::validate_settled_message(
            entry,
            message,
            3,
            Some(MessageDiscardReason::Cancelled),
        )
    };
    check(&base_state.index.settled_messages[0], &expected).unwrap();
    let entry = &base_state.index.settled_messages[0];
    let json = serde_json::to_value(entry).unwrap();
    assert_eq!(
        json.as_object().unwrap().len(),
        4,
        "an ordinary discard keeps its id, acceptance, settlement and reason"
    );
    for case in 0..6_u8 {
        let mut settled = entry.clone();
        match case {
            0 => settled.message_id = "different".into(),
            1 => settled.target = Some(MessageTarget::NextStep),
            2 => settled.accepted_control_seq = 3,
            3 => settled.slot = Some(expected.queue_slot.clone()),
            4 => settled.discarded_reason = None,
            _ => settled.settled_control_seq = 2,
        }
        assert!(
            matches!(check(&settled, &expected), Err(StoreError::Corrupt(_))),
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
        "json_set(payload, '$.src', 'application')",
        "json_set(payload, '$.r', 'foreign')",
        "json_remove(payload, '$.rc', '$.rt')",
        "json_set(payload, '$.rt', 17)",
        "json_set(payload, '$.rc', 18)",
        "json_set(payload, '$.ac', 3)",
        "json_set(payload, '$.d', 'next_step')",
        "json_set(payload, '$.bt', 'other-turn')",
        "json_set(payload, '$.at', 9)",
        "json_set(payload, '$.slot', json_object('id', 'different', 'timestamp_ms', 1, 'control_seq', 1))",
        "json_set(payload, '$.slot', json_object('id', 'pending', 'timestamp_ms', 9, 'control_seq', 1))",
        "json_set(payload, '$.slot', json_object('id', 'pending', 'timestamp_ms', 1, 'control_seq', 2))",
        "json_set(payload, '$.cmd', 'unexpected')",
        "json_set(payload, '$.o', json('true'))",
    ] {
        let transaction = writer.transaction().unwrap();
        transaction
            .execute(
                &format!("UPDATE store_records SET payload = {change} WHERE record_key = ?1"),
                [format!("pm:{}\x01pending", id.as_str())],
            )
            .unwrap();
        assert!(
            matches!(
                validation::validate_pending_message(&transaction, &id, &pending_expected, None),
                Err(StoreError::Corrupt(_))
            ),
            "{change}"
        );
        transaction.rollback().unwrap();
    }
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
async fn inbox_controls_use_one_statement_unless_pending_ids_need_a_snapshot() {
    static STATEMENTS: AtomicU64 = AtomicU64::new(0);
    fn count(_: TraceEvent<'_>) {
        STATEMENTS.fetch_add(1, Ordering::Relaxed);
    }
    let (_root, store, id) = summary_mailbox().await;
    store.validate_session(&id).await.unwrap();
    trace_readers(&store, TraceEventCodes::SQLITE_TRACE_PROFILE, Some(count));
    let state = store.read_inbox_control_state(&id, false).await.unwrap();
    assert!(state.has_waking_message);
    assert!(state.pending_message_ids.is_empty());
    assert_eq!((state.durable_fact_seq, state.durable_control_seq), (0, 3));
    assert_eq!(STATEMENTS.swap(0, Ordering::Relaxed), 1);

    let mut all = store.read_inbox_control_state(&id, true).await.unwrap();
    assert_eq!(STATEMENTS.swap(0, Ordering::Relaxed), 4);
    assert_eq!(
        std::mem::take(&mut all.pending_message_ids),
        ["turn", "z-first", "a-second"].map(|s| MessageId::new(s).unwrap())
    );
    assert_eq!(all, state);
}

#[tokio::test]
async fn summary_observes_pending_step_order_without_materializing_bodies() {
    static SELECTS: AtomicU64 = AtomicU64::new(0);
    static BODY_SELECTS: AtomicU64 = AtomicU64::new(0);
    let (root, store, id) = summary_mailbox().await;
    store.validate_session(&id).await.unwrap();
    for (_, connection) in store.test_catalog().readers.lock().unwrap().iter_mut() {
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
    for (_, connection) in store.test_catalog().readers.lock().unwrap().iter_mut() {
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

#[tokio::test]
async fn slot_reads_use_the_selected_pending_or_settled_row_once() {
    static READS: AtomicU64 = AtomicU64::new(0);
    fn count(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(statement, _) = event {
            let sql = statement.sql();
            if sql.contains("FROM store_records") && !sql.contains("FROM sessions") {
                READS.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    let (_root, store, id) = validation_mailbox().await;
    let slot = |name| rsi_agent_session_protocol::QueueSlotId::new(name).unwrap();
    store.read_queue_slot(&id, &slot("missing")).await.unwrap();
    trace_readers(&store, TraceEventCodes::SQLITE_TRACE_STMT, Some(count));
    let mut reads = Vec::new();
    for name in ["pending", "discarded"] {
        let entry = store
            .read_queue_slot(&id, &slot(name))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(entry.message.message_id.as_str(), name);
        assert_eq!(entry.queue_slot.id, slot(name));
        assert_eq!(
            matches!(entry.state, StoreAgentMessageState::Pending),
            name == "pending"
        );
        reads.push(READS.swap(0, Ordering::Relaxed));
    }
    assert_eq!(reads, [1, 1]);
}

#[tokio::test]
async fn slot_lookup_crosses_fact_only_pages_and_skips_older_settlements() {
    use crate::session_index_pages::{
        SessionIndexPage, encode_index_page, latest_settled_for_slot,
    };

    let (_root, store, id) = validation_mailbox().await;
    let mut writer = store.test_catalog().writer.lock().unwrap();
    let db = writer.connection.as_mut().unwrap();
    let mut index = session_log::load_live_session_log_state(db, &id)
        .unwrap()
        .index;
    let mut page = SessionIndexPage {
        settled_messages: std::mem::take(&mut index.settled_messages),
        ..Default::default()
    };
    for bounds in [(0, 0, 1, 3), (1, 1, 0, 0)] {
        db.execute(
            "INSERT INTO session_index_pages VALUES (?1, ?2, ?3)",
            params![
                id.as_str(),
                i64::try_from(index.page_count).unwrap(),
                encode_index_page(bounds, &page).unwrap()
            ],
        )
        .unwrap();
        index.page_count += 1;
        index.page_bounds.push(bounds);
        page.settled_messages.clear();
    }
    index.base_control_seq = 3;
    let latest = |after| latest_settled_for_slot(db, &id, &index, "discarded", after).unwrap();
    assert_eq!(latest(0).unwrap().accepted_control_seq, 2);
    assert!(latest(2).is_none());
    assert!(latest(3).is_none());
}

#[tokio::test]
async fn mailbox_reads_use_one_session_cut_and_skip_unrequested_payloads() {
    use rsi_agent_store_protocol::{MailboxRead, MailboxSelection};
    static HEADS: AtomicU64 = AtomicU64::new(0);
    static LOGS: AtomicU64 = AtomicU64::new(0);
    static PENDING: AtomicU64 = AtomicU64::new(0);
    fn count(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(statement, _) = event {
            let sql = statement.sql();
            if sql.contains("FROM sessions") {
                HEADS.fetch_add(1, Ordering::Relaxed);
            }
            if sql.contains("log_blob") {
                LOGS.fetch_add(1, Ordering::Relaxed);
            }
            if sql.contains("FROM store_records") && !sql.contains("FROM sessions") {
                PENDING.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    let counts = || {
        [
            HEADS.swap(0, Ordering::Relaxed),
            LOGS.swap(0, Ordering::Relaxed),
            PENDING.swap(0, Ordering::Relaxed),
        ]
    };
    let (_root, store, id) = summary_mailbox().await;
    store.read_agent_mailbox_summary(&id).await.unwrap();
    trace_readers(&store, TraceEventCodes::SQLITE_TRACE_STMT, Some(count));
    let step = store
        .read_mailbox_selection(&id, MailboxSelection::Step)
        .await
        .unwrap();
    assert!(step.has_ordinary_pending_turn);
    assert_eq!(step.pending.len(), 2);
    assert_eq!(step.durable_control_seq, 3);
    let step_queries = counts();
    let wanted = MessageId::new("z-first").unwrap();
    let mailbox = store
        .read_agent_mailbox(&id, MailboxRead::WithMessage(wanted.clone()))
        .await
        .unwrap();
    assert_eq!(mailbox.pending_count, 3);
    assert_eq!(mailbox.selected.as_ref(), Some(&mailbox.pending[1]));
    let page_queries = counts();
    let exact = store
        .read_mailbox_selection(&id, MailboxSelection::Exact(wanted))
        .await
        .unwrap();
    assert_eq!(exact.selected, mailbox.selected);
    assert_eq!(exact.durable_control_seq, mailbox.durable_control_seq);
    assert_eq!(
        [step_queries, page_queries, counts()],
        [[1, 0, 1], [1, 1, 1], [1, 1, 1]]
    );
}

#[tokio::test]
async fn message_exists_during_concurrent_settlement() {
    use std::sync::mpsc;
    use std::time::Duration;
    use tokio::sync::Notify;

    static GATE: std::sync::Mutex<Option<(Arc<Notify>, mpsc::Receiver<()>)>> =
        std::sync::Mutex::new(None);
    fn before_pending_read(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(statement, _) = event
            && statement
                .sql()
                .contains("SELECT EXISTS(SELECT 1 FROM store_records WHERE record_key")
            && let Some((entered, release)) = GATE.lock().unwrap().take()
        {
            entered.notify_one();
            release.recv_timeout(Duration::from_secs(10)).unwrap();
        }
    }

    let (_root, store, id) = summary_mailbox().await;
    let message = MessageId::new("turn").unwrap();
    assert!(store.agent_message_exists(&id, &message).await.unwrap());
    let entered = Arc::new(Notify::new());
    let (release, waiter) = mpsc::channel();
    *GATE.lock().unwrap() = Some((entered.clone(), waiter));
    trace_readers(
        &store,
        TraceEventCodes::SQLITE_TRACE_STMT,
        Some(before_pending_read),
    );
    let settle = async {
        tokio::time::timeout(Duration::from_secs(5), entered.notified())
            .await
            .unwrap();
        let discard = AgentControlRecord::new(
            4,
            4,
            AgentControlRecordBody::MessageDiscarded {
                message_id: message.clone(),
                reason: MessageDiscardReason::Cancelled,
            },
        )
        .unwrap();
        let commit = settlement::commit(vec![AtomicSessionAppend {
            session_id: id.clone(),
            header: None,
            expected_fact_seq: 0,
            expected_control_seq: 3,
            facts: vec![],
            controls: vec![discard],
        }]);
        store.commit_agent(commit).await.unwrap();
        release.send(()).unwrap();
    };
    let (exists, ()) = tokio::join!(store.agent_message_exists(&id, &message), settle);
    assert!(
        exists.unwrap(),
        "the message exists both before and after settlement"
    );
    assert!(store.agent_message_exists(&id, &message).await.unwrap());
}

#[tokio::test]
async fn queue_replay_rejects_a_replaced_discard_even_with_matching_index() {
    use super::log_tamper::{load_raw_records, mutate_index, rewrite_raw_records};

    let (root, store, id) = validation_mailbox().await;
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let (facts, mut controls) = load_raw_records(root.path(), &db, &id);
    let discard = &mut controls[2];
    assert!(discard.json.contains("cancelled"));
    discard.json = discard.json.replace("cancelled", "replaced");
    discard.encoded_bytes = u32::try_from(discard.json.len()).unwrap();
    rewrite_raw_records(root.path(), &db, &id, true, facts, controls);
    mutate_index(&db, &id, |index| {
        index.settled_messages[0].discarded_reason = Some(MessageDiscardReason::Replaced);
    });
    drop(db);
    let result = SqliteStore::verify(root.path());
    assert!(
        matches!(result, Err(StoreError::Corrupt(_))),
        "standalone replacement: {result:?}"
    );
}

async fn edit_and_withdraw(
    store: &SqliteStore,
    id: &SessionId,
    mut controls: Vec<AgentControlRecordBody>,
) {
    static READS: AtomicU64 = AtomicU64::new(0);
    let withdrawal = controls.split_off(3);
    let commit = |seq, controls: Vec<AgentControlRecordBody>| {
        settlement::commit(vec![AtomicSessionAppend {
            session_id: id.clone(),
            header: None,
            expected_fact_seq: 0,
            expected_control_seq: seq,
            facts: vec![],
            controls: (seq + 1..)
                .zip(controls)
                .map(|(seq, body)| AgentControlRecord::new(seq, seq, body).unwrap())
                .collect(),
        }])
    };
    store.validate_session(id).await.unwrap();
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_mut()
        .unwrap()
        .trace_v2(
            TraceEventCodes::SQLITE_TRACE_STMT,
            Some(|event: TraceEvent<'_>| {
                if let TraceEvent::Stmt(statement, _) = event
                    && statement.sql().starts_with("SELECT")
                    && statement.sql().contains("WHERE record_key = ?1")
                    && statement
                        .expanded_sql()
                        .is_some_and(|sql| sql.contains("'pm:"))
                {
                    READS.fetch_add(1, Ordering::Relaxed);
                }
            }),
        )
        .unwrap();
    let counts = || {
        (
            READS.swap(0, Ordering::Relaxed),
            store
                .inner
                .admitted_control_decodes
                .swap(0, Ordering::Relaxed),
        )
    };
    counts();
    store.commit_agent(commit(3, controls)).await.unwrap();
    let edit_counts = counts();
    let mut wrong = withdrawal.clone();
    let AgentControlRecordBody::QueueMutationRecorded { receipt } = &mut wrong[1] else {
        unreachable!()
    };
    receipt.slot_id = rsi_agent_session_protocol::QueueSlotId::new("wrong").unwrap();
    assert!(matches!(
        store.commit_agent(commit(6, wrong)).await,
        Err(StoreError::Corrupt(_))
    ));
    let refused_counts = counts();
    store.commit_agent(commit(6, withdrawal)).await.unwrap();
    assert_eq!(
        (edit_counts, refused_counts, counts()),
        ((1, 1), (1, 0), (1, 0))
    );
}

#[tokio::test]
async fn queue_replay_edit_and_withdrawal_use_only_the_canonical_stream() {
    use super::log_tamper::{load_raw_records, rewrite_raw_records};
    use rsi_agent_session_protocol::{
        QueueMutationOutcome, QueueMutationReceipt, QueueOperationId, QueueSlot,
    };
    let (root, store, id) = summary_mailbox().await;
    let initial = MessageId::new("turn").unwrap();
    let edited = MessageId::new("edited").unwrap();
    let slot = QueueSlot::initial(&initial, 1, 1);
    let receipt =
        |name, seq, expected: &MessageId, outcome| AgentControlRecordBody::QueueMutationRecorded {
            receipt: QueueMutationReceipt {
                operation_id: QueueOperationId::new(name).unwrap(),
                request_fingerprint: "a".repeat(64),
                slot_id: slot.id.clone(),
                expected_message_id: expected.clone(),
                control_seq: seq,
                outcome,
            },
        };
    let controls = vec![
        AgentControlRecordBody::MessageSuccessor {
            predecessor_id: initial.clone(),
            successor_id: edited.clone(),
            slot: slot.clone(),
        },
        AgentControlRecordBody::MessageAccepted {
            message: AgentMessage {
                message_id: edited.clone(),
                source: AgentMessageSource::Human { attribution: None },
                content: vec![AgentMessageContent::Text {
                    text: "new text".into(),
                }],
                options: MessageOptions::default(),
            },
            delivery: MessageDelivery::NextTurn,
            bound_turn_id: None,
            root_session_id: id.clone(),
            target: MessageTarget::NextTurn,
            wake_required: true,
        },
        receipt(
            "edit",
            6,
            &initial,
            QueueMutationOutcome::Replaced {
                message_id: edited.clone(),
                accepted_control_seq: 5,
            },
        ),
        AgentControlRecordBody::MessageDiscarded {
            message_id: edited.clone(),
            reason: MessageDiscardReason::Cancelled,
        },
        receipt("withdraw", 8, &edited, QueueMutationOutcome::Withdrawn),
    ];
    edit_and_withdraw(&store, &id, controls).await;
    drop(store);
    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    crate::session_log::ADMITTED_CONTROL_DECODES.set(0);
    validation::validate_session(root.path(), &db, &id).unwrap();
    let rereads = crate::session_log::ADMITTED_CONTROL_DECODES.get();
    assert_eq!(rereads, 0, "a queue edit or withdrawal reread a control");
    let message = validation::read_indexed_agent_message(root.path(), &db, &id, &edited).unwrap();
    assert_eq!(message.queue_slot, slot);
    assert_eq!(
        (message.accepted_control_seq, message.accepted_timestamp_ms),
        (5, 5)
    );
    assert_eq!(
        message.state,
        StoreAgentMessageState::Discarded {
            reason: MessageDiscardReason::Cancelled,
            control_seq: 7,
        }
    );
    let (facts, mut controls) = load_raw_records(root.path(), &db, &id);
    let withdrawal = controls.last_mut().unwrap();
    assert!(withdrawal.json.contains("\"turn\""));
    withdrawal.json = withdrawal.json.replace("\"turn\"", "\"gone\"");
    rewrite_raw_records(root.path(), &db, &id, true, facts, controls);
    drop(db);
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn promotion_reads_the_projection_once_without_loading_the_acceptance() {
    static READS: AtomicU64 = AtomicU64::new(0);
    let (root, store, id) = summary_mailbox().await;
    let message_id = MessageId::new("completion").unwrap();
    let append = |control: AgentControlRecord| {
        settlement::commit(vec![AtomicSessionAppend {
            session_id: id.clone(),
            header: None,
            expected_fact_seq: 0,
            expected_control_seq: control.seq() - 1,
            facts: vec![],
            controls: vec![control],
        }])
    };
    let accepted = AgentControlRecordBody::MessageAccepted {
        message: AgentMessage {
            message_id: message_id.clone(),
            source: AgentMessageSource::Completion {
                child_session_id: SessionId::new("child").unwrap(),
                activation_id: ActivationId::new("child-run").unwrap(),
                outcome: rsi_agent_session_protocol::ActivationOutcome::Completed { result: None },
            },
            content: vec![AgentMessageContent::Text {
                text: "done".into(),
            }],
            options: MessageOptions::default(),
        },
        root_session_id: id.clone(),
        delivery: MessageDelivery::NextStep,
        bound_turn_id: None,
        target: MessageTarget::NextStep,
        wake_required: false,
    };
    store
        .commit_agent(append(AgentControlRecord::new(4, 7, accepted).unwrap()))
        .await
        .unwrap();
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_mut()
        .unwrap()
        .trace_v2(
            TraceEventCodes::SQLITE_TRACE_STMT,
            Some(|event: TraceEvent<'_>| {
                if let TraceEvent::Stmt(statement, _) = event
                    && statement.sql().starts_with("SELECT")
                    && statement
                        .expanded_sql()
                        .is_some_and(|sql| sql.contains("'pm:"))
                {
                    READS.fetch_add(1, Ordering::Relaxed);
                }
            }),
        )
        .unwrap();
    store
        .inner
        .admitted_control_decodes
        .store(0, Ordering::Relaxed);
    let promoted = AgentControlRecordBody::MessagePromoted {
        message_id: message_id.clone(),
    };
    store
        .commit_agent(append(AgentControlRecord::new(5, 9, promoted).unwrap()))
        .await
        .unwrap();
    assert_eq!(
        (
            READS.load(Ordering::Relaxed),
            store.inner.admitted_control_decodes.load(Ordering::Relaxed)
        ),
        (1, 0)
    );
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    store.validate_session(&id).await.unwrap();
    let page = store.list_ready_messages(&id, None, 2).await.unwrap();
    let ready = &page.messages[1];
    assert_eq!(ready.message_id, message_id);
    assert_eq!((ready.timestamp_ms, ready.control_seq), (9, 5));
}

#[tokio::test]
async fn new_acceptance_does_not_load_the_previous_batch() {
    let (_root, store, id) = summary_mailbox().await;
    let message_id = MessageId::new("next-batch").unwrap();
    let acceptance = AgentControlRecord::new(
        4,
        8,
        AgentControlRecordBody::MessageAccepted {
            message: AgentMessage {
                message_id: message_id.clone(),
                source: AgentMessageSource::Human { attribution: None },
                content: vec![AgentMessageContent::Text {
                    text: "later".into(),
                }],
                options: MessageOptions::default(),
            },
            delivery: MessageDelivery::NextTurn,
            bound_turn_id: None,
            root_session_id: id.clone(),
            target: MessageTarget::NextTurn,
            wake_required: true,
        },
    )
    .unwrap();
    store
        .inner
        .admitted_control_decodes
        .store(0, Ordering::Relaxed);
    store
        .commit_agent(settlement::commit(vec![AtomicSessionAppend {
            session_id: id.clone(),
            header: None,
            expected_fact_seq: 0,
            expected_control_seq: 3,
            facts: vec![],
            controls: vec![acceptance],
        }]))
        .await
        .unwrap();
    assert_eq!(
        store.inner.admitted_control_decodes.load(Ordering::Relaxed),
        0
    );
    let message = store
        .read_agent_message(&id, &message_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        message.queue_slot,
        rsi_agent_session_protocol::QueueSlot::initial(&message_id, 8, 4)
    );
}

#[tokio::test]
async fn settled_messages_keep_unique_identities_and_canonical_order() {
    use super::log_tamper::{load_raw_records, mutate_index, rewrite_raw_records};
    for duplicate in [false, true] {
        let (root, store, id) = validation_mailbox().await;
        let message_id = MessageId::new("displaced").unwrap();
        let accepted = AgentControlRecordBody::MessageAccepted {
            message: AgentMessage {
                message_id: message_id.clone(),
                source: AgentMessageSource::Human { attribution: None },
                content: vec![AgentMessageContent::Text { text: "new".into() }],
                options: MessageOptions::default(),
            },
            delivery: MessageDelivery::NextTurn,
            bound_turn_id: None,
            root_session_id: id.clone(),
            target: MessageTarget::NextTurn,
            wake_required: true,
        };
        let discarded = AgentControlRecordBody::MessageDiscarded {
            message_id,
            reason: MessageDiscardReason::Cancelled,
        };
        store
            .commit_agent(settlement::commit(vec![AtomicSessionAppend {
                session_id: id.clone(),
                header: None,
                expected_fact_seq: 0,
                expected_control_seq: 3,
                facts: vec![],
                controls: vec![
                    AgentControlRecord::new(4, 4, accepted).unwrap(),
                    AgentControlRecord::new(5, 5, discarded).unwrap(),
                ],
            }]))
            .await
            .unwrap();
        drop(store);
        SqliteStore::verify(root.path()).unwrap();
        let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        if duplicate {
            let (facts, mut controls) = load_raw_records(root.path(), &db, &id);
            for row in &mut controls[3..] {
                assert!(row.json.contains("displaced"));
                row.json = row.json.replace("displaced", "discarded");
            }
            rewrite_raw_records(root.path(), &db, &id, true, facts, controls);
            mutate_index(&db, &id, |index| {
                index.settled_messages[1].message_id = "discarded".into();
            });
        } else {
            mutate_index(&db, &id, |index| index.settled_messages.swap(0, 1));
        }
        drop(db);
        let result = SqliteStore::verify(root.path());
        assert!(
            matches!(result, Err(StoreError::Corrupt(_))),
            "duplicate={duplicate}: {result:?}"
        );
    }
}

#[tokio::test]
async fn command_wake_preserves_full_request_identity_across_reopen() {
    use rsi_agent_session_protocol::{
        CommandArguments, CommandMessage, CommandMessageSource, CommandRevision, ContributionId,
        DomainMutationSource, DomainRequestId, DomainStateCommit, MAXIMUM_AGENT_IDENTIFIER_BYTES,
        SessionCommandInvocation,
    };
    use rsi_agent_store_protocol::MailboxSelection;
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("command-wake");
    let id = header.session_id().clone();
    let invocation = SessionCommandInvocation {
        command: ContributionId::new("command").unwrap(),
        request_id: DomainRequestId::new("r".repeat(MAXIMUM_AGENT_IDENTIFIER_BYTES)).unwrap(),
        arguments: CommandArguments::new(true.into()).unwrap(),
        expected_revision: CommandRevision::Durable { control_seq: 0 },
    };
    let inputs: Vec<_> = (0..2)
        .map(|ordinal| {
            let source = CommandMessageSource {
                command: invocation.command.clone(),
                request_id: invocation.request_id.clone(),
                invocation_sha256: invocation.digest().unwrap(),
                ordinal,
                attribution: None,
            };
            CommandMessage {
                delivery: MessageDelivery::NextTurn,
                message: AgentMessage {
                    message_id: source.message_id().unwrap(),
                    source: AgentMessageSource::Command { source },
                    content: vec![AgentMessageContent::Text {
                        text: "task".into(),
                    }],
                    options: MessageOptions::default(),
                }
                .into(),
            }
        })
        .collect();
    let commit = DomainStateCommit::new_with_command_inputs(
        Some(invocation.request_id.clone()),
        DomainMutationSource::Command { invocation },
        vec![],
        inputs.clone(),
    )
    .unwrap();
    let mut controls = vec![
        AgentControlRecord::new(
            1,
            1,
            AgentControlRecordBody::DomainStateCommitted { commit },
        )
        .unwrap(),
    ];
    for (seq, input) in (2..).zip(&inputs) {
        controls.push(
            AgentControlRecord::new(
                seq,
                1,
                AgentControlRecordBody::MessageAccepted {
                    message: (*input.message).clone(),
                    root_session_id: id.clone(),
                    delivery: input.delivery,
                    bound_turn_id: None,
                    target: MessageTarget::NextTurn,
                    wake_required: true,
                },
            )
            .unwrap(),
        );
    }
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
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    let wake = MailboxSelection::Wake(inputs[1].message.message_id.clone());
    let selection = store.read_mailbox_selection(&id, wake).await.unwrap();
    assert_eq!(selection.selected.unwrap().message, *inputs[1].message);
    assert_eq!(selection.pending.len(), 2);
    for (row, input) in selection.pending.iter().zip(&inputs) {
        assert_eq!(row.message_id, input.message.message_id);
    }
}
