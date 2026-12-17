#![cfg(unix)]

use rsi_agent_session_protocol::{
    AgentControlRecord, AgentControlRecordBody, AgentMessage, AgentMessageContent,
    AgentMessageSource, AgentPath, AgentPresetId, ForkOrigin, ForkTurnSelection,
    FrozenAgentSettings, MAXIMUM_DURABLE_AGENT_TREE_NODES, MAXIMUM_PENDING_AGENT_MESSAGES,
    MAXIMUM_SESSION_FACT_BYTES, MAXIMUM_SESSION_HEADER_BYTES, MessageDiscardReason, MessageId,
    MessageOptions, MessageTarget, SessionFact, SessionFactBody, SessionHeader, SessionId, TurnId,
};
use rsi_agent_store_protocol::{
    AppendBatch, AtomicAgentCommit, AtomicSessionAppend, MAXIMUM_STORE_MAILBOX_PAGE_BYTES,
    MailboxRead, MailboxSelection, SessionStore, StoreError, StoredContextCheckpoint,
    WriteContextCheckpoint,
};
use rsi_agent_store_sqlite::SqliteStore;
use rsi_agent_testkit::assert_mechanical_store_contract;
use rsi_ai_protocol::ModelRef;
use rsi_sandbox::SandboxMode;
use rusqlite::Connection;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::Arc;

#[path = "common/log_tamper.rs"]
mod log_tamper;

fn header(session: &str) -> SessionHeader {
    SessionHeader::new_local(
        SessionId::new(session).unwrap(),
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
            text: format!("text-{seq}"),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
    )
    .unwrap()
}

fn terminal_fact(seq: u64, turn: u64) -> SessionFact {
    SessionFact::new(
        seq,
        seq,
        SessionFactBody::TurnTerminal {
            turn_id: TurnId::new(format!("turn-{turn}")).unwrap(),
            outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
            result: None,
        },
    )
    .unwrap()
}

#[tokio::test]
async fn first_human_label_survives_reopen_and_verification_rejects_an_invented_label() {
    let root = tempfile::tempdir().unwrap();
    let session_id = SessionId::new("title").unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    rsi_agent_testkit::append_history_fixture(
        &store,
        AppendBatch {
            session_id: session_id.clone(),
            expected_seq: 0,
            header: Some(header("title")),
            facts: vec![fact(1).into(), terminal_fact(2, 1).into(), fact(3).into()],
        },
    )
    .await
    .unwrap();
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    assert_eq!(
        store
            .session_summary(&session_id)
            .await
            .unwrap()
            .prompt_title
            .as_deref(),
        Some("text-1")
    );
    drop(store);
    Connection::open(root.path().join("sessions.sqlite3"))
        .unwrap()
        .execute(
            "UPDATE sessions SET meta_json = json_set(meta_json, '$.t', 'invented')",
            [],
        )
        .unwrap();
    assert!(
        matches!(SqliteStore::verify(root.path()), Err(StoreError::Corrupt(message)) if message.contains("prompt title"))
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Cold reads and offline audit exercise the same corruption matrix.
async fn cold_terminal_index_validation_rejects_missing_and_mismatched_metadata() {
    for (name, closed, mutated) in [
        ("valid-open", false, false),
        ("valid-closed", true, false),
        ("terminal-control-null", true, true),
        ("terminal-control-seq-wrong", true, true),
        ("marker-missing", true, true),
        ("marker-turn-wrong", true, true),
        ("marker-fact-wrong", true, true),
        ("terminal-fields-null", true, true),
        ("missing-turn", true, true),
        ("terminal-sequence-mismatch", true, true),
        ("open-with-terminal-control", false, true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let session = SessionId::new(name).unwrap();
        let store = SqliteStore::open(root.path()).unwrap();
        let mut facts = vec![fact(1)];
        if closed {
            facts.push(terminal_fact(2, 1));
        }
        rsi_agent_testkit::append_history_fixture(
            &store,
            AppendBatch {
                session_id: session.clone(),
                expected_seq: 0,
                header: Some(header(name)),
                facts: (facts).into_iter().map(Into::into).collect(),
            },
        )
        .await
        .unwrap();
        drop(store);
        if mutated {
            let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
            connection
                .pragma_update(None, "foreign_keys", false)
                .unwrap();
            match name {
                "terminal-control-null" => {
                    log_tamper::mutate_index_json(&connection, name, |idx| {
                        idx["turns"][0]
                            .as_object_mut()
                            .unwrap()
                            .remove("terminal_control_seq");
                    });
                }
                "terminal-control-seq-wrong" => {
                    log_tamper::mutate_index_json(&connection, name, |idx| {
                        idx["turns"][0]["terminal_control_seq"] = serde_json::json!(2);
                    });
                }
                "marker-missing" => {
                    let (raw_facts, _) =
                        log_tamper::load_raw_records(root.path(), &connection, name);
                    log_tamper::rewrite_raw_records(
                        root.path(),
                        &connection,
                        name,
                        true,
                        raw_facts,
                        Vec::new(),
                    );
                    connection
                        .execute(
                            "UPDATE sessions SET meta_json = json_remove(meta_json, '$.cs')",
                            [],
                        )
                        .unwrap();
                }
                "marker-turn-wrong" => {
                    let (raw_facts, mut raw_controls) =
                        log_tamper::load_raw_records(root.path(), &connection, name);
                    let mut c1: serde_json::Value =
                        serde_json::from_str(&raw_controls[0].json).unwrap();
                    c1["turn_id"] = serde_json::json!("wrong-turn");
                    raw_controls[0].json = serde_json::to_string(&c1).unwrap();
                    raw_controls[0].encoded_bytes = raw_controls[0].json.len() as u32;
                    log_tamper::rewrite_raw_records(
                        root.path(),
                        &connection,
                        name,
                        true,
                        raw_facts,
                        raw_controls,
                    );
                }
                "marker-fact-wrong" => {
                    let (raw_facts, mut raw_controls) =
                        log_tamper::load_raw_records(root.path(), &connection, name);
                    let mut c1: serde_json::Value =
                        serde_json::from_str(&raw_controls[0].json).unwrap();
                    c1["terminal_fact_seq"] = serde_json::json!(1);
                    raw_controls[0].json = serde_json::to_string(&c1).unwrap();
                    raw_controls[0].encoded_bytes = raw_controls[0].json.len() as u32;
                    log_tamper::rewrite_raw_records(
                        root.path(),
                        &connection,
                        name,
                        true,
                        raw_facts,
                        raw_controls,
                    );
                }
                "terminal-fields-null" => {
                    log_tamper::mutate_index_json(&connection, name, |idx| {
                        let t = idx["turns"][0].as_object_mut().unwrap();
                        t.remove("terminal_seq");
                    });
                }
                "missing-turn" => {
                    log_tamper::mutate_index_json(&connection, name, |idx| {
                        idx["turns"][0]["accepted_seq"] = serde_json::json!(0);
                    });
                }
                "terminal-sequence-mismatch" => {
                    log_tamper::mutate_index_json(&connection, name, |idx| {
                        idx["turns"][0]["terminal_seq"] = serde_json::json!(3);
                    });
                }
                "open-with-terminal-control" => {
                    log_tamper::mutate_index_json(&connection, name, |idx| {
                        idx["turns"][0]["terminal_control_seq"] = serde_json::json!(1);
                    });
                }
                _ => unreachable!(),
            }
        }
        let store = SqliteStore::open(root.path()).unwrap();
        let validation = store.validate_session(&session).await;
        let boundary = store
            .read_turn_boundary(&session, &TurnId::new("turn-1").unwrap())
            .await;
        let open = store.list_open_turns(&session, 0, 8).await;
        let facts = store
            .read_facts(
                &session,
                0,
                8,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
            )
            .await;
        if mutated {
            if matches!(name, "marker-turn-wrong" | "marker-fact-wrong") {
                assert!(
                    matches!(&validation, Err(StoreError::Corrupt(message))
                    if message.contains("canonical Fact/control boundary")),
                    "must reject correlation, not JSON shape: {validation:?}"
                );
            }
            assert!(
                matches!(validation, Err(StoreError::Corrupt(_))),
                "{name}: {validation:?}"
            );
            assert!(
                matches!(boundary, Err(StoreError::Corrupt(_))),
                "{name}: {boundary:?}"
            );
            assert!(
                matches!(open, Err(StoreError::Corrupt(_))),
                "{name}: {open:?}"
            );
            // Canonical Facts are unchanged by these derived-index/control mutations.
            assert_eq!(facts.unwrap().facts.len(), if closed { 2 } else { 1 });
            assert!(matches!(
                store.prepare_session(&session).await,
                Err(StoreError::Corrupt(_))
            ));
        } else {
            validation.unwrap();
            assert_eq!(boundary.unwrap().terminal().is_some(), closed, "{name}");
            assert_eq!(open.unwrap().turns.is_empty(), closed, "{name}");
            assert_eq!(facts.unwrap().facts.len(), if closed { 2 } else { 1 });
        }
        drop(store);
        let verification = SqliteStore::verify(root.path());
        if mutated {
            assert!(
                matches!(verification, Err(StoreError::Corrupt(_))),
                "{name}: {verification:?}"
            );
        } else {
            verification.unwrap();
        }
    }
}

#[tokio::test]
async fn fork_boundary_rejects_an_unselected_turn_interleaved_in_the_interval() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let session_id = SessionId::new("session-fork-interleaved").unwrap();
    let invoking = TurnId::new("turn-3").unwrap();
    rsi_agent_testkit::append_history_fixture(
        &store,
        AppendBatch {
            session_id: session_id.clone(),
            expected_seq: 0,
            header: Some(header(session_id.as_str())),
            facts: (vec![
                fact(1),
                fact(2),
                terminal_fact(3, 1),
                terminal_fact(4, 2),
                SessionFact::new(
                    5,
                    5,
                    SessionFactBody::TurnAccepted {
                        reasoning_effort: None,
                        turn_id: invoking.clone(),
                        text: "spawn".into(),
                        model: None,
                        sandbox: SandboxMode::WorkspaceWrite,
                        require_approval: false,
                    },
                )
                .unwrap(),
            ])
            .into_iter()
            .map(Into::into)
            .collect(),
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        store
            .resolve_fork_boundary(&session_id, &rsi_agent_session_protocol::ForkPoint::before(&invoking), ForkTurnSelection::Last(std::num::NonZeroU64::MIN))
            .await,
        Err(StoreError::Invalid(message))
            if message.contains("balanced contiguous completed-turn interval")
    ));
    assert_eq!(
        store
            .resolve_fork_boundary(
                &session_id,
                &rsi_agent_session_protocol::ForkPoint::before(&invoking),
                ForkTurnSelection::All
            )
            .await
            .unwrap()
            .effective_turns,
        2
    );
}

fn accepted_message_control(
    seq: u64,
    session_id: &SessionId,
    message_id: &MessageId,
) -> AgentControlRecord {
    AgentControlRecord::new(
        seq,
        seq,
        AgentControlRecordBody::MessageAccepted {
            message: AgentMessage {
                message_id: message_id.clone(),
                source: AgentMessageSource::Human { attribution: None },
                content: vec![AgentMessageContent::Text {
                    text: "mailbox input".into(),
                }],
                options: MessageOptions::default(),
            },
            root_session_id: session_id.clone(),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
            bound_turn_id: None,
            target: MessageTarget::NextTurn,
            wake_required: true,
        },
    )
    .unwrap()
}

fn insert_agent_node_without_admission(database: &Path, header: &SessionHeader) {
    let session_id = header.session_id();
    let origin = header.fork_origin().unwrap();
    let connection = Connection::open(database).unwrap();
    connection
        .execute(
            "INSERT INTO sessions
                 (session_id, coordinates_key, created_at_ms, last_activity_ms,
                  header_json, meta_json, log_blob)
             VALUES (?1, ?4, ?2, ?2, ?3, '{}', X'')",
            rusqlite::params![
                session_id.as_str(),
                i64::try_from(header.created_at_ms()).unwrap(),
                serde_json::to_string(header).unwrap(),
                serde_json::json!({
                    "l": match header.coordinates().location() {
                        rsi_agent_session_protocol::ExecutionLocation::Local => "L".to_owned(),
                        rsi_agent_session_protocol::ExecutionLocation::Ssh { target } => {
                            format!("S:{}", target.as_str())
                        }
                    },
                    "p": header.coordinates().path(),
                })
                .to_string(),
            ],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO store_records (record_key, payload) VALUES (?1, ?2)",
            rusqlite::params![
                format!("an:{}", session_id.as_str()),
                serde_json::json!({
                    "r": origin.root_session_id.as_str(),
                    "p": origin.parent.session_id().as_str(),
                    "path": serde_json::to_string(&origin.path).unwrap(),
                    "t": &origin.task_name,
                    "o": serde_json::to_string(header.execution_owner().unwrap()).unwrap(),
                })
                .to_string(),
            ],
        )
        .unwrap();
}

#[tokio::test]
async fn zero_fact_agent_session_is_durable_and_multi_session_conflict_rolls_back() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let parent_id = SessionId::new("atomic-parent").unwrap();
    store
        .append(AppendBatch {
            session_id: parent_id.clone(),
            expected_seq: 0,
            header: Some(header(parent_id.as_str())),
            facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
        })
        .await
        .unwrap();

    let child_id = SessionId::new("atomic-zero-fact-child").unwrap();
    let child_message = MessageId::new("atomic-child-message").unwrap();
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: child_id.clone(),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                header: Some(header(child_id.as_str())),
                facts: Vec::new(),
                controls: vec![accepted_message_control(1, &child_id, &child_message)],
            }],
            required_active_activations: Vec::new(),
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    assert_eq!(
        store
            .read_facts(
                &child_id,
                0,
                1,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
            )
            .await
            .unwrap()
            .durable_seq,
        0
    );
    assert_eq!(durable_control_seq(&store, &child_id).await, 1);

    let parent_message = MessageId::new("atomic-parent-message").unwrap();
    assert!(matches!(
        store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![
                    AtomicSessionAppend {
                        session_id: child_id.clone(),
                        expected_fact_seq: 0,
                        expected_control_seq: 1,
                        header: None,
                        facts: Vec::new(),
                        controls: vec![
                            AgentControlRecord::new(
                                2,
                                2,
                                AgentControlRecordBody::MessageDiscarded {
                                    message_id: child_message,
                                    reason: MessageDiscardReason::Cancelled,
                                },
                            )
                            .unwrap(),
                        ],
                    },
                    AtomicSessionAppend {
                        session_id: parent_id.clone(),
                        expected_fact_seq: 99,
                        expected_control_seq: 0,
                        header: None,
                        facts: Vec::new(),
                        controls: vec![accepted_message_control(1, &parent_id, &parent_message,)],
                    },
                ],
                required_active_activations: Vec::new(),
                quiescent_descendants_of: None,
            })
            .await,
        Err(StoreError::Conflict {
            expected: 99,
            actual: 1
        })
    ));
    assert_eq!(durable_control_seq(&store, &child_id).await, 1);
    assert_eq!(durable_control_seq(&store, &parent_id).await, 0);
}

