//! Linux native PTY through the authenticated UDS Session API.
use super::*;
use rsi_session_protocol::{
    SessionHandle,
    terminal::{
        AgentTerminal, Attachment, InputState, Operation, PtyError, Reply, Request, Size, Terminal,
    },
};
async fn create(daemon: &DaemonFixture, fixture: &Fixture, id: &str) -> Arc<dyn SessionHandle> {
    daemon
        .connection
        .session_service()
        .create(CreateSession {
            fork: None,
            workspace_id: daemon
                .connection
                .workspace_registry()
                .get_or_create(&fixture.workspace)
                .await
                .unwrap()
                .id,
            session_id: SessionId::new(id).unwrap(),
            agent_preset_id: None,
        })
        .await
        .unwrap()
}
fn read_from_start(attachment: &Attachment) -> Request {
    Request::Operate {
        operation: Operation::Read {
            terminal: attachment.terminal.id.clone(),
            attachment: attachment.id.clone(),
            stream_epoch: attachment.stream_epoch,
            cursor: 0,
            wait_for_output: false,
        },
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires native Linux Bubblewrap namespaces and a controlling PTY"]
#[allow(clippy::too_many_lines)] // One lifecycle proves the exact public API and retained IDs across restart.
async fn uds_terminals_publish_a_blank_session_keep_facts_unchanged_and_retire() {
    let (endpoint, provider) = provider().await;
    let fixture = fixture(&endpoint);
    let daemon = DaemonFixture::new(&fixture).await;
    let handle = create(&daemon, &fixture, "terminal-session").await;
    let size = Size {
        rows: 24,
        columns: 80,
    };
    let open = |key: &str, shell| Request::Create {
        key: key.into(),
        size,
        shell,
        title: None,
    };
    let draft = handle.draft_snapshot().await.unwrap();
    assert!(matches!(
        handle
            .terminal(open("unknown", Some("missing-shell".into())))
            .await,
        Err(SessionError::Terminal(PtyError::Invalid(_)))
    ));
    handle
        .terminal(Request::CloseKey {
            key: "preclosed".into(),
        })
        .await
        .unwrap();
    assert!(matches!(
        handle.terminal(open("preclosed", None)).await,
        Err(SessionError::TerminalKeyRetired)
    ));
    assert_eq!(handle.draft_snapshot().await.unwrap(), draft);
    let request = open("public-api-shell", None);
    let (first, retry) = tokio::join!(
        handle.terminal(request.clone()),
        handle.terminal(request.clone())
    );
    assert_eq!(first, retry);
    let Reply::Attached(writer) = first.unwrap() else {
        panic!()
    };
    let history = handle.history_before(None, 128).await.unwrap();
    assert!(history.facts.is_empty());
    let before = history.durable_seq;
    assert!(matches!(
        handle
            .terminal(Request::Create {
                key: "public-api-shell".into(),
                size: Size {
                    columns: size.columns + 1,
                    ..size
                },
                shell: None,
                title: None,
            })
            .await,
        Err(SessionError::Terminal(PtyError::Invalid(_)))
    ));
    let other = create(&daemon, &fixture, "other-terminal-session").await;
    run_message_to_terminal(&other, "publish-other").await;
    assert_eq!(
        other
            .terminal(Request::CloseKey {
                key: "public-api-shell".into()
            })
            .await
            .unwrap(),
        Reply::Done
    );
    assert!(matches!(
        other
            .terminal(Request::Operate {
                operation: Operation::Attach {
                    terminal: writer.terminal.id.clone()
                }
            })
            .await,
        Err(SessionError::Terminal(PtyError::Unavailable(_)))
    ));
    let mut output = handle
        .observe_terminal_output(read_from_start(&writer))
        .await
        .unwrap();
    let initial = output.next().await.unwrap().unwrap();
    assert_eq!(initial.cursor, 0);
    let bytes =
        b"printf 'saved by PTY' > terminal-result.txt; printf '\\036RSI_NATIVE_READY\\037\\n'\n"
            .to_vec();
    let Reply::Input(receipt) = handle
        .terminal(Request::Operate {
            operation: Operation::Input {
                terminal: writer.terminal.id.clone(),
                attachment: writer.id.clone(),
                epoch: 1,
                sequence: 1,
                bytes: bytes.clone(),
            },
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(receipt.result, InputState::Accepted { bytes: bytes.len() });
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut text = String::new();
        while !text.contains("\x1eRSI_NATIVE_READY\x1f") {
            text.push_str(&output.next().await.unwrap().unwrap().text);
            assert!(text.len() < 256 * 1024);
        }
    })
    .await
    .unwrap();
    drop(output);
    assert_eq!(
        std::fs::read(fixture.workspace.join("terminal-result.txt")).unwrap(),
        b"saved by PTY"
    );
    assert_eq!(
        handle.history_before(None, 128).await.unwrap().durable_seq,
        before
    );
    let Reply::Attached(reader) = handle
        .terminal(Request::Operate {
            operation: Operation::Attach {
                terminal: writer.terminal.id.clone(),
            },
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_ne!(
        reader.terminal.controller.as_deref(),
        Some(reader.id.as_str())
    );
    let Reply::Output(snapshot) = handle.terminal(read_from_start(&reader)).await.unwrap() else {
        panic!()
    };
    assert!(snapshot.text.contains("RSI_NATIVE_READY"));
    let Reply::Terminal(taken) = handle
        .terminal(Request::Operate {
            operation: Operation::Takeover {
                terminal: writer.terminal.id.clone(),
                attachment: reader.id.clone(),
            },
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(taken.controller_epoch, 2);
    assert!(matches!(
        handle
            .terminal(Request::Operate {
                operation: Operation::Input {
                    terminal: writer.terminal.id.clone(),
                    attachment: writer.id.clone(),
                    epoch: 1,
                    sequence: 2,
                    bytes: b"bad".to_vec()
                }
            })
            .await,
        Err(SessionError::Terminal(PtyError::StaleController))
    ));
    handle
        .terminal(Request::Operate {
            operation: Operation::Detach {
                terminal: writer.terminal.id.clone(),
                attachment: writer.id.clone(),
                epoch: 1,
            },
        })
        .await
        .unwrap();
    let id = handle.header().await.unwrap().session_id().clone();
    drop(handle);
    let resumed = daemon
        .connection
        .session_service()
        .attach(&id)
        .await
        .unwrap();
    let Reply::List(list) = resumed
        .terminal(Request::Operate {
            operation: Operation::List,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(list.len(), 1);
    resumed
        .terminal(Request::Operate {
            operation: Operation::CloseAll,
        })
        .await
        .unwrap();
    assert_eq!(
        resumed
            .terminal(Request::Operate {
                operation: Operation::List
            })
            .await
            .unwrap(),
        Reply::List(vec![])
    );
    assert!(matches!(
        resumed.terminal(request).await,
        Err(SessionError::TerminalKeyRetired)
    ));
    let close = Request::CloseKey {
        key: "racing-close".into(),
    };
    let (_, closed) = tokio::join!(
        resumed.terminal(open("racing-close", None)),
        resumed.terminal(close.clone())
    );
    assert_eq!(closed.unwrap(), Reply::Done);
    assert_eq!(resumed.terminal(close).await.unwrap(), Reply::Done);
    assert!(matches!(
        resumed.terminal(open("racing-close", None)).await,
        Err(SessionError::TerminalKeyRetired)
    ));
    assert_eq!(
        resumed
            .terminal(Request::Operate {
                operation: Operation::List
            })
            .await
            .unwrap(),
        Reply::List(vec![])
    );
    let Reply::Attached(retired) = resumed
        .terminal(open("replacement-shell", None))
        .await
        .unwrap()
    else {
        panic!()
    };
    daemon.shutdown().await;
    drop(resumed);
    drop(other);
    let restarted = DaemonFixture::new(&fixture).await;
    let attached = restarted
        .connection
        .session_service()
        .attach(&id)
        .await
        .unwrap();
    assert_eq!(
        attached
            .terminal(Request::Operate {
                operation: Operation::List
            })
            .await
            .unwrap(),
        Reply::List(vec![])
    );
    assert!(matches!(
        attached
            .terminal(Request::Operate {
                operation: Operation::Attach {
                    terminal: retired.terminal.id
                }
            })
            .await,
        Err(SessionError::Terminal(PtyError::Unavailable(_)))
    ));
    assert_eq!(
        attached
            .history_before(None, 128)
            .await
            .unwrap()
            .durable_seq,
        before
    );
    restarted.shutdown().await;
    provider.abort();
}

async fn open_agent_and_attach_user(
    handle: &Arc<dyn SessionHandle>,
    stopped: &tokio_util::sync::CancellationToken,
) -> (Box<dyn AgentTerminal>, Attachment) {
    use futures_util::StreamExt as _;
    use rsi_sandbox::SandboxMode;
    use rsi_session_protocol::{SurfaceSource, SurfaceUpdate, SurfaceView, terminal::AgentRequest};

    let size = Size {
        columns: 80,
        rows: 24,
    };
    let mut openings = handle
        .clone()
        .observe_surface(SurfaceView::draft().one(SurfaceSource::AgentTerminals))
        .await
        .unwrap();
    assert!(futures_util::poll!(openings.next()).is_pending());
    let agent = handle
        .clone()
        .open_agent_terminal(AgentRequest {
            key: "executor".into(),
            title: "Agent build".into(),
            shell: None,
            size,
            sandbox: SandboxMode::WorkspaceWrite,
            stopped: stopped.clone(),
        })
        .await
        .unwrap();
    let start = agent.status().unwrap();
    let SurfaceUpdate::AgentTerminals(shells) =
        tokio::time::timeout(std::time::Duration::from_secs(2), openings.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
    else {
        panic!("expected Agent shell")
    };
    assert_eq!(shells.len(), 1);
    assert_eq!(shells[0].id, start.id);
    assert_eq!(shells[0].key, "executor");
    assert_eq!(shells[0].title, "Agent build");
    drop(openings);
    assert_eq!(start.sandbox, SandboxMode::WorkspaceWrite);
    assert!(!start.can_hand_back);
    assert!(
        handle
            .terminal(Request::Create {
                key: "executor".into(),
                title: None,
                size,
                shell: None
            })
            .await
            .is_err()
    );
    let id = start.id;
    let forged = Request::Operate {
        operation: Operation::Input {
            terminal: id.clone(),
            attachment: start.controller.unwrap(),
            epoch: start.controller_epoch,
            sequence: 1,
            bytes: b"false".to_vec(),
        },
    };
    assert_eq!(forged.validate(), Err(PtyError::StaleController));
    assert!(handle.terminal(forged).await.is_err());
    let Reply::Attached(human) = handle
        .terminal(Request::Operate {
            operation: Operation::Attach { terminal: id },
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    (agent, human)
}

async fn take_over(handle: &dyn SessionHandle, human: &Attachment) -> Terminal {
    let operation = Operation::Takeover {
        terminal: human.terminal.id.clone(),
        attachment: human.id.clone(),
    };
    let Reply::Terminal(writer) = handle
        .terminal(Request::Operate { operation })
        .await
        .unwrap()
    else {
        panic!("expected a takeover receipt")
    };
    writer
}

fn hand_back(human: &Attachment, epoch: u64) -> Request {
    Request::Operate {
        operation: Operation::HandBack {
            terminal: human.terminal.id.clone(),
            attachment: human.id.clone(),
            epoch,
        },
    }
}

async fn assert_shell_output(agent: &dyn AgentTerminal, epoch: u64, command: &[u8], marker: &str) {
    use futures_util::StreamExt as _;
    let mut output = agent.output();
    let sent = agent.input(epoch, 1, command.to_vec()).await.unwrap();
    assert_eq!(
        sent.result,
        InputState::Accepted {
            bytes: command.len()
        }
    );
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut text = String::new();
        while !text.contains(marker) {
            text.push_str(&output.next().await.unwrap().unwrap().text);
        }
    })
    .await
    .unwrap();
}

async fn assert_original_executor_resumes(
    running: &RunningRsi,
    fixture: &Fixture,
    handle: &dyn SessionHandle,
    agent: &dyn AgentTerminal,
    human: &Attachment,
) {
    use serde_json::json;

    // PTY publication can precede Bubblewrap resolving the workspace.
    // Move the directory only once the shell actually runs inside it.
    let epoch = human.terminal.controller_epoch;
    assert_shell_output(
        agent,
        epoch,
        b"printf '\\036READY\\037\\n'\n",
        "\x1eREADY\x1f",
    )
    .await;
    let writer = take_over(handle, human).await;
    assert!(writer.can_hand_back);
    assert!(matches!(
        agent.input(epoch, 2, b"false".to_vec()).await,
        Err(SessionError::Terminal(PtyError::StaleController))
    ));
    let relocated = fixture.workspace.with_file_name("relocated");
    std::fs::rename(&fixture.workspace, &relocated).unwrap();
    let stale = handle
        .terminal(hand_back(human, writer.controller_epoch))
        .await;
    std::fs::rename(&relocated, &fixture.workspace).unwrap();
    assert!(stale.is_err());
    let receipt = session_wire(
        running,
        rsi_api_protocol::CallOrigin::Local,
        rsi_session_api::Operation::Terminal,
        &json!("agent-terminal"),
        json!(hand_back(human, writer.controller_epoch)),
    )
    .await
    .unwrap();
    let restored = agent.status().unwrap();
    assert_eq!(receipt["body"], json!(Reply::Terminal(restored.clone())));
    assert_eq!(restored.controller_epoch, writer.controller_epoch + 1);
    assert!(
        handle
            .terminal(hand_back(human, writer.controller_epoch))
            .await
            .is_err()
    );
    assert_shell_output(
        agent,
        restored.controller_epoch,
        b"printf 'agent resumed' > returned.txt; printf '\\036RETURNED\\037\\n'\n",
        "\x1eRETURNED\x1f",
    )
    .await;
    assert_eq!(
        std::fs::read(fixture.workspace.join("returned.txt")).unwrap(),
        b"agent resumed"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires native Linux Bubblewrap namespaces and a controlling PTY"]
async fn agent_terminal_returns_only_to_the_original_live_executor_with_current_authority() {
    use rsi_agent_session_protocol::SessionPermission;
    use serde_json::json;

    let (endpoint, provider) = provider().await;
    let fixture = fixture(&endpoint);
    let running = fixture.boot().await;
    let handle = create_standard_session(&running, &fixture, "agent-terminal").await;
    run_message_to_terminal(&handle, "publish-agent-shell").await;
    let before = handle.history_before(None, 128).await.unwrap().durable_seq;
    let stopped = tokio_util::sync::CancellationToken::new();
    let (agent, human) = open_agent_and_attach_user(&handle, &stopped).await;
    assert_original_executor_resumes(&running, &fixture, handle.as_ref(), agent.as_ref(), &human)
        .await;

    let writer = take_over(handle.as_ref(), &human).await;
    assert!(writer.can_hand_back);
    let give = |epoch| handle.terminal(hand_back(&human, epoch));
    let select = |id, mode: &str| {
        super::permission::edit(&handle, SessionPermission::COMMAND, id, json!(mode))
    };
    handle
        .execute_command(select("restrict-terminal", "read-only").await)
        .await
        .unwrap();
    assert!(give(writer.controller_epoch).await.is_err());
    let writer = take_over(handle.as_ref(), &human).await;
    assert!(!writer.can_hand_back);
    handle
        .execute_command(select("restore-terminal", "workspace-write").await)
        .await
        .unwrap();
    give(writer.controller_epoch).await.unwrap();
    let epoch = agent.status().unwrap().controller_epoch;
    handle
        .execute_command(select("restrict-agent-input", "read-only").await)
        .await
        .unwrap();
    assert!(agent.input(epoch, 1, b"exit\n".to_vec()).await.is_err());
    handle
        .execute_command(select("restore-agent-input", "workspace-write").await)
        .await
        .unwrap();
    let writer = take_over(handle.as_ref(), &human).await;
    assert!(writer.can_hand_back);
    stopped.cancel();
    assert!(give(writer.controller_epoch).await.is_err());
    assert!(agent.status().is_err());
    drop(agent);
    let writer = take_over(handle.as_ref(), &human).await;
    assert!(!writer.can_hand_back);
    assert!(give(writer.controller_epoch).await.is_err());
    handle
        .terminal(Request::CloseKey {
            key: "executor".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        handle.history_before(None, 128).await.unwrap().durable_seq,
        before
    );
    drop(handle);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}
