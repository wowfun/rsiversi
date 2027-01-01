use rsi_agent_context::{ContextError, ContextFold, ContextLimits};
use rsi_agent_session_protocol::{
    ActivationId, AgentMessageContent, AgentPath, AgentPresetId, EffectId, ForkOrigin,
    ForkTurnSelection, FrozenAgentSettings, InputMessageSource, MessageId, SessionFact,
    SessionFactBody, SessionHeader, SessionId, StepId, TurnId, TurnOutcome,
};
use rsi_ai_protocol::{
    AiCapability, ContentDelta, ContentStart, FinishReason, LanguageEvent, MessageContent,
    MessageRole, ModelRef, PreparedCallSnapshot, ProviderExtension, RetryPolicy, ToolCallKind,
};
use rsi_sandbox::SandboxMode;
use rsi_tools_protocol::{ToolResult, ToolResultIdentity};
use serde_json::json;

mod builders;
mod compaction;
mod contributions;
mod images;
mod prepared_input;

#[test]
fn complete_prompt_replaces_header_and_survives_checkpoint() {
    use rsi_agent_session_protocol::StepPrompt;
    let turn = TurnId::new("complete-prompt").unwrap();
    let step = StepId::new("complete-step").unwrap();
    let history = entered_facts(vec![
        SessionFactBody::TurnAccepted {
            turn_id: turn.clone(),
            text: "work".into(),
            model: None,
            reasoning_effort: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
        SessionFactBody::StepStarted {
            turn_id: turn.clone(),
            step_id: step.clone(),
        },
        SessionFactBody::StepPrepared {
            turn_id: turn.clone(),
            step_id: step.clone(),
            names: std::sync::Arc::default(),
            application: None,
            prompt: Some(rsi_agent_session_protocol::StepPrompt::assembled(vec![
                rsi_agent_session_protocol::StepInstruction {
                    producer: rsi_agent_session_protocol::ContributionId::new("complete").unwrap(),
                    text: "Only the resolved complete prompt".into(),
                },
            ])),
        },
    ]);
    let mut fold = ContextFold::with_limits(
        header("discard-header-default"),
        ContextLimits::default(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    fold.apply(&history).unwrap();
    let bytes = fold.checkpoint_bytes().unwrap();
    let mut restored = ContextFold::from_checkpoint(
        header("discard-header-default"),
        ContextLimits::default(),
        &bytes,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    for context in [&mut fold, &mut restored] {
        let request = context
            .request(
                ContextLimits::default(),
                rsi_ai_protocol::LanguageRequestOptions::default(),
            )
            .unwrap();
        let encoded = serde_json::to_string(&request).unwrap();
        assert!(encoded.contains("Only the resolved complete prompt"));
        assert!(
            !encoded.contains("discard-header-default"),
            "complete prompt must supersede Header defaults"
        );
    }
    for (prompt, expected) in [
        (None, Some("Only the resolved complete prompt")),
        (Some(StepPrompt::assembled(vec![])), None),
        (None, None),
        (
            Some(StepPrompt::AppendToHeader { sections: vec![] }),
            Some("discard-header-default"),
        ),
    ] {
        fold.apply(&entered_facts_after(
            fold.through_seq(),
            vec![SessionFactBody::StepPrepared {
                turn_id: turn.clone(),
                step_id: step.clone(),
                names: std::sync::Arc::default(),
                application: None,
                prompt,
            }],
        ))
        .unwrap();
        let checkpoint = fold.checkpoint_bytes().unwrap();
        let restored = ContextFold::from_checkpoint(
            header("discard-header-default"),
            ContextLimits::default(),
            &checkpoint,
            rsi_agent_context::ContextBudget::default(),
        )
        .unwrap();
        let context = restored.project(ContextLimits::default()).unwrap();
        let system = context
            .messages()
            .iter()
            .find(|message| message.role() == MessageRole::System);
        assert_eq!(
            system.map(rsi_ai_protocol::Message::content),
            expected
                .map(|text| vec![MessageContent::Text { text: text.into() }])
                .as_deref()
        );
    }
}

#[test]
fn command_content_keeps_user_role_and_file_identity_through_checkpoint() {
    use rsi_agent_session_protocol::{CommandMessageSource, ContributionId, DomainRequestId};
    let source = CommandMessageSource {
        command: ContributionId::new("fixture.command").unwrap(),
        request_id: DomainRequestId::new("command-request").unwrap(),
        invocation_sha256: "a".repeat(64),
        ordinal: 0,
        attribution: None,
    };
    let turn = TurnId::new("command-context").unwrap();
    let step = StepId::new("command-step").unwrap();
    let file = rsi_media_protocol::FileRef::new(
        rsi_media_protocol::MediaId::new("f".repeat(64)).unwrap(),
        "context.txt",
        9_000_000_000,
    )
    .unwrap();
    let history = entered_facts(vec![
        SessionFactBody::TurnAccepted {
            turn_id: turn.clone(),
            text: "work".into(),
            model: None,
            reasoning_effort: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
        SessionFactBody::StepStarted {
            turn_id: turn.clone(),
            step_id: step.clone(),
        },
        SessionFactBody::InputMessageClaimed {
            turn_id: turn,
            step_id: step,
            source: InputMessageSource::Command {
                message_id: source.message_id().unwrap(),
                source,
            },
            content: vec![
                AgentMessageContent::Text {
                    text: "The user switched to plan mode.".into(),
                },
                AgentMessageContent::File { file: file.clone() },
            ],
        },
    ]);
    let mut fold = ContextFold::with_limits(
        header("system"),
        ContextLimits::default(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    fold.apply(&history).unwrap();
    let options = rsi_ai_protocol::LanguageRequestOptions::default();
    let before = fold
        .request(ContextLimits::default(), options.clone())
        .unwrap();
    let message = before.messages().last().unwrap();
    assert_eq!(message.role(), MessageRole::User);
    assert!(
        matches!(message.content(), [MessageContent::Text { text }, MessageContent::File { file: preserved, local_execution: true }] if text == "The user switched to plan mode." && preserved == &file)
    );
    let bytes = fold.checkpoint_bytes().unwrap();
    let restored = ContextFold::from_checkpoint(
        header("system"),
        ContextLimits::default(),
        &bytes,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(before).unwrap(),
        serde_json::to_value(restored.request(ContextLimits::default(), options).unwrap()).unwrap()
    );
}

#[test]
#[allow(clippy::too_many_lines)] // One replay checks update, omission, clearing, checkpointing and Step expiry.
fn step_instructions_survive_checkpoint_but_do_not_leak_into_a_later_step() {
    let turn = TurnId::new("turn-step-instructions").unwrap();
    let step = StepId::new("step-one").unwrap();
    let history = entered_facts(vec![
        SessionFactBody::TurnAccepted {
            turn_id: turn.clone(),
            text: "work".into(),
            model: None,
            reasoning_effort: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
        SessionFactBody::StepStarted {
            turn_id: turn.clone(),
            step_id: step.clone(),
        },
        SessionFactBody::StepPrepared {
            turn_id: turn.clone(),
            step_id: step.clone(),
            names: std::sync::Arc::default(),
            application: None,
            prompt: Some(rsi_agent_session_protocol::StepPrompt::AppendToHeader {
                sections: vec![rsi_agent_session_protocol::StepInstruction {
                    producer: rsi_agent_session_protocol::ContributionId::new("fixture.plan")
                        .unwrap(),
                    text: "Only plan during this Step".into(),
                }],
            }),
        },
    ]);
    let mut fold = ContextFold::with_limits(
        header("system"),
        ContextLimits::default(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    fold.apply(&history).unwrap();
    let options = rsi_ai_protocol::LanguageRequestOptions::default();
    let request = fold
        .request(ContextLimits::default(), options.clone())
        .unwrap();
    assert!(
        serde_json::to_string(&request)
            .unwrap()
            .contains("Only plan during this Step")
    );
    let bytes = fold.checkpoint_bytes().unwrap();
    let mut restored = ContextFold::from_checkpoint(
        header("system"),
        ContextLimits::default(),
        &bytes,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(
            restored
                .request(ContextLimits::default(), options.clone())
                .unwrap()
        )
        .unwrap(),
        serde_json::to_value(request).unwrap()
    );
    for (update, expected) in [
        (None, "Only plan during this Step"),
        (Some("New instruction"), "New instruction"),
        (None, "New instruction"),
        (Some(""), ""),
        (None, ""),
        (
            Some("Only plan during this Step"),
            "Only plan during this Step",
        ),
    ] {
        let instructions = update.map(|text| {
            if text.is_empty() {
                vec![]
            } else {
                vec![rsi_agent_session_protocol::StepInstruction {
                    producer: rsi_agent_session_protocol::ContributionId::new("fixture.plan")
                        .unwrap(),
                    text: text.into(),
                }]
            }
        });
        restored
            .apply(&entered_facts_after(
                restored.through_seq(),
                vec![SessionFactBody::StepPrepared {
                    turn_id: turn.clone(),
                    step_id: step.clone(),
                    names: std::sync::Arc::default(),
                    application: None,
                    prompt: instructions.map(|sections| {
                        rsi_agent_session_protocol::StepPrompt::AppendToHeader { sections }
                    }),
                }],
            ))
            .unwrap();
        let wire = serde_json::to_string(
            &restored
                .request(ContextLimits::default(), options.clone())
                .unwrap(),
        )
        .unwrap();
        for marker in ["Only plan during this Step", "New instruction"] {
            assert_eq!(wire.contains(marker), marker == expected);
        }
        restored = ContextFold::from_checkpoint(
            header("system"),
            ContextLimits::default(),
            &restored.checkpoint_bytes().unwrap(),
            rsi_agent_context::ContextBudget::default(),
        )
        .unwrap();
        assert_eq!(
            restored
                .step_prompt()
                .sections()
                .first()
                .map_or("", |row| row.text.as_str()),
            expected
        );
    }
    let next = StepId::new("step-two").unwrap();
    restored
        .apply(&entered_facts_after(
            restored.through_seq(),
            vec![
                SessionFactBody::StepEnded {
                    turn_id: turn.clone(),
                    step_id: step,
                    outcome: rsi_agent_session_protocol::StepOutcome::Completed,
                },
                SessionFactBody::StepStarted {
                    turn_id: turn.clone(),
                    step_id: next.clone(),
                },
                SessionFactBody::StepPrepared {
                    turn_id: turn,
                    step_id: next,
                    names: std::sync::Arc::default(),
                    application: None,
                    prompt: None,
                },
            ],
        ))
        .unwrap();
    let request = restored.request(ContextLimits::default(), options).unwrap();
    assert!(
        !serde_json::to_string(&request)
            .unwrap()
            .contains("Only plan during this Step")
    );
}

#[test]
fn truncated_call_diagnostics_have_identical_checkpoint_and_replay_views() {
    let mut bodies: Vec<_> = tool_result_facts(ToolResult::new(json!({}), vec![], false).unwrap())
        .into_iter()
        .map(SessionFact::into_body)
        .take_while(|body| !matches!(body, SessionFactBody::ToolIntent { .. }))
        .collect();
    let turn = TurnId::new("turn-1").unwrap();
    for body in &mut bodies {
        if let SessionFactBody::ModelAttemptSettled { attempt, .. } = body {
            let mut events = attempt.events().collect::<Result<Vec<_>, _>>().unwrap();
            if let LanguageEvent::Finished { reason, .. } = &mut events.last_mut().unwrap().1 {
                *reason = FinishReason::MaxTokens;
            }
            *attempt =
                rsi_agent_session_protocol::ModelAttemptLog::from_events(events, true).unwrap();
        }
    }
    let history = facts(bodies);
    let mut fold = ContextFold::with_limits(
        header("system"),
        ContextLimits::default(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    fold.apply(&history).unwrap();
    let options = rsi_ai_protocol::LanguageRequestOptions::default();
    let request = fold
        .request(ContextLimits::default(), options.clone())
        .unwrap();
    let wire = serde_json::to_string(&request).unwrap();
    assert!(!wire.contains("split large files"));
    assert!(!wire.contains("tool-call"));
    let bytes = fold.checkpoint_bytes().unwrap();
    let mut restored = ContextFold::from_checkpoint(
        header("system"),
        ContextLimits::default(),
        &bytes,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    assert_eq!(
        restored
            .request(ContextLimits::default(), options.clone())
            .unwrap(),
        request
    );
    let terminal = entered_facts_after(
        history.len() as u64,
        vec![SessionFactBody::TurnTerminal {
            turn_id: turn,
            outcome: TurnOutcome::Interrupted {
                reason: "restart".into(),
                effect: None,
            },
            result: None,
        }],
    );
    restored.apply(&terminal).unwrap();
    assert!(
        !serde_json::to_string(
            &restored
                .request(ContextLimits::default(), options.clone())
                .unwrap()
        )
        .unwrap()
        .contains("split large files")
    );
    let seed: Vec<_> = history.into_iter().chain(terminal).collect();
    let mut child = ContextFold::with_limits(
        fork_header("system", seed.len() as u64, 1),
        ContextLimits::default(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    child.begin_seed_source(&child.header().clone()).unwrap();
    child.apply_seed_page(&seed).unwrap();
    child.finish_seed().unwrap();
    child
        .apply(&entered_facts(vec![SessionFactBody::TurnAccepted {
            turn_id: TurnId::new("child-turn").unwrap(),
            text: "child task".into(),
            model: None,
            reasoning_effort: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        }]))
        .unwrap();
    let wire =
        serde_json::to_string(&child.request(ContextLimits::default(), options).unwrap()).unwrap();
    assert!(wire.contains("child task"));
    assert!(!wire.contains("split large files"));
    assert!(!wire.contains("tool-call"));
}

fn header(system: &str) -> SessionHeader {
    SessionHeader::new_local(
        SessionId::new("session-1").unwrap(),
        1,
        "/secret/workspace-name",
        AgentPresetId::new("test-agent").unwrap(),
        FrozenAgentSettings::new(
            "default",
            system,
            ModelRef::new("deployment", "model").unwrap(),
            SandboxMode::WorkspaceWrite,
            false,
        )
        .unwrap(),
    )
    .unwrap()
}

fn fork_header(system: &str, terminal_seq: u64, effective_turns: u64) -> SessionHeader {
    fork_header_at(
        system,
        terminal_seq,
        effective_turns,
        rsi_agent_session_protocol::ForkPoint::before(&TurnId::new("turn-spawn").unwrap()),
    )
}

fn step_header(system: &str, turn: &str, through: u64, effective_turns: u64) -> SessionHeader {
    fork_header_at(
        system,
        through,
        effective_turns,
        rsi_agent_session_protocol::ForkPoint::BeforeStep {
            turn_id: TurnId::new(turn).unwrap(),
            model_intent_seq: through + 1,
        },
    )
}

fn fork_header_at(
    system: &str,
    terminal_seq: u64,
    effective_turns: u64,
    point: rsi_agent_session_protocol::ForkPoint,
) -> SessionHeader {
    let parent = header(system);
    let parent_id = parent.session_id().clone();
    let parent_fingerprint = parent.fingerprint().to_owned();
    parent
        .forked_child(
            SessionId::new("session-child").unwrap(),
            2,
            ForkOrigin {
                parent: rsi_agent_session_protocol::HistoryOrigin {
                    parent_session_id: parent_id.clone(),
                    parent_header_fingerprint: parent_fingerprint,
                    point,
                    resolved_after_seq: 0,
                    resolved_fact_seq: terminal_seq,
                    resolved_control_seq: effective_turns.max(1),
                    requested_turns: ForkTurnSelection::All,
                    effective_turns,
                }
                .into(),
                root_session_id: parent_id,
                path: AgentPath::new(vec![1]).unwrap(),
                task_name: "child".into(),
            },
            rsi_agent_session_protocol::ModelSelection::baseline(parent.settings()),
            None,
        )
        .unwrap()
}

fn snapshot() -> PreparedCallSnapshot {
    PreparedCallSnapshot {
        language_settings: None,
        call_id: "call-model".into(),
        deployment_id: "deployment".into(),
        provider_family: "test".into(),
        capability: AiCapability::Language,
        model: "model".into(),
        protocol: "test".into(),
        transport: "memory".into(),
        endpoint_fingerprint: "endpoint".into(),
        config_generation: 1,
        credential_source: None,
        retry_policy: RetryPolicy::default(),
    }
}

fn entered_facts(bodies: Vec<SessionFactBody>) -> Vec<SessionFact> {
    entered_facts_after(0, bodies)
}

fn facts(bodies: Vec<SessionFactBody>) -> Vec<SessionFact> {
    bodies
        .into_iter()
        .enumerate()
        .map(|(index, body)| {
            let seq = u64::try_from(index).unwrap() + 1;
            SessionFact::new(seq, seq, body).unwrap()
        })
        .collect()
}

fn entered_facts_after(after_seq: u64, bodies: Vec<SessionFactBody>) -> Vec<SessionFact> {
    use rsi_agent_session_protocol::{InputClaimRef, PreparedInput, StepInputDecision};
    // Projection fixtures explicitly enter their inputs unchanged. Tests of the
    // claim/preparation boundary use raw `facts` and supply their own decisions.
    let mut result = Vec::new();
    for body in bodies {
        let seq = after_seq + u64::try_from(result.len()).unwrap() + 1;
        let fact = SessionFact::new(seq, seq, body).unwrap();
        let count = fact.claimed_input_count();
        let turn_id = fact
            .body()
            .turn_id()
            .expect("turn-owned fixture fact")
            .clone();
        let step_id = match fact.body() {
            SessionFactBody::InputMessageClaimed { step_id, .. }
            | SessionFactBody::ToolContextsClaimed { step_id, .. } => step_id.clone(),
            _ => StepId::new("fixture-input").unwrap(),
        };
        result.push(fact);
        if count != 0 {
            result.push(
                SessionFact::new(
                    seq + 1,
                    seq + 1,
                    SessionFactBody::StepInputsPrepared {
                        turn_id,
                        step_id,
                        decision: StepInputDecision::enter(
                            (0..count)
                                .map(|ordinal| PreparedInput::Claimed {
                                    claim: InputClaimRef::new(seq, u32::try_from(ordinal).unwrap())
                                        .unwrap(),
                                })
                                .collect(),
                        )
                        .unwrap(),
                    },
                )
                .unwrap(),
            );
        }
    }
    result
}

#[allow(clippy::too_many_lines)] // Complete correlated model and Tool Fact fixture.
fn tool_result_facts(result: ToolResult) -> Vec<SessionFact> {
    let turn = TurnId::new("turn-1").unwrap();
    let effect = EffectId::new("model-1").unwrap();
    let tool_identity =
        ToolResultIdentity::new("tool-f1-g1-r1", "effect-1", "tool-call", "b".repeat(64)).unwrap();
    entered_facts(vec![
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: turn.clone(),
            text: "use a tool".into(),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
        SessionFactBody::ModelIntent {
            evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
            },
            price_quote: None,
            purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
            turn_id: turn.clone(),
            effect_id: effect.clone(),
            snapshot: snapshot(),
        },
        SessionFactBody::ModelStarted {
            turn_id: turn.clone(),
            effect_id: effect.clone(),
        },
        SessionFactBody::ModelAttemptSettled {
            purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
            turn_id: turn.clone(),
            effect_id: effect.clone(),
            attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
                [
                    (
                        0,
                        LanguageEvent::ContentStarted {
                            index: 0,
                            content: ContentStart::ToolCall {
                                id: "tool-call".into(),
                                name: "lookup".into(),
                                kind: ToolCallKind::Function,
                            },
                        },
                    ),
                    (
                        0,
                        LanguageEvent::ContentDelta {
                            index: 0,
                            delta: ContentDelta::ToolArguments("{}".into()),
                        },
                    ),
                    (0, LanguageEvent::ContentFinished { index: 0 }),
                    (
                        0,
                        LanguageEvent::Finished {
                            reason: FinishReason::ToolCalls,
                            replay: None,
                        },
                    ),
                ],
                true,
            )
            .unwrap(),
        },
        SessionFactBody::ToolIntent {
            turn_id: turn.clone(),
            effect_id: EffectId::new("tool-1").unwrap(),
            identity: tool_identity.clone(),
            origin: rsi_agent_session_protocol::ToolOrigin::Model {
                effect_id: EffectId::new("model-1").unwrap(),
            },
            program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
            name: "lookup".into(),
            arguments: json!({}).try_into().unwrap(),
            approval: None,
            parallel_safe: false,
        },
        SessionFactBody::ToolStarted {
            turn_id: turn.clone(),
            effect_id: EffectId::new("tool-1").unwrap(),
            identity: tool_identity.clone(),
        },
        SessionFactBody::ToolResult {
            turn_id: turn,
            effect_id: EffectId::new("tool-1").unwrap(),
            identity: tool_identity,
            result: result.into(),
            conclusion: None,
        },
    ])
}

#[test]
fn first_turn_seed_closes_only_balanced_history_across_pages() {
    let history = tool_result_facts(ToolResult::new(json!({"answer":42}), vec![], false).unwrap());
    let intent = history
        .iter()
        .position(|fact| matches!(fact.body(), SessionFactBody::ModelIntent { .. }))
        .unwrap();
    for end in 1..=history.len() {
        let header = step_header("", "turn-1", history[end - 1].seq(), 0);
        let mut fold =
            ContextFold::new(header.clone(), rsi_agent_context::ContextBudget::default()).unwrap();
        fold.begin_seed_source(&header).unwrap();
        let (tail, first) = history[..end].split_last().unwrap();
        fold.apply_seed_page(first).unwrap();
        let finish = fold
            .apply_seed_page(std::slice::from_ref(tail))
            .and_then(|()| fold.finish_seed());
        if end == intent || end == history.len() {
            finish.unwrap();
            let messages = fold.project(ContextLimits::default()).unwrap();
            assert_eq!(messages.messages().len(), if end == intent { 1 } else { 3 });
        } else {
            assert!(finish.is_err(), "accepted unbalanced Step ending at {end}");
        }
    }
}

#[test]
fn tool_call_and_result_remain_adjacent_and_workspace_is_not_implicit() {
    let mut fold =
        ContextFold::new(header(""), rsi_agent_context::ContextBudget::default()).unwrap();
    fold.apply(&tool_result_facts(
        ToolResult::new(json!({"answer":42}), vec![], false).unwrap(),
    ))
    .unwrap();
    let projected = fold.project(ContextLimits::default()).unwrap();
    assert_eq!(
        projected
            .messages()
            .iter()
            .map(rsi_ai_protocol::Message::role)
            .collect::<Vec<_>>(),
        vec![MessageRole::User, MessageRole::Assistant, MessageRole::Tool]
    );
    assert!(matches!(
        projected.messages()[1].content(),
        [MessageContent::ToolCall(_)]
    ));
    assert!(matches!(
        projected.messages()[2].content(),
        [MessageContent::ToolResult { call_id, .. }] if call_id == "tool-call"
    ));
    let encoded = serde_json::to_string(projected.messages()).unwrap();
    assert!(!encoded.contains("secret/workspace-name"));
}

fn history_with_provider_private_reply() -> ContextFold {
    let previous = TurnId::new("turn-previous").unwrap();
    let current = TurnId::new("turn-current").unwrap();
    let effect = EffectId::new("model-replay").unwrap();
    let replay = ProviderExtension::new(
        "openai.responses.replay",
        0,
        json!({"response_id": "resp-1"}),
    )
    .unwrap();
    let mut fold = ContextFold::new(
        header("system"),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    fold.apply(&entered_facts(vec![
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: previous.clone(),
            text: "previous user input".into(),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
        SessionFactBody::ModelIntent {
            evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
            },
            price_quote: None,
            purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
            turn_id: previous.clone(),
            effect_id: effect.clone(),
            snapshot: snapshot(),
        },
        SessionFactBody::ModelStarted {
            turn_id: previous.clone(),
            effect_id: effect.clone(),
        },
        SessionFactBody::ModelAttemptSettled {
            purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
            turn_id: previous.clone(),
            effect_id: effect.clone(),
            attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
                [
                    (
                        0,
                        LanguageEvent::ContentStarted {
                            index: 0,
                            content: ContentStart::Reasoning,
                        },
                    ),
                    (
                        0,
                        LanguageEvent::ContentDelta {
                            index: 0,
                            delta: ContentDelta::Reasoning("private reasoning".into()),
                        },
                    ),
                    (0, LanguageEvent::ContentFinished { index: 0 }),
                    (
                        0,
                        LanguageEvent::Finished {
                            reason: FinishReason::Stop,
                            replay: Some(replay.clone()),
                        },
                    ),
                ],
                true,
            )
            .unwrap(),
        },
        SessionFactBody::TurnTerminal {
            turn_id: previous,
            outcome: TurnOutcome::Completed,
            result: None,
        },
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: current,
            text: "current user input".into(),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
    ]))
    .unwrap();

    fold
}

#[test]
fn provider_replay_does_not_elide_history_without_an_exact_route_identity() {
    let mut fold = history_with_provider_private_reply();
    let model = ModelRef::new("deployment", "model").unwrap();
    let profile = compaction::profile();
    let options = rsi_ai_protocol::LanguageRequestOptions::default();
    let request = fold
        .build_request(options.clone(), &model, &profile)
        .unwrap();
    let crate::ContextPreparation::Request(prepared) =
        fold.prepare_request(options, &model, &profile).unwrap()
    else {
        panic!("expected an ordinary request");
    };
    assert_eq!(request, prepared);

    assert!(request.extensions().is_empty());
    assert_eq!(request.messages().len(), 3);
    let encoded = serde_json::to_string(request.messages()).unwrap();
    assert!(encoded.contains("current user input"));
    assert!(encoded.contains("previous user input"));
    assert!(!encoded.contains("private reasoning"));
    assert!(!encoded.contains("resp-1"));
}

#[test]
fn selected_summary_transcript_omits_a_provider_private_reply() {
    let planned = history_with_provider_private_reply()
        .plan_compaction(
            &rsi_ai_protocol::LanguageRequestOptions::default(),
            &ModelRef::new("deployment", "model").unwrap(),
            &compaction::profile(),
            Some(rsi_agent_session_protocol::CompactionTrigger::Region { start: 0, end: 1 }),
            false,
        )
        .unwrap()
        .unwrap();
    let visible =
        serde_json::to_string(&[
            rsi_ai_protocol::Message::user_text("previous user input").unwrap()
        ])
        .unwrap();
    assert!(
        matches!(planned.request.messages()[1].content(), [MessageContent::Text { text }] if text == &visible)
    );
}

#[test]
#[allow(clippy::too_many_lines)] // The regression keeps the complete visible inherited request while replay remains route-unscoped.
fn fork_seed_keeps_canonical_history_when_replay_route_is_not_preflighted() {
    let parent_turn = TurnId::new("turn-fork-parent").unwrap();
    let parent_effect = EffectId::new("model-fork-parent").unwrap();
    let replay = ProviderExtension::new(
        "openai.responses.replay",
        0,
        json!({"response_id": "resp-parent"}),
    )
    .unwrap();
    let seed = entered_facts(vec![
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: parent_turn.clone(),
            text: "parent input".into(),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
        SessionFactBody::ModelIntent {
            evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
            },
            price_quote: None,
            purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
            turn_id: parent_turn.clone(),
            effect_id: parent_effect.clone(),
            snapshot: snapshot(),
        },
        SessionFactBody::ModelStarted {
            turn_id: parent_turn.clone(),
            effect_id: parent_effect.clone(),
        },
        SessionFactBody::ModelAttemptSettled {
            purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
            turn_id: parent_turn.clone(),
            effect_id: parent_effect.clone(),
            attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
                [
                    (
                        0,
                        LanguageEvent::ContentStarted {
                            index: 0,
                            content: ContentStart::Text,
                        },
                    ),
                    (
                        0,
                        LanguageEvent::ContentDelta {
                            index: 0,
                            delta: ContentDelta::Text("parent output".into()),
                        },
                    ),
                    (0, LanguageEvent::ContentFinished { index: 0 }),
                    (
                        0,
                        LanguageEvent::Finished {
                            reason: FinishReason::Stop,
                            replay: Some(replay.clone()),
                        },
                    ),
                ],
                true,
            )
            .unwrap(),
        },
        SessionFactBody::TurnTerminal {
            turn_id: parent_turn,
            outcome: TurnOutcome::Completed,
            result: None,
        },
    ]);
    let child_turn = TurnId::new("turn-fork-child").unwrap();
    let child_step = StepId::new("step-fork-child").unwrap();
    let child = entered_facts(vec![
        SessionFactBody::MessageTurnAccepted {
            reasoning_effort: None,
            turn_id: child_turn.clone(),
            activation_id: ActivationId::new("activation-fork-child").unwrap(),
            message_ids: vec![MessageId::new("message-fork-child").unwrap()],
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
        SessionFactBody::StepStarted {
            turn_id: child_turn.clone(),
            step_id: child_step.clone(),
        },
        SessionFactBody::InputMessageClaimed {
            turn_id: child_turn,
            step_id: child_step,
            source: InputMessageSource::Agent {
                message_id: MessageId::new("message-fork-child").unwrap(),
                source_session_id: SessionId::new("session-parent").unwrap(),
            },
            content: vec![AgentMessageContent::Text {
                text: "child task".into(),
            }],
        },
    ]);

    let mut fold = ContextFold::new(
        fork_header("system", u64::try_from(seed.len()).unwrap(), 1),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    fold.begin_seed_source(&fold.header().clone()).unwrap();
    fold.apply_seed_page(&seed).unwrap();
    fold.finish_seed().unwrap();
    fold.apply(&child).unwrap();
    let request = fold
        .request(
            ContextLimits::default(),
            rsi_ai_protocol::LanguageRequestOptions::default(),
        )
        .unwrap();
    assert!(request.extensions().is_empty());
    assert_eq!(request.messages().len(), 4);
    assert!(matches!(
        request.messages()[3].content(),
        [MessageContent::Text { text }] if text == "child task"
    ));
}

#[test]
fn fork_seed_rejects_cross_page_overlap_and_incomplete_coverage() {
    let turn = TurnId::new("turn-seed").unwrap();
    let seed = entered_facts(vec![
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: turn.clone(),
            text: "parent".into(),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
        SessionFactBody::TurnTerminal {
            turn_id: turn,
            outcome: TurnOutcome::Completed,
            result: None,
        },
    ]);

    let mut overlap = ContextFold::new(
        fork_header("", 2, 1),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    overlap
        .begin_seed_source(&overlap.header().clone())
        .unwrap();
    overlap.apply_seed_page(&seed[..1]).unwrap();
    assert!(matches!(
        overlap.apply_seed_page(&seed),
        Err(ContextError::Invalid(message)) if message.contains("expected parent Fact 2, got 1")
    ));

    let mut incomplete = ContextFold::new(
        fork_header("", 2, 1),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    incomplete
        .begin_seed_source(&incomplete.header().clone())
        .unwrap();
    incomplete.apply_seed_page(&seed[..1]).unwrap();
    assert!(matches!(
        incomplete.finish_seed(),
        Err(ContextError::Invalid(message)) if message.contains("complete inherited interval")
    ));

    let child = entered_facts(vec![SessionFactBody::TurnAccepted {
        reasoning_effort: None,
        turn_id: TurnId::new("turn-child-before-seed").unwrap(),
        text: "child".into(),
        model: None,
        sandbox: SandboxMode::WorkspaceWrite,
        require_approval: false,
    }]);
    assert!(matches!(
        incomplete.apply(&child),
        Err(ContextError::Invalid(message)) if message.contains("complete inherited interval")
    ));
    let mut incomplete_page = ContextFold::new(
        fork_header("", 2, 1),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    incomplete_page
        .begin_seed_source(&incomplete_page.header().clone())
        .unwrap();
    incomplete_page.apply_seed_page(&seed[..1]).unwrap();
    assert!(matches!(
        incomplete_page.apply_page(&child, 1),
        Err(ContextError::Invalid(message)) if message.contains("complete inherited interval")
    ));
}

#[test]
fn nested_full_seed_keeps_ancestor_sources_and_last_refuses_the_ancestor_window() {
    let parent = fork_header("system", 3, 1);
    let page = |id: &str, text: &str| {
        entered_facts(vec![
            SessionFactBody::TurnAccepted {
                turn_id: TurnId::new(id).unwrap(),
                text: text.into(),
                model: None,
                reasoning_effort: None,
                sandbox: SandboxMode::WorkspaceWrite,
                require_approval: false,
            },
            SessionFactBody::TurnTerminal {
                turn_id: TurnId::new(id).unwrap(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
        ])
    };
    let ancestors = page("ancestor-turn", "ANCESTOR_INPUT");
    let local = page("local-turn", "PARENT_INPUT");
    for selection in [
        ForkTurnSelection::All,
        ForkTurnSelection::Last(std::num::NonZeroU64::MIN),
    ] {
        let mut origin = parent.fork_origin().unwrap().clone();
        let rsi_agent_session_protocol::AgentParent::History(history) = &mut origin.parent else {
            panic!("expected inherited history")
        };
        history.parent_session_id = parent.session_id().clone();
        history.parent_header_fingerprint = parent.fingerprint().to_owned();
        origin.path = AgentPath::new(vec![1, 1]).unwrap();
        history.requested_turns = selection;
        let child = parent
            .forked_child(
                SessionId::new("nested-child").unwrap(),
                3,
                origin,
                rsi_agent_session_protocol::ModelSelection::baseline(parent.settings()),
                None,
            )
            .unwrap();
        let budget = rsi_agent_context::ContextBudget::default();
        let mut fold = ContextFold::new(child.clone(), budget.clone()).unwrap();
        assert!(
            fold.apply_seed_page(&local).is_err(),
            "a source must precede its Facts"
        );
        if selection == ForkTurnSelection::All {
            fold.begin_seed_source(&parent).unwrap();
            fold.apply_seed_page(&ancestors).unwrap();
            assert!(
                fold.finish_seed().is_err(),
                "the direct-parent interval is still missing"
            );
        } else {
            assert!(fold.begin_seed_source(&parent).is_err());
        }
        fold.begin_seed_source(&child).unwrap();
        fold.apply_seed_page(&local).unwrap();
        fold.finish_seed().unwrap();
        let request = fold
            .request(
                ContextLimits::default(),
                rsi_ai_protocol::LanguageRequestOptions::default(),
            )
            .unwrap();
        let text = serde_json::to_string(&request).unwrap();
        assert_eq!(
            text.contains("ANCESTOR_INPUT"),
            selection == ForkTurnSelection::All
        );
        assert!(text.contains("PARENT_INPUT"));
        assert_eq!(fold.through_seq(), 0);
        drop(request);
        drop(fold);
        assert_eq!(budget.used(), 0);
    }
}

#[test]
fn projection_uses_the_exact_canonical_json_byte_boundary() {
    let old = TurnId::new("turn-old").unwrap();
    let current = TurnId::new("turn-current").unwrap();
    let mut fold = ContextFold::new(
        header("system"),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    fold.apply(&entered_facts(vec![
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: old.clone(),
            text: "old".repeat(200),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
        SessionFactBody::TurnTerminal {
            turn_id: old,
            outcome: TurnOutcome::Completed,
            result: None,
        },
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: current,
            text: "current".into(),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
    ]))
    .unwrap();
    let complete = fold.project(ContextLimits::default()).unwrap();
    let exact = serde_json::to_vec(complete.messages()).unwrap().len();

    assert_eq!(
        fold.project(ContextLimits::new(8, exact).unwrap()).unwrap(),
        complete
    );
    assert!(matches!(
        fold.project(ContextLimits::new(8, exact - 1).unwrap()),
        Err(ContextError::TooLarge)
    ));
}

#[test]
fn active_turn_is_never_split_to_force_a_fit() {
    let mut fold =
        ContextFold::new(header(""), rsi_agent_context::ContextBudget::default()).unwrap();
    fold.apply(&entered_facts(vec![SessionFactBody::TurnAccepted {
        reasoning_effort: None,
        turn_id: TurnId::new("turn-current").unwrap(),
        text: "x".repeat(1_000),
        model: None,
        sandbox: SandboxMode::WorkspaceWrite,
        require_approval: false,
    }]))
    .unwrap();
    assert_eq!(
        fold.project(ContextLimits::new(10, 32).unwrap()),
        Err(ContextError::TooLarge)
    );
}

#[test]
fn incremental_fold_rejects_gaps_and_replays() {
    let mut fold =
        ContextFold::new(header(""), rsi_agent_context::ContextBudget::default()).unwrap();
    let first = entered_facts(vec![SessionFactBody::TurnAccepted {
        reasoning_effort: None,
        turn_id: TurnId::new("turn-1").unwrap(),
        text: "hello".into(),
        model: None,
        sandbox: SandboxMode::WorkspaceWrite,
        require_approval: false,
    }]);
    fold.apply(&first).unwrap();
    assert!(fold.apply(&first).is_err());
}

#[test]
fn checkpoint_round_trip_preserves_projection_and_accepts_only_the_suffix() {
    let limits = ContextLimits::default();
    let old = TurnId::new("turn-old").unwrap();
    let mut fold = ContextFold::with_limits(
        header("system"),
        limits,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    fold.apply(&entered_facts(vec![
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: old.clone(),
            text: "old user message".into(),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
        SessionFactBody::TurnTerminal {
            turn_id: old,
            outcome: TurnOutcome::Completed,
            result: None,
        },
    ]))
    .unwrap();
    let expected = fold.project(limits).unwrap();
    let bytes = fold.checkpoint_bytes().unwrap();
    let mut restored = ContextFold::from_checkpoint(
        header("system"),
        limits,
        &bytes,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    assert_eq!(restored.project(limits).unwrap(), expected);

    restored
        .apply(&entered_facts_after(
            restored.through_seq(),
            vec![SessionFactBody::TurnAccepted {
                reasoning_effort: None,
                turn_id: TurnId::new("turn-current").unwrap(),
                text: "suffix only".into(),
                model: None,
                sandbox: SandboxMode::WorkspaceWrite,
                require_approval: false,
            }],
        ))
        .unwrap();
    let projected = restored.project(limits).unwrap();
    assert_eq!(projected.through_seq, 5);
    assert!(
        serde_json::to_string(projected.messages())
            .unwrap()
            .contains("suffix only")
    );
}

#[test]
fn checkpoint_capacity_refusal_preserves_prefix_and_exact_credit_follows_last_slice() {
    let budget = rsi_agent_context::ContextBudget::new(256 * 1024).unwrap();
    let mut fold =
        ContextFold::with_limits(header("system"), ContextLimits::default(), budget.clone())
            .unwrap();
    let turn = TurnId::new("checkpoint-capacity").unwrap();
    fold.apply(&entered_facts(vec![
        SessionFactBody::TurnAccepted {
            turn_id: turn.clone(),
            text: "quote\" slash\\ line\n中文".repeat(32),
            model: None,
            reasoning_effort: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
        SessionFactBody::TurnTerminal {
            turn_id: turn,
            outcome: TurnOutcome::Completed,
            result: None,
        },
    ]))
    .unwrap();
    let expected = fold.checkpoint_bytes().unwrap().as_bytes().to_vec();
    let retained = budget.used();
    let through_seq = fold.through_seq();
    let mut pressure = budget
        .reserve(budget.maximum() - retained - expected.len() + 1)
        .unwrap();
    assert!(matches!(
        fold.checkpoint_bytes(),
        Err(ContextError::Capacity)
    ));
    assert_eq!(budget.used(), retained + pressure.bytes());
    assert_eq!(fold.through_seq(), through_seq);
    pressure.resize(pressure.bytes() - 1).unwrap();
    let bytes = fold.checkpoint_bytes().unwrap();
    assert_eq!(bytes.as_bytes(), expected);
    assert_eq!(budget.used(), budget.maximum());
    let slice = bytes.slice(0..1).unwrap();
    let sibling = slice.clone();
    drop(bytes);
    drop(fold);
    drop(pressure);
    assert_eq!(budget.used(), expected.len());
    drop(slice);
    assert_eq!(budget.used(), expected.len());
    drop(sibling);
    assert_eq!(budget.used(), 0);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one complete checkpoint corruption matrix preserves the prior cursor"
)]
fn default_payload_rejects_active_assemblers_corruption_and_obsolete_formats() {
    let limits = ContextLimits::default();
    let mut empty_turn = ContextFold::with_limits(
        header("system"),
        limits,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    empty_turn
        .apply(&entered_facts(vec![SessionFactBody::MessageTurnAccepted {
            reasoning_effort: None,
            turn_id: TurnId::new("turn-empty").unwrap(),
            activation_id: ActivationId::new("activation-empty").unwrap(),
            message_ids: vec![MessageId::new("message-empty").unwrap()],
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        }]))
        .unwrap();
    let empty_checkpoint = empty_turn.checkpoint_bytes().unwrap();
    let restored_empty = ContextFold::from_checkpoint(
        header("system"),
        limits,
        &empty_checkpoint,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    assert_eq!(
        restored_empty.project(limits).unwrap(),
        empty_turn.project(limits).unwrap()
    );

    let mut active = ContextFold::with_limits(
        header("system"),
        limits,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    let active_turn = TurnId::new("turn-active").unwrap();
    active
        .apply(&entered_facts(vec![
            SessionFactBody::TurnAccepted {
                reasoning_effort: None,
                turn_id: active_turn.clone(),
                text: "active".into(),
                model: None,
                sandbox: SandboxMode::WorkspaceWrite,
                require_approval: false,
            },
            SessionFactBody::ModelIntent {
                evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                    reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
                },
                price_quote: None,
                purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
                turn_id: active_turn,
                effect_id: EffectId::new("effect-active").unwrap(),
                snapshot: snapshot(),
            },
        ]))
        .unwrap();
    assert!(matches!(
        active.checkpoint_bytes(),
        Err(ContextError::CheckpointPendingModel)
    ));

    let turn = TurnId::new("turn-complete").unwrap();
    let mut complete = ContextFold::with_limits(
        header("system"),
        limits,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    complete
        .apply(&entered_facts(vec![
            SessionFactBody::TurnAccepted {
                reasoning_effort: None,
                turn_id: turn.clone(),
                text: "complete".into(),
                model: None,
                sandbox: SandboxMode::WorkspaceWrite,
                require_approval: false,
            },
            SessionFactBody::TurnTerminal {
                turn_id: turn,
                outcome: TurnOutcome::Completed,
                result: None,
            },
        ]))
        .unwrap();
    let bytes = complete.checkpoint_bytes().unwrap();
    let mut corrupt = bytes.to_vec();
    corrupt.truncate(corrupt.len() - 1);
    assert!(
        ContextFold::from_checkpoint(
            header("system"),
            limits,
            &corrupt,
            rsi_agent_context::ContextBudget::default()
        )
        .is_err()
    );

    let mut invalid: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    invalid["turns"][0]["messages"][0]["content"] = json!([]);
    let error = ContextFold::from_checkpoint(
        header("system"),
        limits,
        &serde_json::to_vec(&invalid).unwrap(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("message.content"), "{error}");

    let mut stale: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    for turn in stale["turns"].as_array_mut().unwrap() {
        turn.as_object_mut()
            .unwrap()
            .entry("claimed")
            .or_insert_with(|| serde_json::json!([]));
        turn.as_object_mut()
            .unwrap()
            .entry("batches")
            .or_insert_with(|| serde_json::json!({}));
    }
    for retired_version in [23, 24, 25, 26] {
        stale["version"] = retired_version.into();
        assert!(
            ContextFold::from_checkpoint(
                header("system"),
                limits,
                &serde_json::to_vec(&stale).unwrap(),
                rsi_agent_context::ContextBudget::default()
            )
            .is_err(),
            "checkpoint version {retired_version} must be refused so callers rebuild from canonical Facts"
        );
    }
}

#[test]
fn checkpoint_rejects_a_claim_filtered_sequence_hole() {
    let limits = ContextLimits::default();
    let turn = TurnId::new("turn-visible").unwrap();
    let visible = vec![
        SessionFact::new(
            1,
            1,
            SessionFactBody::TurnAccepted {
                reasoning_effort: None,
                turn_id: turn.clone(),
                text: "visible".into(),
                model: None,
                sandbox: SandboxMode::WorkspaceWrite,
                require_approval: false,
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
    ];
    let mut fold = ContextFold::with_limits(
        header("system"),
        limits,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    fold.apply_page(&visible, 3).unwrap();
    assert!(matches!(
        fold.checkpoint_bytes(),
        Err(ContextError::Invalid(_))
    ));
}

#[test]
fn checkpoint_round_trip_preserves_accepted_queued_turn_state() {
    let first = TurnId::new("turn-first").unwrap();
    let queued = TurnId::new("turn-queued").unwrap();
    let limits = ContextLimits::default();
    let mut fold = ContextFold::with_limits(
        header("system"),
        limits,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    fold.apply(&entered_facts(vec![
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: first.clone(),
            text: "first".into(),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
        SessionFactBody::TurnTerminal {
            turn_id: first,
            outcome: TurnOutcome::Completed,
            result: None,
        },
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: queued.clone(),
            text: "queued".into(),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
    ]))
    .unwrap();

    let bytes = fold.checkpoint_bytes().unwrap();
    let mut restored = ContextFold::from_checkpoint(
        header("system"),
        limits,
        &bytes,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    assert_eq!(
        restored.project(limits).unwrap(),
        fold.project(limits).unwrap()
    );
    restored
        .apply(&entered_facts_after(
            restored.through_seq(),
            vec![SessionFactBody::TurnTerminal {
                turn_id: queued,
                outcome: TurnOutcome::Completed,
                result: None,
            }],
        ))
        .unwrap();
}

#[test]
fn active_oldest_turn_cannot_bypass_absolute_message_retention() {
    for limited in [false, true] {
        let mut fold = if limited {
            ContextFold::with_limits(
                header(""),
                ContextLimits::new(8, 1024).unwrap(),
                rsi_agent_context::ContextBudget::default(),
            )
        } else {
            ContextFold::new(header(""), rsi_agent_context::ContextBudget::default())
        }
        .unwrap();
        for seq in 1..=rsi_agent_context::MAXIMUM_CONTEXT_MESSAGES as u64 {
            let input = entered_facts_after(
                fold.through_seq(),
                vec![SessionFactBody::TurnAccepted {
                    turn_id: TurnId::new(format!("retained-{seq}")).unwrap(),
                    text: "still active".into(),
                    model: None,
                    reasoning_effort: None,
                    sandbox: SandboxMode::WorkspaceWrite,
                    require_approval: false,
                }],
            );
            fold.apply(&input).unwrap();
        }
        let input = entered_facts_after(
            fold.through_seq(),
            vec![SessionFactBody::TurnAccepted {
                turn_id: TurnId::new("over-limit").unwrap(),
                text: "overflow".into(),
                model: None,
                reasoning_effort: None,
                sandbox: SandboxMode::WorkspaceWrite,
                require_approval: false,
            }],
        );
        assert_eq!(
            fold.project(
                ContextLimits::new(
                    rsi_agent_context::MAXIMUM_CONTEXT_MESSAGES,
                    rsi_agent_context::MAXIMUM_CONTEXT_BYTES
                )
                .unwrap()
            )
            .unwrap()
            .messages()
            .len(),
            rsi_agent_context::MAXIMUM_CONTEXT_MESSAGES
        );
        assert!(matches!(fold.apply(&input), Err(ContextError::TooLarge)));
        assert_eq!(fold.through_seq(), input[0].seq() - 1);
        assert!(matches!(fold.apply(&input), Err(ContextError::Invalid(_))));
        assert!(matches!(
            fold.project(ContextLimits::default()),
            Err(ContextError::Invalid(_))
        ));
    }
}

#[test]
fn active_turn_bytes_fail_before_retaining_the_overflowing_message() {
    let mut fold = ContextFold::with_limits(
        header(""),
        ContextLimits::new(8, 1024).unwrap(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    let mut rejected = false;
    for seq in 1..=128 {
        let input = entered_facts_after(
            fold.through_seq(),
            vec![SessionFactBody::TurnAccepted {
                turn_id: TurnId::new(format!("bytes-{seq}")).unwrap(),
                text: "x".repeat(512 * 1024),
                model: None,
                reasoning_effort: None,
                sandbox: SandboxMode::WorkspaceWrite,
                require_approval: false,
            }],
        );
        match fold.apply(&input) {
            Ok(()) => {}
            Err(ContextError::TooLarge) => {
                assert_eq!(fold.through_seq(), input[0].seq());
                assert!(matches!(fold.apply(&input), Err(ContextError::Invalid(_))));
                rejected = true;
                break;
            }
            Err(error) => panic!("unexpected error: {error}"),
        }
    }
    assert!(rejected);
}

#[test]
fn request_materialization_uses_one_projection_admission() {
    let budget = rsi_agent_context::ContextBudget::default();
    let mut fold = ContextFold::new(header("system"), budget.clone()).unwrap();
    fold.apply(&entered_facts(vec![SessionFactBody::TurnAccepted {
        reasoning_effort: None,
        turn_id: TurnId::new("projection-credit").unwrap(),
        text: "large input ".repeat(1024),
        model: None,
        sandbox: SandboxMode::WorkspaceWrite,
        require_approval: false,
    }]))
    .unwrap();
    let state_bytes = budget.used();
    let options = rsi_ai_protocol::LanguageRequestOptions::default();
    let spare = 4 * state_bytes + options.encoded_weight();
    let pressure = budget
        .reserve(budget.maximum() - state_bytes - spare)
        .unwrap();
    let request = fold.request(ContextLimits::default(), options).unwrap();
    assert!(
        request
            .messages()
            .iter()
            .any(|message| message.role() == MessageRole::User)
    );
    drop(request);
    drop(pressure);
    drop(fold);
    assert_eq!(budget.used(), 0);
}

#[test]
fn failed_fact_releases_workspace_and_fences_all_projection_entry_points() {
    for path in 0..3 {
        let budget = rsi_agent_context::ContextBudget::new(1024 * 1024).unwrap();
        let mut fold = ContextFold::with_limits(
            if path == 2 {
                fork_header("system", 2, 1)
            } else {
                header("system")
            },
            ContextLimits::default(),
            budget.clone(),
        )
        .unwrap();
        let page = facts(vec![
            SessionFactBody::TurnAccepted {
                turn_id: TurnId::new("bad-fact").unwrap(),
                text: "x".repeat(4096),
                model: None,
                reasoning_effort: None,
                sandbox: SandboxMode::WorkspaceWrite,
                require_approval: false,
            },
            SessionFactBody::ModelAttemptSettled {
                turn_id: TurnId::new("bad-fact").unwrap(),
                effect_id: EffectId::new("missing-intent").unwrap(),
                purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
                attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
                    [(
                        0,
                        LanguageEvent::Finished {
                            reason: FinishReason::MaxTokens,
                            replay: None,
                        },
                    )],
                    true,
                )
                .unwrap(),
            },
        ]);
        if path == 2 {
            fold.begin_seed_source(&fold.header().clone()).unwrap();
        }
        let apply = |fold: &mut ContextFold, input: &[SessionFact]| match path {
            0 => fold.apply(input),
            1 => fold.apply_page(input, input.last().unwrap().seq()),
            _ => fold.apply_seed_page(input),
        };
        apply(&mut fold, &page[..1]).unwrap();
        let prefix_seq = fold.through_seq();
        assert!(matches!(
            apply(&mut fold, &page[1..]),
            Err(ContextError::Invalid(_))
        ));
        assert_eq!(fold.through_seq(), prefix_seq);
        let after_failure = budget.used();
        assert!(!fold.summary_installed(&EffectId::new("missing-intent").unwrap()));
        assert_eq!(
            after_failure,
            serde_json::to_vec(fold.header()).unwrap().len()
        );
        for _ in 0..8 {
            assert!(matches!(
                apply(&mut fold, &page[1..]),
                Err(ContextError::Invalid(_))
            ));
            assert_eq!(budget.used(), after_failure);
        }
        assert!(matches!(
            fold.project(ContextLimits::default()),
            Err(ContextError::Invalid(_))
        ));
        assert!(matches!(
            fold.request(
                ContextLimits::default(),
                rsi_ai_protocol::LanguageRequestOptions::default()
            ),
            Err(ContextError::Invalid(_))
        ));
        assert!(matches!(
            fold.checkpoint_bytes(),
            Err(ContextError::Invalid(_))
        ));
        drop(fold);
        assert_eq!(budget.used(), 0);
    }
}

#[test]
fn immutable_fact_weight_preserves_the_exact_ingestion_admission_boundary() {
    let budget = rsi_agent_context::ContextBudget::new(64 * 1024).unwrap();
    let mut fold = ContextFold::new(header(""), budget.clone()).unwrap();
    let input = facts(vec![SessionFactBody::TurnAccepted {
        turn_id: TurnId::new("cached-fact-weight").unwrap(),
        text: "quote\" slash\\ line\n中文".repeat(32),
        model: None,
        reasoning_effort: None,
        sandbox: SandboxMode::WorkspaceWrite,
        require_approval: false,
    }]);
    let state = budget.used();
    let encoded = serde_json::to_vec(&input[0]).unwrap().len();
    assert_eq!(input[0].encoded_len(), encoded);
    let required = 3 * state + 8 * encoded;
    let mut pressure = budget.reserve(budget.maximum() - required + 1).unwrap();
    assert!(matches!(fold.apply(&input), Err(ContextError::Capacity)));
    assert_eq!(fold.through_seq(), 0);
    assert_eq!(budget.used(), state + pressure.bytes());
    pressure.resize(pressure.bytes() - 1).unwrap();
    fold.apply(&input).unwrap();
    assert_eq!(fold.through_seq(), 1);
    drop(fold);
    drop(pressure);
    assert_eq!(budget.used(), 0);
}

#[test]
fn small_shared_pool_requires_projection_headroom_above_retained_state() {
    let budget = rsi_agent_context::ContextBudget::new(512 * 1024).unwrap();
    let mut fold = ContextFold::new(header("system"), budget.clone()).unwrap();
    fold.apply(&entered_facts(vec![SessionFactBody::TurnAccepted {
        turn_id: TurnId::new("small-pool").unwrap(),
        text: "x".repeat(32 * 1024),
        model: None,
        reasoning_effort: None,
        sandbox: SandboxMode::WorkspaceWrite,
        require_approval: false,
    }]))
    .unwrap();
    let state = budget.used();
    let options = rsi_ai_protocol::LanguageRequestOptions::default();
    let required = 4 * state + options.encoded_weight();
    println!(
        "shared pool: capacity={} retained={state} projection_admission={required} isolated_peak={}",
        budget.maximum(),
        state + required
    );
    let mut pressure = budget
        .reserve(budget.maximum() - state - required + 1)
        .unwrap();
    assert!(matches!(
        fold.request(ContextLimits::default(), options.clone()),
        Err(ContextError::Capacity)
    ));
    assert_eq!(budget.used(), state + pressure.bytes());
    pressure.resize(pressure.bytes() - 1).unwrap();
    let request = fold.request(ContextLimits::default(), options).unwrap();
    drop(request);
    drop(pressure);
    assert_eq!(budget.used(), state);
    drop(fold);
    assert_eq!(budget.used(), 0);
}

#[test]
fn workspace_refusal_preserves_exact_prefix_before_a_hidden_page_hole() {
    let budget = rsi_agent_context::ContextBudget::new(64 * 1024).unwrap();
    let mut fold =
        ContextFold::with_limits(header(""), ContextLimits::default(), budget.clone()).unwrap();
    fold.apply(&entered_facts(vec![
        SessionFactBody::TurnAccepted {
            turn_id: TurnId::new("completed").unwrap(),
            text: "input".into(),
            model: None,
            reasoning_effort: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
        SessionFactBody::TurnTerminal {
            turn_id: TurnId::new("completed").unwrap(),
            outcome: TurnOutcome::Completed,
            result: None,
        },
    ]))
    .unwrap();
    let before = fold.checkpoint_bytes().unwrap();
    let bytes = before.as_bytes().to_vec();
    drop(before);
    let used = budget.used();
    let next = SessionFact::new(
        4,
        4,
        SessionFactBody::TurnAccepted {
            turn_id: TurnId::new("not-admitted").unwrap(),
            text: "x".repeat(32 * 1024),
            model: None,
            reasoning_effort: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
    )
    .unwrap();
    assert!(matches!(
        fold.apply_page(&[next], 4),
        Err(ContextError::Capacity)
    ));
    assert_eq!(fold.through_seq(), 3);
    assert_eq!(budget.used(), used);
    let after = fold.checkpoint_bytes().unwrap();
    assert_eq!(after.as_bytes(), bytes);
}

#[test]
fn shared_parked_folds_release_pressure_without_process_restart_or_cursor_rebuild() {
    let budget = rsi_agent_context::ContextBudget::new(512 * 1024).unwrap();
    let mut folds = Vec::new();
    for _ in 0..6 {
        let mut fold = ContextFold::new(header("system"), budget.clone()).unwrap();
        fold.apply(&entered_facts(vec![SessionFactBody::TurnAccepted {
            turn_id: TurnId::new("parked").unwrap(),
            text: "x".repeat(32 * 1024),
            model: None,
            reasoning_effort: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        }]))
        .unwrap();
        folds.push(fold);
    }
    let before = budget.used();
    let next = SessionFact::new(
        3,
        3,
        SessionFactBody::InputMessageClaimed {
            turn_id: TurnId::new("parked").unwrap(),
            step_id: StepId::new("next").unwrap(),
            source: InputMessageSource::Human {
                message_id: MessageId::new("more").unwrap(),
                attribution: None,
            },
            content: vec![AgentMessageContent::Text {
                text: "later".into(),
            }],
        },
    )
    .unwrap();
    let pressure = budget.reserve(budget.maximum() - before).unwrap();
    assert!(matches!(
        folds[0].apply(std::slice::from_ref(&next)),
        Err(ContextError::Capacity)
    ));
    assert_eq!(folds[0].through_seq(), 2);
    assert_eq!(budget.used(), before + pressure.bytes());
    drop(folds.pop().unwrap());
    folds[0].apply(&[next]).unwrap();
    assert_eq!(folds[0].through_seq(), 3);
    drop(folds);
    drop(pressure);
    assert_eq!(budget.used(), 0);
}

#[test]
fn fork_history_namespaces_equal_turn_ids_by_source_session() {
    let mut fold = ContextFold::new(
        fork_header("system", 3, 1),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    let page = |text: &str| {
        entered_facts(vec![
            SessionFactBody::TurnAccepted {
                turn_id: TurnId::new("reused-turn").unwrap(),
                text: text.into(),
                model: None,
                reasoning_effort: None,
                sandbox: SandboxMode::WorkspaceWrite,
                require_approval: false,
            },
            SessionFactBody::TurnTerminal {
                turn_id: TurnId::new("reused-turn").unwrap(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
        ])
    };
    fold.begin_seed_source(&fold.header().clone()).unwrap();
    fold.apply_seed_page(&page("SOURCE_INPUT")).unwrap();
    fold.finish_seed().unwrap();
    fold.apply(&page("LOCAL_INPUT")).unwrap();
    let request = fold
        .request(
            ContextLimits::default(),
            rsi_ai_protocol::LanguageRequestOptions::default(),
        )
        .unwrap();
    let text = serde_json::to_string(&request).unwrap();
    assert!(text.contains("SOURCE_INPUT"));
    assert!(text.contains("LOCAL_INPUT"));
}

#[test]
fn retired_fold_cache_version_is_refused() {
    let mut fold =
        ContextFold::new(header(""), rsi_agent_context::ContextBudget::default()).unwrap();
    fold.apply(&entered_facts(vec![SessionFactBody::TurnAccepted {
        turn_id: TurnId::new("old-cache").unwrap(),
        text: "retained".into(),
        model: None,
        reasoning_effort: None,
        sandbox: SandboxMode::ReadOnly,
        require_approval: false,
    }]))
    .unwrap();
    let mut bytes = fold.checkpoint_bytes().unwrap().to_vec();
    let prefix = b"rsi-agent-context-checkpoint-v22";
    bytes[prefix.len() - 1] = b'1';
    assert!(matches!(
        ContextFold::from_checkpoint(
            header(""),
            ContextLimits::default(),
            &bytes,
            rsi_agent_context::ContextBudget::default()
        ),
        Err(ContextError::Invalid(_))
    ));
}