#[tokio::test]
async fn durable_agent_tree_accepts_exactly_its_declared_node_bound() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let root_id = SessionId::new("bounded-tree-root").unwrap();
    let root_header = header(root_id.as_str());
    store
        .append(AppendBatch {
            session_id: root_id.clone(),
            expected_seq: 0,
            header: Some(root_header.clone()),
            facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
        })
        .await
        .unwrap();
    let parent_header_fingerprint = root_header.fingerprint().to_owned();
    let child_header = |index: usize| {
        let child_id = SessionId::new(format!("bounded-tree-child-{index}")).unwrap();
        root_header
            .forked_child(
                child_id,
                u64::try_from(index + 1).unwrap(),
                ForkOrigin {
                    parent: rsi_agent_session_protocol::HistoryOrigin {
                        parent_session_id: root_id.clone(),
                        parent_header_fingerprint: parent_header_fingerprint.clone(),
                        point: rsi_agent_session_protocol::ForkPoint::BeforeTurn {
                            turn_id: TurnId::new("turn-1").unwrap(),
                        },
                        resolved_after_seq: 0,
                        resolved_terminal_seq: 0,
                        resolved_terminal_control_seq: 0,
                        requested_turns: ForkTurnSelection::None,
                        effective_turns: 0,
                    }
                    .into(),
                    root_session_id: root_id.clone(),
                    path: AgentPath::new(vec![u16::try_from(index).unwrap()]).unwrap(),
                    task_name: format!("bounded-task-{index}"),
                },
                rsi_agent_session_protocol::ModelSelection::baseline(root_header.settings()),
                None,
            )
            .unwrap()
    };

    for index in 1..MAXIMUM_DURABLE_AGENT_TREE_NODES {
        let child = child_header(index);
        store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: child.session_id().clone(),
                    expected_fact_seq: 0,
                    expected_control_seq: 0,
                    header: Some(child),
                    facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
                    controls: Vec::new(),
                }],
                required_active_activations: Vec::new(),
                quiescent_descendants_of: None,
            })
            .await
            .unwrap();
    }

    let overflow = child_header(MAXIMUM_DURABLE_AGENT_TREE_NODES);
    let corrupt_overflow = overflow.clone();
    let overflow_id = overflow.session_id().clone();
    assert!(matches!(
        store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: overflow_id.clone(),
                    expected_fact_seq: 0,
                    expected_control_seq: 0,
                    header: Some(overflow),
                    facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
                    controls: Vec::new(),
                }],
                required_active_activations: Vec::new(),
                quiescent_descendants_of: None,
            })
            .await,
        Err(StoreError::Invalid(message)) if message.contains("durable node bound")
    ));
    assert!(matches!(
        store.header(&overflow_id).await,
        Err(StoreError::NotFound(_))
    ));
    drop(store);

    insert_agent_node_without_admission(&root.path().join("sessions.sqlite3"), &corrupt_overflow);

    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(message)) if message.contains("durable node bound")
    ));
}

#[tokio::test]
async fn ready_membership_implies_next_turn_and_rejects_a_nonwaking_pending_message() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let session = SessionId::new("ready-target-schema").unwrap();
    let message = MessageId::new("ready-target-schema-message").unwrap();
    let control = AgentControlRecord::new(
        1,
        1,
        AgentControlRecordBody::MessageAccepted {
            message: AgentMessage {
                message_id: message.clone(),
                source: AgentMessageSource::Completion {
                    outcome: rsi_agent_session_protocol::ActivationOutcome::Completed {
                        result: None,
                    },
                    child_session_id: SessionId::new("ready-target-source").unwrap(),
                    activation_id: rsi_agent_session_protocol::ActivationId::new(
                        "ready-target-activation",
                    )
                    .unwrap(),
                },
                content: vec![AgentMessageContent::Text {
                    text: "done".into(),
                }],
                options: MessageOptions::default(),
            },
            root_session_id: session.clone(),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextStep,
            bound_turn_id: None,
            target: MessageTarget::NextStep,
            wake_required: false,
        },
    )
    .unwrap();
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: session.clone(),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                header: Some(header(session.as_str())),
                facts: Vec::new(),
                controls: vec![control],
            }],
            required_active_activations: Vec::new(),
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let pm_key = format!("pm:{}\x01{}", session.as_str(), message.as_str());
    let payload: String = connection
        .query_row(
            "SELECT payload FROM store_records WHERE record_key = ?1",
            [&pm_key],
            |row| row.get(0),
        )
        .unwrap();
    let payload_json: serde_json::Value = serde_json::from_str(&payload).unwrap();
    for redundant in ["target", "wake_required"] {
        assert!(
            payload_json.get(redundant).is_none(),
            "pm payload.{redundant} duplicates the resolved route"
        );
    }
    assert!(
        store
            .list_ready_messages(&session, None, 1)
            .await
            .unwrap()
            .messages
            .is_empty()
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name = 'ready_messages'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    connection
        .execute(
            "UPDATE store_records SET payload = json_set(payload, '$.rc', 1) WHERE record_key = ?1",
            [&pm_key],
        )
        .unwrap();
    assert!(matches!(
        store.inspect_session(&session).await,
        Err(StoreError::Corrupt(_))
    ));
    connection
        .execute(
            "UPDATE store_records SET payload = json_set(payload, '$.rc', 1, '$.rt', 1) WHERE record_key = ?1",
            [&pm_key],
        )
        .unwrap();
    drop(connection);
    drop(store);
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn sqlite_store_passes_the_shared_mechanical_contract() {
    let root = tempfile::tempdir().unwrap();
    let turn = TurnId::new("turn-1").unwrap();
    Box::pin(assert_mechanical_store_contract(
        &SqliteStore::open(root.path()).unwrap(),
        header("shared-contract"),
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
                outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
                result: None,
            },
        )
        .unwrap(),
    ))
    .await;
    SqliteStore::verify(root.path()).unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One scenario pins append, both page orders, conflict, and reopen.
