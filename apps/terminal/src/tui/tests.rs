use super::*;
use crate::tests::{UnknownThenAcceptedHandle, UnusedWorkspace};

mod deploy_check;
mod queue;
mod references;
mod ui;
mod workspace;

#[tokio::test]
async fn queue_controls_retire_own_inputs_and_only_report_their_promotion() {
    let (mut client, _, runtime, surface) = client().await;
    let own = MessageId::new("owned").unwrap();
    client.steers.track(client.state.header.session_id(), &own);
    client.observe_control(&AgentControlRecordBody::promoted(
        MessageId::new("other").unwrap(),
    ));
    assert!(client.state.status.is_empty());
    client.observe_control(&AgentControlRecordBody::promoted(own.clone()));
    assert!(client.state.status.contains("Queued input"));
    client.state.clear_info();
    client.observe_control(&AgentControlRecordBody::promoted(own.clone()));
    assert!(
        client.state.status.is_empty(),
        "a promotion is announced once"
    );
    client.steers.track(client.state.header.session_id(), &own);
    client.observe_control(&AgentControlRecordBody::MessageDiscarded {
        message_id: own,
        reason: rsi_agent_session_protocol::MessageDiscardReason::Cancelled,
    });
    assert!(client.steers.0.is_empty());
    assert!(client.tasks.is_empty());
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn steer_feedback_capacity_never_blocks_submission_and_matches_exact_session() {
    let (mut client, _, runtime, surface) = client().await;
    let other = SessionId::new("unrelated").unwrap();
    for n in 0..1024 {
        client
            .steers
            .track(&other, &MessageId::new(format!("id-{n}")).unwrap());
    }
    client.observe_control(&AgentControlRecordBody::promoted(
        MessageId::new("id-1").unwrap(),
    ));
    assert!(client.state.status.is_empty());
    client.state.live_turn = Some(TurnId::new("active").unwrap());
    client.state.editor.insert("steering").unwrap();
    client.submit(MessageDelivery::Steer, false);
    let own = client
        .submission
        .request
        .as_ref()
        .unwrap()
        .message_id
        .clone();
    assert_eq!(client.steers.0.len(), 1024);
    assert_eq!(client.steers.0.front().unwrap().1.as_str(), "id-1");
    client.observe_control(&AgentControlRecordBody::promoted(own));
    assert!(client.state.status.contains("Queued input"));
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn partial_metrics_wait_for_the_next_refresh_without_spawning_a_retry() {
    let (mut client, _, runtime, surface) = client().await;
    client.metrics_loading = true;
    client.metrics_received(Ok(rsi_session_protocol::MetricsRead {
        current_model: rsi_session_protocol::ModelSelectionRead {
            selection: rsi_agent_session_protocol::ModelSelection::baseline(
                client.state.header.settings(),
            ),
            availability: rsi_session_protocol::ModelAvailability::Unavailable {
                reason: "fixture".into(),
            },
        },
        session_id: client.state.header.session_id().clone(),
        watermark: 10,
        complete: false,
        summary: rsi_conversation::SessionMetrics {
            through_seq: 5,
            ..Default::default()
        },
    }));
    assert!(!client.metrics_loading);
    assert_eq!(
        client.state.metrics.as_ref().unwrap().summary.through_seq,
        5
    );
    assert!(client.tasks.is_empty());
    client.refresh_metrics();
    assert!(client.metrics_loading);
    assert!(matches!(
        client.tasks.next().await.unwrap().result,
        Ok(Update::Metrics(_))
    ));
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn approval_review_reads_authority_and_uncertain_decisions_require_explicit_refresh() {
    let (mut client, handle, runtime, surface) = client().await;
    let approval = |reason: &str| {
        rsi_approval_protocol::ApprovalRequest::new(
            rsi_approval_protocol::ApprovalSubject::new("s", "t", "e").unwrap(),
            "approval".into(),
            "Run command".into(),
            reason.into(),
            None,
        )
        .unwrap()
    };
    let request = approval("old cached reason");
    let fresh = approval("fresh owner evidence");
    *handle.approvals.lock().unwrap() = vec![fresh.clone()];
    client.action(Action::Approval(request.clone()));
    let Update::Approval(current) = client.tasks.next().await.unwrap().result.unwrap() else {
        panic!("approval read");
    };
    assert_eq!(current, Some(fresh.clone()));
    client.show_approval(current);
    assert_eq!(client.state.reviewed_approval, Some(fresh.clone()));
    client.state.menu.clone_from(&client.state.detail_actions);
    client.state.escape();
    assert_eq!(
        client.state.reviewed_approval,
        Some(fresh.clone()),
        "closing the choices keeps the reviewed detail"
    );
    let decision = rsi_approval_protocol::ApprovalDecision::AllowOnce;
    client.action(Action::Decide(request, decision));
    assert!(
        client.tasks.is_empty(),
        "a renderer-cached request cannot authorize a decision"
    );
    handle
        .approval_failure
        .store(true, std::sync::atomic::Ordering::SeqCst);
    client.action(Action::Decide(fresh.clone(), decision));
    client.action(Action::Decide(fresh.clone(), decision));
    let revision = client.state.view_revision;
    client.state.detail_offset = 3;
    client.action(Action::Approval(fresh.clone()));
    assert_eq!(client.state.view_revision, revision);
    assert!(
        client.state.detail.is_some(),
        "keep review while the answer is pending"
    );
    let Update::ApprovalDecided(request, result) =
        client.tasks.next().await.unwrap().result.unwrap()
    else {
        panic!("answer");
    };
    client.approval_decided(request, result, true);
    assert_eq!(
        client.state.detail_offset, 3,
        "unknown result preserves the reviewed position"
    );
    assert_eq!(
        handle
            .approval_answers
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert!(client.state.reviewed_approval.is_none());
    assert!(matches!(
        client.state.detail_actions.as_ref().unwrap().items[0].1,
        Action::Approval(_)
    ));
    client.action(Action::Decide(fresh.clone(), decision));
    assert!(client.tasks.is_empty());
    client.state.escape();
    client.approval_decided(
        fresh.clone(),
        Err(rsi_session_protocol::SessionError::Api(
            rsi_api_protocol::ApiError::OutcomeUnknown,
        )),
        false,
    );
    assert!(
        client.state.detail.is_none(),
        "late replies cannot reopen a dismissed review"
    );
    handle.approvals.lock().unwrap().clear();
    client.action(Action::Approval(fresh));
    let Update::Approval(current) = client.tasks.next().await.unwrap().result.unwrap() else {
        panic!("refresh");
    };
    client.show_approval(current);
    assert!(client.state.detail.is_none());
    assert_eq!(
        handle
            .approval_answers
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    drop(client);
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn effort_command_completes_and_dispatches_without_a_model_request() {
    let (mut client, handle, runtime, surface) = client().await;
    client.state.editor.insert("/eff").unwrap();
    client
        .state
        .slash
        .update(&client.state.editor, Some(&client.controller));
    client.state.slash.next().await;
    assert_eq!(
        client.state.slash.popup.as_ref().unwrap().items[0].0,
        "/effort"
    );
    assert!(
        client
            .state
            .slash
            .key(KeyCode::Tab.into(), &mut client.state.editor)
    );
    assert_eq!(client.state.editor.text(), "/effort");
    client.submit(MessageDelivery::NextTurn, false);
    assert!(matches!(client.setup_command, Some(setup::Command::Effort)));
    assert!(client.state.editor.text().is_empty());
    assert!(handle.commands.lock().unwrap().is_empty());
    assert!(handle.submitted_requests.lock().unwrap().is_empty());
    assert!(client.tasks.is_empty());
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn local_status_has_no_source_or_model_submission_and_is_bounded() {
    let (mut client, handle, runtime, surface) = client().await;
    for i in 0..40 {
        client.state.info(format!("Switched to model-{i}"));
    }
    assert_eq!(client.state.transcript.blocks.len(), 32);
    assert!(
        client
            .state
            .transcript
            .blocks
            .iter()
            .all(|block| block.role == transcript::Role::Notice
                && block.pieces.is_empty()
                && block.anchor(0).is_none())
    );
    client.state.notice("Authentication failed; use /login");
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|frame| {
            render::draw(frame, &client.state);
        })
        .unwrap();
    let cells = &terminal.backend().buffer().content;
    let row = cells
        .chunks(80)
        .find(|row| {
            row.iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect::<String>()
                .contains("Authentication failed")
        })
        .unwrap();
    assert!(
        row.iter()
            .take(37)
            .all(|cell| cell.fg == ratatui::style::Color::LightRed)
    );
    client.state.editor.insert("only this prompt").unwrap();
    client.submit(MessageDelivery::NextTurn, false);
    client.tasks.next().await.unwrap();
    let requests = handle.submitted_requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2, "the fixture retries one unknown receipt");
    for request in requests {
        assert!(
            matches!(&*request.content, [MessageInput::Text { text }] if text == "only this prompt")
        );
    }
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn internal_model_selection_is_rejected_before_dispatch() {
    let (mut client, handle, runtime, surface) = client().await;
    client.state.editor.insert("/model-selection").unwrap();
    client.submit(MessageDelivery::NextTurn, false);
    assert!(client.state.status.contains("/model or /effort"));
    assert_eq!(client.state.editor.text(), "/model-selection");
    assert!(handle.commands.lock().unwrap().is_empty());
    assert!(handle.submitted_requests.lock().unwrap().is_empty());
    assert!(client.tasks.is_empty());
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn live_turns_keep_the_first_target_and_only_refresh_usage_on_completion() {
    let (mut client, _, runtime, surface) = client().await;
    let accept = |id| SessionFactBody::TurnAccepted {
        turn_id: TurnId::new(id).unwrap(),
        text: "start".into(),
        model: None,
        reasoning_effort: None,
        sandbox: rsi_sandbox::SandboxMode::WorkspaceWrite,
        require_approval: false,
    };
    let finish = |id| SessionFactBody::TurnTerminal {
        turn_id: TurnId::new(id).unwrap(),
        outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
        result: None,
    };
    client.observe_progress(&accept("first")).await;
    assert!(client.tasks.is_empty());
    client.observe_progress(&finish("first")).await;
    assert!(client.state.live_turn.is_none());
    assert!(client.state.status.is_empty());
    assert!(client.metrics_loading);
    assert!(!client.metrics_pending);
    client.observe_progress(&accept("second")).await;
    client.observe_progress(&accept("later")).await;
    client.observe_progress(&finish("later")).await;
    assert_eq!(client.state.live_turn.as_ref().unwrap().as_str(), "second");
    assert!(client.metrics_pending);
    assert_eq!(client.tasks.len(), 1);
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn visible_timer_requires_confirmed_activity_and_drops_other_turn_start() {
    let (mut client, _, runtime, surface) = client().await;
    let turn = rsi_agent_session_protocol::TurnId::new("clock").unwrap();
    client.state.model_fact(
        &SessionFact::new(
            1,
            1000,
            SessionFactBody::TurnAccepted {
                turn_id: turn.clone(),
                text: "start".into(),
                model: None,
                reasoning_effort: None,
                sandbox: rsi_sandbox::SandboxMode::WorkspaceWrite,
                require_approval: false,
            },
        )
        .unwrap(),
    );
    client.state.tick_activity(2000);
    assert!(client.state.activity.is_none());
    client.state.live_turn = Some(turn);
    client.state.tick_activity(2000);
    assert_eq!(
        client.state.activity.as_ref().unwrap().elapsed_ms(),
        Some(1000)
    );
    client.state.live_turn = Some(rsi_agent_session_protocol::TurnId::new("foreign").unwrap());
    client.state.tick_activity(2001);
    assert_eq!(client.state.activity.as_ref().unwrap().elapsed_ms(), None);
    client.state.live_turn = None;
    client.state.tick_activity(2002);
    assert!(client.state.activity.is_none());
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn beginning_of_history_is_silent_and_preserves_existing_feedback() {
    let (mut client, _, runtime, surface) = client().await;
    client.history.before = None;
    client.history(true);
    assert!(client.state.status.is_empty());
    client.state.notice("A real failure");
    client.history(true);
    assert_eq!(client.state.status, "A real failure");
    assert!(client.tasks.is_empty());
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Source-less and durable prefixes cross narrow/wide serialized fold frames.
async fn expanding_a_process_preserves_its_visible_row_even_when_content_overflows() {
    let output = format!("{}OUTPUT-END", "expanded line\n".repeat(80));
    for (width, height) in [(80, 24), (28, 9)] {
        for notice in [false, true] {
            for role in [transcript::Role::Reasoning, transcript::Role::Tool] {
                let (mut client, _, runtime, surface) = client().await;
                if notice {
                    client
                        .state
                        .transcript
                        .push_notice(1, "Local status before process");
                } else {
                    client.state.transcript.apply(&history_fact(1));
                }
                if role == transcript::Role::Tool {
                    let turn_id = rsi_agent_session_protocol::TurnId::new("fold").unwrap();
                    let effect_id = rsi_agent_session_protocol::EffectId::new("tool").unwrap();
                    let identity = rsi_tools_protocol::ToolResultIdentity::new(
                        "owner",
                        "invoke",
                        "call",
                        "a".repeat(64),
                    )
                    .unwrap();
                    client.state.transcript.apply(
                        &SessionFact::new(
                            2,
                            2,
                            SessionFactBody::ToolIntent {
                                turn_id: turn_id.clone(),
                                effect_id: effect_id.clone(),
                                identity: identity.clone(),
                                origin: rsi_agent_session_protocol::ToolOrigin::Model {
                                    effect_id: rsi_agent_session_protocol::EffectId::new("model")
                                        .unwrap(),
                                },
                                program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
                                name: "bash".into(),
                                arguments: serde_json::json!({"command":"true"})
                                    .try_into()
                                    .unwrap(),
                                approval: None,
                                parallel_safe: false,
                            },
                        )
                        .unwrap(),
                    );
                    client.state.transcript.apply(
                        &SessionFact::new(
                            3,
                            3,
                            SessionFactBody::ToolResult {
                                turn_id,
                                effect_id,
                                identity,
                                result: rsi_tools_protocol::ToolResult::new(
                                    serde_json::json!({"exit_code":0}),
                                    vec![rsi_tools_protocol::ToolContent::Text {
                                        text: output.clone(),
                                    }],
                                    false,
                                )
                                .unwrap()
                                .into(),
                                conclusion: None,
                            },
                        )
                        .unwrap(),
                    );
                } else {
                    client.state.transcript.apply(
                        &SessionFact::new(
                            2,
                            2,
                            SessionFactBody::ModelAttemptSettled {
                                turn_id: rsi_agent_session_protocol::TurnId::new("fold").unwrap(),
                                effect_id: rsi_agent_session_protocol::EffectId::new("request")
                                    .unwrap(),
                                purpose:
                                    rsi_agent_session_protocol::ModelEventPurpose::Conversation,
                                attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
                                    [
                                        rsi_ai_protocol::LanguageEvent::ContentStarted {
                                            index: 0,
                                            content: rsi_ai_protocol::ContentStart::Reasoning,
                                        },
                                        rsi_ai_protocol::LanguageEvent::ContentDelta {
                                            index: 0,
                                            delta: rsi_ai_protocol::ContentDelta::Reasoning(
                                                output.clone(),
                                            ),
                                        },
                                        rsi_ai_protocol::LanguageEvent::ContentFinished {
                                            index: 0,
                                        },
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
                        .unwrap(),
                    );
                }
                let block = client
                    .state
                    .transcript
                    .blocks
                    .iter_mut()
                    .find(|block| block.role == role)
                    .unwrap();
                block.title = "Process to expand".into();
                assert!(
                    block.completed,
                    "the settled Fact completes the projected process"
                );
                let mut terminal =
                    ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
                        .unwrap();
                let mut view = render::View::default();
                terminal
                    .draw(|frame| view = render::draw(frame, &client.state))
                    .unwrap();
                let row = |terminal: &ratatui::Terminal<ratatui::backend::TestBackend>| {
                    terminal
                        .backend()
                        .buffer()
                        .content
                        .chunks(usize::from(width))
                        .position(|cells| {
                            cells
                                .iter()
                                .map(ratatui::buffer::Cell::symbol)
                                .collect::<String>()
                                .contains("Process to expand")
                        })
                        .unwrap_or_else(|| panic!("missing summary at {width}x{height} notice={notice} role={role:?}: {:?}", terminal.backend().buffer().content.chunks(usize::from(width)).map(|row| row.iter().map(ratatui::buffer::Cell::symbol).collect::<String>()).collect::<Vec<_>>()))
                };
                let before = row(&terminal);
                assert!(before > 0);
                assert!(client.toggle_fold_at(&view, 2, u16::try_from(before).unwrap()));
                terminal
                    .draw(|frame| view = render::draw(frame, &client.state))
                    .unwrap();
                assert_eq!(
                    row(&terminal),
                    before,
                    "expansion must retain the clicked row"
                );
                assert!(client.toggle_fold_at(&view, 2, u16::try_from(before).unwrap()));
                terminal
                    .draw(|frame| view = render::draw(frame, &client.state))
                    .unwrap();
                assert_eq!(
                    row(&terminal),
                    before,
                    "collapse must retain the clicked row"
                );
                assert!(client.toggle_fold_at(&view, 2, u16::try_from(before).unwrap()));
                terminal
                    .draw(|frame| view = render::draw(frame, &client.state))
                    .unwrap();
                let contains = |terminal: &ratatui::Terminal<ratatui::backend::TestBackend>,
                                needle: &str| {
                    terminal
                        .backend()
                        .buffer()
                        .content
                        .chunks(usize::from(width))
                        .any(|cells| {
                            cells
                                .iter()
                                .map(ratatui::buffer::Cell::symbol)
                                .collect::<String>()
                                .contains(needle)
                        })
                };
                for _ in 0..40 {
                    client.scroll(&view, false);
                    terminal
                        .draw(|frame| view = render::draw(frame, &client.state))
                        .unwrap();
                    if contains(&terminal, "OUTPUT-END") {
                        break;
                    }
                }
                assert!(
                    contains(&terminal, "OUTPUT-END"),
                    "expanded output must remain reachable: {width}x{height} notice={notice} role={role:?}, top={:?}, first={:?}, fourth={:?}",
                    client.state.top,
                    view.location(&client.state, 0),
                    view.location(&client.state, 3)
                );
                for _ in 0..40 {
                    client.scroll(&view, true);
                    terminal
                        .draw(|frame| view = render::draw(frame, &client.state))
                        .unwrap();
                    if contains(&terminal, "Process to expand") {
                        break;
                    }
                }
                assert!(
                    contains(&terminal, "Process to expand"),
                    "scrolling up must return to the expanded summary: {width}x{height} notice={notice} role={role:?}, top={:?}, first={:?}",
                    client.state.top,
                    view.location(&client.state, 0)
                );
                surface.stop().await;
                assert!(runtime.shutdown().await.is_clean());
            }
        }
    }
}

#[tokio::test]
async fn thinking_click_uses_acknowledged_sources_and_never_copies_the_header() {
    let (mut client, _, runtime, surface) = client().await;
    client.state.transcript.apply(
        &SessionFact::new(
            1,
            1,
            SessionFactBody::ModelAttemptSettled {
                turn_id: rsi_agent_session_protocol::TurnId::new("thinking").unwrap(),
                effect_id: rsi_agent_session_protocol::EffectId::new("model").unwrap(),
                purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
                attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
                    [
                        rsi_ai_protocol::LanguageEvent::ContentStarted {
                            index: 0,
                            content: rsi_ai_protocol::ContentStart::Reasoning,
                        },
                        rsi_ai_protocol::LanguageEvent::ContentDelta {
                            index: 0,
                            delta: rsi_ai_protocol::ContentDelta::Reasoning(
                                "first row\nsecond row\nthird row".into(),
                            ),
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
        .unwrap(),
    );
    client.state.transcript.blocks[0].completed = true;
    let mut screen = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    let mut view = render::View::default();
    screen
        .draw(|frame| view = render::draw(frame, &client.state))
        .unwrap();
    assert!(view.hit(2, 0, false).is_none());
    assert!(client.toggle_fold_at(&view, 2, 0));
    assert!(!client.state.transcript.blocks[0].collapsed);
    assert!(
        !client.toggle_fold_at(&view, 2, 0),
        "stale revision cannot toggle again"
    );
    client.copy(&view);
    assert!(client.tasks.is_empty());
    screen
        .draw(|frame| view = render::draw(frame, &client.state))
        .unwrap();
    assert!(
        screen
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect::<String>()
            .contains("second row")
    );
    assert!(
        !client.toggle_fold_at(&view, 2, 1),
        "content selection stays text selection"
    );
    assert!(client.toggle_fold_at(&view, 7, 0));
    assert!(client.state.transcript.blocks[0].collapsed);
    screen
        .draw(|frame| view = render::draw(frame, &client.state))
        .unwrap();
    client.state.transcript = transcript::Transcript::default();
    assert!(
        !client.toggle_fold_at(&view, 2, 0),
        "evicted source cannot be toggled"
    );
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn live_completion_is_display_only_and_keeps_session_commands_out_of_actions() {
    let (mut client, handle, runtime, surface) = client().await;
    client.state.editor.insert("/pl").unwrap();
    client
        .state
        .slash
        .update(&client.state.editor, Some(&client.controller));
    client.state.slash.next().await;
    assert_eq!(
        client.state.slash.popup.as_ref().unwrap().items[0].0,
        "/plan"
    );
    assert!(
        client
            .state
            .slash
            .key(KeyCode::Enter.into(), &mut client.state.editor)
    );
    assert_eq!(client.state.editor.text(), "/plan");
    assert!(client.state.menu.is_none());
    assert!(handle.commands.lock().unwrap().is_empty());
    assert!(handle.submitted_requests.lock().unwrap().is_empty());
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn recalling_only_this_sessions_prompt_is_an_edit_without_submission() {
    let (mut client, handle, runtime, surface) = client().await;
    client
        .prompts
        .remember(client.state.header.session_id(), "first\nsecond");
    client
        .prompts
        .remember(&SessionId::new("another-session").unwrap(), "foreign text");
    client.state.editor.insert("unfinished draft").unwrap();
    client.prompt_menu();
    let menu = client.state.menu.take().unwrap();
    assert_eq!(menu.items.len(), 1);
    client.action(menu.items[0].1.clone());
    assert_eq!(client.state.editor.text(), "first\nsecond");
    assert!(client.state.status.is_empty());
    let mut undo: termina::event::KeyEvent = KeyCode::Char('z').into();
    undo.modifiers = Modifiers::CONTROL;
    client.state.editor.key(undo).unwrap();
    assert_eq!(client.state.editor.text(), "unfinished draft");
    assert!(handle.submitted_requests.lock().unwrap().is_empty());
    assert!(handle.commands.lock().unwrap().is_empty());
    assert!(client.tasks.is_empty());
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn copying_without_a_selection_preserves_draft_and_existing_error_without_work() {
    let (mut client, _, runtime, surface) = client().await;
    client.state.editor.insert("unfinished draft").unwrap();
    client.copy(&render::View::default());
    assert!(client.state.status.is_empty());
    client.state.notice("A real failure");
    client.copy(&render::View::default());
    assert_eq!(client.state.status, "A real failure");
    assert_eq!(client.state.editor.text(), "unfinished draft");
    assert!(client.tasks.is_empty());
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn copy_uses_the_focused_detail_or_session_entry_without_falling_through_a_menu() {
    let (mut client, _, runtime, surface) = client().await;
    client.state.open_detail("Visible detail".into());
    client.action_menu();
    client.copy(&render::View::default());
    assert!(
        client.tasks.is_empty(),
        "an action menu must not copy its hidden detail"
    );
    client.state.escape();
    client.copy(&render::View::default());
    assert_eq!(client.tasks.len(), 1, "visible detail retains copy support");
    client.tasks.clear();
    client.state.menu = Some(Menu {
        title: "Recent sessions".into(),
        items: vec![(
            "saved-session".into(),
            Action::Attach(SessionId::new("saved-session").unwrap()),
        )],
        selected: 0,
    });
    client.copy(&render::View::default());
    assert_eq!(
        client.tasks.len(),
        1,
        "the selected session ID retains copy support"
    );
    client.tasks.clear();
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn registered_slash_command_retains_unknown_identity_without_submitting_a_message() {
    let (mut client, handle, runtime, surface) = client().await;
    client.state.editor.insert("/plan on").unwrap();
    client.submit(MessageDelivery::NextTurn, false);
    let work = client.tasks.next().await.unwrap();
    let Update::Command(result) = work.result.unwrap() else {
        panic!("Session command path")
    };
    assert!(result.is_err());
    client.command_finished(result);
    assert_eq!(client.state.editor.text(), "/plan on");
    client.prompt_menu();
    assert_eq!(client.state.menu.take().unwrap().items[0].0, "/plan on");
    assert!(client.submission.request.is_none());
    assert!(client.steers.0.is_empty());
    let original = client.command.view().pending.unwrap();
    assert_eq!(original.arguments.value(), "on");
    client.submit(MessageDelivery::NextTurn, false);
    assert!(client.tasks.is_empty());
    assert!(handle.submitted_requests.lock().unwrap().is_empty());
    assert_eq!(handle.commands.lock().unwrap().len(), 1);
    *handle.command_receipt.lock().unwrap() = Some(
        rsi_agent_session_protocol::SessionCommandReceipt::draft_changed(&original, "a".repeat(64))
            .unwrap(),
    );
    client.action(Action::CommandResult);
    let work = client.tasks.next().await.unwrap();
    assert!(matches!(work.result, Ok(Update::Notice(_))));
    assert!(client.command.view().pending.is_none());
    assert_eq!(
        client.command.view().receipt.unwrap().request_id(),
        &original.request_id
    );
    assert_eq!(handle.commands.lock().unwrap().len(), 1);
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn plugin_actions_distinguish_http_refresh_from_local_launch_and_omit_ssh() {
    use rsi_configuration_api::{McpError, McpStatus, McpTransportKind, ServerStatus};
    use rsi_workbench_ui::{PluginsCommand, PluginsView};

    let (mut client, _, runtime, surface) = client().await;
    let servers = [
        ("disabled", McpTransportKind::Stdio),
        ("local", McpTransportKind::Stdio),
        ("notes", McpTransportKind::Http),
        ("remote", McpTransportKind::SshStdio),
    ]
    .into_iter()
    .map(|(id, transport)| ServerStatus {
        id: id.into(),
        transport,
        credential: None,
        tools: Vec::new(),
        enabled: id != "disabled",
        epoch: "0".into(),
        last_verified_sha256: None,
        ready: false,
        error: Some(McpError::CatalogChanged),
    })
    .collect();
    let mut view = PluginsView {
        mcp_available: true,
        mcp: Some(McpStatus {
            settings_pending: false,
            fresh_ready: false,
            fresh_error: Some(McpError::CatalogChanged),
            servers,
        }),
        ..PluginsView::default()
    };
    client.state.show_plugins(view.clone(), None);
    let status_only = client.state.detail_actions.as_ref().unwrap();
    assert!(
        !status_only.items.iter().any(|(_, action)| matches!(
            action,
            Action::Plugins(PluginsCommand::McpRefresh { .. })
        ))
    );
    view.actions.push("mcp_refresh".into());
    view.mcp_notice = Some("Fixture result".into());
    client.state.show_plugins(view, None);
    assert!(
        client
            .state
            .detail
            .as_deref()
            .unwrap()
            .contains("MCP\nFixture result\nNew catalog")
    );
    let actions = client.state.detail_actions.as_ref().unwrap();
    let refresh: Vec<_> = actions
        .items
        .iter()
        .filter_map(|(label, action)| match action {
            Action::Plugins(PluginsCommand::McpRefresh { server }) => {
                Some((label.as_str(), server.as_deref()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        refresh,
        [
            ("Apply and refresh HTTP MCP endpoints", None),
            ("Run local", Some("local")),
            ("Refresh notes", Some("notes")),
        ]
    );
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn plugin_inspection_opens_the_current_session_preset() {
    use rsi_agent_session_protocol::{AgentPresetId, ProjectionCursor, SessionProjectionSnapshot};
    let (mut client, _, runtime, surface) = client().await;
    let header = &client.state.header;
    let pool = rsi_session_protocol::ProjectionRetention::default();
    let changed = SessionProjectionSnapshot::with_preset(
        header.session_id().clone(),
        header.fingerprint(),
        "b".repeat(64),
        Some(AgentPresetId::new("review").unwrap()),
        true,
        ProjectionCursor::Durable {
            fact_seq: 0,
            control_seq: 3,
        },
        vec![],
    )
    .unwrap();
    let retained = pool.reserve_capture().unwrap().retain(changed).unwrap();
    for (view, expected) in [
        (None, header.agent_preset_id().to_string()),
        (Some(&retained), "review".into()),
    ] {
        client
            .state
            .show_plugins(rsi_workbench_ui::PluginsView::default(), view);
        assert!(
            client
                .state
                .detail_actions
                .as_ref()
                .unwrap()
                .items
                .iter()
                .any(|(_, action)| matches!(
                    action, Action::Plugins(rsi_workbench_ui::PluginsCommand::Select {
                        target: rsi_configuration_api::PluginStatusTarget::Preset { id },
                    }) if id.as_str() == expected
                ))
        );
    }
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn extension_inspection_tracks_replacements_without_reopening_a_closed_detail() {
    use rsi_agent_session_protocol::{
        ContributionId, ProjectionCursor, ProjectionEntry, ProjectionValue,
        SessionProjectionSnapshot,
    };
    let (mut client, _, runtime, surface) = client().await;
    let pool = rsi_session_protocol::ProjectionRetention::default();
    let snapshot = |revision| {
        pool.reserve_capture()
            .unwrap()
            .retain(
                SessionProjectionSnapshot::new(
                    client.state.header.session_id().clone(),
                    "a".repeat(64),
                    "b".repeat(64),
                    ProjectionCursor::Draft { revision },
                    vec![
                        ProjectionEntry::value(
                            ContributionId::new("fixture.good").unwrap(),
                            ProjectionValue::new(serde_json::json!({"revision":revision})).unwrap(),
                        ),
                        ProjectionEntry::failed(
                            ContributionId::new("fixture.failed").unwrap(),
                            "isolated failure",
                        )
                        .unwrap(),
                    ],
                )
                .unwrap(),
            )
            .unwrap()
    };
    let first = snapshot(0);
    let second = snapshot(1);
    client.projections = Some(first);
    client.action(Action::Extensions);
    assert_eq!(client.state.menu.as_ref().unwrap().items.len(), 2);
    client.state.menu.as_mut().unwrap().selected = 1;
    client.refresh_extensions();
    assert_eq!(client.state.menu.as_ref().unwrap().selected, 1);
    let menu = client.state.menu.as_mut().unwrap();
    menu.items.swap(0, 1);
    client.refresh_extensions();
    assert_eq!(client.state.menu.as_ref().unwrap().selected, 0);
    client.action(Action::Extension("fixture.good".into()));
    assert!(
        client
            .state
            .detail
            .as_ref()
            .unwrap()
            .contains("revision: 0")
    );
    client.projections = Some(second);
    client.refresh_extensions();
    assert!(
        client
            .state
            .detail
            .as_ref()
            .unwrap()
            .contains("revision: 1")
    );
    assert_eq!(
        pool.retained_bytes(),
        client
            .projections
            .as_ref()
            .unwrap()
            .snapshot()
            .encoded_len()
            .unwrap()
    );
    client.state.detail = None;
    client.refresh_extensions();
    assert!(client.state.detail.is_none());
    assert!(client.extension_view.is_none());
    client.action(Action::Extension("fixture.failed".into()));
    assert!(
        client
            .state
            .detail
            .as_ref()
            .unwrap()
            .contains("Producer failed: isolated failure")
    );
    client.action(Action::CommandResult);
    assert!(client.extension_view.is_none());
    client.projections = None;
    assert_eq!(pool.retained_bytes(), 0);
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn closing_source_detail_cancels_its_owned_io_and_fences_the_late_error() {
    let fixture = Arc::new(UnknownThenAcceptedHandle {
        read_gate: Some(Arc::new(tokio::sync::Semaphore::new(0))),
        ..UnknownThenAcceptedHandle::default()
    });
    let (mut client, handle, runtime, surface) = client_with(fixture).await;
    client.state.open_detail("old detail".into());
    client.action(Action::Window(
        rsi_conversation::SourceRef {
            seq: 9,
            field: rsi_conversation::FactField::TurnOutcome,
        },
        0,
    ));
    assert!(futures_util::poll!(client.tasks.next()).is_pending());
    tokio::time::timeout(Duration::from_secs(1), async {
        while handle.read_active.load(std::sync::atomic::Ordering::SeqCst) != 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    client.state.escape();
    let work = tokio::time::timeout(Duration::from_secs(1), client.tasks.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        handle.read_active.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    assert!(work.result.is_err());
    assert!(work.superseded(&client));
    assert!(client.state.detail.is_none());
    assert!(handle.cancellations.lock().unwrap().is_empty());
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn closing_other_details_drops_io_and_fences_errors_without_cancelling_mutations() {
    for action in [
        Action::Output(
            rsi_spill::SpillLocator::new(
                &rsi_spill::SpillScope::new("session", "fixture"),
                [0; 16],
            ),
            0,
        ),
        Action::ReadQueue(rsi_agent_store_protocol::StorePendingMessage {
            queue_slot: rsi_agent_session_protocol::QueueSlot::initial(
                &MessageId::new("fixture-message").unwrap(),
                1,
                1,
            ),
            source_kind: rsi_agent_session_protocol::AgentMessageSourceKind::Human,
            has_turn_options: false,
            message_id: MessageId::new("fixture-message").unwrap(),
            delivery: MessageDelivery::NextTurn,
            target: rsi_agent_session_protocol::MessageTarget::NextTurn,
            permits_promotion: false,
            bound_turn_id: None,
            accepted_control_seq: 1,
        }),
    ] {
        let fixture = Arc::new(UnknownThenAcceptedHandle {
            read_gate: Some(Arc::new(tokio::sync::Semaphore::new(0))),
            ..Default::default()
        });
        let (mut client, handle, runtime, surface) = client_with(fixture).await;
        client.state.open_detail("previous detail".into());
        client.action(action);
        assert!(futures_util::poll!(client.tasks.next()).is_pending());
        assert_eq!(
            handle.read_active.load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        client.state.escape();
        let work = tokio::time::timeout(Duration::from_secs(1), client.tasks.next())
            .await
            .expect("closed detail kept its I/O alive")
            .unwrap();
        assert_eq!(
            handle.read_active.load(std::sync::atomic::Ordering::SeqCst),
            0
        );
        assert!(work.result.is_err());
        assert!(work.superseded(&client));
        assert!(handle.cancellations.lock().unwrap().is_empty());
        surface.stop().await;
        assert!(runtime.shutdown().await.is_clean());
    }
}

#[tokio::test]
async fn output_menu_retains_typed_spills_without_duplicate_stream_actions() {
    let (mut client, _, runtime, surface) = client().await;
    let scope = rsi_spill::SpillScope::new("session", "menu");
    let stdout = rsi_spill::SpillLocator::new(&scope, [1; 16]);
    let text = rsi_spill::SpillLocator::new(&scope, [2; 16]);
    let mut result = rsi_tools_protocol::ToolResult::new(
        serde_json::json!({"stdout":{"full_output":stdout.as_str()}}),
        vec![],
        false,
    )
    .unwrap();
    for locator in [stdout.clone(), text.clone()] {
        result
            .push_spill(rsi_spill::SpillRef {
                locator,
                bytes: 100_000,
            })
            .unwrap();
    }
    client.state.transcript.apply(
        &SessionFact::new(
            1,
            1,
            SessionFactBody::ToolResult {
                turn_id: rsi_agent_session_protocol::TurnId::new("turn").unwrap(),
                effect_id: rsi_agent_session_protocol::EffectId::new("tool").unwrap(),
                identity: rsi_tools_protocol::ToolResultIdentity::new(
                    "owner",
                    "invoke",
                    "call",
                    "a".repeat(64),
                )
                .unwrap(),
                result: result.into(),
                conclusion: None,
            },
        )
        .unwrap(),
    );
    client.action(Action::Detail);
    let outputs: Vec<_> = client
        .state
        .menu
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter_map(|(label, action)| {
            if let Action::Output(locator, offset) = action {
                Some((label.as_str(), locator, *offset))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        outputs,
        [("Full stdout", &stdout, 0), ("Full output 1", &text, 0)]
    );
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn closing_preview_drops_its_only_pending_read_and_stops_future_ticks() {
    let fixture = Arc::new(UnknownThenAcceptedHandle {
        read_gate: Some(Arc::new(tokio::sync::Semaphore::new(0))),
        ..Default::default()
    });
    let (mut client, handle, runtime, surface) = client_with(fixture).await;
    client.action(Action::Preview(
        rsi_agent_turn_protocol::JobPreviewRequest {
            turn_id: TurnId::new("preview-turn").unwrap(),
            generation: 1,
            job_id: "job-1".into(),
            effect_id: rsi_agent_session_protocol::EffectId::new("effect").unwrap(),
            stdout_bytes: 1024,
            stderr_bytes: 1024,
        },
    ));
    assert!(futures_util::poll!(client.tasks.next()).is_pending());
    assert_eq!(
        handle.read_active.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert!(client.preview_deadline().is_none());
    for index in 1..20 {
        client.poll_preview(tokio::time::Instant::now() + Duration::from_secs(index));
    }
    assert_eq!(client.tasks.len(), 1);
    client.state.escape();
    let work = tokio::time::timeout(Duration::from_secs(1), client.tasks.next())
        .await
        .unwrap()
        .unwrap();
    assert!(work.superseded(&client));
    assert!(work.result.is_err());
    assert_eq!(
        handle.read_active.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    assert!(client.state.preview.is_none());
    assert!(client.state.detail.is_none());
    assert!(client.preview_deadline().is_none());
    client.poll_preview(tokio::time::Instant::now() + Duration::from_mins(1));
    assert!(client.tasks.is_empty());
    assert!(handle.cancellations.lock().unwrap().is_empty());
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn fold_retention_charges_current_keys_and_allocation_capacity_without_discarding_drafts() {
    let (mut client, _, runtime, surface) = client().await;
    client.state.editor.insert("current draft").unwrap();
    client.state.folds = (0..512)
        .map(|index| (format!("current-{index}"), false))
        .collect();
    for session in 0..8 {
        let mut editor = editor::Editor::default();
        editor.insert("saved draft").unwrap();
        client.drafts.insert(
            SessionId::new(format!("saved-{session}")).unwrap(),
            SavedSession {
                references: Vec::new(),
                reference_bytes: 0,
                editor,
                command: Arc::new(rsi_client::CommandSubmission::default()),
                model: None,
                reasoning_effort: None,
                top: None,
                folds: (0..512)
                    .map(|index| (format!("{session}-{index}-{}", "x".repeat(700)), false))
                    .collect(),
                last_used: session,
            },
        );
    }
    assert!(client.fold_retention().0 > 4096);
    assert!(client.fold_retention().1 > 1024 * 1024);
    retention::SCANNED_KEYS.set(0);
    client.enforce_fold_budget();
    assert!(
        retention::SCANNED_KEYS.get() <= 3 * 4608,
        "eviction repeatedly rescanned retained keys"
    );
    let (count, bytes) = client.fold_retention();
    assert!(count <= 4096);
    assert!(bytes <= 1024 * 1024);
    assert_eq!(client.state.folds.len(), 512);
    assert_eq!(client.state.editor.text(), "current draft");
    assert!(
        client
            .drafts
            .values()
            .all(|saved| saved.editor.text() == "saved draft")
    );
    assert!(
        client.drafts[&SessionId::new("saved-0").unwrap()]
            .folds
            .is_empty()
    );
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[derive(Debug)]
struct Application(Arc<UnknownThenAcceptedHandle>);

#[async_trait::async_trait]
impl SessionService for Application {
    async fn open_workspace(
        &self,
        request: rsi_session_protocol::OpenWorkspaceConversation,
    ) -> rsi_session_protocol::Result<Arc<dyn SessionHandle>> {
        self.create(CreateSession {
            session_id: request.fresh,
            workspace_id: request.workspace_id,
            agent_preset_id: request.agent_preset_id,
            fork: None,
        })
        .await
    }
    async fn read_summary(
        &self,
        _: &rsi_agent_session_protocol::SessionId,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionSummary> {
        panic!("unexpected durable Header read")
    }
    async fn create(
        &self,
        request: CreateSession,
    ) -> rsi_session_protocol::Result<Arc<dyn SessionHandle>> {
        self.0.created.lock().unwrap().push(request);
        Ok(self.0.clone())
    }
    async fn attach(&self, _: &SessionId) -> rsi_session_protocol::Result<Arc<dyn SessionHandle>> {
        Ok(self.0.clone())
    }
    async fn list_recent(
        &self,
        _: Option<&rsi_session_protocol::RecentSessionCursor>,
        _: usize,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::RecentSessionPage> {
        unreachable!("not used")
    }
}

struct TestSurface {
    observer: crate::surfaces::Observer,
    _receiver: mpsc::Receiver<CliRenderMessage>,
}
impl TestSurface {
    async fn stop(self) {
        self.observer.stop().await.unwrap();
    }
}

async fn client() -> (
    Client,
    Arc<UnknownThenAcceptedHandle>,
    rsi_meta::Runtime,
    TestSurface,
) {
    let handle = Arc::new(UnknownThenAcceptedHandle::default());
    client_with(handle).await
}

async fn client_with(
    handle: Arc<UnknownThenAcceptedHandle>,
) -> (
    Client,
    Arc<UnknownThenAcceptedHandle>,
    rsi_meta::Runtime,
    TestSurface,
) {
    let attached = attachment(handle.clone(), false, None).await.unwrap();
    let (events, receiver) = mpsc::channel(32);
    let (runtime, surfaces) = crate::surfaces::fixture(handle.clone(), &events, true).await;
    let surface = surfaces
        .open(attached.header.session_id(), None, 0)
        .await
        .unwrap();
    (
        Client::new(
            Services {
                application: Arc::new(Application(handle.clone())),
                output_cache: handle.clone(),
                model_catalog: handle.clone(),
                workspace: Arc::new(UnusedWorkspace),
                lifetime: rsi_client::ConnectionLifetime::Embedded,
                ui: runtime.root().lookup_local::<rsi_ui::UiContract>().unwrap(),
                ui_target: runtime
                    .root()
                    .lookup_local::<rsi_ui::UiTargetContract>()
                    .unwrap(),
            },
            attached,
            surface.controller.clone(),
            surface.ui_target.clone().unwrap(),
        ),
        handle,
        runtime,
        TestSurface {
            observer: surface,
            _receiver: receiver,
        },
    )
}

#[tokio::test(start_paused = true)]
async fn pending_menu_waits_for_transient_read_capacity_without_losing_the_draft() {
    use rsi_agent_store_protocol::{StoreAgentSessionStatus, StoreAgentSubtreeSnapshot};
    let (mut client, handle, runtime, surface) = client().await;
    *handle.inspection.lock().unwrap() = Some(StoreSessionInspection {
        header: client.state.header.as_ref().clone(),
        durable_fact_seq: 0,
        durable_control_seq: 0,
        pending: Vec::new(),
        active_turn_id: None,
        activation_phase: None,
        tree: StoreAgentSubtreeSnapshot {
            session: StoreAgentSessionStatus {
                inbox_paused: false,
                last_settled_control_seq: 0,
                session_id: client.state.header.session_id().clone(),
                durable_control_seq: 0,
                has_open_turn: false,
                has_active_activation: false,
                has_waking_message: false,
            },
            descendants: Vec::new(),
        },
    });
    handle
        .inspection_capacity
        .store(2, std::sync::atomic::Ordering::SeqCst);
    client.state.editor.insert("preserved draft").unwrap();
    client.action(Action::Queue);
    let update = client.tasks.next().await.unwrap().result.unwrap();
    assert!(matches!(update, Update::Menu(Menu { title, .. }) if title == "Pending inputs"));
    assert_eq!(client.state.editor.text(), "preserved draft");
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn explicit_retry_queries_before_replaying_the_frozen_submission() {
    use std::sync::atomic::Ordering;
    for found in [true, false] {
        let handle = Arc::new(UnknownThenAcceptedHandle {
            query_finds_message: found,
            status_error: std::sync::Mutex::new(Some(SessionError::Backend(
                "query offline".into(),
            ))),
            ..Default::default()
        });
        let (mut client, handle, runtime, surface) = client_with(handle).await;
        client.state.editor.insert("effect once").unwrap();
        client.submit(MessageDelivery::NextTurn, false);
        let update = client.tasks.next().await.unwrap().result.unwrap();
        assert!(matches!(
            update,
            Update::Submitted(Err(SessionError::MessageOutcomeUnknown { .. }))
        ));
        client.submission.busy = false;
        let frozen = client.submission.request.clone().unwrap();
        client.state.editor.insert("next draft").unwrap();
        client.action(Action::Retry);
        let update = client.tasks.next().await.unwrap().result.unwrap();
        assert!(matches!(
            update,
            Update::Submitted(Err(SessionError::MessageOutcomeUnknown { .. }))
        ));
        client.submission.busy = false;
        assert_eq!(handle.submitted_requests.lock().unwrap().len(), 1);
        assert_eq!(handle.queries.load(Ordering::SeqCst), 2);
        *handle.status_error.lock().unwrap() = None;
        client.action(Action::Retry);
        let update = client.tasks.next().await.unwrap().result.unwrap();
        assert!(matches!(update, Update::Submitted(Ok(_))));
        client.submission.busy = false;
        let requests = handle.submitted_requests.lock().unwrap().clone();
        assert_eq!(requests.len(), if found { 1 } else { 2 });
        assert!(
            requests
                .iter()
                .all(|request| serde_json::to_value(request).unwrap()
                    == serde_json::to_value(&frozen).unwrap())
        );
        assert_eq!(client.state.editor.text(), "next draft");
        surface.stop().await;
        assert!(runtime.shutdown().await.is_clean());
    }
}

#[tokio::test]
async fn ordinary_submission_reconciliation_freezes_id_and_content_without_a_model_override() {
    let (mut client, handle, runtime, surface) = client().await;
    let model = ModelRef::new("first", "model-a").unwrap();
    client.state.model = Some(model.clone());
    client.state.editor.insert("original input").unwrap();
    client.submit(MessageDelivery::NextTurn, false);
    let frozen = client.submission.request.clone().unwrap();
    assert!(client.steers.0.is_empty());
    client.state.model = Some(ModelRef::new("second", "model-b").unwrap());
    client.state.editor.insert("next draft").unwrap();
    let result = client.tasks.next().await.unwrap().result.unwrap();
    assert!(matches!(result, Update::Submitted(Ok(_))));
    let requests = handle.submitted_requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    for request in &*requests {
        assert_eq!(request.message_id, frozen.message_id);
        assert_eq!(request.model, None);
        assert_eq!(request.reasoning_effort, None);
        assert!(
            matches!(&request.content[0], MessageInput::Text { text } if text == "original input")
        );
    }
    assert_eq!(client.state.editor.text(), "next draft");
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn idle_steer_is_rejected_locally_and_active_steer_never_carries_model_override() {
    let (mut client, handle, runtime, surface) = client().await;
    client.state.editor.insert("steering").unwrap();
    client.state.model = Some(ModelRef::new("chosen", "model").unwrap());
    client.submit(MessageDelivery::Steer, false);
    assert!(client.submission.request.is_none());
    assert_eq!(client.state.editor.text(), "steering");
    client.state.live_turn = Some(TurnId::new("steer").unwrap());
    client.submit(MessageDelivery::Steer, false);
    assert!(matches!(
        client.tasks.next().await.unwrap().result.unwrap(),
        Update::Submitted(Ok(_))
    ));
    let requests = handle.submitted_requests.lock().unwrap().clone();
    assert!(
        requests
            .iter()
            .all(|request| request.delivery == MessageDelivery::Steer
                && request.model.is_none()
                && request.sandbox.is_none())
    );
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn stop_keeps_draft_and_pending_messages_and_targets_only_displayed_turn() {
    use rsi_agent_store_protocol::{
        StoreAgentSessionStatus, StoreAgentSubtreeSnapshot, StorePendingMessage,
    };
    let (mut client, handle, runtime, surface) = client().await;
    let header = client.state.header.as_ref().clone();
    let own = MessageId::new("owned").unwrap();
    let other = MessageId::new("foreign").unwrap();
    let pending = [own.clone(), other.clone()]
        .into_iter()
        .enumerate()
        .map(|(index, message_id)| StorePendingMessage {
            queue_slot: rsi_agent_session_protocol::QueueSlot::initial(
                &message_id,
                1,
                index as u64 + 1,
            ),
            source_kind: rsi_agent_session_protocol::AgentMessageSourceKind::Human,
            has_turn_options: false,
            message_id,
            delivery: MessageDelivery::NextTurn,
            target: rsi_agent_session_protocol::MessageTarget::NextTurn,
            permits_promotion: false,
            bound_turn_id: None,
            accepted_control_seq: u64::try_from(index + 1).unwrap(),
        })
        .collect();
    let turn = TurnId::new("attached-turn").unwrap();
    let status = StoreAgentSessionStatus {
        inbox_paused: false,
        last_settled_control_seq: 0,
        session_id: header.session_id().clone(),
        durable_control_seq: 2,
        has_open_turn: true,
        has_active_activation: false,
        has_waking_message: true,
    };
    *handle.inspection.lock().unwrap() = Some(StoreSessionInspection {
        header,
        durable_fact_seq: 1,
        durable_control_seq: 2,
        pending,
        active_turn_id: Some(turn.clone()),
        activation_phase: None,
        tree: StoreAgentSubtreeSnapshot {
            session: status,
            descendants: Vec::new(),
        },
    });
    client.steers.track(client.state.header.session_id(), &own);
    client.restore_observation(handle.inspection.lock().unwrap().clone());
    assert_eq!(client.steers.0.front().unwrap().1, own);
    assert_eq!(client.state.live_turn.as_ref(), Some(&turn));
    client.state.editor.insert("preserved draft").unwrap();
    client.state.menu = Some(Menu::actions());
    client.cancel(Some(TurnId::new("displayed-turn").unwrap()));
    assert!(client.tasks.next().await.unwrap().result.is_ok());
    let targets = handle.cancellations.lock().unwrap().clone();
    assert_eq!(
        *targets,
        [CancelTarget::Turn(TurnId::new("displayed-turn").unwrap())]
    );
    assert_eq!(client.state.editor.text(), "preserved draft");
    let next = TurnId::new("next").unwrap();
    handle
        .inspection
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .active_turn_id = Some(next.clone());
    client
        .observe_progress(&SessionFactBody::TurnTerminal {
            turn_id: turn,
            outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
            result: None,
        })
        .await;
    assert_eq!(client.state.live_turn, Some(next));
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn stale_question_draft_is_not_dispatched_and_empty_draft_does_not_prefetch() {
    let (mut client, _, runtime, surface) = client().await;
    assert!(!client.history.backfill);
    let request = rsi_user_questions_protocol::QuestionRequest::new(
        "request".into(),
        client.state.header.session_id().to_string(),
        "turn".into(),
        vec![rsi_user_questions_protocol::Question {
            multi_select: false,
            id: "question".into(),
            prompt: "Choose".into(),
            options: vec!["A".into(), "B".into()],
        }],
        None,
    )
    .unwrap();
    let mut editor = editor::Editor::default();
    editor.insert("2").unwrap();
    client.state.answer = Some(state::Answer {
        scroll: 0,
        draft: rsi_user_questions_protocol::AnswerDraft::new(request),
        editor,
    });
    client.interactions = Some(
        rsi_session_protocol::InteractionRetention::default()
            .retain(Vec::new(), Vec::new(), None)
            .unwrap(),
    );
    client.answer();
    assert!(client.state.answer.is_none());
    assert!(client.tasks.is_empty());
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn bounded_requests_reserve_submission_and_cancellation_capacity() {
    let (mut client, _, runtime, surface) = client().await;
    for _ in 0..20 {
        client.spawn(std::future::pending());
    }
    assert_eq!(client.tasks.len(), 8);
    client.state.editor.insert("durable input").unwrap();
    client.submit(MessageDelivery::NextTurn, false);
    assert_eq!(client.tasks.len(), 9);
    assert!(client.submission.busy);
    client.cancel(Some(TurnId::new("displayed-turn").unwrap()));
    assert_eq!(client.tasks.len(), 10);
    assert!(client.cancelling);
    client.cancel(Some(TurnId::new("displayed-turn").unwrap()));
    assert_eq!(client.tasks.len(), 10);
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn eight_retained_exports_leave_submission_and_cancellation_capacity() {
    let (mut client, _, runtime, surface) = client().await;
    let exports: Vec<_> = (0..8).map(|_| ExportCharge::new(&client.exports)).collect();
    for _ in 0..4 {
        client.spawn(std::future::pending());
    }
    assert!(
        client.tasks.is_empty(),
        "ordinary work cannot fill the control reserve"
    );
    client.state.editor.insert("durable input").unwrap();
    client.submit(MessageDelivery::NextTurn, false);
    client.cancel(Some(TurnId::new("displayed-turn").unwrap()));
    assert_eq!(client.pending_requests(), 10);
    assert!(client.cancelling);
    drop(exports);
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn saturated_queue_keeps_unknown_submission_identity_and_view_close_invalidates_reads() {
    let (mut client, _, runtime, surface) = client().await;
    client.state.editor.insert("original").unwrap();
    client.submit(MessageDelivery::NextTurn, false);
    let frozen = client.submission.request.clone().unwrap();
    client.tasks.clear();
    client.submission.busy = false;
    for _ in 0..12 {
        client.spawn_as(WorkKind::Cancel, std::future::pending());
    }
    client.submit(MessageDelivery::NextTurn, true);
    assert!(
        !client.submission.rejected,
        "unknown is never reclassified as definite rejection"
    );
    assert!(!client.submission.busy);
    assert_eq!(
        client.submission.request.as_ref().unwrap().message_id,
        frozen.message_id
    );
    client.tasks.clear();
    client.spawn(async { Ok(Update::Menu(Menu::actions())) });
    client.state.escape();
    let work = client.tasks.next().await.unwrap();
    assert_ne!(work.view_revision, client.state.view_revision);
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

fn observed_history(seq: u64) -> rsi_agent_turn_protocol::ObservedFact {
    rsi_agent_turn_protocol::ObservationRetention::default()
        .retain_fact(Arc::new(history_fact(seq)))
        .unwrap()
}

fn history_fact(seq: u64) -> SessionFact {
    SessionFact::new(
        seq,
        1,
        SessionFactBody::TurnTerminal {
            turn_id: TurnId::new(format!("turn-{seq}")).unwrap(),
            outcome: rsi_agent_session_protocol::TurnOutcome::Failed {
                code: "fixture".into(),
                message: format!("history-{seq}"),
            },
            result: None,
        },
    )
    .unwrap()
}

#[tokio::test]
async fn full_history_window_advances_backwards_and_end_restores_live_output() {
    let (mut client, _, runtime, surface) = client().await;
    for seq in 1000..1512 {
        client.state.transcript.apply(&history_fact(seq));
    }
    client.history.before = Some(1000);
    client.history(true);
    for seq in [999, 998] {
        client.page(HistoryPage {
            inputs: transcript::Transcript::default(),
            history: rsi_session_protocol::SessionHistoryPage {
                durable_control_seq: 0,
                before_seq: seq + 1,
                durable_seq: 1512,
                facts: vec![history_fact(seq)],
                has_more: true,
            },
        });
        assert_eq!(client.state.transcript.blocks[0].first, seq);
        assert_eq!(client.state.transcript.blocks.len(), 512);
        client.history(true);
        assert_eq!(client.history.before, Some(seq));
    }
    // A new authoritative Fact advances only the retained live view while browsing.
    client.live_fact(&observed_history(1512)).await;
    assert_eq!(client.state.transcript.blocks[0].first, 998);
    client.follow_live();
    assert_eq!(client.state.transcript.blocks.last().unwrap().first, 1512);
    assert_eq!(client.state.transcript.blocks.len(), 512);
    assert!(client.state.top.is_none());
    assert!(!client.history.backfill);
    drop(client);
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn restoring_a_saved_anchor_reads_its_neighborhood_and_a_separate_live_tail() {
    use rsi_agent_store_protocol::{StoreAgentSessionStatus, StoreAgentSubtreeSnapshot};
    let (mut client, handle, runtime, surface) = client().await;
    *handle.history_facts.lock().unwrap() = Some((1..=2000).map(history_fact).collect());
    *handle.inspection.lock().unwrap() = Some(StoreSessionInspection {
        header: client.state.header.as_ref().clone(),
        durable_fact_seq: 2000,
        durable_control_seq: 0,
        pending: vec![],
        active_turn_id: None,
        activation_phase: None,
        tree: StoreAgentSubtreeSnapshot {
            session: StoreAgentSessionStatus {
                inbox_paused: false,
                session_id: client.state.header.session_id().clone(),
                durable_control_seq: 0,
                last_settled_control_seq: 0,
                has_open_turn: false,
                has_active_activation: false,
                has_waking_message: false,
            },
            descendants: vec![],
        },
    });
    let anchor = transcript::Anchor {
        source: transcript::Source {
            seq: 25,
            field: rsi_conversation::FactField::TurnOutcome,
        },
        offset: 0,
    };
    let attached = attachment(handle.clone(), true, Some(anchor.source.seq))
        .await
        .unwrap();
    assert_eq!(
        *handle.history_requests.lock().unwrap(),
        vec![Some(26), Some(2001)]
    );
    client.state.top = Some(anchor);
    client.live_transcript = attached.live_page.map(live_window);
    client.page(attached.page.unwrap());
    assert!(client.state.transcript.locate(anchor).is_some());
    assert_eq!(client.state.transcript.blocks.last().unwrap().first, 25);
    client.live_fact(&observed_history(2001)).await;
    assert_eq!(client.state.transcript.blocks.last().unwrap().first, 25);
    client.follow_live();
    assert!(client.state.top.is_none());
    assert_eq!(client.state.transcript.blocks.first().unwrap().first, 1873);
    assert_eq!(client.state.transcript.blocks.last().unwrap().first, 2001);
    assert!(client.state.transcript.earlier);
    assert_eq!(
        handle.submissions.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn expanded_long_command_preserves_its_full_source_and_copy_bytes() {
    let (mut client, _, runtime, surface) = client().await;
    let command = format!(
        "printf 'quote: \"界\"\\n'\n# {}COMMAND-TAIL",
        "long ".repeat(160)
    );
    let fact = SessionFact::new(
        1,
        1,
        SessionFactBody::ToolIntent {
            turn_id: rsi_agent_session_protocol::TurnId::new("command").unwrap(),
            effect_id: rsi_agent_session_protocol::EffectId::new("tool").unwrap(),
            origin: rsi_agent_session_protocol::ToolOrigin::Model {
                effect_id: rsi_agent_session_protocol::EffectId::new("model").unwrap(),
            },
            program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
            identity: rsi_tools_protocol::ToolResultIdentity::new(
                "owner",
                "invoke",
                "call",
                "a".repeat(64),
            )
            .unwrap(),
            name: "bash".into(),
            arguments: serde_json::json!({"command": command}).try_into().unwrap(),
            approval: None,
            parallel_safe: false,
        },
    )
    .unwrap();
    client.state.transcript.apply(&fact);
    assert_eq!(
        client.state.transcript.blocks[0].text(),
        command,
        "a bounded summary must not replace the command source"
    );
    let block = &client.state.transcript.blocks[0];
    let first = block.anchor(0).unwrap();
    let last = block.anchor(command.len()).unwrap();
    assert_eq!(
        rsi_conversation::select_field(&fact, first.source)
            .unwrap()
            .window(0, 4096)
            .unwrap()
            .text,
        command
    );
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(28, 9)).unwrap();
    let mut view = render::View::default();
    terminal
        .draw(|frame| view = render::draw(frame, &client.state))
        .unwrap();
    assert!(
        client.toggle_fold_at(&view, 2, 0),
        "even an intent without output must expand"
    );
    terminal
        .draw(|frame| view = render::draw(frame, &client.state))
        .unwrap();
    let visible = |terminal: &ratatui::Terminal<ratatui::backend::TestBackend>| {
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect::<String>()
            .contains("COMMAND-TAIL")
    };
    for _ in 0..40 {
        if visible(&terminal) {
            break;
        }
        client.scroll(&view, false);
        terminal
            .draw(|frame| view = render::draw(frame, &client.state))
            .unwrap();
    }
    assert!(
        visible(&terminal),
        "the complete tail must remain visible across wrapped rows"
    );
    assert_eq!(
        client.state.transcript.selected(first, last).unwrap(),
        command
    );
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn scrolling_stops_at_the_bottom_without_moving_content_or_blocking_up() {
    for (width, height) in [(80, 24), (28, 9)] {
        for count in [0, 1, 40] {
            let (mut client, _, runtime, surface) = client().await;
            for seq in 1..=count {
                client.state.transcript.apply(&history_fact(seq));
            }
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            let mut view = render::View::default();
            terminal
                .draw(|frame| view = render::draw(frame, &client.state))
                .unwrap();
            let tail = terminal.backend().buffer().clone();
            for _ in 0..5 {
                client.scroll(&view, false);
                terminal
                    .draw(|frame| view = render::draw(frame, &client.state))
                    .unwrap();
                assert_eq!(
                    terminal.backend().buffer(),
                    &tail,
                    "bottom scroll must be a no-op: {width}x{height}, {count} messages"
                );
            }
            assert!(
                client.tasks.is_empty(),
                "bottom scrolling does not query history"
            );
            if count > 1 {
                client.scroll(&view, true);
                terminal
                    .draw(|frame| view = render::draw(frame, &client.state))
                    .unwrap();
                assert_ne!(
                    terminal.backend().buffer(),
                    &tail,
                    "up must leave the bottom immediately"
                );
                for _ in 0..10 {
                    client.scroll(&view, false);
                    terminal
                        .draw(|frame| view = render::draw(frame, &client.state))
                        .unwrap();
                }
                assert_eq!(
                    terminal.backend().buffer(),
                    &tail,
                    "returning to the tail must not overscroll"
                );
            }
            surface.stop().await;
            assert!(runtime.shutdown().await.is_clean());
        }
    }
}

#[tokio::test]
async fn scrolling_resolves_the_rendered_source_after_projection_replacement() {
    let (mut client, _, runtime, surface) = client().await;
    for seq in 1..40 {
        client.state.transcript.apply(&history_fact(seq));
    }
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    let mut view = render::View::default();
    terminal
        .draw(|frame| view = render::draw(frame, &client.state))
        .unwrap();
    client.state.transcript = transcript::Transcript::default();
    client.state.transcript.apply(&history_fact(100));
    client.scroll(&view, true);
    client.scroll(&view, false);
    assert!(
        client.state.top.is_none(),
        "evicted source must not select an unrelated block"
    );
    assert!(
        client.tasks.is_empty(),
        "stale view must not issue a history request"
    );
    drop(client);
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn scroll_anchors_survive_history_prepend_and_reject_another_session() {
    let (mut client, _, runtime, surface) = client().await;
    for seq in 100..140 {
        client.state.transcript.apply(&history_fact(seq));
    }
    client.state.top = client.state.transcript.blocks[0].anchor(0);
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    let mut view = render::View::default();
    terminal
        .draw(|frame| view = render::draw(frame, &client.state))
        .unwrap();
    let expected = view.scroll_anchor(
        client.state.header.session_id(),
        &client.state.transcript,
        false,
    );
    assert!(expected.is_some());
    client.state.transcript.apply_history(&history_fact(1));
    client.scroll(&view, false);
    assert_eq!(client.state.top, expected);
    let mut header = serde_json::to_value(client.state.header.as_ref()).unwrap();
    header["session_id"] = serde_json::json!("another-session");
    client.state.header = Arc::new(serde_json::from_value(header).unwrap());
    assert!(!view.belongs_to(&client.state));
    client.state.top = None;
    client.scroll(&view, false);
    assert!(client.state.top.is_none());
    drop(client);
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn accepted_message_detail_is_bounded_and_keeps_pending_only_compare_and_set() {
    use rsi_agent_session_protocol::{
        AgentMessage, AgentMessageContent, AgentMessageSource, MAXIMUM_TURN_TEXT_BYTES,
        MessageOptions,
    };
    let (mut client, _, runtime, surface) = client().await;
    let message = AgentMessage {
        message_id: MessageId::new("large-input").unwrap(),
        source: AgentMessageSource::Human { attribution: None },
        content: vec![AgentMessageContent::Text {
            text: "x".repeat(MAXIMUM_TURN_TEXT_BYTES),
        }],
        options: MessageOptions::default(),
    };
    message.validate().unwrap();
    let selected = rsi_agent_store_protocol::StorePendingMessage {
        queue_slot: rsi_agent_session_protocol::QueueSlot::initial(&message.message_id, 1, 1),
        message_id: message.message_id.clone(),
        source_kind: rsi_agent_session_protocol::AgentMessageSourceKind::Human,
        has_turn_options: false,
        delivery: MessageDelivery::NextTurn,
        target: rsi_agent_session_protocol::MessageTarget::NextTurn,
        permits_promotion: false,
        bound_turn_id: None,
        accepted_control_seq: 1,
    };
    client.state.menu = Some(Menu {
        title: "Pending input".into(),
        selected: 0,
        items: vec![(
            "Withdraw".into(),
            Action::MutateQueue(
                selected,
                rsi_agent_session_protocol::QueueMutation::Withdraw,
            ),
        )],
    });
    client.message_detail(&message);
    let detail = client.state.detail.as_ref().unwrap();
    assert!(detail.len() < 257 * 1024);
    assert!(detail.contains("JSON display window truncated"));
    assert!(
        matches!(&client.state.detail_actions.as_ref().unwrap().items[0].1, Action::MutateQueue(selected, rsi_agent_session_protocol::QueueMutation::Withdraw) if selected.message_id.as_str() == "large-input" && selected.queue_slot.id.as_str()=="large-input")
    );
    drop(client);
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn output_close_failure_still_awaits_disposal_and_reports_settled_exports() {
    use std::{future::Future as _, task::Poll};
    let (started, mut entered) = tokio::sync::oneshot::channel();
    let (release, released) = tokio::sync::oneshot::channel();
    let disposed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let finished = disposed.clone();
    let mut report = Vec::new();
    let mut closing = Box::pin(super::close_rendering(
        async { Err(std::io::Error::other("fixture output restoration failure")) },
        async move {
            started.send(()).unwrap();
            released.await.unwrap();
            finished.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        },
        async {
            vec![
                (
                    SessionId::new("saved-session").unwrap(),
                    Ok(PathBuf::from("saved.json")),
                ),
                (
                    SessionId::new("failed-session").unwrap(),
                    Err(crate::export::Error::Failed(error(
                        "fixture persist failure",
                    ))),
                ),
            ]
        },
        |messages| async {
            report = messages;
            Ok(())
        },
    ));
    std::future::poll_fn(|cx| {
        assert!(closing.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    entered
        .try_recv()
        .expect("presentation cleanup started despite output failure");
    assert!(!disposed.load(std::sync::atomic::Ordering::SeqCst));
    release.send(()).unwrap();
    let error = closing.await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("fixture output restoration failure")
    );
    assert!(disposed.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(
        report.join("\n"),
        "Exported saved.json (saved-session)\nExport failed-session: fixture persist failure"
    );
}

#[tokio::test]
async fn setup_commands_bypass_message_history_and_unresolved_session_submissions() {
    let (mut client, handle, runtime, surface) = client().await;
    client.submission.busy = true;
    for text in [
        "/login",
        "/model",
        "/login openai",
        "/help",
        "/new",
        "/resume",
        "/quit",
        "/exit",
    ] {
        client.state.editor.insert(text).unwrap();
        client.state.editor.key(KeyCode::Left.into()).unwrap();
        client.submit(MessageDelivery::NextTurn, false);
        assert!(client.setup_command.take().is_some());
        assert!(client.state.editor.text().is_empty());
        assert!(client.tasks.is_empty());
        assert!(client.submission.request.is_none());
    }
    assert!(handle.commands.lock().unwrap().is_empty());
    assert!(handle.submitted_requests.lock().unwrap().is_empty());
    client
        .state
        .editor
        .insert("/login openai key-not-accepted")
        .unwrap();
    client.submit(MessageDelivery::NextTurn, false);
    assert!(client.setup_command.is_none());
    assert_eq!(client.state.editor.text(), "/login openai key-not-accepted");
    client.prompt_menu();
    assert!(
        client
            .state
            .menu
            .as_ref()
            .is_none_or(|menu| menu.items.is_empty())
    );
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn multiline_reserved_and_double_slash_reach_human_submission_exactly() {
    for text in [
        "/model\nexplain this literal",
        "//plan on",
        "/login\ndeepseek",
    ] {
        let (mut client, handle, runtime, surface) = client().await;
        client.state.editor.insert(text).unwrap();
        client.submit(MessageDelivery::NextTurn, false);
        let work = client.tasks.next().await.unwrap();
        assert!(matches!(work.result, Ok(Update::Submitted(_))));
        assert!(client.setup_command.is_none());
        assert!(handle.commands.lock().unwrap().is_empty());
        assert!(
            matches!(&*handle.submitted_requests.lock().unwrap()[0].content,[MessageInput::Text{text:body}] if body==text)
        );
        surface.stop().await;
        assert!(runtime.shutdown().await.is_clean());
    }
}

#[tokio::test]
async fn session_capacity_evicts_only_display_state_and_preserves_real_drafts() {
    let (mut client, _, runtime, surface) = client().await;
    let original = client.state.header.clone();
    let mut wire = serde_json::to_value(original.as_ref()).unwrap();
    client.state.editor.insert("must survive").unwrap();
    for n in 1..=65 {
        wire["session_id"] = serde_json::json!(format!("visit-{n}"));
        let next: SessionHeader = serde_json::from_value(wire.clone()).unwrap();
        let evict = client.draft_eviction(next.session_id()).unwrap();
        client.generation += 1;
        client.switch_session_draft(Arc::new(next), evict);
    }
    assert_eq!(client.drafts.len(), 64);
    assert!(
        !client
            .drafts
            .contains_key(&SessionId::new("visit-1").unwrap())
    );
    assert_eq!(
        client.drafts[original.session_id()].editor.text(),
        "must survive"
    );
    let another = SessionId::new("another").unwrap();
    for saved in client.drafts.values_mut() {
        saved.editor.insert("protected").unwrap();
    }
    assert_eq!(
        client.draft_eviction(&another).unwrap().as_ref(),
        Some(client.state.header.session_id())
    );
    client.state.editor.insert("current input").unwrap();
    assert!(client.draft_eviction(&another).is_err());
    assert_eq!(client.draft_eviction(original.session_id()).unwrap(), None);
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn gated_attachment_keeps_pretransition_input_with_its_original_session() {
    for remote in [false, true] {
        let (mut client, handle, runtime, surface) = client().await;
        client.state.remote = remote;
        let original = client.state.header.clone();
        let mut wire = serde_json::to_value(original.as_ref()).unwrap();
        wire["session_id"] = serde_json::json!("new-attachment");
        let next: SessionHeader = serde_json::from_value(wire).unwrap();
        let (release, admitted) = tokio::sync::oneshot::channel();
        let attachment = async move {
            admitted.await.unwrap();
            next
        };
        tokio::pin!(attachment);
        assert!(futures_util::poll!(&mut attachment).is_pending());
        client.state.editor.insert("before attachment").unwrap();
        assert_eq!(client.state.header.session_id(), original.session_id());
        release.send(()).unwrap();
        client.switch_session_draft(Arc::new(attachment.await), None);
        assert!(client.state.editor.text().is_empty());
        assert_eq!(
            client.drafts[original.session_id()].editor.text(),
            "before attachment"
        );
        client.state.editor.insert("after attachment").unwrap();
        assert_eq!(client.state.header.session_id().as_str(), "new-attachment");
        assert_eq!(client.state.editor.text(), "after attachment");
        client.switch_session_draft(original, None);
        assert_eq!(client.state.editor.text(), "before attachment");
        assert_eq!(
            client.drafts[&SessionId::new("new-attachment").unwrap()]
                .editor
                .text(),
            "after attachment"
        );
        assert!(handle.submitted_requests.lock().unwrap().is_empty());
        surface.stop().await;
        assert!(runtime.shutdown().await.is_clean());
    }
}

#[tokio::test]
async fn export_capacity_survives_attachment_clear_until_owned_work_settles() {
    let (mut client, handle, runtime, surface) = client().await;
    let work = ApplicationWork::default();
    *handle.export_gate.lock().unwrap() = Some(Arc::new(tokio::sync::Semaphore::new(0)));
    let directory = tempfile::tempdir().unwrap();
    let options = rsi_client::ExportCommand {
        path: Some(directory.path().join("output.md").to_str().unwrap().into()),
        options: rsi_session_protocol::export::ExportOptions::default(),
    };
    let saves: Vec<_> = (0..8)
        .map(|_| {
            crate::export::start(
                &work,
                handle.clone(),
                options.clone(),
                work.stop.child_token(),
                ExportCharge::new(&client.exports),
            )
        })
        .collect();
    while handle
        .exports_entered
        .load(std::sync::atomic::Ordering::SeqCst)
        < 8
    {
        tokio::task::yield_now().await;
    }
    client.tasks.clear();
    client.generation += 1;
    assert_eq!(client.pending_requests(), 8);
    assert!(!client.spawn_as(WorkKind::Read, async {
        Ok(Update::Notice("should not enter".into()))
    }));
    drop(saves);
    assert_eq!(
        client.pending_requests(),
        8,
        "waiter loss cannot release the worker's capacity"
    );
    work.tasks.close();
    work.tasks.wait().await;
    assert_eq!(client.pending_requests(), 0);
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One UI scenario covers retained draft, validation and typed review dispatch.
async fn closed_review_renders_actions_and_preserves_invalid_draft_before_typed_dispatch() {
    use rsi_user_questions_protocol::{ClosedReview, Question, QuestionRequest, ReviewChoice};
    let (mut client, handle, runtime, surface) = client().await;
    let request = QuestionRequest::new(
        "review".into(),
        client.state.header.session_id().to_string(),
        "turn".into(),
        vec![Question {
            multi_select: false,
            id: "plan".into(),
            prompt: "Inspect source and verify the change.".into(),
            options: vec![],
        }],
        Some(ClosedReview {
            binding: "exact-plan-and-revisions".into(),
            choices: vec![
                ReviewChoice {
                    id: "approve_execute".into(),
                    label: "Approve and execute".into(),
                },
                ReviewChoice {
                    id: "request_changes".into(),
                    label: "Request changes".into(),
                },
                ReviewChoice {
                    id: "decline".into(),
                    label: "Decline and end turn".into(),
                },
            ],
        }),
    )
    .unwrap();
    client.interactions = Some(
        rsi_session_protocol::InteractionRetention::default()
            .retain(
                vec![],
                vec![rsi_session_protocol::PendingQuestion {
                    request: request.clone(),
                    deadline_ms: None,
                }],
                None,
            )
            .unwrap(),
    );
    client.state.answer = Some(state::Answer {
        scroll: 0,
        draft: rsi_user_questions_protocol::AnswerDraft::new(request.clone()),
        editor: editor::Editor::default(),
    });
    for width in [80, 40] {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 24)).unwrap();
        terminal
            .draw(|frame| {
                render::draw(frame, &client.state);
            })
            .unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .chunks(usize::from(width))
            .map(|row| {
                row.iter()
                    .map(ratatui::buffer::Cell::symbol)
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Review plan"), "{text}");
        assert!(text.contains("1. Approve and execute"), "{text}");
        assert!(text.contains("2. Request changes"), "{text}");
        assert!(text.contains("3. Decline and end turn"), "{text}");
        if std::env::var_os("RSI_REVIEW_SCREEN_REPORT").is_some() {
            println!("TUI width {width}\n{text}");
        }
    }
    client
        .state
        .answer
        .as_mut()
        .unwrap()
        .editor
        .insert("yes please")
        .unwrap();
    client.answer();
    assert!(client.tasks.is_empty());
    assert_eq!(
        client.state.answer.as_ref().unwrap().editor.text(),
        "yes please"
    );
    client.state.answer.as_mut().unwrap().editor.take();
    client
        .state
        .answer
        .as_mut()
        .unwrap()
        .editor
        .insert("1 checked source")
        .unwrap();
    client.answer();
    client.tasks.next().await.unwrap().result.unwrap();
    let actual = handle.answers.lock().unwrap().clone();
    assert_eq!(actual.len(), 1);
    actual[0].validate_for(&request).unwrap();
    assert_eq!(actual[0].review().unwrap().choice_id, "approve_execute");
    assert_eq!(
        actual[0].review().unwrap().feedback.as_deref(),
        Some("checked source")
    );
    surface.stop().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn terminal_is_restored_before_waiting_for_export_io() {
    let restored = std::sync::atomic::AtomicBool::new(false);
    let mut closing = Box::pin(super::close_rendering(
        async {
            restored.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        },
        async { Ok(()) },
        std::future::pending(),
        |_| async { Ok(()) },
    ));
    assert!(futures_util::poll!(&mut closing).is_pending());
    assert!(restored.load(std::sync::atomic::Ordering::SeqCst));
}

#[tokio::test]
async fn export_diagnostic_failure_does_not_fail_successful_shutdown() {
    let result = super::close_rendering(
        async { Ok(()) },
        async { Ok(()) },
        async {
            vec![(
                SessionId::new("saved").unwrap(),
                Ok(PathBuf::from("saved.json")),
            )]
        },
        |messages| async move {
            assert_eq!(messages.len(), 1);
            assert!(messages[0].contains("saved.json"));
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "stderr stalled",
            ))
        },
    )
    .await;
    assert!(result.is_ok(), "{result:?}");
}
