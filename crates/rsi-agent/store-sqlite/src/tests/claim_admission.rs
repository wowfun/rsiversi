use super::*;
use rsi_agent_session_protocol::{AgentMessageContent, AgentPath, MessageDelivery, MessageOptions};
use rusqlite::trace::{TraceEvent, TraceEventCodes};

fn commit(append: AtomicSessionAppend) -> AtomicAgentCommit {
    super::settlement::commit(vec![append])
}

#[tokio::test]
async fn mailbox_claim_checks_the_append_without_rereading_its_fact() {
    static FACT_READS: AtomicU64 = AtomicU64::new(0);
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("claim-admission");
    let session_id = header.session_id().clone();
    let message = AgentMessage {
        message_id: MessageId::new("input").unwrap(),
        source: AgentMessageSource::Human { attribution: None },
        content: vec![AgentMessageContent::Text {
            text: "input".repeat(32_000),
        }],
        options: MessageOptions::default(),
    };
    store
        .commit_agent(commit(accepted_append(header, &message)))
        .await
        .unwrap();
    store.validate_session(&session_id).await.unwrap();
    store
        .with_writer(|connection| {
            connection
                .trace_v2(
                    TraceEventCodes::SQLITE_TRACE_STMT,
                    Some(|event: TraceEvent<'_>| {
                        if let TraceEvent::Stmt(_, sql) = event
                            && sql.trim_start().starts_with("SELECT")
                            && sql.contains("fact_json")
                        {
                            FACT_READS.fetch_add(1, Ordering::Relaxed);
                        }
                    }),
                )
                .unwrap();
            Ok(())
        })
        .await
        .unwrap();
    for (claimed_fact_seq, matching) in [(2, true), (4, true), (3, false), (3, true)] {
        let result = store
            .commit_agent(commit(claim_append(
                &session_id,
                &message,
                claimed_fact_seq,
                matching,
            )))
            .await;
        if claimed_fact_seq == 3 && matching {
            assert!(result.is_ok(), "{result:?}");
        } else {
            assert!(matches!(result, Err(StoreError::Invalid(_))), "{result:?}");
            let marks = store.read_watermarks(&session_id).await.unwrap();
            assert_eq!((marks.durable_fact_seq, marks.durable_control_seq), (0, 1));
        }
    }
    assert_eq!(
        FACT_READS.load(Ordering::Relaxed),
        0,
        "claim admission must use its typed append"
    );
    store
        .with_writer(|connection| {
            connection
                .trace_v2(TraceEventCodes::empty(), None::<fn(TraceEvent<'_>)>)
                .unwrap();
            Ok(())
        })
        .await
        .unwrap();
    let facts = store
        .read_facts(&session_id, 0, 3, 1024 * 1024)
        .await
        .unwrap();
    assert!(
        matches!(facts.facts[2].body(), SessionFactBody::InputMessageClaimed {content, ..} if content == &message.content)
    );
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
    let reopened = SqliteStore::open(root.path()).unwrap();
    assert_eq!(
        reopened
            .read_facts(&session_id, 0, 3, 1024 * 1024)
            .await
            .unwrap()
            .facts,
        facts.facts
    );
}

fn discard_before_claim(
    append: &AtomicSessionAppend,
    message_id: &MessageId,
) -> AtomicSessionAppend {
    let mut discarded = append.clone();
    discarded
        .controls
        .push(control(4, discarded.controls[1].body().clone()));
    discarded.controls[1] = control(
        3,
        AgentControlRecordBody::MessageDiscarded {
            message_id: message_id.clone(),
            reason: MessageDiscardReason::Cancelled,
        },
    );
    discarded
}

#[tokio::test]
async fn mailbox_claim_resolves_one_canonical_body_and_rolls_back_atomically() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("claim-reference");
    let session = header.session_id().clone();
    let message = AgentMessage {
        message_id: MessageId::new("input").unwrap(),
        source: AgentMessageSource::Human { attribution: None },
        content: vec![AgentMessageContent::Text {
            text: "canonical".repeat(20_000),
        }],
        options: MessageOptions::default(),
    };
    store
        .commit_agent(commit(accepted_append(header, &message)))
        .await
        .unwrap();
    let mut append = claim_append(&session, &message, 3, true);
    {
        let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        let state = crate::session_log::load_any_session_log_state(&db, &session).unwrap();
        let staged = &append.controls[..1];
        let mut reader = crate::session_log::ControlReader::new(root.path(), &db, &session);
        let mut lookup = |seq, maximum| reader.read_or_staged(state.view(), staged, seq, maximum);
        let record = &staged[0];
        assert!(
            matches!(lookup(record.seq(), record.encoded_len()).unwrap(),
            std::borrow::Cow::Borrowed(found) if std::ptr::eq(found, record))
        );
        assert!(lookup(record.seq(), record.encoded_len() - 1).is_err());
        assert!(lookup(append.controls[1].seq(), MAXIMUM_SESSION_FACT_BYTES).is_err());
        assert!(matches!(
            lookup(1, MAXIMUM_SESSION_FACT_BYTES).unwrap(),
            std::borrow::Cow::Owned(_)
        ));
        assert_eq!(reader.loads, 1);
    }
    append.facts.pop();
    let mut wrong = append.clone();
    wrong.controls[1] = AgentControlRecord::new(
        3,
        2,
        AgentControlRecordBody::MessageClaimed {
            message_id: message.message_id.clone(),
            activation_id: ActivationId::new("wrong").unwrap(),
            turn_id: TurnId::new("turn").unwrap(),
            step_id: StepId::new("step").unwrap(),
            claimed_fact_seq: 3,
        },
    )
    .unwrap();
    assert!(store.commit_agent(commit(wrong)).await.is_err());
    let discarded = discard_before_claim(&append, &message.message_id);
    assert!(matches!(
        store.commit_agent(commit(discarded)).await,
        Err(StoreError::Corrupt(reason)) if reason.contains("no pending")
    ));
    let marks = store.read_watermarks(&session).await.unwrap();
    assert_eq!((marks.durable_fact_seq, marks.durable_control_seq), (0, 1));
    assert_eq!(
        store
            .read_agent_message(&session, &message.message_id)
            .await
            .unwrap()
            .unwrap()
            .state,
        StoreAgentMessageState::Pending
    );
    store
        .inner
        .admitted_control_decodes
        .store(0, Ordering::Relaxed);
    store.commit_agent(commit(append)).await.unwrap();
    assert_eq!(
        store.inner.admitted_control_decodes.load(Ordering::Relaxed),
        1,
        "one canonical body read per claim"
    );
    let facts = store.read_facts(&session, 0, 3, 1024 * 1024).await.unwrap();
    assert!(
        matches!(facts.facts[2].body(), SessionFactBody::InputMessageClaimed { content, .. } if content == &message.content)
    );
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
    let reopened = SqliteStore::open(root.path()).unwrap();
    assert_eq!(
        reopened
            .read_facts(&session, 0, 3, 1024 * 1024)
            .await
            .unwrap()
            .facts,
        facts.facts
    );
}