async fn append_pagination_conflict_and_reopen_match_the_store_contract() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let session = SessionId::new("session-1").unwrap();
    let commit = store
        .append(AppendBatch {
            session_id: session.clone(),
            expected_seq: 0,
            header: Some(header("session-1")),
            facts: (vec![fact(1), fact(2)])
                .into_iter()
                .map(Into::into)
                .collect(),
        })
        .await
        .unwrap();
    assert_eq!(commit.durable_seq, 2);
    assert!(matches!(
        store
            .append(AppendBatch {
                session_id: session.clone(),
                expected_seq: 1,
                header: None,
                facts: (vec![fact(2)]).into_iter().map(Into::into).collect(),
            })
            .await,
        Err(StoreError::Conflict {
            expected: 1,
            actual: 2
        })
    ));
    store
        .append(AppendBatch {
            session_id: session.clone(),
            expected_seq: 2,
            header: None,
            facts: (vec![fact(3)]).into_iter().map(Into::into).collect(),
        })
        .await
        .unwrap();
    rsi_agent_testkit::append_history_fixture(
        &store,
        AppendBatch {
            session_id: session.clone(),
            expected_seq: 3,
            header: None,
            facts: (vec![terminal_fact(4, 2)])
                .into_iter()
                .map(Into::into)
                .collect(),
        },
    )
    .await
    .unwrap();
    let first = store
        .read_facts(
            &session,
            0,
            2,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(first.facts, vec![fact(1), fact(2)]);
    assert!(!first.caught_up());
    let second = store
        .read_facts(
            &session,
            2,
            2,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(second.facts, vec![fact(3), terminal_fact(4, 2)]);
    assert!(second.caught_up());
    for name in ["session-2", "session-3"] {
        let id = SessionId::new(name).unwrap();
        store
            .append(AppendBatch {
                session_id: id,
                expected_seq: 0,
                header: Some(header(name)),
                facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
            })
            .await
            .unwrap();
    }
    let first_sessions = store.list_sessions(None, 2).await.unwrap();
    assert_eq!(
        first_sessions.sessions,
        vec![
            SessionId::new("session-1").unwrap(),
            SessionId::new("session-2").unwrap()
        ]
    );
    assert!(first_sessions.has_more);
    let second_sessions = store
        .list_sessions(first_sessions.sessions.last(), 2)
        .await
        .unwrap();
    assert_eq!(
        second_sessions.sessions,
        vec![SessionId::new("session-3").unwrap()]
    );
    let recent = store
        .list_recent_sessions(
            &rsi_agent_store_protocol::ExecutionLocations::all(),
            None,
            2,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        recent
            .sessions
            .iter()
            .map(|row| row.header.session_id().as_str())
            .collect::<Vec<_>>(),
        vec!["session-3", "session-2"]
    );
    assert!(recent.has_more);
    let next_recent = store
        .list_recent_sessions(
            &rsi_agent_store_protocol::ExecutionLocations::all(),
            Some(&recent.sessions[1].cursor()),
            2,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        next_recent
            .sessions
            .iter()
            .map(|row| row.header.session_id().as_str())
            .collect::<Vec<_>>(),
        vec!["session-1"]
    );
    assert!(!next_recent.has_more);
    assert!(!second_sessions.has_more);
    drop(store);

    let reopened = SqliteStore::open(root.path()).unwrap();
    assert_eq!(
        reopened.header(&session).await.unwrap(),
        header("session-1")
    );
    let sessions = reopened.list_sessions(None, 1).await.unwrap();
    assert_eq!(sessions.sessions, vec![session]);
    assert!(sessions.has_more);
    assert_eq!(
        reopened
            .read_facts(
                &SessionId::new("session-1").unwrap(),
                0,
                8,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
            )
            .await
            .unwrap()
            .durable_seq,
        4
    );
}

#[tokio::test]
async fn clean_close_makes_the_main_database_a_complete_store() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let session = SessionId::new("session-clean-close").unwrap();
    store
        .append(AppendBatch {
            session_id: session.clone(),
            expected_seq: 0,
            header: Some(header(session.as_str())),
            facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
        })
        .await
        .unwrap();
    drop(store);

    let copy = tempfile::tempdir().unwrap();
    std::fs::copy(
        root.path().join("sessions.sqlite3"),
        copy.path().join("sessions.sqlite3"),
    )
    .unwrap();
    log_tamper::copy_dir_recursive(&root.path().join("sessions"), &copy.path().join("sessions"));
    let copied = SqliteStore::open(copy.path()).unwrap();
    assert_eq!(
        copied.header(&session).await.unwrap(),
        header(session.as_str())
    );
    assert_eq!(
        copied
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

#[test]
fn open_does_not_initialize_an_existing_nonempty_database() {
    let root = tempfile::tempdir().unwrap();
    let database = root.path().join("sessions.sqlite3");
    let connection = Connection::open(&database).unwrap();
    connection.execute_batch("VACUUM;").unwrap();
    drop(connection);
    assert_ne!(std::fs::metadata(&database).unwrap().len(), 0);

    assert!(matches!(
        SqliteStore::open(root.path()),
        Err(StoreError::SchemaMismatch { actual: 0, .. })
    ));
}

#[tokio::test]
async fn open_session_cursor_pagination_is_lexical_and_bounded() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    for name in ["session-1", "session-2", "session-3"] {
        store
            .append(AppendBatch {
                session_id: SessionId::new(name).unwrap(),
                expected_seq: 0,
                header: Some(header(name)),
                facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
            })
            .await
            .unwrap();
    }

    let first = store.list_open_sessions(None, 2).await.unwrap();
    assert_eq!(
        first.sessions,
        vec![
            SessionId::new("session-1").unwrap(),
            SessionId::new("session-2").unwrap()
        ]
    );
    assert!(first.has_more);
    let second = store
        .list_open_sessions(first.sessions.last(), 2)
        .await
        .unwrap();
    assert_eq!(second.sessions, vec![SessionId::new("session-3").unwrap()]);
    assert!(!second.has_more);
}

#[tokio::test]
async fn checkpoint_reads_reassert_immutable_session_metadata() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let session = SessionId::new("session-checkpoint-metadata").unwrap();
    let no_bytes = || rsi_api_protocol::ByteAdmission::new(|_| panic!("no checkpoint body"));
    assert!(matches!(
        store.read_context_checkpoint(&session, no_bytes()).await,
        Err(StoreError::NotFound(_))
    ));
    let session_header = header(session.as_str());
    store
        .append(AppendBatch {
            session_id: session.clone(),
            expected_seq: 0,
            header: Some(session_header.clone()),
            facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
        })
        .await
        .unwrap();
    assert!(
        store
            .read_context_checkpoint(&session, no_bytes())
            .await
            .unwrap()
            .is_none()
    );
    store
        .write_context_checkpoint(WriteContextCheckpoint {
            session_id: session.clone(),
            expected_durable_seq: 1,
            checkpoint: StoredContextCheckpoint {
                header_fingerprint: session_header.fingerprint().to_owned(),
                through_seq: 1,
                bytes: rsi_api_protocol::ByteBudget::default()
                    .copy(&b"opaque"[..])
                    .unwrap(),
            },
        })
        .await
        .unwrap();

    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    connection
        .execute(
            "UPDATE sessions SET meta_json = json_set(meta_json, '$.ck.fp', ?1) WHERE session_id = ?2",
            rusqlite::params!["b".repeat(64), session.as_str()],
        )
        .unwrap();
    drop(connection);
    assert!(matches!(
        store.read_context_checkpoint(&session, rsi_api_protocol::ByteBudget::default().into()).await,
        Err(StoreError::Corrupt(message)) if message.contains("header fingerprint")
    ));

    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    connection
        .execute(
            "UPDATE sessions SET meta_json = json_set(meta_json, '$.ck.fp', ?1, '$.ck.seq', 2)
             WHERE session_id = ?2",
            rusqlite::params![session_header.fingerprint(), session.as_str()],
        )
        .unwrap();
    drop(connection);
    assert!(matches!(
        store.read_context_checkpoint(&session, rsi_api_protocol::ByteBudget::default().into()).await,
        Err(StoreError::Corrupt(message)) if message.contains("durable tail")
    ));
}

#[tokio::test]
async fn turn_indexes_support_exact_outcome_and_open_turn_queries() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let session = SessionId::new("session-turn-index").unwrap();
    rsi_agent_testkit::append_history_fixture(
        &store,
        AppendBatch {
            session_id: session.clone(),
            expected_seq: 0,
            header: Some(header(session.as_str())),
            facts: (vec![fact(1), fact(2), fact(3), terminal_fact(4, 2)])
                .into_iter()
                .map(Into::into)
                .collect(),
        },
    )
    .await
    .unwrap();

    let turn = store
        .read_turn_facts(
            &session,
            &TurnId::new("turn-2").unwrap(),
            0,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(turn.facts, vec![fact(2), terminal_fact(4, 2)]);
    assert!(!turn.has_more);
    let open = store.list_open_turns(&session, 0, 8).await.unwrap();
    assert_eq!((open.durable_seq, open.durable_control_seq), (4, 1));
    assert_eq!(
        open.turns
            .iter()
            .map(|turn| turn.turn_id.as_str())
            .collect::<Vec<_>>(),
        vec!["turn-1", "turn-3"]
    );
}

#[tokio::test]
async fn oversized_fact_rows_are_rejected_by_sql_length_before_json_decode() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let session = SessionId::new("session-oversized-row").unwrap();
    store
        .append(AppendBatch {
            session_id: session.clone(),
            expected_seq: 0,
            header: Some(header(session.as_str())),
            facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
        })
        .await
        .unwrap();

    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    log_tamper::mutate_index_json(&connection, session.as_str(), |idx| {
        if let Some(tail_facts) = idx
            .get_mut("tail")
            .and_then(|t| t.get_mut("facts"))
            .and_then(serde_json::Value::as_array_mut)
            && !tail_facts.is_empty()
        {
            tail_facts[0][0] = serde_json::json!(MAXIMUM_SESSION_FACT_BYTES + 1);
        } else {
            idx["segments"][0]["facts"][0][0] = serde_json::json!(MAXIMUM_SESSION_FACT_BYTES + 1);
        }
    });
    drop(connection);

    for error in [
        store
            .read_facts(
                &session,
                0,
                1,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
            )
            .await
            .unwrap_err(),
        store
            .read_turn_facts(
                &session,
                &TurnId::new("turn-1").unwrap(),
                0,
                1,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
            )
            .await
            .unwrap_err(),
    ] {
        assert!(
            matches!(error, StoreError::Corrupt(message) if message.contains("exceeds") && message.contains("session Fact"))
        );
    }

    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    connection
        .execute(
            "UPDATE sessions SET header_json = printf('%.*c', ?1, 'x')
             WHERE session_id = ?2",
            rusqlite::params![
                i64::try_from(MAXIMUM_SESSION_HEADER_BYTES + 1).unwrap(),
                session.as_str()
            ],
        )
        .unwrap();
    drop(connection);
    assert!(
        matches!(store.header(&session).await, Err(StoreError::Corrupt(message)) if message.contains("exceeds") && message.contains("session header"))
    );
    assert!(
        matches!(store.list_recent_sessions(&rsi_agent_store_protocol::ExecutionLocations::all(), None, 1, None).await, Err(StoreError::Corrupt(message)) if message.contains("exceeds") && message.contains("session header"))
    );
}

#[test]
fn dormant_turn_index_corruption_is_lazy_and_explicit_verify_finds_it() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime
        .block_on(store.append(AppendBatch {
            session_id: SessionId::new("session-index-corrupt").unwrap(),
            expected_seq: 0,
            header: Some(header("session-index-corrupt")),
            facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
        }))
        .unwrap();
    runtime
        .block_on(store.append(AppendBatch {
            session_id: SessionId::new("session-valid").unwrap(),
            expected_seq: 0,
            header: Some(header("session-valid")),
            facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
        }))
        .unwrap();
    drop(store);

    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    log_tamper::mutate_index_json(&connection, "session-index-corrupt", |idx| {
        idx["turns"][0]["accepted_seq"] = serde_json::json!(0);
    });
    drop(connection);

    let reopened = SqliteStore::open(root.path()).unwrap();
    assert_eq!(
        runtime
            .block_on(reopened.header(&SessionId::new("session-valid").unwrap()))
            .unwrap()
            .session_id()
            .as_str(),
        "session-valid"
    );
    assert!(matches!(
        runtime.block_on(
            reopened.read_agent_mailbox_summary(
                &SessionId::new("session-index-corrupt").unwrap()
            )
        ),
        Err(StoreError::Corrupt(message)) if message.contains("turn index")
    ));
    let corrupt = SessionId::new("session-index-corrupt").unwrap();
    runtime.block_on(reopened.header(&corrupt)).unwrap();
    assert!(
        matches!(runtime.block_on(reopened.validate_session(&corrupt)),
        Err(StoreError::Corrupt(message)) if message.contains("turn index"))
    );
    assert!(matches!(
        runtime.block_on(reopened.read_turn_facts(
            &corrupt,
            &TurnId::new("turn-1").unwrap(),
            0,
            1,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
        )),
        Err(StoreError::Corrupt(_))
    ));
    drop(reopened);
    let verification = runtime
        .block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                loop {
                    match SqliteStore::verify(root.path()) {
                        Err(StoreError::WriterLocked) => {
                            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                        }
                        result => break result,
                    }
                }
            })
            .await
        })
        .expect("Session-proof flight did not release its writer lease");
    assert!(
        matches!(&verification, Err(StoreError::Corrupt(message)) if message.contains("turn index")),
        "offline verification returned {verification:?}"
    );
}

#[test]
fn mailbox_read_rejects_an_oversized_acceptance_before_loading_its_json() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let session = SessionId::new("session-oversized-mailbox-message").unwrap();
    let message = MessageId::new("message-oversized-mailbox-message").unwrap();
    runtime
        .block_on(store.commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: session.clone(),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                header: Some(header(session.as_str())),
                facts: Vec::new(),
                controls: vec![accepted_message_control(1, &session, &message)],
            }],
            required_active_activations: Vec::new(),
            quiescent_descendants_of: None,
        }))
        .unwrap();

    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let (raw_facts, mut raw_controls) =
        log_tamper::load_raw_records(root.path(), &connection, session.as_str());
    let original_ctrl = raw_controls[0].clone();
    raw_controls[0].encoded_bytes =
        u32::try_from(rsi_agent_session_protocol::MAXIMUM_SESSION_FACT_BYTES + 1).unwrap();
    log_tamper::rewrite_raw_records(
        root.path(),
        &connection,
        session.as_str(),
        true,
        raw_facts.clone(),
        raw_controls,
    );
    drop(connection);

    assert!(matches!(
        runtime.block_on(store.read_agent_mailbox(&session, MailboxRead::WithMessage(message.clone()))),
        Err(StoreError::Corrupt(message))
            if message.contains("Agent control") && message.contains("exceeds")
    ));

    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    log_tamper::rewrite_raw_records(
        root.path(),
        &connection,
        session.as_str(),
        true,
        raw_facts,
        vec![original_ctrl],
    );
    connection
        .execute(
            "UPDATE store_records
             SET payload = json_set(payload, '$.slot.id', printf('%.*c', ?1, 'x'))
             WHERE record_key = ?2",
            rusqlite::params![
                i64::try_from(MAXIMUM_STORE_MAILBOX_PAGE_BYTES + 1).unwrap(),
                format!("pm:{}\x01{}", session.as_str(), message.as_str()),
            ],
        )
        .unwrap();
    drop(connection);
    assert!(matches!(
        runtime.block_on(
            store.read_agent_mailbox(&session, MailboxRead::WithMessage(message.clone()))
        ),
        Err(StoreError::Corrupt(_))
    ));
}

#[test]
fn mailbox_summary_bounds_completion_identity_rows_before_decoding() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let session = SessionId::new("session-corrupt-mailbox-summary").unwrap();
    let message = MessageId::new("message-corrupt-mailbox-summary").unwrap();
    runtime
        .block_on(store.commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: session.clone(),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                header: Some(header(session.as_str())),
                facts: Vec::new(),
                controls: vec![accepted_message_control(1, &session, &message)],
            }],
            required_active_activations: Vec::new(),
            quiescent_descendants_of: None,
        }))
        .unwrap();

    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    // The first excess row also has an invalid identity. Capacity must fail first.
    let corrupt_count = MAXIMUM_PENDING_AGENT_MESSAGES + 1;
    connection
        .execute_batch(&format!(
            "PRAGMA ignore_check_constraints = ON;
             UPDATE store_records
             SET payload = json_remove(json_set(payload, '$.src', 'completion'), '$.rc', '$.rt')
             WHERE substr(record_key, 1, 3) = 'pm:' AND substr(record_key, 4, instr(record_key, char(1)) - 4) = '{session}';

             WITH RECURSIVE counter(value) AS (
                 SELECT 2 UNION ALL SELECT value + 1 FROM counter WHERE value < {corrupt_count}
             )
             INSERT INTO store_records (record_key, payload)
             SELECT 'pm:{session}' || char(1) ||
                    CASE WHEN value = {corrupt_count}
                         THEN printf('%.*c', 257, 'x')
                         ELSE printf('completion-%03d', value) END,
                    json_object(
                        'ac', value,
                        'r', '{session}',
                        'src', 'completion',
                        'd', 'next_step',
                        'at', 1
                    )
             FROM counter;",
            session = session.as_str(),
        ))
        .unwrap();
    drop(connection);

    assert!(matches!(
        runtime.block_on(store.read_agent_mailbox_summary(&session)),
        Err(StoreError::Corrupt(message)) if message == "pending message limit exceeded"
    ));
}

#[test]
fn verify_rejects_a_fabricated_claim_for_a_never_claimed_message() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let session = SessionId::new("session-message-state-corrupt").unwrap();
    let message = MessageId::new("message-state-corrupt").unwrap();
    runtime
        .block_on(store.commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: session.clone(),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                header: Some(header(session.as_str())),
                facts: Vec::new(),
                controls: vec![accepted_message_control(1, &session, &message)],
            }],
            required_active_activations: Vec::new(),
            quiescent_descendants_of: None,
        }))
        .unwrap();
    drop(store);

    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    connection
        .execute(
            "DELETE FROM store_records WHERE record_key = ?1",
            [format!("pm:{}\x01{}", session.as_str(), message.as_str())],
        )
        .unwrap();
    log_tamper::mutate_index_json(&connection, session.as_str(), |idx| {
        idx.as_object_mut().unwrap().insert(
            "settled_messages".into(),
            serde_json::json!([{
                "message_id": message.as_str(),
                "accepted_control_seq": 1,
                "settled_control_seq": 2,
            }]),
        );
    });
    drop(connection);

    let error = SqliteStore::verify(root.path()).unwrap_err();
    assert!(
        matches!(&error, StoreError::Corrupt(_)),
        "unexpected verification error: {error:?}"
    );
}

#[test]
fn indexed_turn_boundary_rejects_fact_json_with_a_different_sequence() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let session = SessionId::new("session-indexed-fact-sequence").unwrap();
    let turn = TurnId::new("turn-1").unwrap();
    runtime
        .block_on(store.append(AppendBatch {
            session_id: session.clone(),
            expected_seq: 0,
            header: Some(header(session.as_str())),
            facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
        }))
        .unwrap();
    drop(store);

    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let (mut raw_facts, raw_controls) =
        log_tamper::load_raw_records(root.path(), &connection, session.as_str());
    raw_facts[0].json = raw_facts[0].json.replacen("\"seq\":1", "\"seq\":2", 1);
    log_tamper::rewrite_raw_records(
        root.path(),
        &connection,
        session.as_str(),
        true,
        raw_facts,
        raw_controls,
    );
    drop(connection);

    let reopened = SqliteStore::open(root.path()).unwrap();
    let error = runtime
        .block_on(reopened.read_turn_boundary(&session, &turn))
        .unwrap_err();
    assert!(
        matches!(&error, StoreError::Corrupt(message) if message.contains("indexed Fact")),
        "{error}"
    );
}

#[test]
fn verify_decodes_every_dormant_session_header() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime
        .block_on(store.append(AppendBatch {
            session_id: SessionId::new("session-header-corrupt").unwrap(),
            expected_seq: 0,
            header: Some(header("session-header-corrupt")),
            facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
        }))
        .unwrap();
    drop(store);

    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    connection
        .execute(
            "UPDATE sessions SET header_json = '{not-json' WHERE session_id = ?1",
            ["session-header-corrupt"],
        )
        .unwrap();
    drop(connection);

    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(message)) if message.contains("session header")
    ));
}