#[tokio::test]
async fn mixed_claims_bind_their_fact_slots_instead_of_control_order() {
    static ACTIVATION_IO: AtomicU64 = AtomicU64::new(0);
    static PENDING_READS: AtomicU64 = AtomicU64::new(0);
    fn trace(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(statement, _) = event
            && let Some(sql) = statement.expanded_sql()
        {
            if sql.contains("'aa:mixed-claims'") {
                ACTIVATION_IO.fetch_add(1, Ordering::Relaxed);
            }
            if sql.starts_with("SELECT") && sql.contains("'pm:mixed-claims") {
                PENDING_READS.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("mixed-claims");
    let id = header.session_id().clone();
    let first = AgentMessage {
        message_id: MessageId::new("first").unwrap(),
        source: AgentMessageSource::Human { attribution: None },
        content: vec![AgentMessageContent::Text {
            text: "first input".into(),
        }],
        options: MessageOptions::default(),
    };
    let second = AgentMessage {
        message_id: MessageId::new("second").unwrap(),
        content: vec![AgentMessageContent::Text {
            text: "second input".into(),
        }],
        ..first.clone()
    };
    let mut acceptance = accepted_append(header.clone(), &first);
    let next = accepted_append(header, &second);
    acceptance
        .controls
        .push(AgentControlRecord::new(2, 1, next.controls[0].body().clone()).unwrap());
    store.commit_agent(commit(acceptance)).await.unwrap();

    let mut claim = claim_append(&id, &first, 3, true);
    let later = claim_append(&id, &second, 4, true);
    let mut turn = claim.facts[0].body().clone();
    let SessionFactBody::MessageTurnAccepted { message_ids, .. } = &mut turn else {
        unreachable!()
    };
    message_ids.push(second.message_id.clone());
    claim.facts[0] = Arc::new(SessionFact::new(1, 2, turn).unwrap());
    claim.expected_control_seq = 2;
    claim.controls = vec![
        AgentControlRecord::new(3, 2, claim.controls[0].body().clone()).unwrap(),
        AgentControlRecord::new(4, 2, later.controls[1].body().clone()).unwrap(),
        AgentControlRecord::new(5, 2, claim.controls[1].body().clone()).unwrap(),
    ];
    store.validate_session(&id).await.unwrap();
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_mut()
        .unwrap()
        .trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(trace))
        .unwrap();
    store.commit_agent(commit(claim)).await.unwrap();
    assert_eq!(
        ACTIVATION_IO.load(Ordering::Relaxed),
        1,
        "one insert with the final Turn binding"
    );
    assert_eq!(
        PENDING_READS.load(Ordering::Relaxed),
        2,
        "one lookup per claim"
    );
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    assert_shared_control_reads(root.path(), &id);
    let page = store.read_facts(&id, 0, 4, 1024 * 1024).await.unwrap();
    for (fact, message) in page.facts[2..].iter().zip([&first, &second]) {
        assert!(
            matches!(fact.body(), SessionFactBody::InputMessageClaimed { source, content, .. }
            if *source == message.claimed_source() && *content == message.content)
        );
    }
    assert_eq!(page.facts.len(), 4);
    for cursor in [2, 3] {
        let suffix = store.read_facts(&id, cursor, 2, 1024 * 1024).await.unwrap();
        assert_eq!(suffix.facts, page.facts[usize::try_from(cursor).unwrap()..]);
    }
}

fn assert_shared_control_reads(root: &std::path::Path, id: &SessionId) {
    let db = Connection::open(root.join("sessions.sqlite3")).unwrap();
    let state = crate::session_log::load_any_session_log_state(&db, id).unwrap();
    let view = state.view();
    let mut reader = crate::session_log::ControlReader::new(root, &db, id);
    crate::session_log::PARSED.set(0);
    for seq in [2, 1, 2] {
        let record = reader.read(view, seq, 1024 * 1024).unwrap();
        assert_eq!(record.seq(), seq);
        assert!(reader.read(view, seq, record.encoded_len() - 1).is_err());
    }
    assert_eq!(reader.loads, 1);
    assert_eq!(
        crate::session_log::PARSED.get(),
        3,
        "one envelope per point read"
    );
}

fn control(seq: u64, body: AgentControlRecordBody) -> AgentControlRecord {
    AgentControlRecord::new(seq, seq, body).unwrap()
}

fn finish_steered_turn(
    id: &SessionId,
    first: &AgentMessage,
    message_id: &MessageId,
) -> AtomicSessionAppend {
    use rsi_agent_session_protocol::AgentControlRecordBody as Body;
    let mut start = claim_append(id, first, 3, true);
    start.controls.push(control(
        4,
        Body::MessageAccepted {
            message: AgentMessage {
                message_id: message_id.clone(),
                ..first.clone()
            },
            root_session_id: id.clone(),
            delivery: MessageDelivery::Steer,
            bound_turn_id: Some(TurnId::new("turn").unwrap()),
            target: MessageTarget::NextStep,
            wake_required: false,
        },
    ));
    start.controls.push(control(
        5,
        Body::ActivationSettled {
            activation_id: ActivationId::new("activation").unwrap(),
            outcome: rsi_agent_session_protocol::ActivationOutcome::Completed { result: None },
        },
    ));
    start
}

fn claim_steer(id: &SessionId, message_id: &MessageId, promote_first: bool) -> AtomicSessionAppend {
    use rsi_agent_session_protocol::AgentControlRecordBody as Body;
    let turn_id = TurnId::new("next-turn").unwrap();
    let activation_id = ActivationId::new("next-run").unwrap();
    let step_id = StepId::new("next-step").unwrap();
    let promote = Body::promoted(message_id.clone());
    let claim = Body::MessageClaimed {
        message_id: message_id.clone(),
        turn_id: turn_id.clone(),
        step_id: step_id.clone(),
        activation_id: activation_id.clone(),
        claimed_fact_seq: 6,
    };
    let (first, second) = if promote_first {
        (promote, claim)
    } else {
        (claim, promote)
    };
    AtomicSessionAppend {
        session_id: id.clone(),
        expected_fact_seq: 3,
        expected_control_seq: 5,
        header: None,
        facts: vec![
            Arc::new(
                SessionFact::new(
                    4,
                    6,
                    SessionFactBody::MessageTurnAccepted {
                        turn_id: turn_id.clone(),
                        activation_id: activation_id.clone(),
                        message_ids: vec![message_id.clone()],
                        reasoning_effort: None,
                        model: None,
                        sandbox: SandboxMode::WorkspaceWrite,
                        require_approval: false,
                    },
                )
                .unwrap(),
            ),
            Arc::new(
                SessionFact::new(5, 6, SessionFactBody::StepStarted { turn_id, step_id }).unwrap(),
            ),
        ],
        controls: vec![
            control(
                6,
                Body::ActivationStarted {
                    activation_id,
                    root_session_id: id.clone(),
                    parent_session_id: None,
                    path: AgentPath::root(),
                },
            ),
            control(7, first),
            control(8, second),
        ],
    }
}

#[tokio::test]
async fn referenced_steer_follows_promotions_in_control_order() {
    let root = private_tempdir();
    let sqlite = SqliteStore::open(root.path()).unwrap();
    let memory = rsi_agent_testkit::MemoryStore::new();
    let header = test_header("promoted-claim");
    let id = header.session_id().clone();
    let first = AgentMessage {
        message_id: MessageId::new("first").unwrap(),
        source: AgentMessageSource::Human { attribution: None },
        content: vec![AgentMessageContent::Text {
            text: "input".into(),
        }],
        options: MessageOptions::default(),
    };
    let message_id = MessageId::new("steer").unwrap();
    let start = finish_steered_turn(&id, &first, &message_id);
    let stores: [&dyn SessionStore; 2] = [&memory, &sqlite];
    for store in stores {
        store
            .commit_agent(commit(accepted_append(header.clone(), &first)))
            .await
            .unwrap();
        store.commit_agent(commit(start.clone())).await.unwrap();
        assert!(
            store
                .commit_agent(commit(claim_steer(&id, &message_id, false)))
                .await
                .is_err()
        );
        store
            .commit_agent(commit(claim_steer(&id, &message_id, true)))
            .await
            .unwrap();
        let entry = store
            .read_agent_message(&id, &message_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(entry.target, MessageTarget::NextTurn);
        assert_eq!(entry.queue_slot.control_seq, 4);
        assert!(matches!(
            entry.state,
            StoreAgentMessageState::Claimed {
                claimed_fact_seq: 6,
                ..
            }
        ));
    }
    drop(sqlite);
    SqliteStore::verify(root.path()).unwrap();
}

pub(super) fn claim_append(
    session_id: &SessionId,
    message: &AgentMessage,
    claimed_fact_seq: u64,
    matching: bool,
) -> AtomicSessionAppend {
    let turn = TurnId::new("turn").unwrap();
    let step = StepId::new("step").unwrap();
    let activation = ActivationId::new("activation").unwrap();
    let bodies = [
        SessionFactBody::MessageTurnAccepted {
            turn_id: turn.clone(),
            activation_id: activation.clone(),
            message_ids: vec![message.message_id.clone()],
            reasoning_effort: None,
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
        SessionFactBody::StepStarted {
            turn_id: turn.clone(),
            step_id: step.clone(),
        },
        SessionFactBody::InputMessageClaimed {
            turn_id: turn.clone(),
            step_id: step.clone(),
            source: message.claimed_source(),
            content: if matching {
                message.content.clone()
            } else {
                vec![AgentMessageContent::Text {
                    text: "changed".into(),
                }]
            },
        },
    ];
    let facts = bodies
        .into_iter()
        .enumerate()
        .map(|(index, body)| Arc::new(SessionFact::new(index as u64 + 1, 2, body).unwrap()))
        .collect();
    AtomicSessionAppend {
        session_id: session_id.clone(),
        header: None,
        expected_fact_seq: 0,
        expected_control_seq: 1,
        facts,
        controls: vec![
            AgentControlRecord::new(
                2,
                2,
                AgentControlRecordBody::ActivationStarted {
                    activation_id: activation.clone(),
                    root_session_id: session_id.clone(),
                    parent_session_id: None,
                    path: AgentPath::root(),
                },
            )
            .unwrap(),
            AgentControlRecord::new(
                3,
                2,
                AgentControlRecordBody::MessageClaimed {
                    message_id: message.message_id.clone(),
                    activation_id: activation.clone(),
                    turn_id: turn.clone(),
                    step_id: step.clone(),
                    claimed_fact_seq,
                },
            )
            .unwrap(),
        ],
    }
}

pub(super) fn accepted_append(
    header: SessionHeader,
    message: &AgentMessage,
) -> AtomicSessionAppend {
    let session_id = header.session_id().clone();
    AtomicSessionAppend {
        session_id: session_id.clone(),
        header: Some(header),
        expected_fact_seq: 0,
        expected_control_seq: 0,
        facts: vec![],
        controls: vec![
            AgentControlRecord::new(
                1,
                1,
                AgentControlRecordBody::MessageAccepted {
                    message: message.clone(),
                    root_session_id: session_id.clone(),
                    delivery: MessageDelivery::NextTurn,
                    bound_turn_id: None,
                    target: MessageTarget::NextTurn,
                    wake_required: true,
                },
            )
            .unwrap(),
        ],
    }
}