#[test]
fn verify_checks_derived_positions_and_titles_after_a_same_length_fact_edit() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let session = SessionId::new("session-fact-corrupt").unwrap();
    let mut body = fact(1).into_body();
    let SessionFactBody::TurnAccepted { text, .. } = &mut body else {
        unreachable!()
    };
    text.insert_str(0, "The first forty bytes form the indexed prompt title. ");
    runtime
        .block_on(store.append(AppendBatch {
            session_id: session.clone(),
            expected_seq: 0,
            header: Some(header("session-fact-corrupt")),
            facts: vec![Arc::new(SessionFact::new(1, 1, body).unwrap())],
        }))
        .unwrap();
    drop(store);

    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let (mut raw_facts, raw_controls) =
        log_tamper::load_raw_records(root.path(), &connection, "session-fact-corrupt");
    raw_facts[0].json = raw_facts[0].json.replace("text-1", "tamper");
    log_tamper::rewrite_raw_records(
        root.path(),
        &connection,
        "session-fact-corrupt",
        true,
        raw_facts,
        raw_controls,
    );
    drop(connection);

    let reopened = SqliteStore::open(root.path()).unwrap();
    assert_eq!(
        runtime
            .block_on(reopened.header(&session))
            .unwrap()
            .session_id(),
        &session
    );
    let page = runtime
        .block_on(reopened.read_facts(
            &session,
            0,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        ))
        .unwrap();
    assert!(
        matches!(page.facts[0].body(), SessionFactBody::TurnAccepted { text, .. } if text.ends_with("tamper"))
    );
    drop(reopened);

    SqliteStore::verify(root.path()).unwrap();
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    connection
        .execute(
            "UPDATE sessions SET meta_json = json_set(meta_json, '$.t', 'stale')",
            [],
        )
        .unwrap();
    drop(connection);
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(message)) if message.contains("prompt title")
    ));
}

#[test]
fn verify_never_creates_a_missing_store() {
    let parent = tempfile::tempdir().unwrap();
    let missing = parent.path().join("missing-agent-store");

    assert!(matches!(
        SqliteStore::verify(&missing),
        Err(StoreError::NotFound(_))
    ));
    assert!(!missing.exists());
}

#[tokio::test]
async fn admitted_cas_read_preserves_missing_file_identity_and_releases_credit() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let reference = store.put_cas(Arc::from(&b"missing"[..])).await.unwrap();
    std::fs::remove_file(root.path().join("cas").join(&reference.sha256)).unwrap();
    let budget = rsi_api_protocol::ByteBudget::default();
    assert!(matches!(
        store.read_cas(&reference, budget.clone().into()).await,
        Err(StoreError::NotFound(id)) if id == reference.sha256
    ));
    assert_eq!(budget.used(), 0);
}

#[tokio::test]
async fn cas_is_immutable_digest_verified_and_does_not_delete_unowned_files() {
    let root = tempfile::tempdir().unwrap();
    let unrelated = root.path().join("keep-me.txt");
    std::fs::write(&unrelated, b"user-owned").unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let bytes: Arc<[u8]> = Arc::from(&b"immutable"[..]);
    let reference = store.put_cas(bytes.clone()).await.unwrap();
    assert_eq!(
        store
            .read_cas(&reference, rsi_api_protocol::ByteBudget::default().into())
            .await
            .unwrap()
            .as_bytes(),
        bytes.as_ref()
    );
    assert_eq!(b"immutable".len(), b"mutated!!".len());
    std::fs::write(
        root.path().join("cas").join(&reference.sha256),
        b"mutated!!",
    )
    .unwrap();
    assert!(matches!(
        store
            .read_cas(&reference, rsi_api_protocol::ByteBudget::default().into())
            .await,
        Err(StoreError::Corrupt(_))
    ));
    // The caller's recorded length is the physical-read ceiling, before hashing.
    std::fs::write(
        root.path().join("cas").join(&reference.sha256),
        vec![b'x'; 1024 * 1024],
    )
    .unwrap();
    let failure = store
        .read_cas(&reference, rsi_api_protocol::ByteBudget::default().into())
        .await
        .unwrap_err();
    assert!(failure.to_string().contains("exceeds 9 bytes"), "{failure}");
    drop(store);
    assert_eq!(std::fs::read(unrelated).unwrap(), b"user-owned");
}

#[test]
fn reopen_removes_only_orphaned_files_from_the_owned_cas_staging_directory() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    drop(store);
    let staging = root.path().join("cas").join("staging");
    std::fs::create_dir_all(&staging).unwrap();
    let orphan = staging.join("orphan.tmp");
    std::fs::write(&orphan, b"partial CAS object").unwrap();
    let unowned = root.path().join("cas").join("keep-me");
    std::fs::write(&unowned, b"unowned").unwrap();

    let reopened = SqliteStore::open(root.path()).unwrap();
    assert!(!orphan.exists());
    assert_eq!(std::fs::read(unowned).unwrap(), b"unowned");
    drop(reopened);
}

#[test]
fn a_non_file_database_is_rejected_before_staging_cleanup() {
    let root = tempfile::tempdir().unwrap();
    let staging = root.path().join("cas/staging");
    std::fs::create_dir_all(&staging).unwrap();
    let orphan = staging.join("keep");
    std::fs::write(&orphan, b"untouched").unwrap();
    let _socket =
        std::os::unix::net::UnixListener::bind(root.path().join("sessions.sqlite3")).unwrap();

    assert!(matches!(
        SqliteStore::open(root.path()),
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(std::fs::read(orphan).unwrap(), b"untouched");
}

#[test]
fn writer_and_verifier_reject_a_linked_lock_without_touching_its_target() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(outside.path(), b"untouched").unwrap();
    let lock = root.path().join(".writer.lock");
    std::os::unix::fs::symlink(outside.path(), &lock).unwrap();
    assert!(matches!(
        SqliteStore::open(root.path()),
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Invalid(_))
    ));
    assert_eq!(std::fs::read(outside.path()).unwrap(), b"untouched");
    assert!(lock.is_symlink());
}

#[test]
fn writer_lease_is_held_from_open_until_last_clone_drops() {
    use std::os::unix::fs::PermissionsExt as _;

    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let lock = std::fs::metadata(root.path().join(".writer.lock")).unwrap();
    assert_eq!(lock.permissions().mode() & 0o077, 0);
    let clone = store.clone();
    assert!(matches!(
        SqliteStore::open(root.path()),
        Err(StoreError::WriterLocked)
    ));
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::WriterLocked)
    ));
    drop(store);
    assert!(matches!(
        SqliteStore::open(root.path()),
        Err(StoreError::WriterLocked)
    ));
    drop(clone);
    SqliteStore::verify(root.path()).unwrap();
}

#[cfg(unix)]
#[test]
fn verify_accepts_a_clean_read_only_store_copy() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("store ?#% copy");
    std::fs::create_dir(&root).unwrap();
    let (store, _) = SqliteStore::reset_and_open(&root).unwrap();
    drop(store);
    let database = root.join("sessions.sqlite3");
    let writer_lock = root.join(".writer.lock");
    std::fs::set_permissions(&database, std::fs::Permissions::from_mode(0o400)).unwrap();
    std::fs::set_permissions(&writer_lock, std::fs::Permissions::from_mode(0o400)).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o500)).unwrap();

    let result = SqliteStore::verify(&root);

    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(&database, std::fs::Permissions::from_mode(0o600)).unwrap();
    result.unwrap();
    std::fs::remove_file(&writer_lock).unwrap();
    SqliteStore::verify(&root).unwrap();
    assert!(!writer_lock.exists());
}

#[test]
fn verify_refuses_a_snapshot_with_an_uncheckpointed_wal() {
    let live_root = tempfile::tempdir().unwrap();
    drop(SqliteStore::open(live_root.path()).unwrap());
    let live_store = SqliteStore::open(live_root.path()).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime
        .block_on(live_store.append(AppendBatch {
            session_id: SessionId::new("session-in-wal").unwrap(),
            expected_seq: 0,
            header: Some(header("session-in-wal")),
            facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
        }))
        .unwrap();
    let wal = live_root.path().join("sessions.sqlite3-wal");
    assert!(std::fs::metadata(&wal).unwrap().len() > 0);

    let snapshot = tempfile::tempdir().unwrap();
    for name in ["sessions.sqlite3", "sessions.sqlite3-wal", ".writer.lock"] {
        std::fs::copy(live_root.path().join(name), snapshot.path().join(name)).unwrap();
    }

    assert!(matches!(
        SqliteStore::verify(snapshot.path()),
        Err(StoreError::Invalid(message))
            if message.contains("nonempty WAL") && message.contains("cleanly closed")
    ));
    drop(live_store);
}

#[test]
fn fresh_databases_use_small_pages_and_reopen_preserves_existing_geometry() {
    let root = tempfile::tempdir().unwrap();
    let (store, _) = SqliteStore::reset_and_open(root.path()).unwrap();
    drop(store);
    let path = root.path().join("sessions.sqlite3");
    let page_size = |connection: &Connection| {
        connection
            .pragma_query_value(None, "page_size", |row| row.get::<_, u32>(0))
            .unwrap()
    };
    let db = Connection::open(&path).unwrap();
    assert_eq!(page_size(&db), 512);
    db.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA page_size=4096; VACUUM")
        .unwrap();
    assert_eq!(page_size(&db), 4096);
    drop(db);
    drop(SqliteStore::open(root.path()).unwrap());
    assert_eq!(page_size(&Connection::open(&path).unwrap()), 4096);
}

#[test]
fn unsupported_or_incomplete_schema_is_rejected_before_any_write() {
    let current = rsi_agent_store_protocol::AGENT_STORE_SCHEMA_VERSION;
    for (version, partial) in [
        (current, false),
        (50, false),
        (45, false),
        (44, false),
        (43, false),
        (42, false),
        (2, false),
        (0, true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        if partial {
            connection
                .execute_batch("CREATE TABLE legacy (value TEXT) STRICT;")
                .unwrap();
        }
        connection
            .execute_batch(&format!("PRAGMA user_version = {version};"))
            .unwrap();
        drop(connection);
        let database = root.path().join("sessions.sqlite3");
        let original = std::fs::read(&database).unwrap();
        let staging = root.path().join("cas/staging");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(
            staging.join("older-owned-staging"),
            b"preserve rejected-version state",
        )
        .unwrap();
        let result = SqliteStore::open(root.path());
        if version == current {
            assert!(matches!(result, Err(StoreError::Corrupt(_))));
        } else {
            assert!(
                matches!(result, Err(StoreError::SchemaMismatch { actual, .. }) if actual == version)
            );
        }
        assert_eq!(
            std::fs::read(&database).unwrap(),
            original,
            "rejection changed database bytes for schema {version}"
        );
        assert_eq!(
            std::fs::read(staging.join("older-owned-staging")).unwrap(),
            b"preserve rejected-version state"
        );
    }
}

#[test]
fn version_one_with_incompatible_constraints_is_rejected() {
    let root = tempfile::tempdir().unwrap();
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE sessions (
                session_id BLOB,
                header_json INTEGER,
                durable_seq TEXT
             );
             CREATE TABLE facts (
                session_id BLOB,
                seq TEXT,
                fact_json INTEGER
             );
             CREATE TABLE cas_objects (
                sha256 BLOB,
                byte_len TEXT
             );
             PRAGMA user_version = 1;",
        )
        .unwrap();
    drop(connection);

    assert!(matches!(
        SqliteStore::open(root.path()),
        Err(StoreError::Corrupt(_) | StoreError::SchemaMismatch { .. })
    ));
}

#[cfg(unix)]
#[test]
fn symlinked_store_root_is_rejected() {
    use std::os::unix::fs::symlink;
    let parent = tempfile::tempdir().unwrap();
    let real = parent.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let link = parent.path().join("link");
    symlink(&real, &link).unwrap();
    assert!(matches!(
        SqliteStore::open(link),
        Err(StoreError::Invalid(_))
    ));
}

#[cfg(unix)]
#[test]
fn store_tightens_owned_directories_before_opening_durable_files() {
    use std::os::unix::fs::PermissionsExt as _;

    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("store");
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

    let store = SqliteStore::open(&root).unwrap();
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(store.put_cas(Arc::from(&b"permissions"[..])))
        .unwrap();
    drop(store);

    let directories = [root.clone(), root.join("cas"), root.join("cas/staging")];
    let assert_private = || {
        for path in &directories {
            let mode = std::fs::symlink_metadata(path)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o7777, 0o700, "{}", path.display());
        }
    };
    assert_private();
    for path in &directories {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o1700)).unwrap();
    }
    drop(SqliteStore::open(&root).unwrap());
    assert_private();
    drop(SqliteStore::open(&root).unwrap());
    assert_private();
}

#[test]
fn reopening_rejects_linked_staging_before_changing_or_cleaning_it() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("store");
    drop(SqliteStore::open(&root).unwrap());
    let staging = root.join("cas/staging");
    let outside = parent.path().join("outside");
    std::fs::create_dir(root.join("cas")).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o755)).unwrap();
    let file = outside.join("keep");
    std::fs::write(&file, b"keep").unwrap();
    symlink(&outside, &staging).unwrap();
    assert!(matches!(
        SqliteStore::open(&root),
        Err(StoreError::Invalid(_))
    ));
    assert_eq!(std::fs::read(file).unwrap(), b"keep");
    assert_eq!(
        std::fs::metadata(outside).unwrap().permissions().mode() & 0o777,
        0o755
    );
}

#[tokio::test]
async fn verification_derives_activation_lineage_from_the_immutable_header() {
    use rsi_agent_session_protocol::ActivationId;
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let session_id = SessionId::new("lineage-root").unwrap();
    let start = |root_session_id| {
        AgentControlRecord::new(
            1,
            1,
            AgentControlRecordBody::ActivationStarted {
                activation_id: ActivationId::new("lineage-activation").unwrap(),
                root_session_id,
                parent_session_id: None,
                path: AgentPath::root(),
            },
        )
        .unwrap()
    };
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: session_id.clone(),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                header: Some(header(session_id.as_str())),
                facts: Vec::new(),
                controls: vec![start(session_id)],
            }],
            required_active_activations: Vec::new(),
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    let database = root.path().join("sessions.sqlite3");
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
    let corrupted = start(SessionId::new("fabricated-root").unwrap());
    let connection = Connection::open(database).unwrap();
    let (raw_facts, mut raw_controls) =
        log_tamper::load_raw_records(root.path(), &connection, "lineage-root");
    raw_controls[0].json = serde_json::to_string(&corrupted).unwrap();
    raw_controls[0].encoded_bytes = raw_controls[0].json.len() as u32;
    log_tamper::rewrite_raw_records(
        root.path(),
        &connection,
        "lineage-root",
        true,
        raw_facts,
        raw_controls,
    );
    drop(connection);
    assert!(
        matches!(SqliteStore::verify(root.path()), Err(StoreError::Corrupt(message)) if message.contains("lineage"))
    );
}

#[tokio::test]
async fn a_missing_fork_terminal_control_position_is_corruption() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let session_id = SessionId::new("missing-terminal-control").unwrap();
    rsi_agent_testkit::append_history_fixture(
        &store,
        AppendBatch {
            session_id: session_id.clone(),
            expected_seq: 0,
            header: Some(header(session_id.as_str())),
            facts: (vec![fact(1), terminal_fact(2, 1), fact(3)])
                .into_iter()
                .map(Into::into)
                .collect(),
        },
    )
    .await
    .unwrap();
    drop(store);
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    log_tamper::mutate_index_json(&connection, session_id.as_str(), |idx| {
        for turn in idx["turns"].as_array_mut().unwrap().iter_mut() {
            turn.as_object_mut().unwrap().remove("terminal_control_seq");
        }
    });
    drop(connection);
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(matches!(
        store
            .resolve_fork_boundary(
                &session_id,
                &rsi_agent_session_protocol::ForkPoint::before(&TurnId::new("turn-3").unwrap()),
                ForkTurnSelection::All
            )
            .await,
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn cold_control_reads_and_unguarded_commits_reject_missing_mailbox_indexes() {
    for prefix in ["pm:", "aa:"] {
        let root = tempfile::tempdir().unwrap();
        let session = SessionId::new("missing-mailbox-index").unwrap();
        let store = SqliteStore::open(root.path()).unwrap();
        store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: session.clone(),
                    expected_fact_seq: 0,
                    expected_control_seq: 0,
                    header: Some(header(session.as_str())),
                    facts: Vec::new(),
                    controls: vec![
                        accepted_message_control(1, &session, &MessageId::new("pending").unwrap()),
                        AgentControlRecord::new(
                            2,
                            2,
                            AgentControlRecordBody::ActivationStarted {
                                activation_id: rsi_agent_session_protocol::ActivationId::new(
                                    "waiting",
                                )
                                .unwrap(),
                                root_session_id: session.clone(),
                                parent_session_id: None,
                                path: AgentPath::root(),
                            },
                        )
                        .unwrap(),
                        AgentControlRecord::new(
                            3,
                            3,
                            AgentControlRecordBody::ActivationWaitingForDescendants {
                                activation_id: rsi_agent_session_protocol::ActivationId::new(
                                    "waiting",
                                )
                                .unwrap(),
                            },
                        )
                        .unwrap(),
                    ],
                }],
                required_active_activations: Vec::new(),
                quiescent_descendants_of: None,
            })
            .await
            .unwrap();
        assert_eq!(
            store
                .inspect_session(&session)
                .await
                .unwrap()
                .activation_phase,
            Some(rsi_agent_store_protocol::StoreActivationPhase::WaitingForDescendants)
        );
        drop(store);
        let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        connection
            .execute(
                "DELETE FROM store_records WHERE substr(record_key, 1, 3) = ?1",
                [prefix],
            )
            .unwrap();
        drop(connection);
        let store = SqliteStore::open(root.path()).unwrap();
        store.header(&session).await.unwrap();
        assert!(
            matches!(
                store.read_agent_subtree_snapshot(&session).await,
                Err(StoreError::Corrupt(_))
            ),
            "{prefix}"
        );
        assert!(
            matches!(
                store
                    .commit_agent(AtomicAgentCommit {
                        sessions: vec![AtomicSessionAppend {
                            session_id: session.clone(),
                            expected_fact_seq: 0,
                            expected_control_seq: 3,
                            header: None,
                            facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
                            controls: Vec::new(),
                        }],
                        required_active_activations: Vec::new(),
                        quiescent_descendants_of: None,
                    })
                    .await,
                Err(StoreError::Corrupt(_))
            ),
            "{prefix}"
        );
    }
}

#[tokio::test]
async fn cold_activation_guard_rejects_a_fabricated_owner_outside_the_write_set() {
    use rsi_agent_session_protocol::ActivationId;
    use rsi_agent_store_protocol::AgentActivationGuard;
    let root = tempfile::tempdir().unwrap();
    let source = SessionId::new("guard-source").unwrap();
    let destination = SessionId::new("guard-destination").unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: source.clone(),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                header: Some(header(source.as_str())),
                facts: Vec::new(),
                controls: vec![
                    AgentControlRecord::new(
                        1,
                        1,
                        AgentControlRecordBody::ActivationStarted {
                            activation_id: ActivationId::new("real-owner").unwrap(),
                            root_session_id: source.clone(),
                            parent_session_id: None,
                            path: AgentPath::root(),
                        },
                    )
                    .unwrap(),
                ],
            }],
            required_active_activations: Vec::new(),
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    drop(store);
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    connection
        .execute(
            "UPDATE store_records SET payload = json_set(payload, '$.a', 'fabricated-owner') WHERE substr(record_key, 1, 3) = 'aa:'",
            [],
        )
        .unwrap();
    drop(connection);
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(matches!(
        store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: destination.clone(),
                    expected_fact_seq: 0,
                    expected_control_seq: 0,
                    header: Some(header(destination.as_str())),
                    facts: (vec![fact(1)]).into_iter().map(Into::into).collect(),
                    controls: Vec::new(),
                }],
                required_active_activations: vec![AgentActivationGuard {
                    session_id: source,
                    activation_id: ActivationId::new("fabricated-owner").unwrap()
                }],
                quiescent_descendants_of: None,
            })
            .await,
        Err(StoreError::Corrupt(_))
    ));
    assert!(matches!(
        store.header(&destination).await,
        Err(StoreError::NotFound(_))
    ));
}

#[test]
fn rejected_schema_in_an_uncheckpointed_wal_preserves_both_canonical_files() {
    let source = tempfile::tempdir().unwrap();
    let source_db = source.path().join("sessions.sqlite3");
    let writer = Connection::open(&source_db).unwrap();
    writer.execute_batch(&format!(
        "PRAGMA journal_mode = WAL; CREATE TABLE legacy (payload TEXT); INSERT INTO legacy VALUES ('retained'); PRAGMA user_version = {};",
        42,
    )).unwrap();
    let target = tempfile::tempdir().unwrap();
    for name in ["sessions.sqlite3", "sessions.sqlite3-wal"] {
        std::fs::copy(source.path().join(name), target.path().join(name)).unwrap();
    }
    log_tamper::copy_dir_recursive(
        &source.path().join("sessions"),
        &target.path().join("sessions"),
    );
    let before = ["sessions.sqlite3", "sessions.sqlite3-wal"]
        .map(|name| std::fs::read(target.path().join(name)).unwrap());
    assert!(matches!(
        SqliteStore::open(target.path()),
        Err(StoreError::SchemaMismatch { actual: 42, .. })
    ));
    for (name, original) in ["sessions.sqlite3", "sessions.sqlite3-wal"]
        .into_iter()
        .zip(before)
    {
        assert_eq!(
            std::fs::read(target.path().join(name)).unwrap(),
            original,
            "rejection changed {name}"
        );
    }
    drop(writer);
}

#[tokio::test]
async fn current_schema_preflight_reads_the_committed_wal_before_writer_recovery() {
    let source = tempfile::tempdir().unwrap();
    let live = SqliteStore::open(source.path()).unwrap();
    let session = SessionId::new("wal-preflight").unwrap();
    live.append(AppendBatch {
        session_id: session.clone(),
        expected_seq: 0,
        header: Some(header(session.as_str())),
        facts: vec![Arc::new(fact(1))],
    })
    .await
    .unwrap();
    let target = tempfile::tempdir().unwrap();
    for name in ["sessions.sqlite3", "sessions.sqlite3-wal"] {
        std::fs::copy(source.path().join(name), target.path().join(name)).unwrap();
    }
    log_tamper::copy_dir_recursive(
        &source.path().join("sessions"),
        &target.path().join("sessions"),
    );
    let recovered = SqliteStore::open(target.path()).unwrap();
    assert_eq!(
        recovered.header(&session).await.unwrap(),
        header(session.as_str())
    );
    assert_eq!(
        recovered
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
    drop(recovered);
    SqliteStore::verify(target.path()).unwrap();
    drop(live);
}

async fn fill_large_mixed_mailbox(store: &SqliteStore, session: &SessionId) {
    for first in (1..=35_u64).step_by(8) {
        let controls = (first..=(first + 7).min(35))
            .map(|seq| {
                let next_step = seq > 33;
                let delivery = if next_step {
                    rsi_agent_session_protocol::MessageDelivery::NextStep
                } else {
                    rsi_agent_session_protocol::MessageDelivery::NextTurn
                };
                AgentControlRecord::new(
                    seq,
                    seq,
                    AgentControlRecordBody::MessageAccepted {
                        message: AgentMessage {
                            message_id: MessageId::new(format!("input-{seq}")).unwrap(),
                            source: AgentMessageSource::Human { attribution: None },
                            content: vec![AgentMessageContent::Text {
                                text: if next_step {
                                    format!("follow-up-{seq}")
                                } else {
                                    "x".repeat(1024 * 1024 - 256)
                                },
                            }],
                            options: MessageOptions::default(),
                        },
                        root_session_id: session.clone(),
                        delivery,
                        bound_turn_id: None,
                        target: if next_step {
                            MessageTarget::NextStep
                        } else {
                            MessageTarget::NextTurn
                        },
                        wake_required: !next_step,
                    },
                )
                .unwrap()
            })
            .collect();
        store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: session.clone(),
                    expected_fact_seq: 0,
                    expected_control_seq: first - 1,
                    header: (first == 1).then(|| header(session.as_str())),
                    facts: vec![],
                    controls,
                }],
                required_active_activations: vec![],
                quiescent_descendants_of: None,
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn step_mailbox_reaches_steers_beyond_a_full_page_of_next_turn_messages() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let session = SessionId::new("mixed-mailbox").unwrap();
    fill_large_mixed_mailbox(&store, &session).await;
    let all = store
        .read_agent_mailbox(&session, MailboxRead::All)
        .await
        .unwrap();
    assert_eq!(all.pending_count, 35);
    assert!(all.pending.len() < all.pending_count);
    let last = MessageId::new("input-35").unwrap();
    let with_last = store
        .read_agent_mailbox(&session, MailboxRead::WithMessage(last.clone()))
        .await
        .unwrap();
    assert_eq!(with_last.pending_count, all.pending_count);
    assert_eq!(with_last.pending, all.pending);
    assert_eq!(with_last.selected.unwrap().message.message_id, last);
    let submission = store
        .read_mailbox_selection(
            &session,
            MailboxSelection::Submit(MessageId::new("new-input").unwrap()),
        )
        .await
        .unwrap();
    assert!(submission.selected.is_none());
    assert_eq!(submission.durable_control_seq, all.durable_control_seq);
    assert_eq!(submission.pending.len(), all.pending_count);
    assert_eq!(submission.pending.last().unwrap().accepted_control_seq, 35);
    assert!(
        all.pending
            .iter()
            .all(|entry| entry.target == MessageTarget::NextTurn)
    );
    let step = store
        .read_mailbox_selection(&session, MailboxSelection::Step)
        .await
        .unwrap();
    assert_eq!(step.pending.len(), 2);
    assert_eq!(step.durable_control_seq, all.durable_control_seq);
    assert_eq!(
        step.pending
            .iter()
            .map(|entry| entry.accepted_control_seq)
            .collect::<Vec<_>>(),
        [34, 35]
    );
    assert!(
        step.pending
            .iter()
            .all(|entry| entry.target == MessageTarget::NextStep)
    );
    let claim = store
        .read_mailbox_selection(
            &session,
            MailboxSelection::Wake(MessageId::new("input-33").unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(claim.pending.len(), 3);
    assert!(claim.has_ordinary_pending_turn);
    assert_eq!(claim.durable_control_seq, all.durable_control_seq);
    assert_eq!(claim.selected.unwrap().accepted_control_seq, 33);
    assert_eq!(
        claim
            .pending
            .iter()
            .map(|entry| entry.accepted_control_seq)
            .collect::<Vec<_>>(),
        [33, 34, 35]
    );
}

#[tokio::test]
async fn exact_message_read_does_not_decode_unrelated_pending_payloads() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let session = SessionId::new("exact-message").unwrap();
    let selected = MessageId::new("selected").unwrap();
    let unrelated = MessageId::new("unrelated").unwrap();
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: session.clone(),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                header: Some(header(session.as_str())),
                facts: vec![],
                controls: vec![
                    accepted_message_control(1, &session, &selected),
                    accepted_message_control(2, &session, &unrelated),
                ],
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    let expected = store
        .read_agent_message(&session, &selected)
        .await
        .unwrap()
        .unwrap();
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let (raw_facts, mut raw_controls) =
        log_tamper::load_raw_records(root.path(), &connection, session.as_str());
    raw_controls[1].json = "{}".into();
    raw_controls[1].encoded_bytes = 2;
    log_tamper::rewrite_raw_records(
        root.path(),
        &connection,
        session.as_str(),
        true,
        raw_facts,
        raw_controls,
    );
    drop(connection);
    let exact = store
        .read_mailbox_selection(&session, MailboxSelection::Exact(selected.clone()))
        .await
        .unwrap();
    assert_eq!(exact.selected.as_ref(), Some(&expected));
    assert!(exact.pending.is_empty());
    let admission = store
        .read_mailbox_selection(&session, MailboxSelection::Submit(selected.clone()))
        .await
        .unwrap();
    assert_eq!(admission.selected.as_ref(), Some(&expected));
    assert_eq!(admission.pending.len(), 2);
    assert_eq!(admission.pending[1].message_id, unrelated);
    assert_eq!(admission.durable_control_seq, exact.durable_control_seq);
    let claim = store
        .read_mailbox_selection(&session, MailboxSelection::Wake(selected.clone()))
        .await
        .unwrap();
    assert_eq!(claim.pending.len(), 1);
    assert!(claim.has_ordinary_pending_turn);
    assert_eq!(claim.pending[0].message_id, selected);
    assert!(matches!(
        store.read_agent_message(&session, &unrelated).await,
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(
        store
            .read_mailbox_selection(&session, MailboxSelection::Step)
            .await
            .unwrap()
            .pending
            .len(),
        0
    );
    assert!(matches!(
        store.read_agent_mailbox(&session, MailboxRead::All).await,
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn queue_store_atomic_order_and_receipt_contract() {
    let temporary = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(temporary.path()).unwrap();
    rsi_agent_testkit::assert_queue_store_contract(&store, header("queue-contract")).await;
    drop(store);
    SqliteStore::verify(temporary.path()).unwrap();
    let store = SqliteStore::open(temporary.path()).unwrap();
    assert_eq!(
        store
            .queue_mutation_count(&SessionId::new("queue-contract").unwrap())
            .await
            .unwrap(),
        4101
    );
    drop(store);
    let connection = Connection::open(temporary.path().join("sessions.sqlite3")).unwrap();
    // A valid canonical acceptance is still the wrong coordinate for this receipt.
    log_tamper::mutate_index_json(&connection, "queue-contract", |idx| {
        idx["queue_mutations"]["replace"] = serde_json::json!(66);
    });
    drop(connection);
    assert!(
        matches!(SqliteStore::verify(temporary.path()), Err(StoreError::Corrupt(message)) if message.contains("queue receipt index"))
    );
}

#[tokio::test]
async fn pending_option_projection_avoids_payload_reads_and_detects_index_drift_on_reopen() {
    let root = tempfile::tempdir().unwrap();
    let session = SessionId::new("pending-options").unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let controls = (1..=2)
        .map(|seq| {
            let accepted = accepted_message_control(
                seq,
                &session,
                &MessageId::new(format!("message-{seq}")).unwrap(),
            );
            let mut body = accepted.body().clone();
            if let AgentControlRecordBody::MessageAccepted { message, .. } = &mut body
                && seq == 2
            {
                message.options.sandbox = Some(rsi_sandbox::SandboxMode::ReadOnly);
            }
            AgentControlRecord::new(seq, seq, body).unwrap()
        })
        .collect();
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: session.clone(),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                header: Some(header(session.as_str())),
                facts: vec![],
                controls,
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    let pending = store.inspect_session(&session).await.unwrap().pending;
    assert_eq!(
        pending
            .iter()
            .map(|row| row.has_turn_options)
            .collect::<Vec<_>>(),
        [false, true]
    );
    // Corruption injection after preparation proves the warm metadata path does not
    // inspect message payloads. An ordinary writer cannot mutate these immutable rows.
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let (raw_facts, raw_controls) =
        log_tamper::load_raw_records(root.path(), &connection, session.as_str());
    let mut broken_controls = raw_controls.clone();
    broken_controls[0].json = "{}".into();
    broken_controls[0].encoded_bytes = 2;
    log_tamper::rewrite_raw_records(
        root.path(),
        &connection,
        session.as_str(),
        true,
        raw_facts.clone(),
        broken_controls,
    );
    assert_eq!(
        store.inspect_session(&session).await.unwrap().pending,
        pending
    );
    let latest = store
        .read_conversation_facts_before(&session, 0, 1, 8192)
        .await
        .unwrap();
    assert_eq!(latest.pending, pending);
    assert_eq!(latest.durable_control_seq, 2);
    assert!(!latest.inbox_paused);
    log_tamper::rewrite_raw_records(
        root.path(),
        &connection,
        session.as_str(),
        true,
        raw_facts,
        raw_controls,
    );
    connection
        .execute(
            "UPDATE store_records SET payload = json_set(payload, '$.o', json('true')) WHERE substr(record_key, 1, 3) = 'pm:' AND substr(record_key, instr(record_key, char(1)) + 1) = 'message-1'",
            [],
        )
        .unwrap();
    drop(connection);
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(matches!(
        store.inspect_session(&session).await,
        Err(StoreError::Corrupt(_))
    ));
    drop(store);
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn activity_metadata_avoids_corrupt_history_and_offline_audit_detects_projection_tampering() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    rsi_agent_testkit::assert_activity_store_contract(&store, &header("activity-template")).await;
    drop(store);
    let database = root.path().join("sessions.sqlite3");
    let connection = Connection::open(&database).unwrap();
    connection
        .execute(
            "UPDATE sessions SET last_activity_ms = 999 WHERE session_id = 'activity-a'",
            [],
        )
        .unwrap();
    drop(connection);
    assert!(
        matches!(SqliteStore::verify(root.path()), Err(StoreError::Corrupt(message)) if message.contains("activity index"))
    );
    let connection = Connection::open(&database).unwrap();
    let (mut raw_facts, raw_controls) =
        log_tamper::load_raw_records(root.path(), &connection, "activity-a");
    raw_facts[0].json = "\"not a Fact\"".into();
    raw_facts[0].logical_bytes = raw_facts[0].json.len() as u32;
    log_tamper::rewrite_raw_records(
        root.path(),
        &connection,
        "activity-a",
        true,
        raw_facts,
        raw_controls,
    );
    connection
        .execute(
            "UPDATE sessions SET last_activity_ms = 60, header_json = 'not json' WHERE session_id = 'activity-a'",
            [],
        )
        .unwrap();
    drop(connection);
    let store = SqliteStore::open(root.path()).unwrap();
    let page = store
        .list_session_activity(
            &rsi_agent_store_protocol::ExecutionLocations::all(),
            rsi_agent_store_protocol::ActivityScope::All,
            None,
            64,
        )
        .await
        .unwrap();
    let damaged = page
        .sessions
        .iter()
        .find(|row| row.session_id.as_str() == "activity-a")
        .expect("activity metadata includes the Session whose history is corrupt");
    assert!(
        store
            .session_order_seed(&rsi_agent_store_protocol::ExecutionLocations::all(), None)
            .await
            .is_ok()
    );
    assert!(matches!(
        store.header(&damaged.session_id).await,
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn sqlite_activity_membership_is_complete_at_64_65_and_1024_and_rejects_1025() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    rsi_agent_testkit::assert_activity_membership_bounds(&store, &header("activity-template"))
        .await;
}

#[tokio::test]
async fn workflow_cas_admission_precedes_allocation_and_clones_retain_credit() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let object = store.put_cas(Arc::from(&b"workflow"[..])).await.unwrap();
    let budget = rsi_api_protocol::ByteBudget::new(8).unwrap();
    let read = store
        .read_cas(&object, budget.clone().into())
        .await
        .unwrap();
    assert_eq!(budget.used(), 8);
    let clone = read.clone();
    drop(read);
    assert_eq!(budget.used(), 8);
    assert!(matches!(
        store.read_cas(&object, budget.clone().into()).await,
        Err(StoreError::ReadCapacity)
    ));
    drop(clone);
    assert_eq!(budget.used(), 0);
    assert_eq!(
        store
            .read_cas(&object, budget.into())
            .await
            .unwrap()
            .as_bytes(),
        b"workflow"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn workflow_cas_rejects_leaf_and_directory_symlinks_without_retaining_credit() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let object = store.put_cas(Arc::from(&b"workflow"[..])).await.unwrap();
    let budget = rsi_api_protocol::ByteBudget::new(8).unwrap();
    let cas = root.path().join("cas");
    let leaf = cas.join(&object.sha256);
    let saved = root.path().join("saved-object");
    std::fs::rename(&leaf, &saved).unwrap();
    symlink(&saved, &leaf).unwrap();
    assert!(
        store
            .read_cas(&object, budget.clone().into())
            .await
            .is_err()
    );
    assert_eq!(budget.used(), 0);
    std::fs::remove_file(&leaf).unwrap();
    std::fs::rename(&saved, &leaf).unwrap();
    let saved_directory = root.path().join("saved-cas");
    std::fs::rename(&cas, &saved_directory).unwrap();
    symlink(&saved_directory, &cas).unwrap();
    assert!(
        store
            .read_cas(&object, budget.clone().into())
            .await
            .is_err()
    );
    assert_eq!(budget.used(), 0);
}

#[tokio::test]
async fn program_history_projects_bounded_heads_and_rechecks_warm_correlations() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let (session, run) = Box::pin(rsi_agent_testkit::assert_program_store_contract(
        &store,
        &header("history-projection"),
        &fact(1),
    ))
    .await;
    let seed = store
        .read_watermarks(&session)
        .await
        .unwrap()
        .durable_control_seq;
    let page = store
        .list_program_history(&session, seed, None, 16)
        .await
        .unwrap();
    assert_eq!(
        page.runs[0],
        store
            .read_program_records(&session, &run)
            .await
            .unwrap()
            .unwrap()
            .head
    );
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let orig_idx = log_tamper::read_index_json(&connection, session.as_str());
    let orig_head = orig_idx["program_runs"][0]["head"].clone();
    let mut oversized_head = orig_head.clone();
    oversized_head["run_id"] = serde_json::json!("x".repeat(4097));
    let mut flipped_outcome = orig_head.clone();
    flipped_outcome["terminal"] = serde_json::json!(!orig_head["terminal"].as_bool().unwrap());
    let mut foreign_creator = orig_head.clone();
    foreign_creator["creator_turn_id"] = serde_json::json!("");
    let mut mismatched_first = orig_head.clone();
    mismatched_first["first_control_seq"] = serde_json::json!(seed + 1);
    let mut zero_bytes = orig_head.clone();
    zero_bytes["encoded_bytes"] = serde_json::json!(0);

    for bad_head in [
        oversized_head,
        flipped_outcome,
        foreign_creator,
        mismatched_first,
        zero_bytes,
    ] {
        log_tamper::mutate_index_json(&connection, session.as_str(), |idx| {
            idx["program_runs"][0]["head"] = bad_head.clone();
        });
        assert!(matches!(
            store.list_program_history(&session, seed, None, 16).await,
            Err(StoreError::Corrupt(_))
        ));
    }
    log_tamper::mutate_index_json(&connection, session.as_str(), |idx| {
        idx["program_runs"][0]["head"] = orig_head.clone();
    });
    assert_eq!(
        store
            .list_program_history(&session, seed, None, 16)
            .await
            .unwrap()
            .runs,
        page.runs
    );
    drop(connection);
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn cas_payload_and_publication_both_reject_symlink_entries_without_retaining_credit() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let body: Arc<[u8]> = Arc::from(&b"immutable"[..]);
    let reference = store.put_cas(body.clone()).await.unwrap();
    let path = root.path().join("cas").join(&reference.sha256);
    let original = root.path().join("original-cas");
    std::fs::rename(&path, &original).unwrap();
    std::os::unix::fs::symlink(&original, path).unwrap();
    let budget = rsi_api_protocol::ByteBudget::default();
    assert!(matches!(
        store.read_cas(&reference, budget.clone().into()).await,
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(budget.used(), 0);
    assert!(matches!(
        store.put_cas(body).await,
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(std::fs::read(original).unwrap(), b"immutable");
}

#[cfg(unix)]
#[tokio::test]
async fn cas_read_rejects_a_symlinked_parent_as_corruption() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let reference = store.put_cas(Arc::from(&b"immutable"[..])).await.unwrap();
    let cas = root.path().join("cas");
    let moved = root.path().join("moved-cas");
    std::fs::rename(&cas, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &cas).unwrap();
    let budget = rsi_api_protocol::ByteBudget::default();
    assert!(matches!(
        store.read_cas(&reference, budget.clone().into()).await,
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(budget.used(), 0);
}

#[tokio::test]
async fn cas_read_distinguishes_capacity_from_invalid_admission_in_both_stores() {
    let root = tempfile::tempdir().unwrap();
    let stores: [Arc<dyn SessionStore>; 2] = [
        Arc::new(rsi_agent_testkit::MemoryStore::new()),
        Arc::new(SqliteStore::open(root.path()).unwrap()),
    ];
    for store in stores {
        let object = store.put_cas(Arc::from(&b"workflow"[..])).await.unwrap();
        let result = store
            .read_cas(
                &object,
                rsi_api_protocol::ByteAdmission::new(|_| {
                    Err(rsi_api_protocol::ApiError::Invalid(
                        "broken admission".into(),
                    ))
                }),
            )
            .await;
        assert!(matches!(result, Err(StoreError::Invalid(_))), "{result:?}");
        let result = store
            .read_cas(
                &object,
                rsi_api_protocol::ByteAdmission::new(|_| Err(rsi_api_protocol::ApiError::Capacity)),
            )
            .await;
        assert!(
            matches!(result, Err(StoreError::ReadCapacity)),
            "{result:?}"
        );
        let budget = rsi_api_protocol::ByteBudget::new(64).unwrap();
        let allocator = budget.clone();
        let result = store
            .read_cas(
                &object,
                rsi_api_protocol::ByteAdmission::new(move |bytes| allocator.reserve(bytes + 1)),
            )
            .await;
        assert!(matches!(result, Err(StoreError::Invalid(_))), "{result:?}");
        assert_eq!(
            budget.used(),
            0,
            "malformed reservation must release its guard"
        );
    }
}

async fn durable_control_seq(store: &SqliteStore, id: &SessionId) -> u64 {
    store
        .read_controls(
            id,
            0,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap()
        .durable_seq
}
