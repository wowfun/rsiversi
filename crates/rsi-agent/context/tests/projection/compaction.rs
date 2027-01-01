use super::*;
use rsi_agent_context::{ContextPage, DefaultContextBuilder, ModelContextState};
use rsi_agent_session_protocol::{CompactionTrigger, ContextCompactionPlan, ModelPurpose};
use rsi_ai_protocol::{
    ImageToolResultCapability, LanguageProfile, TokenUsage, ToolChoice, ToolDialect,
};
use std::sync::Arc;

pub(super) fn profile() -> LanguageProfile {
    LanguageProfile::new(
        100_000,
        1000,
        10_000,
        ToolDialect::Responses,
        true,
        ImageToolResultCapability::No,
        vec![],
    )
    .unwrap()
}
fn cursor() -> ModelContextState {
    ModelContextState::open(
        Arc::new(DefaultContextBuilder::default()),
        header("instructions"),
        ContextLimits::default(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap()
}

#[test]
fn runtime_context_is_remapped_or_removed_by_summary_and_checkpoint_replay() {
    for retained in [false, true] {
        let mut state = cursor();
        let mut history = Vec::new();
        append(
            &mut state,
            &mut history,
            vec![
                accepted("old", &"old task ".repeat(10_000)),
                SessionFactBody::InputMessageClaimed {
                    turn_id: TurnId::new("old").unwrap(),
                    step_id: StepId::new("step").unwrap(),
                    source: InputMessageSource::RuntimeContext,
                    content: vec![AgentMessageContent::Text {
                        text: "runtime snapshot".into(),
                    }],
                },
                SessionFactBody::TurnTerminal {
                    turn_id: TurnId::new("old").unwrap(),
                    outcome: TurnOutcome::Completed,
                    result: None,
                },
                accepted("current", "current task"),
            ],
        );
        append(
            &mut state,
            &mut history,
            model_bodies(
                "current",
                "recent",
                ModelPurpose::Conversation,
                &"recent evidence ".repeat(if retained { 1 } else { 6000 }),
                None,
                FinishReason::Stop,
            ),
        );
        assert_eq!(state.runtime_context(), Some("runtime snapshot"));
        let frozen = plan(&state);
        // A private cache encoding change must preserve durable summary eligibility.
        assert_eq!(frozen.builder.semantic_version, "2.21.0");
        // A small recent tail retains the snapshot at index 1, which must move
        // to 0. A large tail makes both old messages eligible for summary.
        assert!(
            frozen
                .selections
                .iter()
                .all(|selection| selection.turn.as_str() == "old")
        );
        assert_eq!(frozen.selections[0].first, 0);
        assert_eq!(
            frozen
                .selections
                .iter()
                .map(|selection| selection.count)
                .sum::<u32>(),
            if retained { 1 } else { 2 }
        );
        append(
            &mut state,
            &mut history,
            model_bodies(
                "current",
                "summary",
                ModelPurpose::ContextCompaction(Box::new(frozen)),
                "Old task summarized.",
                None,
                FinishReason::Stop,
            ),
        );
        assert!(state.summary_installed(&EffectId::new("summary").unwrap()));
        let mut restored = state.restored(&state.checkpoint().unwrap()).unwrap();
        let mut replay = cursor();
        replay.ingest(ContextPage::Canonical(&history)).unwrap();
        let expected_wire = wire(&mut state);
        for view in [&mut restored, &mut replay] {
            assert_eq!(
                view.runtime_context(),
                retained.then_some("runtime snapshot")
            );
            let actual_wire = wire(view);
            assert_eq!(actual_wire.contains("runtime snapshot"), retained);
            assert_eq!(actual_wire, expected_wire);
        }
        assert_eq!(
            state.runtime_context(),
            retained.then_some("runtime snapshot")
        );
        assert_eq!(expected_wire.contains("runtime snapshot"), retained);
    }
}

#[test]
fn incomplete_usage_and_explicit_reserve_drive_pressure_across_checkpoint_and_replay() {
    let (mut state, mut facts, _) = history(None);
    append(
        &mut state,
        &mut facts,
        model_bodies(
            "current",
            "cut",
            ModelPurpose::Conversation,
            "retained-incomplete-content",
            Some(76000),
            FinishReason::MaxTokens,
        ),
    );
    let options = rsi_ai_protocol::LanguageRequestOptions::new(
        vec![],
        ToolChoice::Auto,
        vec![],
        rsi_ai_protocol::ResponseFormat::Text,
        rsi_ai_protocol::LanguageSettings::default()
            .with_max_output_tokens(9000)
            .unwrap(),
        vec![],
    )
    .unwrap();
    let model = ModelRef::new("deployment", "model").unwrap();
    assert!(
        state
            .plan_compaction(
                &rsi_ai_protocol::LanguageRequestOptions::default(),
                &model,
                &profile(),
                None,
                false
            )
            .unwrap()
            .is_none()
    );
    let planned = state
        .plan_compaction(&options, &model, &profile(), None, false)
        .unwrap()
        .unwrap();
    assert!(matches!(
        planned.plan.trigger,
        CompactionTrigger::Usage {
            input_tokens: 76000,
            ..
        }
    ));
    assert!(
        !serde_json::to_string(&planned.request)
            .unwrap()
            .contains("split large files")
    );
    let view =
        serde_json::to_string(&state.build(options.clone(), &model, &profile()).unwrap()).unwrap();
    assert!(view.contains("retained-incomplete-content"));
    assert!(view.contains("Interrupted model attempt"));
    let checkpoint = state.checkpoint().unwrap();
    let mut restored = cursor();
    restored.restore(&checkpoint).unwrap();
    let mut replay = cursor();
    replay.ingest(ContextPage::Canonical(&facts)).unwrap();
    for other in [&mut restored, &mut replay] {
        assert_eq!(
            other
                .plan_compaction(&options, &model, &profile(), None, false)
                .unwrap()
                .unwrap()
                .plan,
            planned.plan
        );
        assert_eq!(
            serde_json::to_string(&other.build(options.clone(), &model, &profile()).unwrap())
                .unwrap(),
            view
        );
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "The test follows one source through pruning, compaction and summary replay."
)]
fn pruned_tool_views_preserve_raw_facts_and_replay_through_summary_installation() {
    let mut state = cursor();
    let mut history = Vec::new();
    let original_text = format!("HEAD{}TAIL", "界🦀".repeat(30_000));
    let mut bodies = partial_tool_batch(Some(0));
    let SessionFactBody::ToolResult { result, .. } = bodies.last_mut().unwrap() else {
        panic!()
    };
    let mut value = ToolResult::new(json!({"value": original_text}), vec![], false).unwrap();
    let reference = rsi_spill::SpillRef {
        locator: rsi_spill::SpillLocator::new(
            &rsi_spill::SpillScope::new("session", "source"),
            [7; 16],
        ),
        bytes: original_text.len() as u64,
    };
    value.push_spill(reference.clone()).unwrap();
    *result = value.into();
    let mut second = bodies.last().unwrap().clone();
    let SessionFactBody::ToolResult {
        identity,
        effect_id,
        ..
    } = &mut second
    else {
        panic!()
    };
    *identity = ToolResultIdentity::new("owner", "second", "missing-1", "b".repeat(64)).unwrap();
    *effect_id = EffectId::new("second").unwrap();
    bodies.extend(tool_lifecycle(&second));
    bodies.push(second);
    append(&mut state, &mut history, bodies);
    let unpruned = wire(&mut state);
    assert!(!unpruned.contains("middle pruned"));
    append(
        &mut state,
        &mut history,
        vec![
            SessionFactBody::TurnTerminal {
                turn_id: TurnId::new("interrupted").unwrap(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
            accepted("current", "continue"),
        ],
    );
    let expanded = wire(&mut state);
    assert!(!expanded.contains("middle pruned"));
    assert!(expanded.contains(reference.locator.as_str()));
    assert_expanded_replay_boundary(&history, &expanded);
    assert!(history.iter().any(|fact| {
        serde_json::to_string(fact.as_ref())
            .unwrap()
            .contains(&original_text)
    }));

    // Keep a separate recent unit large enough to make the pruned tool batch
    // selectable, and report 70% conversation usage to latch canonical pruning.
    append(
        &mut state,
        &mut history,
        model_bodies(
            "current",
            "tail",
            ModelPurpose::Conversation,
            &"tail ".repeat(15_000),
            Some(70_000),
            FinishReason::Stop,
        ),
    );
    let pruned = wire(&mut state);
    assert!(pruned.contains("middle pruned"));
    assert!(pruned.contains(reference.locator.as_str()));
    assert!(pruned.len() < unpruned.len() / 2);
    let pruned_checkpoint = state.checkpoint().unwrap();
    assert_eq!(
        wire(&mut state.restored(&pruned_checkpoint).unwrap()),
        pruned
    );
    let mut replay = cursor();
    replay.ingest(ContextPage::Canonical(&history)).unwrap();
    assert_eq!(wire(&mut replay), pruned);
    let planned = state
        .plan_compaction(
            &rsi_ai_protocol::LanguageRequestOptions::default(),
            &ModelRef::new("deployment", "model").unwrap(),
            &profile(),
            Some(CompactionTrigger::ProviderContextLimit),
            false,
        )
        .unwrap()
        .unwrap();
    assert!(
        serde_json::to_string(planned.request.messages())
            .unwrap()
            .contains("middle pruned")
    );
    assert!(
        serde_json::to_string(planned.request.messages())
            .unwrap()
            .contains(reference.locator.as_str())
    );
    append(
        &mut state,
        &mut history,
        model_bodies(
            "current",
            "pruned-summary",
            ModelPurpose::ContextCompaction(Box::new(planned.plan)),
            "Prior tool evidence summarized.",
            None,
            FinishReason::Stop,
        ),
    );
    assert!(state.summary_installed(&EffectId::new("pruned-summary").unwrap()));
    let mut replay = cursor();
    replay.ingest(ContextPage::Canonical(&history)).unwrap();
    assert_eq!(wire(&mut replay), wire(&mut state));
    let expected_wire = wire(&mut state);
    let restored_checkpoint = state.checkpoint().unwrap();
    assert_eq!(
        wire(&mut state.restored(&restored_checkpoint).unwrap()),
        expected_wire
    );
}

#[test]
fn pressure_without_selectable_history_is_optional_but_forced_pressure_is_a_limit() {
    let mut state = cursor();
    let mut history = Vec::new();
    let model = ModelRef::new("deployment", "model").unwrap();
    let mut bodies = vec![accepted("old", "short task")];
    bodies.extend(model_bodies(
        "old",
        "ordinary",
        ModelPurpose::Conversation,
        "short answer",
        Some(80_000),
        FinishReason::Stop,
    ));
    bodies.extend([
        SessionFactBody::TurnTerminal {
            turn_id: TurnId::new("old").unwrap(),
            outcome: TurnOutcome::Completed,
            result: None,
        },
        accepted("current", "next short task"),
    ]);
    append(&mut state, &mut history, bodies);
    assert!(
        state
            .build(
                rsi_ai_protocol::LanguageRequestOptions::default(),
                &ModelRef::new("deployment", "model").unwrap(),
                &profile()
            )
            .is_ok()
    );
    for state in [
        &state,
        &state.restored(&state.checkpoint().unwrap()).unwrap(),
    ] {
        assert!(
            state
                .plan_compaction(
                    &rsi_ai_protocol::LanguageRequestOptions::default(),
                    &model,
                    &profile(),
                    None,
                    false
                )
                .unwrap()
                .is_none()
        );
        assert_eq!(
            state
                .plan_compaction(
                    &rsi_ai_protocol::LanguageRequestOptions::default(),
                    &model,
                    &profile(),
                    Some(CompactionTrigger::ProviderContextLimit),
                    false
                )
                .unwrap_err(),
            ContextError::TooLarge
        );
    }
}

#[test]
fn quoted_summary_requests_fit_the_protocol_and_make_progress_through_large_history() {
    for (text, turns) in [("x".repeat(180_000), 160), ("\n\t\"\\".repeat(30_000), 112)] {
        let mut state = cursor();
        let mut history = Vec::new();
        for index in 0..turns {
            let turn = format!("old-{index}");
            append(
                &mut state,
                &mut history,
                vec![
                    accepted(&turn, &text),
                    SessionFactBody::TurnTerminal {
                        turn_id: TurnId::new(turn).unwrap(),
                        outcome: TurnOutcome::Completed,
                        result: None,
                    },
                ],
            );
        }
        append(
            &mut state,
            &mut history,
            vec![accepted("current", "continue")],
        );
        state = state.restored(&state.checkpoint().unwrap()).unwrap();
        let mut count = 0;
        while let Some(planned) = state
            .plan_compaction(
                &rsi_ai_protocol::LanguageRequestOptions::default(),
                &ModelRef::new("deployment", "model").unwrap(),
                &profile(),
                None,
                false,
            )
            .unwrap()
        {
            assert!(
                planned.request.canonical_bytes().unwrap().len()
                    <= rsi_ai_protocol::MAX_REQUEST_BYTES
            );
            assert!(planned.request.tools().is_empty());
            assert_eq!(planned.request.tool_choice(), &ToolChoice::None);
            let directive = planned.request.messages().last().unwrap();
            assert!(
                matches!(directive.content(), [MessageContent::Text { text, .. }] if text.starts_with("Summarize the transcript above"))
            );
            let effect = format!("summary-{count}");
            append(
                &mut state,
                &mut history,
                model_bodies(
                    "current",
                    &effect,
                    ModelPurpose::ContextCompaction(Box::new(planned.plan)),
                    "Earlier work retained.",
                    None,
                    FinishReason::Stop,
                ),
            );
            assert!(state.summary_installed(&EffectId::new(effect).unwrap()));
            count += 1;
            assert!(count < 8, "bounded requests must make finite progress");
        }
        assert!(count >= 2);
        assert!(
            state
                .build(
                    rsi_ai_protocol::LanguageRequestOptions::default(),
                    &ModelRef::new("deployment", "model").unwrap(),
                    &profile()
                )
                .is_ok()
        );
        let mut replay = cursor();
        for page in history.chunks(128) {
            replay.ingest(ContextPage::Canonical(page)).unwrap();
        }
        assert_eq!(wire(&mut replay), wire(&mut state));
    }
}

#[test]
#[allow(clippy::too_many_lines)] // One fork chain proves the usage horizon before and after installing summaries.
fn a_child_summary_consumes_parent_usage_until_new_conversation_usage_arrives() {
    let (_, mut parent, _) = history(Some(80_000));
    // Only balanced completed parent Turns are inherited, without the final
    // current Turn's acceptance and preparation.
    while !matches!(
        parent.last().unwrap().body(),
        SessionFactBody::TurnTerminal { .. }
    ) {
        parent.pop();
    }
    let child_header = fork_header("instructions", parent.last().unwrap().seq(), 1);
    let open = || {
        ModelContextState::open(
            Arc::new(DefaultContextBuilder::default()),
            child_header.clone(),
            ContextLimits::default(),
            rsi_agent_context::ContextBudget::default(),
        )
        .unwrap()
    };
    let mut child = open();
    child
        .ingest(ContextPage::ForkSource(&child.header().clone()))
        .unwrap();
    child.ingest(ContextPage::ForkSeed(&parent)).unwrap();
    child.ingest(ContextPage::FinishSeed).unwrap();
    let mut own = Vec::new();
    append(
        &mut child,
        &mut own,
        vec![accepted("child-current", "continue parent work")],
    );
    let model = ModelRef::new("deployment", "model").unwrap();
    let planned = child
        .plan_compaction(
            &rsi_ai_protocol::LanguageRequestOptions::default(),
            &model,
            &profile(),
            None,
            false,
        )
        .unwrap()
        .unwrap();
    assert!(
        matches!(&planned.plan.trigger, CompactionTrigger::Usage { session, .. } if session == header("instructions").session_id())
    );
    append(
        &mut child,
        &mut own,
        model_bodies(
            "child-current",
            "child-summary",
            ModelPurpose::ContextCompaction(Box::new(planned.plan)),
            "Parent task and evidence retained.",
            None,
            FinishReason::Stop,
        ),
    );
    assert!(child.summary_installed(&EffectId::new("child-summary").unwrap()));
    // Keep enough selectable content for stale parent Usage to create another
    // plan, rather than relying on the empty-selection fallback.
    for (effect, text) in [("no-usage", "new evidence "), ("no-usage-tail", "recent ")] {
        append(
            &mut child,
            &mut own,
            model_bodies(
                "child-current",
                effect,
                ModelPurpose::Conversation,
                &text.repeat(12_000),
                None,
                FinishReason::Stop,
            ),
        );
    }
    assert!(
        child
            .plan_compaction(
                &rsi_ai_protocol::LanguageRequestOptions::default(),
                &model,
                &profile(),
                None,
                false
            )
            .unwrap()
            .is_none()
    );
    assert!(
        child
            .restored(&child.checkpoint().unwrap())
            .unwrap()
            .plan_compaction(
                &rsi_ai_protocol::LanguageRequestOptions::default(),
                &model,
                &profile(),
                None,
                false
            )
            .unwrap()
            .is_none()
    );
    let mut replay = open();
    replay
        .ingest(ContextPage::ForkSource(&replay.header().clone()))
        .unwrap();
    replay.ingest(ContextPage::ForkSeed(&parent)).unwrap();
    replay.ingest(ContextPage::FinishSeed).unwrap();
    replay.ingest(ContextPage::Canonical(&own)).unwrap();
    assert!(
        replay
            .plan_compaction(
                &rsi_ai_protocol::LanguageRequestOptions::default(),
                &model,
                &profile(),
                None,
                false
            )
            .unwrap()
            .is_none()
    );
    assert_eq!(wire(&mut child), wire(&mut replay));
    append(
        &mut child,
        &mut own,
        model_bodies(
            "child-current",
            "fresh-usage",
            ModelPurpose::Conversation,
            "latest answer",
            Some(80_000),
            FinishReason::Stop,
        ),
    );
    assert!(
        matches!(child.plan_compaction(&rsi_ai_protocol::LanguageRequestOptions::default(), &model, &profile(), None, false).unwrap().unwrap().plan.trigger,
        CompactionTrigger::Usage { session, .. } if session == *child_header.session_id())
    );
}

#[test]
fn only_retained_provider_failures_contribute_partial_text() {
    use rsi_ai_protocol::{AiError, DispatchStatus, ErrorKind, ErrorPhase};

    let mut state = cursor();
    let mut history = Vec::new();
    append(&mut state, &mut history, vec![accepted("current", "task")]);
    for (text, retain) in [("retry-fragment", false), ("last-fragment", true)] {
        let mut bodies = model_bodies(
            "current",
            text,
            ModelPurpose::Conversation,
            text,
            None,
            FinishReason::Stop,
        );
        let Some(SessionFactBody::ModelAttemptSettled { attempt, .. }) = bodies.last_mut() else {
            panic!("expected settlement")
        };
        let mut events = attempt.events().collect::<Result<Vec<_>, _>>().unwrap();
        events.last_mut().unwrap().1 = LanguageEvent::Failed {
            error: AiError::new(
                ErrorKind::Server,
                ErrorPhase::Stream,
                DispatchStatus::Dispatched,
                "connection lost",
            )
            .unwrap(),
            replay: None,
        };
        *attempt =
            rsi_agent_session_protocol::ModelAttemptLog::from_events(events, retain).unwrap();
        append(&mut state, &mut history, bodies);
    }
    let projected = wire(&mut state);
    assert!(projected.contains("last-fragment"));
    assert!(!projected.contains("retry-fragment"));
    assert_eq!(projected.matches("Interrupted model attempt").count(), 1);
    assert!(state.checkpoint().is_ok());
}

#[test]
fn replay_rejects_a_model_event_with_a_purpose_differing_from_its_intent() {
    let mut bodies = vec![accepted("current", "task")];
    bodies.extend(model_bodies(
        "current",
        "effect",
        ModelPurpose::Conversation,
        "answer",
        None,
        FinishReason::Stop,
    ));
    for body in &mut bodies {
        if let SessionFactBody::ModelAttemptSettled { purpose, .. } = body {
            *purpose = rsi_agent_session_protocol::ModelEventPurpose::ContextCompaction;
        }
    }
    let facts = entered_facts_after(0, bodies)
        .into_iter()
        .map(Arc::new)
        .collect::<Vec<_>>();
    let result = cursor().ingest(ContextPage::Canonical(&facts));
    assert!(matches!(result, Err(ContextError::Invalid(_))));
}

fn tool_lifecycle(result: &SessionFactBody) -> [SessionFactBody; 2] {
    let SessionFactBody::ToolResult {
        turn_id,
        effect_id,
        identity,
        ..
    } = result
    else {
        panic!("Tool result fixture")
    };
    [
        SessionFactBody::ToolIntent {
            turn_id: turn_id.clone(),
            effect_id: effect_id.clone(),
            identity: identity.clone(),
            origin: rsi_agent_session_protocol::ToolOrigin::Model {
                effect_id: EffectId::new("tool-model").unwrap(),
            },
            program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
            name: "lookup".into(),
            arguments: json!({}).try_into().unwrap(),
            approval: None,
            parallel_safe: false,
        },
        SessionFactBody::ToolStarted {
            turn_id: turn_id.clone(),
            effect_id: effect_id.clone(),
            identity: identity.clone(),
        },
    ]
}

fn partial_tool_batch(result_index: Option<u32>) -> Vec<SessionFactBody> {
    let turn = TurnId::new("interrupted").unwrap();
    let effect = EffectId::new("tool-model").unwrap();
    let mut bodies = vec![
        accepted("interrupted", "Keep incomplete tools"),
        SessionFactBody::ModelIntent {
            evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
            },
            price_quote: None,
            turn_id: turn.clone(),
            effect_id: effect.clone(),
            snapshot: snapshot(),
            purpose: ModelPurpose::Conversation,
        },
        SessionFactBody::ModelStarted {
            turn_id: turn.clone(),
            effect_id: effect.clone(),
        },
    ];
    let mut events = Vec::new();
    for index in 0..2 {
        for event in [
            LanguageEvent::ContentStarted {
                index,
                content: ContentStart::ToolCall {
                    id: format!("missing-{index}"),
                    name: "lookup".into(),
                    kind: ToolCallKind::Function,
                },
            },
            LanguageEvent::ContentDelta {
                index,
                delta: ContentDelta::ToolArguments("{}".into()),
            },
            LanguageEvent::ContentFinished { index },
        ] {
            events.push((0, event));
        }
    }
    events.push((
        0,
        LanguageEvent::Finished {
            reason: FinishReason::ToolCalls,
            replay: None,
        },
    ));
    bodies.push(SessionFactBody::ModelAttemptSettled {
        turn_id: turn.clone(),
        effect_id: effect.clone(),
        purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
        attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(events, true).unwrap(),
    });
    if let Some(index) = result_index {
        let result = SessionFactBody::ToolResult {
            turn_id: turn.clone(),
            effect_id: EffectId::new("tool-result").unwrap(),
            identity: ToolResultIdentity::new(
                "owner",
                "invocation",
                format!("missing-{index}"),
                "b".repeat(64),
            )
            .unwrap(),
            result: ToolResult::new(json!({"result": "partial result"}), vec![], false)
                .unwrap()
                .into(),
            conclusion: None,
        };
        bodies.extend(tool_lifecycle(&result));
        bodies.push(result);
    }
    bodies
}

#[test]
fn interrupted_tool_batches_are_protected_through_compaction_replay_and_fork() {
    for result_index in [None, Some(0), Some(1)] {
        let mut state = cursor();
        let mut history = Vec::new();
        let mut bodies = partial_tool_batch(result_index);
        let mut live = cursor();
        append(&mut live, &mut Vec::new(), bodies.clone());
        assert!(
            matches!(live.plan_compaction(&rsi_ai_protocol::LanguageRequestOptions::default(), &ModelRef::new("deployment", "model").unwrap(), &profile(), Some(CompactionTrigger::ProviderContextLimit), false), Err(rsi_agent_context::ContextError::Invalid(message)) if message.contains("Tool batch"))
        );
        bodies.push(SessionFactBody::TurnTerminal {
            turn_id: TurnId::new("interrupted").unwrap(),
            outcome: TurnOutcome::Interrupted {
                effect: None,
                reason: "fixture stopped".into(),
            },
            result: None,
        });
        bodies.push(accepted("current", "Original task"));
        append(&mut state, &mut history, bodies);
        append(
            &mut state,
            &mut history,
            model_bodies(
                "current",
                "pressure",
                ModelPurpose::Conversation,
                &"complete evidence ".repeat(8000),
                Some(90_000),
                FinishReason::Stop,
            ),
        );
        append(
            &mut state,
            &mut history,
            model_bodies(
                "current",
                "recent",
                ModelPurpose::Conversation,
                "recent tail",
                Some(90_000),
                FinishReason::Stop,
            ),
        );
        assert!(wire(&mut state).contains("missing-0"));
        let planned = state
            .plan_compaction(
                &rsi_ai_protocol::LanguageRequestOptions::default(),
                &ModelRef::new("deployment", "model").unwrap(),
                &profile(),
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert!(
            !serde_json::to_string(planned.request.messages())
                .unwrap()
                .contains("missing-")
        );
        append(
            &mut state,
            &mut history,
            model_bodies(
                "current",
                "summary",
                ModelPurpose::ContextCompaction(Box::new(planned.plan)),
                "Verified complete history",
                None,
                FinishReason::Stop,
            ),
        );
        assert!(state.summary_installed(&EffectId::new("summary").unwrap()));
        append(
            &mut state,
            &mut history,
            vec![SessionFactBody::TurnTerminal {
                turn_id: TurnId::new("current").unwrap(),
                outcome: TurnOutcome::Completed,
                result: None,
            }],
        );
        let expected = wire(&mut state);
        assert!(expected.contains("missing-0") && expected.contains("missing-1"));
        assert_eq!(expected.contains("partial result"), result_index.is_some());
        let mut replay = cursor();
        replay.ingest(ContextPage::Canonical(&history)).unwrap();
        assert_eq!(wire(&mut replay), expected);
        let mut fork = ModelContextState::open(
            Arc::new(DefaultContextBuilder::default()),
            fork_header("instructions", history.last().unwrap().seq(), 2),
            ContextLimits::default(),
            rsi_agent_context::ContextBudget::default(),
        )
        .unwrap();
        fork.ingest(ContextPage::ForkSource(&fork.header().clone()))
            .unwrap();
        fork.ingest(ContextPage::ForkSeed(&history)).unwrap();
        fork.ingest(ContextPage::FinishSeed).unwrap();
        assert_eq!(wire(&mut fork), expected);
    }
}

#[test]
fn missed_source_pressure_opportunity_does_not_poison_later_replay() {
    let mut state = cursor();
    let mut history = Vec::new();
    // No model attempt at the trigger: stopped or describe-failed Turns are legal.
    for index in 0..1300 {
        let turn = format!("old-{index}");
        let mut bodies = vec![accepted(&turn, "old evidence")];
        if index == 1023 {
            bodies.extend(model_bodies(
                &turn,
                "last-admitted-reply",
                ModelPurpose::Conversation,
                "more evidence from the same source",
                None,
                FinishReason::Stop,
            ));
        }
        bodies.push(SessionFactBody::TurnTerminal {
            turn_id: TurnId::new(turn).unwrap(),
            outcome: TurnOutcome::Interrupted {
                effect: None,
                reason: "fixture stopped".into(),
            },
            result: None,
        });
        append(&mut state, &mut history, bodies);
    }
    append(
        &mut state,
        &mut history,
        vec![accepted("current", "original task")],
    );
    // Reopening at the missed opportunity must preserve metadata above the trigger.
    state = state.restored(&state.checkpoint().unwrap()).unwrap();
    for index in 0..2 {
        let planned = state
            .plan_compaction(
                &rsi_ai_protocol::LanguageRequestOptions::default(),
                &ModelRef::new("deployment", "model").unwrap(),
                &profile(),
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(planned.plan.trigger, CompactionTrigger::CanonicalLimit);
        assert!(planned.plan.sources.len() <= 1024);
        if index == 0 {
            assert_eq!(planned.plan.sources.len(), 1024);
            let last = planned.plan.selections.last().unwrap();
            assert_eq!(
                (last.turn.as_str(), last.first, last.count),
                ("old-1023", 0, 2)
            );
        }
        let effect = format!("summary-{index}");
        append(
            &mut state,
            &mut history,
            model_bodies(
                "current",
                &effect,
                ModelPurpose::ContextCompaction(Box::new(planned.plan)),
                "Old evidence checked",
                None,
                FinishReason::Stop,
            ),
        );
        assert!(state.summary_installed(&EffectId::new(effect).unwrap()));
    }
    let mut replay = cursor();
    replay.ingest(ContextPage::Canonical(&history)).unwrap();
    assert_eq!(wire(&mut replay), wire(&mut state));
}

#[test]
fn encoded_plan_bound_keeps_long_identifier_history_recoverable() {
    for maximum_ids in [false, true] {
        let session = if maximum_ids {
            "s".repeat(256)
        } else {
            format!("session-{}", "a".repeat(32))
        };
        let header = SessionHeader::new_local(
            SessionId::new(session).unwrap(),
            1,
            "/workspace",
            AgentPresetId::new("test-agent").unwrap(),
            header("instructions").settings().clone(),
        )
        .unwrap();
        let open = || {
            ModelContextState::open(
                Arc::new(DefaultContextBuilder::default()),
                header.clone(),
                ContextLimits::default(),
                rsi_agent_context::ContextBudget::default(),
            )
            .unwrap()
        };
        let mut state = open();
        let mut history = Vec::new();
        for index in 0..1100 {
            let turn = if maximum_ids {
                format!("{index:0>256}")
            } else {
                format!("turn-message-{}", 100_000 + index * 10)
            };
            let mut bodies = vec![accepted(&turn, "older task")];
            bodies.extend(model_bodies(
                &turn,
                &format!("model-{index}"),
                ModelPurpose::Conversation,
                "checked older task",
                None,
                FinishReason::Stop,
            ));
            bodies.push(SessionFactBody::TurnTerminal {
                turn_id: TurnId::new(turn).unwrap(),
                outcome: TurnOutcome::Completed,
                result: None,
            });
            append(&mut state, &mut history, bodies);
        }
        append(
            &mut state,
            &mut history,
            vec![accepted("current", "current task")],
        );
        state = state.restored(&state.checkpoint().unwrap()).unwrap();
        let mut installed = 0;
        while let Some(planned) = state
            .plan_compaction(
                &rsi_ai_protocol::LanguageRequestOptions::default(),
                &ModelRef::new("deployment", "model").unwrap(),
                &profile(),
                None,
                false,
            )
            .unwrap()
        {
            assert!(serde_json::to_vec(&planned.plan).unwrap().len() <= 256 * 1024);
            assert!(!planned.plan.selections.is_empty());
            let effect = format!("summary-{installed}");
            append(
                &mut state,
                &mut history,
                model_bodies(
                    "current",
                    &effect,
                    ModelPurpose::ContextCompaction(Box::new(planned.plan)),
                    "Older tasks checked.",
                    None,
                    FinishReason::Stop,
                ),
            );
            assert!(state.summary_installed(&EffectId::new(effect).unwrap()));
            installed += 1;
            assert!(installed < 16, "each bounded plan must make progress");
        }
        assert!(installed >= 2);
        let mut replay = open();
        replay.ingest(ContextPage::Canonical(&history)).unwrap();
        assert_eq!(wire(&mut replay), wire(&mut state));
        assert!(wire(&mut state).contains("current task"));
    }
}
pub(super) fn append(
    state: &mut ModelContextState,
    history: &mut Vec<Arc<SessionFact>>,
    bodies: Vec<SessionFactBody>,
) {
    let page: Vec<_> = entered_facts_after(history.last().map_or(0, |fact| fact.seq()), bodies)
        .into_iter()
        .map(Arc::new)
        .collect();
    state.ingest(ContextPage::Canonical(&page)).unwrap();
    history.extend(page);
}
pub(super) fn accepted(id: &str, text: &str) -> SessionFactBody {
    SessionFactBody::TurnAccepted {
        reasoning_effort: None,
        turn_id: TurnId::new(id).unwrap(),
        text: text.into(),
        model: None,
        sandbox: SandboxMode::WorkspaceWrite,
        require_approval: false,
    }
}
pub(super) fn model_bodies(
    turn: &str,
    effect: &str,
    purpose: ModelPurpose,
    text: &str,
    usage: Option<u64>,
    finish: FinishReason,
) -> Vec<SessionFactBody> {
    let event_purpose = purpose.event_purpose();
    let turn = TurnId::new(turn).unwrap();
    let effect = EffectId::new(effect).unwrap();
    let mut bodies = vec![
        SessionFactBody::ModelIntent {
            evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
            },
            price_quote: None,
            turn_id: turn.clone(),
            effect_id: effect.clone(),
            snapshot: snapshot(),
            purpose,
        },
        SessionFactBody::ModelStarted {
            turn_id: turn.clone(),
            effect_id: effect.clone(),
        },
    ];
    let mut events = vec![
        LanguageEvent::ContentStarted {
            index: 0,
            content: ContentStart::Text,
        },
        LanguageEvent::ContentDelta {
            index: 0,
            delta: ContentDelta::Text(text.into()),
        },
        LanguageEvent::ContentFinished { index: 0 },
    ];
    if let Some(input_tokens) = usage {
        events.push(LanguageEvent::Usage {
            usage: TokenUsage::new(input_tokens, 0, None, None, None).unwrap(),
        });
    }
    events.push(LanguageEvent::Finished {
        reason: finish,
        replay: None,
    });
    bodies.push(SessionFactBody::ModelAttemptSettled {
        purpose: event_purpose,
        turn_id: turn.clone(),
        effect_id: effect.clone(),
        attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
            events.into_iter().map(|event| (0, event)),
            true,
        )
        .unwrap(),
    });
    bodies
}
fn history(usage: Option<u64>) -> (ModelContextState, Vec<Arc<SessionFact>>, u64) {
    let mut state = cursor();
    let mut history = Vec::new();
    append(
        &mut state,
        &mut history,
        vec![accepted("old", &"older private task ".repeat(5000))],
    );
    append(
        &mut state,
        &mut history,
        model_bodies(
            "old",
            "ordinary",
            ModelPurpose::Conversation,
            &"evidence ".repeat(10_000),
            usage,
            FinishReason::Stop,
        ),
    );
    append(
        &mut state,
        &mut history,
        vec![SessionFactBody::TurnTerminal {
            turn_id: TurnId::new("old").unwrap(),
            outcome: TurnOutcome::Completed,
            result: None,
        }],
    );
    let old_end = history.last().unwrap().seq();
    append(
        &mut state,
        &mut history,
        vec![accepted("current", "original task")],
    );
    (state, history, old_end)
}

#[test]
fn explicit_region_replaces_only_its_selected_messages_across_replay() {
    let (mut state, mut facts, _) = history(None);
    let options = rsi_ai_protocol::LanguageRequestOptions::default();
    let model = ModelRef::new("deployment", "model").unwrap();
    let profile = profile();
    let plan = |state: &ModelContextState, start, end| {
        state.plan_compaction(
            &options,
            &model,
            &profile,
            Some(CompactionTrigger::Region { start, end }),
            false,
        )
    };
    assert!(plan(&state, 2, 1).is_err());
    assert!(plan(&state, 1, 3).is_err());
    let selected = plan(&state, 1, 1).unwrap().unwrap();
    assert_eq!(selected.plan.selections.len(), 1);
    assert_eq!(
        (
            selected.plan.selections[0].first,
            selected.plan.selections[0].count
        ),
        (1, 1)
    );
    let request = serde_json::to_string(&selected.request).unwrap();
    assert!(request.contains("evidence evidence"));
    assert!(!request.contains("older private task"));
    assert!(!request.contains("original task"));
    append(
        &mut state,
        &mut facts,
        model_bodies(
            "current",
            "selected-region",
            ModelPurpose::ContextCompaction(Box::new(selected.plan)),
            "Regional checkpoint",
            None,
            FinishReason::Stop,
        ),
    );
    assert!(state.summary_installed(&EffectId::new("selected-region").unwrap()));
    let projected = wire(&mut state);
    assert!(!projected.contains("evidence evidence"));
    assert!(
        projected.find("older private task").unwrap()
            < projected.find("Regional checkpoint").unwrap()
    );
    assert!(
        projected.find("Regional checkpoint").unwrap() < projected.find("original task").unwrap()
    );
    let mut restored = cursor();
    restored.ingest(ContextPage::Canonical(&facts)).unwrap();
    assert_eq!(wire(&mut restored), projected);
    let mut checkpoint = state.restored(&state.checkpoint().unwrap()).unwrap();
    assert_eq!(wire(&mut checkpoint), projected);
    assert!(checkpoint.summary_installed(&EffectId::new("selected-region").unwrap()));
    append(
        &mut restored,
        &mut facts,
        vec![SessionFactBody::TurnTerminal {
            turn_id: TurnId::new("current").unwrap(),
            outcome: TurnOutcome::Completed,
            result: None,
        }],
    );
    assert!(plan(&restored, 1, 1).is_err());
}

#[test]
fn a_plugin_checkpoint_keeps_its_user_message_and_needs_no_model_attempt() {
    use rsi_agent_session_protocol::PluginCheckpoint;
    use rsi_ai_protocol::{Message, MessageContent};
    let (mut state, mut facts, _) = history(None);
    let effect = EffectId::new("template-plugin-checkpoint").unwrap();
    let message = Message::user(vec![
        MessageContent::Text {
            text: "Checkpoint follows".into(),
        },
        MessageContent::Text {
            text: "Plugin-generated ORCHID".into(),
        },
    ])
    .unwrap();
    let checkpoint = PluginCheckpoint {
        plugin: "ext-template".into(),
        through_seq: facts.last().unwrap().seq(),
        start: 1,
        end: 1,
        message: message.clone(),
        summary_blocks: Some(1..2),
        presentation: None,
    };
    assert!(
        PluginCheckpoint {
            message: Message::developer_text("elevated").unwrap(),
            ..checkpoint.clone()
        }
        .validate()
        .is_err()
    );
    let body = SessionFactBody::PluginContextCompacted {
        turn_id: TurnId::new("current").unwrap(),
        effect_id: effect.clone(),
        view_sha256: state.plugin_region_view(1, 1).unwrap(),
        checkpoint: Box::new(checkpoint.clone()),
    };
    let before = facts.len();
    append(&mut state, &mut facts, vec![body]);
    assert_eq!(facts.len(), before + 1);
    assert!(state.summary_installed(&effect));
    let view = wire(&mut state);
    assert!(view.contains(&serde_json::to_string(&message).unwrap()));
    assert!(!view.contains("evidence evidence"));
    assert!(
        view.find("older private task").unwrap() < view.find("Plugin-generated ORCHID").unwrap()
    );
    assert!(view.find("Plugin-generated ORCHID").unwrap() < view.find("original task").unwrap());
    assert!(facts[..before].iter().any(|fact| match fact.body() {
        SessionFactBody::ModelAttemptSettled { attempt, .. } => attempt.events().any(|event| {
            let (_, event) = event.unwrap();
            serde_json::to_string(&event)
                .unwrap()
                .contains("evidence evidence")
        }),
        _ => false,
    }));
    let mut restored = state.restored(&state.checkpoint().unwrap()).unwrap();
    assert_eq!(wire(&mut restored), view);
    let mut replay = cursor();
    replay.ingest(ContextPage::Canonical(&facts)).unwrap();
    assert_eq!(wire(&mut replay), view);
    let selected = state.plugin_region_view(1, 1).unwrap();
    let through_seq = facts.last().unwrap().seq();
    append(
        &mut state,
        &mut facts,
        vec![SessionFactBody::PluginContextCompacted {
            turn_id: TurnId::new("current").unwrap(),
            effect_id: EffectId::new("second-identical-checkpoint").unwrap(),
            view_sha256: selected.clone(),
            checkpoint: Box::new(PluginCheckpoint {
                through_seq,
                ..checkpoint
            }),
        }],
    );
    assert_eq!(wire(&mut state), view);
    assert_ne!(state.plugin_region_view(1, 1).unwrap(), selected);
}

#[test]
fn a_model_reply_outside_the_region_during_summarization_prevents_installation() {
    let (mut state, mut facts, _) = history(None);
    let mut conversation = model_bodies(
        "current",
        "already-streaming",
        ModelPurpose::Conversation,
        "new material outside the chosen region",
        None,
        FinishReason::Stop,
    );
    let finished = conversation.pop().unwrap();
    append(&mut state, &mut facts, conversation);
    let planned = state
        .plan_compaction(
            &rsi_ai_protocol::LanguageRequestOptions::default(),
            &ModelRef::new("deployment", "model").unwrap(),
            &profile(),
            Some(CompactionTrigger::Region { start: 1, end: 1 }),
            false,
        )
        .unwrap()
        .unwrap();
    let mut summary = model_bodies(
        "current",
        "stale-region",
        ModelPurpose::ContextCompaction(Box::new(planned.plan)),
        "outdated checkpoint",
        None,
        FinishReason::Stop,
    );
    let settled = summary.pop().unwrap();
    append(&mut state, &mut facts, summary);
    append(&mut state, &mut facts, vec![finished, settled]);
    assert!(!state.summary_installed(&EffectId::new("stale-region").unwrap()));
    let view = wire(&mut state);
    assert!(view.contains("evidence evidence") && view.contains("new material outside"));
    assert!(!view.contains("outdated checkpoint"));
    let mut replay = cursor();
    replay.ingest(ContextPage::Canonical(&facts)).unwrap();
    assert_eq!(wire(&mut replay), view);
}

#[test]
fn region_keeps_a_pending_tool_outside_its_range() {
    let mut state = cursor();
    let mut facts = Vec::new();
    let mut bodies = partial_tool_batch(Some(0));
    bodies[0] = accepted("interrupted", &"earlier context ".repeat(1000));
    append(&mut state, &mut facts, bodies);
    let plan = |start, end| {
        state.plan_compaction(
            &rsi_ai_protocol::LanguageRequestOptions::default(),
            &ModelRef::new("deployment", "model").unwrap(),
            &profile(),
            Some(CompactionTrigger::Region { start, end }),
            false,
        )
    };
    for (start, end) in [(0, 1), (1, 1), (2, 2), (1, 2)] {
        assert!(plan(start, end).is_err());
    }
    let selected = plan(0, 0).unwrap().unwrap();
    let request = serde_json::to_string(&selected.request).unwrap();
    assert!(request.contains("earlier context"));
    assert!(!request.contains("missing-0"));
    append(
        &mut state,
        &mut facts,
        model_bodies(
            "interrupted",
            "region-before-pending-tool",
            ModelPurpose::ContextCompaction(Box::new(selected.plan)),
            "Earlier checkpoint",
            None,
            FinishReason::Stop,
        ),
    );
    assert!(state.summary_installed(&EffectId::new("region-before-pending-tool").unwrap()));
    append(
        &mut state,
        &mut facts,
        vec![SessionFactBody::TurnTerminal {
            turn_id: TurnId::new("interrupted").unwrap(),
            outcome: TurnOutcome::Interrupted {
                effect: None,
                reason: "fixture stopped".into(),
            },
            result: None,
        }],
    );
    let view = wire(&mut state);
    assert!(
        view.contains("Earlier checkpoint")
            && view.contains("partial result")
            && view.contains("missing-1")
    );
    let mut replay = cursor();
    replay.ingest(ContextPage::Canonical(&facts)).unwrap();
    assert_eq!(wire(&mut replay), view);
}

#[test]
fn region_replaces_a_previous_head_checkpoint_without_losing_its_source() {
    let (mut state, mut facts, _) = history(None);
    let first = plan(&state);
    append(
        &mut state,
        &mut facts,
        model_bodies(
            "current",
            "first-checkpoint",
            ModelPurpose::ContextCompaction(Box::new(first)),
            &"prior checkpoint ".repeat(350),
            None,
            FinishReason::Stop,
        ),
    );
    let planned = state
        .plan_compaction(
            &rsi_ai_protocol::LanguageRequestOptions::default(),
            &ModelRef::new("deployment", "model").unwrap(),
            &profile(),
            Some(CompactionTrigger::Region { start: 0, end: 0 }),
            false,
        )
        .unwrap()
        .unwrap();
    assert!(planned.plan.selections.is_empty());
    assert_eq!(
        planned.plan.prior.as_ref().unwrap().effect.as_str(),
        "first-checkpoint"
    );
    append(
        &mut state,
        &mut facts,
        model_bodies(
            "current",
            "shorter-head",
            ModelPurpose::ContextCompaction(Box::new(planned.plan)),
            "Shorter checkpoint",
            None,
            FinishReason::Stop,
        ),
    );
    let view = wire(&mut state);
    assert!(view.contains("Shorter checkpoint") && view.contains("original task"));
    assert!(!view.contains("prior checkpoint"));
    assert_eq!(
        wire(&mut state.restored(&state.checkpoint().unwrap()).unwrap()),
        view
    );
    let mut replay = cursor();
    replay.ingest(ContextPage::Canonical(&facts)).unwrap();
    assert_eq!(wire(&mut replay), view);
}

#[test]
fn compacted_ranges_replay_the_same_positions_as_individual_units() {
    let (original, history, _) = history(None);
    let planned = plan(&original);
    let [range] = planned.selections.as_slice() else {
        panic!("one contiguous span of old input and response");
    };
    assert_eq!((range.first, range.count), (0, 2));
    for (positions, installs) in [
        (vec![(0, 2)], true),
        (vec![(0, 1), (1, 1)], true),
        // The retry budget admits the shorter reply by itself.
        (vec![(1, 1)], true),
        (vec![(0, 1)], false),
    ] {
        let mut replay = cursor();
        replay.ingest(ContextPage::Canonical(&history)).unwrap();
        let mut facts = history.clone();
        let mut plan = planned.clone();
        plan.selections = positions
            .into_iter()
            .map(
                |(first, count)| rsi_agent_session_protocol::CompactionSelection {
                    first,
                    count,
                    ..range.clone()
                },
            )
            .collect();
        append(
            &mut replay,
            &mut facts,
            model_bodies(
                "current",
                "region-summary",
                ModelPurpose::ContextCompaction(Box::new(plan)),
                "Retained checkpoint",
                None,
                FinishReason::Stop,
            ),
        );
        assert_eq!(wire(&mut replay).contains("Retained checkpoint"), installs);
    }
}

#[test]
fn imported_exchange_compacts_and_replays_at_its_original_fact() {
    let mut state = cursor();
    let mut facts = vec![Arc::new(
        SessionFact::new(
            1,
            1,
            SessionFactBody::ImportedExchange {
                title: None,
                asked_at_ms: 1,
                question: "archived question ".repeat(200),
                reply: rsi_agent_session_protocol::ImportedReply::Answer {
                    text: "archived answer".into(),
                    reasoning: Some("historic reasoning".into()),
                },
            },
        )
        .unwrap(),
    )];
    state.ingest(ContextPage::Canonical(&facts)).unwrap();
    append(
        &mut state,
        &mut facts,
        vec![accepted("live", "current task")],
    );
    let plan = |state: &ModelContextState| {
        state
            .plan_compaction(
                &rsi_ai_protocol::LanguageRequestOptions::default(),
                &ModelRef::new("deployment", "model").unwrap(),
                &profile(),
                Some(CompactionTrigger::Manual),
                false,
            )
            .unwrap()
            .expect("imported history precedes the active task")
            .plan
    };
    let planned = plan(&state);
    let restored = state.restored(&state.checkpoint().unwrap()).unwrap();
    assert_eq!(plan(&restored), planned);
    let [source] = planned.sources.as_slice() else {
        panic!("one archived turn")
    };
    assert_eq!(&source.session, header("instructions").session_id());
    assert_eq!(source.turn, TurnId::imported(1));
    assert_eq!((source.after_seq, source.through_seq), (0, 1));
    append(
        &mut state,
        &mut facts,
        model_bodies(
            "live",
            "summary",
            ModelPurpose::ContextCompaction(Box::new(planned)),
            "archived summary",
            None,
            FinishReason::Stop,
        ),
    );
    let mut replay = cursor();
    replay.ingest(ContextPage::Canonical(&facts)).unwrap();
    let request = wire(&mut state);
    assert!(request.contains("archived summary") && request.contains("current task"));
    assert!(!request.contains("archived question") && !request.contains("historic reasoning"));
    assert_eq!(wire(&mut replay), request);
    assert_eq!(
        wire(&mut state.restored(&state.checkpoint().unwrap()).unwrap()),
        request
    );
}

#[test]
fn manual_compaction_of_a_short_exchange_retains_the_answer_and_replays_the_summary() {
    let mut state = cursor();
    let mut facts = Vec::new();
    append(
        &mut state,
        &mut facts,
        vec![accepted("short", &"early detail ".repeat(115))],
    );
    append(
        &mut state,
        &mut facts,
        model_bodies(
            "short",
            "answer",
            ModelPurpose::Conversation,
            "latest answer",
            None,
            FinishReason::Stop,
        ),
    );
    let planned = state
        .plan_compaction(
            &rsi_ai_protocol::LanguageRequestOptions::default(),
            &ModelRef::new("deployment", "model").unwrap(),
            &profile(),
            Some(CompactionTrigger::Manual),
            false,
        )
        .unwrap()
        .expect("a short completed exchange has an eligible user message");
    assert_eq!(planned.plan.version, 3);
    assert_eq!(planned.plan.selections.len(), 1);
    assert_eq!(
        (
            planned.plan.selections[0].first,
            planned.plan.selections[0].count
        ),
        (0, 1)
    );
    append(
        &mut state,
        &mut facts,
        model_bodies(
            "short",
            "checkpoint",
            ModelPurpose::ContextCompaction(Box::new(planned.plan)),
            "short summary",
            None,
            FinishReason::Stop,
        ),
    );
    let mut replay = cursor();
    replay.ingest(ContextPage::Canonical(&facts)).unwrap();
    for view in [&mut state, &mut replay] {
        let messages = wire(view);
        assert!(messages.contains("short summary") && messages.contains("latest answer"));
        assert!(!messages.contains("early detail"));
    }
}

#[test]
fn manual_compaction_can_select_history_without_usage_and_skips_protected_input() {
    let model = ModelRef::new("deployment", "model").unwrap();
    let options = rsi_ai_protocol::LanguageRequestOptions::default();
    let profile = profile();
    let (state, _, _) = history(None);
    assert!(
        state
            .plan_compaction(&options, &model, &profile, None, false)
            .unwrap()
            .is_none()
    );
    let plan = state
        .plan_compaction(
            &options,
            &model,
            &profile,
            Some(CompactionTrigger::Manual),
            false,
        )
        .unwrap()
        .unwrap()
        .plan;
    assert_eq!(plan.trigger, CompactionTrigger::Manual);
    assert!(
        plan.selections
            .iter()
            .all(|selection| selection.turn.as_str() == "old")
    );
    let fresh = cursor();
    assert!(
        fresh
            .plan_compaction(
                &options,
                &model,
                &profile,
                Some(CompactionTrigger::Manual),
                false
            )
            .unwrap()
            .is_none()
    );
}

#[test]
fn recovery_hint_capacity_triggers_canonical_compaction_without_usage() {
    let (_, mut facts, _) = history(None);
    let mut state = ModelContextState::open(
        Arc::new(DefaultContextBuilder::default()),
        header("instructions"),
        ContextLimits::new(4, 1024 * 1024).unwrap(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    state.ingest(ContextPage::Canonical(&facts)).unwrap();
    let options = rsi_ai_protocol::LanguageRequestOptions::default();
    assert!(
        state
            .plan_compaction(
                &options,
                &ModelRef::new("deployment", "model").unwrap(),
                &profile(),
                None,
                false
            )
            .unwrap()
            .is_none()
    );
    append(
        &mut state,
        &mut facts,
        model_bodies(
            "current",
            "cut",
            ModelPurpose::Conversation,
            "discarded",
            None,
            FinishReason::MaxTokens,
        ),
    );
    let planned = state
        .plan_compaction(
            &options,
            &ModelRef::new("deployment", "model").unwrap(),
            &profile(),
            None,
            false,
        )
        .unwrap()
        .expect("hint pressure must be planned before building");
    assert_eq!(planned.plan.trigger, CompactionTrigger::CanonicalLimit);
    assert!(
        !serde_json::to_string(&planned.request)
            .unwrap()
            .contains("split large files")
    );
}
fn plan(state: &ModelContextState) -> ContextCompactionPlan {
    let planned = state
        .plan_compaction(
            &rsi_ai_protocol::LanguageRequestOptions::default(),
            &ModelRef::new("deployment", "model").unwrap(),
            &profile(),
            Some(CompactionTrigger::ProviderContextLimit),
            false,
        )
        .unwrap()
        .unwrap();
    assert!(planned.request.tools().is_empty());
    assert_eq!(planned.request.tool_choice(), &ToolChoice::None);
    assert_eq!(planned.request.settings().max_output_tokens(), Some(8192));
    planned.plan
}
fn wire(state: &mut ModelContextState) -> String {
    serde_json::to_string(
        &state
            .build(
                rsi_ai_protocol::LanguageRequestOptions::default(),
                &ModelRef::new("deployment", "model").unwrap(),
                &profile(),
            )
            .unwrap(),
    )
    .unwrap()
}

fn assert_expanded_replay_boundary(history: &[Arc<SessionFact>], request: &str) {
    let request: rsi_ai_protocol::LanguageRequest = serde_json::from_str(request).unwrap();
    let expanded_bytes = serde_json::to_vec(request.messages()).unwrap().len();
    let model = ModelRef::new("deployment", "model").unwrap();
    let mut fold = ContextFold::new(
        header("instructions"),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    fold.apply(history).unwrap();
    fold.observe_conversation_usage(
        &ModelPurpose::Conversation,
        model.clone(),
        fold.through_seq(),
        Some(TokenUsage::new(1, 0, None, None, None).unwrap()),
    )
    .unwrap();
    for (limit, armed) in [(expanded_bytes, false), (expanded_bytes - 1, true)] {
        fold.retention_limits.max_bytes = limit;
        fold.sync_pruning_latch_at_durable_boundary(&model).unwrap();
        assert_eq!(
            fold.semantic().pruning_latch.as_ref() == Some(&model),
            armed
        );
    }
}

#[test]
fn pressure_uses_only_matching_usage_or_a_large_enough_byte_estimate() {
    let model = ModelRef::new("deployment", "model").unwrap();
    for (usage, pressured) in [(None, false), (Some(79_199), false), (Some(79_200), true)] {
        let (state, _, _) = history(usage);
        assert_eq!(
            state
                .plan_compaction(
                    &rsi_ai_protocol::LanguageRequestOptions::default(),
                    &model,
                    &profile(),
                    None,
                    false
                )
                .unwrap()
                .is_some(),
            pressured
        );
        assert!(
            state
                .plan_compaction(
                    &rsi_ai_protocol::LanguageRequestOptions::default(),
                    &ModelRef::new("different", "model").unwrap(),
                    &profile(),
                    None,
                    false
                )
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn only_finished_installs_and_summary_usage_does_not_retrigger_pressure() {
    let (mut state, mut history, _) = history(Some(80_000));
    let original = wire(&mut state);
    let frozen = plan(&state);
    let mut bodies = model_bodies(
        "current",
        "summary",
        ModelPurpose::ContextCompaction(Box::new(frozen)),
        "Task and evidence retained; continue original task.",
        Some(99_999),
        FinishReason::Stop,
    );
    let finished = bodies.pop().unwrap();
    append(&mut state, &mut history, bodies);
    assert!(!state.summary_installed(&EffectId::new("summary").unwrap()));
    assert_eq!(wire(&mut state), original);
    assert!(state.checkpoint().is_err());
    append(&mut state, &mut history, vec![finished]);
    assert!(state.summary_installed(&EffectId::new("summary").unwrap()));
    let compacted = wire(&mut state);
    assert!(compacted.len() < original.len());
    assert!(compacted.contains("original task"));
    assert!(compacted.contains("instructions"));
    assert!(!compacted.contains("older private task"));
    assert!(
        state
            .plan_compaction(
                &rsi_ai_protocol::LanguageRequestOptions::default(),
                &ModelRef::new("deployment", "model").unwrap(),
                &profile(),
                None,
                false
            )
            .unwrap()
            .is_none()
    );
    let checkpoint = state.checkpoint().unwrap();
    let mut restored = cursor();
    restored.restore(&checkpoint).unwrap();
    assert_eq!(wire(&mut restored), compacted);
    let mut replayed = cursor();
    replayed.ingest(ContextPage::Canonical(&history)).unwrap();
    assert_eq!(wire(&mut replayed), compacted);
}

#[test]
fn active_turn_summary_keeps_its_frozen_source_prefix_as_summary_facts_advance() {
    let mut state = cursor();
    let mut facts = Vec::new();
    append(
        &mut state,
        &mut facts,
        vec![accepted("active", "protected task")],
    );
    for effect in ["earlier", "middle", "tail"] {
        append(
            &mut state,
            &mut facts,
            model_bodies(
                "active",
                effect,
                ModelPurpose::Conversation,
                &format!("{effect} evidence ").repeat(10000),
                None,
                FinishReason::Stop,
            ),
        );
    }
    let frozen = plan(&state);
    assert!(
        frozen
            .sources
            .iter()
            .any(|source| source.turn.as_str() == "active")
    );
    let through = frozen
        .sources
        .iter()
        .find(|source| source.turn.as_str() == "active")
        .unwrap()
        .through_seq;
    assert_eq!(through, facts.last().unwrap().seq());
    let original = wire(&mut state);
    let mut summary = model_bodies(
        "active",
        "summary",
        ModelPurpose::ContextCompaction(Box::new(frozen)),
        "Earlier evidence retained.",
        None,
        FinishReason::Stop,
    );
    let finished = summary.pop().unwrap();
    append(&mut state, &mut facts, summary);
    assert!(facts.last().unwrap().seq() > through);
    assert_eq!(
        wire(&mut state),
        original,
        "summary Facts advance the source without changing the input view"
    );
    append(&mut state, &mut facts, vec![finished]);
    assert!(state.summary_installed(&EffectId::new("summary").unwrap()));
    let mut replay = cursor();
    replay.ingest(ContextPage::Canonical(&facts)).unwrap();
    assert_eq!(wire(&mut replay), wire(&mut state));
    assert!(wire(&mut state).contains("protected task"));
}

#[test]
fn intervening_input_invalidates_an_already_verified_summary() {
    let (mut state, mut history, _) = history(None);
    let mut bodies = model_bodies(
        "current",
        "summary",
        ModelPurpose::ContextCompaction(Box::new(plan(&state))),
        "Outdated checkpoint.",
        None,
        FinishReason::Stop,
    );
    let settlement = bodies.pop().unwrap();
    append(&mut state, &mut history, bodies);
    append(
        &mut state,
        &mut history,
        vec![SessionFactBody::InputMessageClaimed {
            turn_id: TurnId::new("current").unwrap(),
            step_id: StepId::new("late-input").unwrap(),
            source: InputMessageSource::RuntimeContext,
            content: vec![AgentMessageContent::Text {
                text: "Context entered after model start".into(),
            }],
        }],
    );
    let current = wire(&mut state);
    assert!(current.contains("Context entered after model start"));
    append(&mut state, &mut history, vec![settlement]);
    let effect = EffectId::new("summary").unwrap();
    assert!(!state.summary_installed(&effect));
    assert_eq!(wire(&mut state), current);
    let mut replay = cursor();
    replay.ingest(ContextPage::Canonical(&history)).unwrap();
    assert!(!replay.summary_installed(&effect));
    assert_eq!(wire(&mut replay), current);
}

#[test]
fn invalid_stale_and_unsupported_summaries_are_inert_without_becoming_assistant_text() {
    for mode in [
        "max_tokens",
        "empty",
        "oversized",
        "builder",
        "view",
        "unsupported",
        "source",
        "foreign_prior",
    ] {
        let (mut state, mut history, _) = history(None);
        let original = wire(&mut state);
        let mut frozen = plan(&state);
        let mut text = "INTERNAL SECRET SUMMARY".to_owned();
        let mut reason = FinishReason::Stop;
        match mode {
            "max_tokens" => reason = FinishReason::MaxTokens,
            "empty" => text = " ".into(),
            "oversized" => text = "X".repeat(32 * 1024 + 1),
            "builder" => frozen.builder.semantic_version = "99.0.0".into(),
            "view" => frozen.view_sha256 = "a".repeat(64),
            "unsupported" => frozen.version = 3,
            "source" => frozen.sources[0].turn = TurnId::new("unselected").unwrap(),
            "foreign_prior" => {
                frozen.prior = Some(rsi_agent_session_protocol::CompactionPrior {
                    session: SessionId::new("unselected-parent").unwrap(),
                    effect: EffectId::new("future-summary").unwrap(),
                    finished_seq: u64::MAX,
                    text_sha256: "a".repeat(64),
                });
            }
            _ => unreachable!(),
        }
        append(
            &mut state,
            &mut history,
            model_bodies(
                "current",
                "summary",
                ModelPurpose::ContextCompaction(Box::new(frozen)),
                &text,
                None,
                reason,
            ),
        );
        assert!(
            !state.summary_installed(&EffectId::new("summary").unwrap()),
            "{mode}"
        );
        assert_eq!(wire(&mut state), original, "{mode}");
    }
}

#[test]
fn step_fork_does_not_transfer_an_in_flight_region_summary() {
    let (mut state, mut facts, _) = history(None);
    let selected = state
        .plan_compaction(
            &rsi_ai_protocol::LanguageRequestOptions::default(),
            &ModelRef::new("deployment", "model").unwrap(),
            &profile(),
            Some(CompactionTrigger::Region { start: 1, end: 1 }),
            false,
        )
        .unwrap()
        .unwrap();
    let mut pending = model_bodies(
        "current",
        "in-flight",
        ModelPurpose::ContextCompaction(Box::new(selected.plan)),
        "Must never appear in the child",
        None,
        FinishReason::Stop,
    );
    pending.pop().unwrap();
    append(&mut state, &mut facts, pending);
    let child_header = step_header("instructions", "current", facts.last().unwrap().seq(), 1);
    let mut child = ModelContextState::open(
        Arc::new(DefaultContextBuilder::default()),
        child_header.clone(),
        ContextLimits::default(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    child
        .ingest(ContextPage::ForkSource(&child_header))
        .unwrap();
    child.ingest(ContextPage::ForkSeed(&facts)).unwrap();
    child.ingest(ContextPage::FinishSeed).unwrap();
    let view = wire(&mut child);
    assert!(view.contains("evidence evidence"));
    assert!(!view.contains("Must never appear"));
}

#[test]
fn pre_step_fork_reconstructs_the_post_compaction_view_without_child_effects() {
    let (mut parent, mut history, _) = history(Some(80_000));
    let frozen = plan(&parent);
    append(
        &mut parent,
        &mut history,
        model_bodies(
            "current",
            "summary",
            ModelPurpose::ContextCompaction(Box::new(frozen)),
            "preserved compacted work",
            None,
            FinishReason::Stop,
        ),
    );
    let through = history.last().unwrap().seq();
    let header = step_header("instructions", "current", through, 1);
    append(
        &mut parent,
        &mut history,
        model_bodies(
            "current",
            "excluded",
            ModelPurpose::Conversation,
            "private parent delegation",
            None,
            FinishReason::Stop,
        ),
    );
    let mut previous = None;
    for size in [1, history.len()] {
        let mut child = ModelContextState::open(
            Arc::new(DefaultContextBuilder::default()),
            header.clone(),
            ContextLimits::default(),
            rsi_agent_context::ContextBudget::default(),
        )
        .unwrap();
        child.ingest(ContextPage::ForkSource(&header)).unwrap();
        for page in history[..usize::try_from(through).unwrap()].chunks(size) {
            child.ingest(ContextPage::ForkSeed(page)).unwrap();
        }
        child.ingest(ContextPage::FinishSeed).unwrap();
        let view = wire(&mut child);
        assert!(view.contains("preserved compacted work"));
        assert!(view.contains("original task"));
        assert!(!view.contains("private parent delegation"));
        if let Some(first) = previous.replace(view.clone()) {
            assert_eq!(first, view);
        }
    }
}

#[test]
fn fork_reuses_only_summaries_whose_complete_transitive_sources_are_visible() {
    let (mut parent, mut history, old_end) = history(Some(80_000));
    let frozen = plan(&parent);
    append(
        &mut parent,
        &mut history,
        model_bodies(
            "current",
            "summary",
            ModelPurpose::ContextCompaction(Box::new(frozen)),
            "private summary of all earlier work",
            None,
            FinishReason::Stop,
        ),
    );
    assert_fork_summary_visibility(&mut parent, &mut history, old_end);
}

#[test]
fn a_truncated_fork_does_not_install_a_plugin_summary_over_its_first_visible_input() {
    let (mut parent, mut history, old_end) = history(None);
    let checkpoint = rsi_agent_session_protocol::PluginCheckpoint {
        plugin: "template".into(),
        through_seq: history.last().unwrap().seq(),
        start: 0,
        end: 0,
        message: rsi_ai_protocol::Message::user_text("private summary of all earlier work")
            .unwrap(),
        summary_blocks: None,
        presentation: None,
    };
    let view_sha256 = parent.plugin_region_view(0, 0).unwrap();
    append(
        &mut parent,
        &mut history,
        vec![SessionFactBody::PluginContextCompacted {
            turn_id: TurnId::new("current").unwrap(),
            effect_id: EffectId::new("template-operation").unwrap(),
            view_sha256,
            checkpoint: Box::new(checkpoint),
        }],
    );
    assert_fork_summary_visibility(&mut parent, &mut history, old_end);
}

fn assert_fork_summary_visibility(
    parent: &mut ModelContextState,
    history: &mut Vec<Arc<SessionFact>>,
    old_end: u64,
) {
    append(
        parent,
        history,
        vec![SessionFactBody::TurnTerminal {
            turn_id: TurnId::new("current").unwrap(),
            outcome: TurnOutcome::Completed,
            result: None,
        }],
    );
    for (after_seq, reused) in [(0, true), (old_end, false)] {
        let parent_header = header("instructions");
        let mut origin = fork_header("instructions", history.last().unwrap().seq(), 2)
            .fork_origin()
            .unwrap()
            .clone();
        let rsi_agent_session_protocol::AgentParent::History(inherited) = &mut origin.parent else {
            panic!("expected inherited history")
        };
        inherited.resolved_after_seq = after_seq;
        inherited.effective_turns = if reused { 2 } else { 1 };
        inherited.requested_turns = if reused {
            ForkTurnSelection::All
        } else {
            ForkTurnSelection::Last(std::num::NonZeroU64::MIN)
        };
        let child_header = parent_header
            .forked_child(
                SessionId::new("fork").unwrap(),
                3,
                origin,
                rsi_agent_session_protocol::ModelSelection::baseline(parent_header.settings()),
                None,
            )
            .unwrap();
        let mut child = ModelContextState::open(
            Arc::new(DefaultContextBuilder::default()),
            child_header,
            ContextLimits::default(),
            rsi_agent_context::ContextBudget::default(),
        )
        .unwrap();
        let selected: Vec<_> = history
            .iter()
            .filter(|fact| fact.seq() > after_seq)
            .cloned()
            .collect();
        child
            .ingest(ContextPage::ForkSource(&child.header().clone()))
            .unwrap();
        child.ingest(ContextPage::ForkSeed(&selected)).unwrap();
        child.ingest(ContextPage::FinishSeed).unwrap();
        assert_eq!(
            wire(&mut child).contains("private summary of all earlier work"),
            reused
        );
        assert!(wire(&mut child).contains("original task"));
        if !reused {
            assert!(!wire(&mut child).contains("older private task"));
        }
    }
}

#[test]
fn long_lived_small_turns_compact_without_lifetime_metadata_growth() {
    long_lived_turns(false);
}

#[test]
fn replacement_instructions_do_not_pin_every_historical_turn() {
    long_lived_turns(true);
}

fn long_lived_turns(replace_instructions: bool) {
    let mut state = cursor();
    let mut history = Vec::new();
    let model = ModelRef::new("deployment", "model").unwrap();
    let mut summaries = 0;
    for index in 0..1300 {
        let turn = format!("small-{index}");
        append(
            &mut state,
            &mut history,
            vec![accepted(&turn, "small task")],
        );
        if replace_instructions {
            for source in [
                InputMessageSource::AgentInstructions {
                    source: "workspace-baseline".into(),
                    sha256: "a".repeat(64),
                    replacement: true,
                    tombstone: false,
                },
                InputMessageSource::SkillCatalog {
                    sha256: "b".repeat(64),
                },
            ] {
                append(
                    &mut state,
                    &mut history,
                    vec![SessionFactBody::InputMessageClaimed {
                        turn_id: TurnId::new(&turn).unwrap(),
                        step_id: StepId::new(format!("step-{index}")).unwrap(),
                        source,
                        content: vec![AgentMessageContent::Text {
                            text: format!("Active instruction version {index}."),
                        }],
                    }],
                );
            }
        }
        if let Some(planned) = state
            .plan_compaction(
                &rsi_ai_protocol::LanguageRequestOptions::default(),
                &model,
                &profile(),
                None,
                false,
            )
            .unwrap()
        {
            let effect = format!("summary-{index}");
            append(
                &mut state,
                &mut history,
                model_bodies(
                    &turn,
                    &effect,
                    ModelPurpose::ContextCompaction(Box::new(planned.plan)),
                    "Prior small tasks completed.",
                    None,
                    FinishReason::Stop,
                ),
            );
            assert!(state.summary_installed(&EffectId::new(effect).unwrap()));
            summaries += 1;
        }
        state
            .build(
                rsi_ai_protocol::LanguageRequestOptions::default(),
                &ModelRef::new("deployment", "model").unwrap(),
                &profile(),
            )
            .unwrap();
        if replace_instructions {
            assert!(wire(&mut state).contains(&format!("Active instruction version {index}.")));
        }
        append(
            &mut state,
            &mut history,
            vec![SessionFactBody::TurnTerminal {
                turn_id: TurnId::new(turn).unwrap(),
                outcome: TurnOutcome::Completed,
                result: None,
            }],
        );
    }
    assert!(summaries > 3);
    let checkpoint = state.checkpoint().unwrap();
    assert!(checkpoint.len() < 160 * 1024);
    let expected_wire = wire(&mut state);
    assert_eq!(
        wire(&mut state.restored(&checkpoint).unwrap()),
        expected_wire
    );
    let mut replay = cursor();
    for page in history.chunks(128) {
        replay.ingest(ContextPage::Canonical(page)).unwrap();
    }
    assert_eq!(wire(&mut state), wire(&mut replay));
}

#[test]
fn instruction_replacement_preserves_other_sources_and_additive_instructions() {
    check_instruction_supersession(false);
}

#[test]
fn tombstone_without_replacement_supersedes_its_own_source() {
    check_instruction_supersession(true);
}

fn check_instruction_supersession(tombstone: bool) {
    let mut state = cursor();
    let mut history = Vec::new();
    append(
        &mut state,
        &mut history,
        vec![accepted("old", &"old task ".repeat(10_000))],
    );
    let instruction =
        |turn: &str, source: &str, replacement, text: &str| SessionFactBody::InputMessageClaimed {
            turn_id: TurnId::new(turn).unwrap(),
            step_id: StepId::new("step").unwrap(),
            source: InputMessageSource::AgentInstructions {
                source: source.into(),
                sha256: "a".repeat(64),
                replacement,
                tombstone: tombstone && turn == "current",
            },
            content: vec![AgentMessageContent::Text { text: text.into() }],
        };
    append(
        &mut state,
        &mut history,
        vec![
            instruction("old", "workspace", true, "SUPERSEDED_WORKSPACE"),
            instruction("old", "other-source", true, "KEEP_OTHER_SOURCE"),
            instruction("old", "other-source", false, "KEEP_ADDITIVE_SOURCE"),
            SessionFactBody::TurnTerminal {
                turn_id: TurnId::new("old").unwrap(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
            accepted("current", "current task"),
            instruction("current", "workspace", !tombstone, "CURRENT_WORKSPACE"),
        ],
    );
    // Put the historical instructions outside the retained recent tail.
    append(
        &mut state,
        &mut history,
        model_bodies(
            "current",
            "recent",
            ModelPurpose::Conversation,
            &"recent evidence ".repeat(6000),
            None,
            FinishReason::Stop,
        ),
    );
    let frozen = plan(&state);
    append(
        &mut state,
        &mut history,
        model_bodies(
            "current",
            "summary",
            ModelPurpose::ContextCompaction(Box::new(frozen)),
            "Prior task summarized.",
            None,
            FinishReason::Stop,
        ),
    );
    assert!(state.summary_installed(&EffectId::new("summary").unwrap()));
    let request = wire(&mut state);
    assert!(!request.contains("SUPERSEDED_WORKSPACE"));
    for expected in [
        "KEEP_OTHER_SOURCE",
        "KEEP_ADDITIVE_SOURCE",
        "CURRENT_WORKSPACE",
    ] {
        assert!(request.contains(expected));
    }
}

#[test]
fn summary_retry_halves_bytes_and_can_skip_an_oversized_whole_unit() {
    let (mut state, mut history, _) = history(None);
    for (index, size) in [1_000_000, 40_000, 40_000, 40_000].into_iter().enumerate() {
        append(
            &mut state,
            &mut history,
            model_bodies(
                "current",
                &format!("unit-{index}"),
                ModelPurpose::Conversation,
                &"x".repeat(size),
                None,
                FinishReason::Stop,
            ),
        );
    }
    let model = ModelRef::new("deployment", "model").unwrap();
    let first = state
        .plan_compaction(
            &rsi_ai_protocol::LanguageRequestOptions::default(),
            &model,
            &profile(),
            Some(CompactionTrigger::ProviderContextLimit),
            false,
        )
        .unwrap()
        .unwrap();
    let retry = state
        .plan_compaction(
            &rsi_ai_protocol::LanguageRequestOptions::default(),
            &model,
            &profile(),
            Some(CompactionTrigger::ProviderContextLimit),
            true,
        )
        .unwrap()
        .unwrap();
    let first_bytes = serde_json::to_vec(first.request.messages()).unwrap().len();
    let retry_bytes = serde_json::to_vec(retry.request.messages()).unwrap().len();
    assert!(
        retry_bytes < first_bytes / 2,
        "first={first_bytes}, retry={retry_bytes}"
    );
    assert!(
        !serde_json::to_string(retry.request.messages())
            .unwrap()
            .contains(&"x".repeat(1_000_000))
    );
    let effect = EffectId::new("smaller-retry").unwrap();
    append(
        &mut state,
        &mut history,
        model_bodies(
            "current",
            "smaller-retry",
            ModelPurpose::ContextCompaction(Box::new(retry.plan)),
            "Smaller checkpoint.",
            None,
            FinishReason::Stop,
        ),
    );
    assert!(state.summary_installed(&effect));
    let mut replay = cursor();
    replay.ingest(ContextPage::Canonical(&history)).unwrap();
    assert!(replay.summary_installed(&effect));
}

#[test]
fn fork_checks_prior_chain_after_transitive_bindings_are_released() {
    let (mut parent, mut history, old_end) = history(None);
    for index in 0..3 {
        append(
            &mut parent,
            &mut history,
            model_bodies(
                "current",
                &format!("work-{index}"),
                ModelPurpose::Conversation,
                &"new evidence ".repeat(7000),
                None,
                FinishReason::Stop,
            ),
        );
        let frozen = plan(&parent);
        assert_eq!(frozen.prior.is_some(), index > 0);
        append(
            &mut parent,
            &mut history,
            model_bodies(
                "current",
                &format!("chain-{index}"),
                ModelPurpose::ContextCompaction(Box::new(frozen)),
                "TRANSITIVE_PRIVATE_SUMMARY",
                None,
                FinishReason::Stop,
            ),
        );
        assert!(parent.summary_installed(&EffectId::new(format!("chain-{index}")).unwrap()));
    }
    append(
        &mut parent,
        &mut history,
        vec![SessionFactBody::TurnTerminal {
            turn_id: TurnId::new("current").unwrap(),
            outcome: TurnOutcome::Completed,
            result: None,
        }],
    );
    for (after, reuse) in [(0, true), (old_end, false)] {
        let mut origin = fork_header("instructions", history.last().unwrap().seq(), 2)
            .fork_origin()
            .unwrap()
            .clone();
        let rsi_agent_session_protocol::AgentParent::History(inherited) = &mut origin.parent else {
            panic!("expected inherited history")
        };
        inherited.resolved_after_seq = after;
        inherited.effective_turns = if reuse { 2 } else { 1 };
        inherited.requested_turns = if reuse {
            ForkTurnSelection::All
        } else {
            ForkTurnSelection::Last(std::num::NonZeroU64::MIN)
        };
        let child_header = header("instructions")
            .forked_child(
                SessionId::new("chain-fork").unwrap(),
                3,
                origin,
                rsi_agent_session_protocol::ModelSelection::baseline(
                    header("instructions").settings(),
                ),
                None,
            )
            .unwrap();
        let mut child = ModelContextState::open(
            Arc::new(DefaultContextBuilder::default()),
            child_header,
            ContextLimits::default(),
            rsi_agent_context::ContextBudget::default(),
        )
        .unwrap();
        let selected: Vec<_> = history
            .iter()
            .filter(|fact| fact.seq() > after)
            .cloned()
            .collect();
        child
            .ingest(ContextPage::ForkSource(&child.header().clone()))
            .unwrap();
        child.ingest(ContextPage::ForkSeed(&selected)).unwrap();
        child.ingest(ContextPage::FinishSeed).unwrap();
        assert_eq!(
            wire(&mut child).contains("TRANSITIVE_PRIVATE_SUMMARY"),
            reuse
        );
    }
}

#[test]
fn builder_and_fold_reject_orphan_results_during_ingestion() {
    let mut semantic = cursor();
    let mut fold = ContextFold::new(
        header("instructions"),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    let facts = vec![
        SessionFact::new(1, 1, accepted("orphan", "read the evidence")).unwrap(),
        SessionFact::new(
            2,
            2,
            SessionFactBody::ToolResult {
                turn_id: TurnId::new("orphan").unwrap(),
                effect_id: EffectId::new("orphan-tool").unwrap(),
                identity: ToolResultIdentity::new(
                    "owner",
                    "request",
                    "missing-call",
                    "a".repeat(64),
                )
                .unwrap(),
                result: ToolResult::new(json!({}), vec![], false).unwrap().into(),
                conclusion: None,
            },
        )
        .unwrap(),
    ];
    assert!(matches!(fold.apply(&facts), Err(ContextError::Invalid(_))));
    let facts = facts.into_iter().map(Arc::new).collect::<Vec<_>>();
    assert!(matches!(
        semantic.ingest(ContextPage::Canonical(&facts)),
        Err(ContextError::Invalid(_))
    ));
}

#[test]
fn outcome_ingestion_rejects_duplicate_results_and_reused_call_ids() {
    let bodies = partial_tool_batch(Some(0));
    let mut state = cursor();
    let mut history = Vec::new();
    append(&mut state, &mut history, bodies.clone());
    let duplicate = entered_facts_after(
        history.last().unwrap().seq(),
        vec![bodies.last().unwrap().clone()],
    );
    assert!(matches!(
        state.ingest(ContextPage::Canonical(
            &duplicate.iter().cloned().map(Arc::new).collect::<Vec<_>>()
        )),
        Err(ContextError::Invalid(_))
    ));

    let mut state = cursor();
    let mut history = Vec::new();
    append(&mut state, &mut history, bodies);
    let repeated = partial_tool_batch(None)
        .into_iter()
        .skip(1)
        .map(|mut body| {
            match &mut body {
                SessionFactBody::ModelIntent { effect_id, .. }
                | SessionFactBody::ModelStarted { effect_id, .. }
                | SessionFactBody::ModelAttemptSettled { effect_id, .. } => {
                    *effect_id = EffectId::new("second-source").unwrap();
                }
                _ => unreachable!(),
            }
            body
        })
        .collect();
    let repeated = entered_facts_after(history.last().unwrap().seq(), repeated)
        .into_iter()
        .map(Arc::new)
        .collect::<Vec<_>>();
    assert!(matches!(
        state.ingest(ContextPage::Canonical(&repeated)),
        Err(ContextError::Invalid(_))
    ));
}

#[test]
fn live_unfinished_batch_checkpoint_restores_before_supersession() {
    let mut state = cursor();
    let mut history = Vec::new();
    append(&mut state, &mut history, partial_tool_batch(None));
    let checkpoint = state.checkpoint().unwrap();
    let mut restored = state.restored(&checkpoint).unwrap();
    let marker = entered_facts_after(
        history.last().unwrap().seq(),
        vec![SessionFactBody::ToolCallsSuperseded {
            turn_id: TurnId::new("interrupted").unwrap(),
            source_model_effect_id: EffectId::new("tool-model").unwrap(),
        }],
    )
    .into_iter()
    .map(Arc::new)
    .collect::<Vec<_>>();
    state.ingest(ContextPage::Canonical(&marker)).unwrap();
    restored.ingest(ContextPage::Canonical(&marker)).unwrap();
    assert_eq!(wire(&mut restored), wire(&mut state));
    assert!(wire(&mut restored).contains("newer input superseded"));
}

#[test]
fn semantic_materialization_ceiling_rejects_retention_before_planning() {
    let mut state = cursor();
    let mut history = Vec::new();
    append(&mut state, &mut history, vec![accepted("limit", "small")]);
    for index in 0..rsi_agent_context::MAXIMUM_CONTEXT_MESSAGES {
        let page = entered_facts_after(
            state.through_seq(),
            vec![SessionFactBody::InputMessageClaimed {
                turn_id: TurnId::new("limit").unwrap(),
                step_id: StepId::new(format!("step-{index}")).unwrap(),
                source: InputMessageSource::Human {
                    attribution: None,
                    message_id: MessageId::new(format!("message-{index}")).unwrap(),
                },
                content: vec![AgentMessageContent::Text {
                    text: "small".into(),
                }],
            }],
        )
        .into_iter()
        .map(Arc::new)
        .collect::<Vec<_>>();
        let result = state.ingest(ContextPage::Canonical(&page));
        if index + 1 == rsi_agent_context::MAXIMUM_CONTEXT_MESSAGES {
            assert!(matches!(result, Err(ContextError::TooLarge)));
        } else {
            result.unwrap();
        }
    }
}

#[test]
fn superseded_live_calls_have_prompt_only_outcomes_and_stable_replay() {
    let mut state = cursor();
    let mut history = Vec::new();
    let mut bodies = partial_tool_batch(Some(1));
    bodies.push(SessionFactBody::ToolCallsSuperseded {
        turn_id: TurnId::new("interrupted").unwrap(),
        source_model_effect_id: EffectId::new("tool-model").unwrap(),
    });
    bodies.push(SessionFactBody::InputMessageClaimed {
        turn_id: TurnId::new("interrupted").unwrap(),
        step_id: rsi_agent_session_protocol::StepId::new("steer").unwrap(),
        source: rsi_agent_session_protocol::InputMessageSource::Human {
            attribution: None,
            message_id: rsi_agent_session_protocol::MessageId::new("steer").unwrap(),
        },
        content: vec![rsi_agent_session_protocol::AgentMessageContent::Text {
            text: "new direction".into(),
        }],
    });
    append(&mut state, &mut history, bodies);
    let request = state
        .build(
            rsi_ai_protocol::LanguageRequestOptions::default(),
            &ModelRef::new("deployment", "model").unwrap(),
            &profile(),
        )
        .unwrap();
    let messages = request.messages();
    let calls = messages
        .iter()
        .position(|message| {
            message
                .content()
                .iter()
                .any(|content| matches!(content, MessageContent::ToolCall(_)))
        })
        .unwrap();
    assert!(
        matches!(messages[calls + 1].content(), [MessageContent::ToolResult { call_id, is_error: true, .. }] if call_id == "missing-0")
    );
    assert!(
        matches!(messages[calls + 2].content(), [MessageContent::ToolResult { call_id, is_error: false, .. }] if call_id == "missing-1")
    );
    assert!(
        serde_json::to_string(&messages[calls + 1])
            .unwrap()
            .contains("newer input superseded")
    );
    assert_eq!(
        history
            .iter()
            .filter(|fact| matches!(fact.body(), SessionFactBody::ToolResult { .. }))
            .count(),
        1
    );
    let mut replay = cursor();
    replay.ingest(ContextPage::Canonical(&history)).unwrap();
    assert_eq!(wire(&mut replay), wire(&mut state));
    let expected_wire = wire(&mut state);
    let restored_checkpoint = state.checkpoint().unwrap();
    assert_eq!(
        wire(&mut state.restored(&restored_checkpoint).unwrap()),
        expected_wire
    );
    assert!(matches!(
        state.plan_compaction(
            &rsi_ai_protocol::LanguageRequestOptions::default(),
            &ModelRef::new("deployment", "model").unwrap(),
            &profile(),
            Some(CompactionTrigger::ProviderContextLimit),
            false
        ),
        Err(ContextError::TooLarge)
    ));
}

#[test]
fn terminal_started_call_reports_unknown_outcome_without_fabricating_a_result_fact() {
    let mut bodies = partial_tool_batch(None);
    let turn_id = TurnId::new("interrupted").unwrap();
    let effect_id = EffectId::new("started-tool").unwrap();
    let identity =
        ToolResultIdentity::new("owner", "invocation", "missing-0", "b".repeat(64)).unwrap();
    bodies.extend([
        SessionFactBody::ToolIntent {
            turn_id: turn_id.clone(),
            effect_id: effect_id.clone(),
            identity: identity.clone(),
            origin: rsi_agent_session_protocol::ToolOrigin::Model {
                effect_id: EffectId::new("tool-model").unwrap(),
            },
            program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
            name: "lookup".into(),
            arguments: json!({}).try_into().unwrap(),
            approval: None,
            parallel_safe: false,
        },
        SessionFactBody::ToolStarted {
            turn_id: turn_id.clone(),
            effect_id,
            identity,
        },
        SessionFactBody::TurnTerminal {
            turn_id,
            outcome: TurnOutcome::Interrupted {
                effect: None,
                reason: "stopped".into(),
            },
            result: None,
        },
    ]);
    let mut state = cursor();
    let mut history = Vec::new();
    append(&mut state, &mut history, bodies);
    let projected = wire(&mut state);
    assert!(projected.contains("outcome is unknown"));
    assert!(projected.contains("before it was started"));
    assert_expanded_replay_boundary(&history, &projected);
    assert_eq!(
        wire(&mut state.restored(&state.checkpoint().unwrap()).unwrap()),
        projected
    );
    assert!(
        !history
            .iter()
            .any(|fact| matches!(fact.body(), SessionFactBody::ToolResult { .. }))
    );
}

#[test]
fn preparation_and_planning_agree_at_the_configured_message_limit() {
    const LIMIT: usize = 256;
    let options = rsi_ai_protocol::LanguageRequestOptions::default();
    let model = ModelRef::new("deployment", "model").unwrap();
    for count in [LIMIT - 1, LIMIT, LIMIT + 1] {
        let mut state = ModelContextState::open(
            Arc::new(DefaultContextBuilder::default()),
            header(""),
            ContextLimits::new(LIMIT, 32 * 1024 * 1024).unwrap(),
            rsi_agent_context::ContextBudget::default(),
        )
        .unwrap();
        let mut history = Vec::new();
        for index in 0..count {
            let id = format!("turn-{index}");
            let mut bodies = vec![accepted(&id, "small input")];
            if index + 1 < count {
                bodies.push(SessionFactBody::TurnTerminal {
                    turn_id: TurnId::new(&id).unwrap(),
                    outcome: TurnOutcome::Completed,
                    result: None,
                });
            }
            append(&mut state, &mut history, bodies);
        }
        let planned = state
            .plan_compaction(&options, &model, &profile(), None, false)
            .unwrap();
        assert_eq!(planned.is_some(), count > LIMIT);
        let prepared = state.prepare(options.clone(), &model, &profile()).unwrap();
        if count <= LIMIT {
            let crate::ContextPreparation::Request(request) = prepared else {
                panic!("fitting history should be emitted");
            };
            assert_eq!(request.messages().len(), count);
            assert_eq!(
                state
                    .build(options.clone(), &model, &profile())
                    .unwrap()
                    .messages()
                    .len(),
                count
            );
        } else {
            assert_eq!(
                state.build(options.clone(), &model, &profile()),
                Err(ContextError::TooLarge)
            );
            let planned = planned.unwrap();
            let crate::ContextPreparation::Compaction(summary) = prepared else {
                panic!("over-limit history needs a summary");
            };
            assert_eq!(summary.plan.trigger, CompactionTrigger::CanonicalLimit);
            assert_eq!(summary.plan, planned.plan);
            assert_eq!(summary.request, planned.request);
            append(
                &mut state,
                &mut history,
                model_bodies(
                    "turn-256",
                    "summary-emission",
                    ModelPurpose::ContextCompaction(Box::new(planned.plan)),
                    "Earlier inputs summarized.",
                    None,
                    FinishReason::Stop,
                ),
            );
            assert!(state.summary_installed(&EffectId::new("summary-emission").unwrap()));
            assert!(
                state
                    .build(options.clone(), &model, &profile())
                    .unwrap()
                    .messages()
                    .len()
                    <= LIMIT
            );
        }
    }
}

#[test]
fn bounded_partial_summaries_remain_replayable_until_the_request_fits() {
    let options = rsi_ai_protocol::LanguageRequestOptions::default();
    let model = ModelRef::new("deployment", "model").unwrap();
    for (count, shrink) in [(500, true), (1500, false)] {
        let mut state = ModelContextState::open(
            Arc::new(DefaultContextBuilder::default()),
            header(""),
            ContextLimits::new(256, 32 * 1024 * 1024).unwrap(),
            rsi_agent_context::ContextBudget::default(),
        )
        .unwrap();
        let mut history = Vec::new();
        for index in 0..count {
            let id = format!("bounded-{index:04}");
            let mut bodies = vec![accepted(&id, "small input")];
            if index + 1 < count {
                bodies.push(SessionFactBody::TurnTerminal {
                    turn_id: TurnId::new(&id).unwrap(),
                    outcome: TurnOutcome::Completed,
                    result: None,
                });
            }
            append(&mut state, &mut history, bodies);
        }
        for batch in 0..2 {
            let planned = state
                .plan_compaction(&options, &model, &profile(), None, shrink && batch == 0)
                .unwrap()
                .unwrap();
            let effect = format!("bounded-summary-{batch}");
            append(
                &mut state,
                &mut history,
                model_bodies(
                    &format!("bounded-{:04}", count - 1),
                    &effect,
                    ModelPurpose::ContextCompaction(Box::new(planned.plan)),
                    "Earlier inputs summarized.",
                    None,
                    FinishReason::Stop,
                ),
            );
            assert!(state.summary_installed(&EffectId::new(&effect).unwrap()));
            state = state.restored(&state.checkpoint().unwrap()).unwrap();
            if batch == 0 {
                assert_eq!(
                    state.build(options.clone(), &model, &profile()),
                    Err(ContextError::TooLarge)
                );
            } else {
                assert!(
                    state
                        .build(options.clone(), &model, &profile())
                        .unwrap()
                        .messages()
                        .len()
                        <= 256
                );
            }
        }
    }
}

#[test]
fn final_catalog_overhead_triggers_pressure_and_summary_replay_is_catalog_independent() {
    use rsi_ai_protocol::{
        LanguageRequestOptions, LanguageSettings, ReasoningEffortId, ResponseFormat,
    };
    // Isolate the catalog's canonical byte ceiling from estimated token pressure.
    let wide = LanguageProfile::new(
        8_000_000,
        1000,
        10_000,
        ToolDialect::Responses,
        true,
        ImageToolResultCapability::No,
        vec![],
    )
    .unwrap();
    let open = || {
        ModelContextState::open(
            Arc::new(DefaultContextBuilder::default()),
            header("system"),
            ContextLimits::new(512, 32 * 1024 * 1024).unwrap(),
            rsi_agent_context::ContextBudget::default(),
        )
        .unwrap()
    };
    let mut state = open();
    let mut history = Vec::new();
    for index in 0..20 {
        let id = format!("catalog-{index}");
        let mut bodies = vec![accepted(&id, &"x".repeat(750_000))];
        if index < 19 {
            bodies.push(SessionFactBody::TurnTerminal {
                turn_id: TurnId::new(&id).unwrap(),
                outcome: TurnOutcome::Completed,
                result: None,
            });
        }
        append(&mut state, &mut history, bodies);
    }
    let model = ModelRef::new("deployment", "model").unwrap();
    let plain = LanguageRequestOptions::default();
    assert!(
        state
            .plan_compaction(&plain, &model, &wide, None, false)
            .unwrap()
            .is_none()
    );
    let tools = (0..40)
        .map(|index| {
            rsi_tools_protocol::ToolDefinition::new(
                format!("read_{index}"),
                "Read",
                json!({"type":"object", "description":"x".repeat(48_000)}),
            )
            .unwrap()
        })
        .collect();
    let options = LanguageRequestOptions::new(
        tools,
        ToolChoice::Auto,
        vec![],
        ResponseFormat::Text,
        LanguageSettings::default()
            .with_optional_reasoning_effort(Some(ReasoningEffortId::new("high").unwrap())),
        vec![],
    )
    .unwrap();
    assert_eq!(
        state.build(options.clone(), &model, &wide),
        Err(ContextError::TooLarge)
    );
    let planned = state
        .plan_compaction(&options, &model, &wide, None, false)
        .unwrap()
        .unwrap();
    assert_eq!(
        planned
            .request
            .settings()
            .reasoning_effort()
            .unwrap()
            .as_str(),
        "high"
    );
    append(
        &mut state,
        &mut history,
        model_bodies(
            "catalog-19",
            "catalog-summary",
            ModelPurpose::ContextCompaction(Box::new(planned.plan)),
            "Earlier work summarized.",
            None,
            FinishReason::Stop,
        ),
    );
    assert!(state.summary_installed(&EffectId::new("catalog-summary").unwrap()));
    let built = state.build(options, &model, &wide).unwrap();
    assert!(built.canonical_bytes().unwrap().len() <= rsi_ai_protocol::MAX_REQUEST_BYTES);
    let mut replay = open();
    replay.ingest(ContextPage::Canonical(&history)).unwrap();
    let rebuilt = replay.build(plain, &model, &wide).unwrap();
    assert_eq!(rebuilt.messages(), built.messages());
}

#[test]
fn tool_outcome_transitions_reject_late_denial_superseded_results_and_wrong_effects() {
    for case in ["late-denial", "superseded-result", "wrong-effect"] {
        let mut state = cursor();
        let mut history = Vec::new();
        let mut bodies = partial_tool_batch(None);
        let turn = TurnId::new("interrupted").unwrap();
        let effect = EffectId::new("tool-result").unwrap();
        let identity =
            ToolResultIdentity::new("owner", "invocation", "missing-0", "b".repeat(64)).unwrap();
        if case == "superseded-result" {
            bodies.push(SessionFactBody::ToolCallsSuperseded {
                turn_id: turn.clone(),
                source_model_effect_id: EffectId::new("tool-model").unwrap(),
            });
        } else {
            bodies.push(SessionFactBody::ToolIntent {
                turn_id: turn.clone(),
                effect_id: effect.clone(),
                origin: rsi_agent_session_protocol::ToolOrigin::Model {
                    effect_id: EffectId::new("tool-model").unwrap(),
                },
                program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
                identity: identity.clone(),
                name: "lookup".into(),
                arguments: json!({}).try_into().unwrap(),
                approval: None,
                parallel_safe: false,
            });
            if case == "wrong-effect" {
                bodies.push(SessionFactBody::ToolStarted {
                    turn_id: turn.clone(),
                    effect_id: effect.clone(),
                    identity: identity.clone(),
                });
            }
        }
        append(&mut state, &mut history, bodies);
        let body = if case == "late-denial" {
            SessionFactBody::ToolRejected {
                additional_contexts: Vec::new(),
                origin: rsi_agent_session_protocol::ToolOrigin::Model {
                    effect_id: rsi_agent_session_protocol::EffectId::new("tool-model").unwrap(),
                },
                program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
                turn_id: turn,
                effect_id: effect,
                identity,
                name: "lookup".into(),
                arguments: json!({}).try_into().unwrap(),
                rejection: rsi_agent_session_protocol::ToolRejection::PolicyDenied {
                    contribution_id: rsi_agent_session_protocol::ContributionId::new("deny")
                        .unwrap(),
                    reason: "denied".into(),
                },
            }
        } else {
            SessionFactBody::ToolResult {
                turn_id: turn,
                effect_id: EffectId::new("wrong-effect").unwrap(),
                identity,
                result: ToolResult::new(json!({}), vec![], false).unwrap().into(),
                conclusion: None,
            }
        };
        let invalid = entered_facts_after(history.last().unwrap().seq(), vec![body])
            .into_iter()
            .map(Arc::new)
            .collect::<Vec<_>>();
        assert!(
            matches!(
                state.ingest(ContextPage::Canonical(&invalid)),
                Err(ContextError::Invalid(_))
            ),
            "{case}"
        );
    }
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "One history proves nested provenance across partial summary remapping, checkpoint and replay."
)]
fn program_provenance_survives_compaction_remap_checkpoint_and_canonical_replay() {
    use rsi_agent_session_protocol::ToolOrigin;
    use rsi_tools_protocol::ToolProgramRole;
    let mut state = cursor();
    let mut history = vec![];
    let turn = TurnId::new("interrupted").unwrap();
    let mut bodies = partial_tool_batch(None);
    if let SessionFactBody::TurnAccepted { text, .. } = &mut bodies[0] {
        *text = "Prior program instructions. ".repeat(500);
    }
    let parent = EffectId::new("program-parent").unwrap();
    let identity =
        ToolResultIdentity::new("owner", "program-parent", "missing-0", "b".repeat(64)).unwrap();
    bodies.extend([
        SessionFactBody::ToolIntent {
            turn_id: turn.clone(),
            effect_id: parent.clone(),
            origin: ToolOrigin::Model {
                effect_id: EffectId::new("tool-model").unwrap(),
            },
            program_role: ToolProgramRole::Coordinator,
            identity: identity.clone(),
            name: "lookup".into(),
            arguments: json!({}).try_into().unwrap(),
            approval: None,
            parallel_safe: false,
        },
        SessionFactBody::ToolStarted {
            turn_id: turn.clone(),
            effect_id: parent.clone(),
            identity: identity.clone(),
        },
    ]);
    let internal = EffectId::new("internal").unwrap();
    let nested =
        ToolResultIdentity::new("owner", "internal", "internal-call", "c".repeat(64)).unwrap();
    bodies.extend([
        SessionFactBody::ToolIntent {
            turn_id: turn.clone(),
            effect_id: internal.clone(),
            origin: ToolOrigin::Program {
                parent_effect_id: parent.clone(),
                ordinal: 1,
            },
            program_role: ToolProgramRole::Callable,
            identity: nested.clone(),
            name: "file_read".into(),
            arguments: json!({}).try_into().unwrap(),
            approval: None,
            parallel_safe: true,
        },
        SessionFactBody::ToolStarted {
            turn_id: turn.clone(),
            effect_id: internal.clone(),
            identity: nested.clone(),
        },
        SessionFactBody::ToolResult {
            turn_id: turn.clone(),
            effect_id: internal,
            identity: nested,
            result: ToolResult::new(json!({"internal":"HIDDEN_INTERNAL_VALUE"}), vec![], false)
                .unwrap()
                .into(),
            conclusion: None,
        },
        SessionFactBody::ToolResult {
            turn_id: turn.clone(),
            effect_id: parent,
            identity,
            result: ToolResult::new(json!({"curated":"CURATED_RESULT"}), vec![], false)
                .unwrap()
                .into(),
            conclusion: None,
        },
        SessionFactBody::ToolCallsSuperseded {
            turn_id: turn.clone(),
            source_model_effect_id: EffectId::new("tool-model").unwrap(),
        },
        SessionFactBody::TurnTerminal {
            turn_id: turn,
            outcome: TurnOutcome::Completed,
            result: None,
        },
        accepted("current", "continue"),
    ]);
    append(&mut state, &mut history, bodies);
    append(
        &mut state,
        &mut history,
        model_bodies(
            "current",
            "tail",
            ModelPurpose::Conversation,
            &"tail ".repeat(15000),
            None,
            FinishReason::Stop,
        ),
    );
    let plan = state
        .plan_compaction(
            &rsi_ai_protocol::LanguageRequestOptions::default(),
            &ModelRef::new("deployment", "model").unwrap(),
            &profile(),
            Some(CompactionTrigger::ProviderContextLimit),
            false,
        )
        .unwrap()
        .unwrap();
    let request = serde_json::to_string(plan.request.messages()).unwrap();
    assert!(wire(&mut state).contains("CURATED_RESULT"));
    assert_eq!(plan.plan.selections[0].first, 0);
    assert_eq!(
        plan.plan.selections[0].count, 1,
        "the protected Tool batch is retained and must be remapped"
    );
    assert!(!request.contains("HIDDEN_INTERNAL_VALUE"));
    append(
        &mut state,
        &mut history,
        model_bodies(
            "current",
            "program-summary",
            ModelPurpose::ContextCompaction(Box::new(plan.plan)),
            "Curated program result retained.",
            None,
            FinishReason::Stop,
        ),
    );
    assert!(state.summary_installed(&EffectId::new("program-summary").unwrap()));
    let current_wire = wire(&mut state);
    let restored_checkpoint = state.checkpoint().unwrap();
    assert_eq!(
        current_wire,
        wire(&mut state.restored(&restored_checkpoint).unwrap())
    );
    let mut replay = cursor();
    replay.ingest(ContextPage::Canonical(&history)).unwrap();
    assert_eq!(wire(&mut state), wire(&mut replay));
    assert!(wire(&mut state).contains("CURATED_RESULT"));
    assert!(!wire(&mut state).contains("HIDDEN_INTERNAL_VALUE"));
    assert!(history.iter().any(|fact| {
        serde_json::to_string(fact.as_ref())
            .unwrap()
            .contains("HIDDEN_INTERNAL_VALUE")
    }));
}

#[test]
fn protected_input_that_fits_can_refuse_retained_partial_output() {
    let mut state = ModelContextState::open(
        Arc::new(DefaultContextBuilder::default()),
        header("instructions"),
        ContextLimits::new(2, 1024 * 1024).unwrap(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    let mut facts = Vec::new();
    append(
        &mut state,
        &mut facts,
        vec![accepted("current", "original task")],
    );
    let options = rsi_ai_protocol::LanguageRequestOptions::default();
    let model = ModelRef::new("deployment", "model").unwrap();
    let before = state.build(options.clone(), &model, &profile()).unwrap();
    assert_eq!(before.messages().len(), 2);
    append(
        &mut state,
        &mut facts,
        model_bodies(
            "current",
            "cut",
            ModelPurpose::Conversation,
            "discarded",
            None,
            FinishReason::MaxTokens,
        ),
    );
    assert!(matches!(
        state.build(options.clone(), &model, &profile()),
        Err(ContextError::TooLarge)
    ));
    assert!(matches!(
        state.plan_compaction(
            &options,
            &ModelRef::new("deployment", "model").unwrap(),
            &profile(),
            None,
            false,
        ),
        Err(ContextError::TooLarge)
    ));
}

#[test]
fn raw_pressure_compacts_one_active_turn_beyond_4096_cumulative_messages() {
    let mut state = ModelContextState::open(
        Arc::new(DefaultContextBuilder::default()),
        header("instructions"),
        ContextLimits::new(4096, 32 * 1024 * 1024).unwrap(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    let mut facts = Vec::new();
    append(
        &mut state,
        &mut facts,
        vec![accepted("current", "Retain this task")],
    );
    let options = rsi_ai_protocol::LanguageRequestOptions::default();
    let model = ModelRef::new("deployment", "model").unwrap();
    let mut summaries = 0;
    for index in 0..4200 {
        append(
            &mut state,
            &mut facts,
            model_bodies(
                "current",
                &format!("answer-{index}"),
                ModelPurpose::Conversation,
                "A completed unit.",
                None,
                FinishReason::Stop,
            ),
        );
        if state.raw_pressure().unwrap().requires_compaction() {
            while state.raw_pressure().unwrap().exceeds_target() {
                let before = state.raw_pressure().unwrap();
                let planned = state
                    .plan_compaction(&options, &model, &profile(), None, false)
                    .unwrap()
                    .expect("raw pressure must plan before the hard ceiling");
                let effect = format!("raw-summary-{summaries}");
                summaries += 1;
                append(
                    &mut state,
                    &mut facts,
                    model_bodies(
                        "current",
                        &effect,
                        ModelPurpose::ContextCompaction(Box::new(planned.plan)),
                        "Completed units summarized.",
                        None,
                        FinishReason::Stop,
                    ),
                );
                assert!(state.summary_installed(&EffectId::new(effect).unwrap()));
                assert!(state.raw_pressure().unwrap().reduced_from(before));
            }
            let restored = state.restored(&state.checkpoint().unwrap()).unwrap();
            assert_eq!(restored.raw_pressure(), state.raw_pressure());
            state = restored;
        }
    }
    assert!(
        summaries >= 2,
        "a single active Turn must compact repeatedly"
    );
    assert!(state.raw_pressure().unwrap().messages < 2048);
    assert_eq!(
        facts
            .iter()
            .filter(|fact| matches!(fact.body(), SessionFactBody::TurnAccepted { .. }))
            .count(),
        1
    );
    assert!(
        !facts
            .iter()
            .any(|fact| matches!(fact.body(), SessionFactBody::TurnTerminal { .. }))
    );
}

#[test]
fn equal_turn_ids_keep_source_bindings_through_compaction_checkpoint_and_replay() {
    let parent = same_id_parent();
    let child_header = fork_header("instructions", parent.last().unwrap().seq(), 1);
    let open = || {
        let mut state = ModelContextState::open(
            Arc::new(DefaultContextBuilder::default()),
            child_header.clone(),
            ContextLimits::default(),
            rsi_agent_context::ContextBudget::default(),
        )
        .unwrap();
        state
            .ingest(ContextPage::ForkSource(&child_header))
            .unwrap();
        state.ingest(ContextPage::ForkSeed(&parent)).unwrap();
        state.ingest(ContextPage::FinishSeed).unwrap();
        state
    };
    let mut child = open();
    let mut own = Vec::new();
    let mut bodies = vec![accepted("shared", "LOCAL_INPUT")];
    for (effect, text) in [
        ("same-effect", "LOCAL_EVIDENCE "),
        ("tail", "RECENT_EVIDENCE "),
    ] {
        bodies.extend(model_bodies(
            "shared",
            effect,
            ModelPurpose::Conversation,
            &text.repeat(8000),
            None,
            FinishReason::Stop,
        ));
    }
    append(&mut child, &mut own, bodies);
    let planned = plan(&child);
    for session in [
        header("instructions").session_id(),
        child_header.session_id(),
    ] {
        assert!(
            planned
                .selections
                .iter()
                .any(|s| &s.session == session && s.turn.as_str() == "shared")
        );
    }
    for selection in &planned.selections {
        assert!(
            planned
                .sources
                .iter()
                .any(|s| s.session == selection.session && s.turn == selection.turn)
        );
    }
    let checkpoint = child.checkpoint().unwrap();
    let restored = child.restored(&checkpoint).unwrap();
    assert_eq!(plan(&restored), planned);
    let mut missing_parent = planned.clone();
    missing_parent
        .sources
        .retain(|s| s.session == *child_header.session_id());
    let mut changed_source = planned.clone();
    changed_source.sources[0].turn = TurnId::new("other-turn").unwrap();
    let summary = |plan| {
        model_bodies(
            "shared",
            "summary",
            ModelPurpose::ContextCompaction(Box::new(plan)),
            "Both sources summarized.",
            None,
            FinishReason::Stop,
        )
    };
    for invalid in [missing_parent, changed_source] {
        let mut rejected = child.restored(&checkpoint).unwrap();
        append(&mut rejected, &mut own.clone(), summary(invalid));
        assert!(!rejected.summary_installed(&EffectId::new("summary").unwrap()));
    }
    let mut reversed = planned;
    reversed.sources.reverse();
    append(&mut child, &mut own, summary(reversed));
    assert!(child.summary_installed(&EffectId::new("summary").unwrap()));
    let expected = wire(&mut child);
    assert!(expected.contains("Both sources summarized."));
    assert!(expected.contains("LOCAL_INPUT"));
    assert_eq!(
        wire(&mut child.restored(&child.checkpoint().unwrap()).unwrap()),
        expected
    );
    let mut replay = open();
    replay.ingest(ContextPage::Canonical(&own)).unwrap();
    assert_eq!(wire(&mut replay), expected);
}

fn same_id_parent() -> Vec<Arc<SessionFact>> {
    let mut source = cursor();
    let mut parent = Vec::new();
    let mut bodies = vec![accepted("shared", "SOURCE_INPUT")];
    bodies.extend(model_bodies(
        "shared",
        "same-effect",
        ModelPurpose::Conversation,
        &"SOURCE_EVIDENCE ".repeat(8000),
        None,
        FinishReason::Stop,
    ));
    bodies.push(SessionFactBody::TurnTerminal {
        turn_id: TurnId::new("shared").unwrap(),
        outcome: TurnOutcome::Completed,
        result: None,
    });
    append(&mut source, &mut parent, bodies);
    parent
}

fn completed_tool_batch_with_text(tool_text: &str) -> Vec<SessionFactBody> {
    let mut bodies = partial_tool_batch(Some(0));
    let SessionFactBody::ToolResult { result, .. } = bodies.last_mut().unwrap() else {
        panic!("expected ToolResult");
    };
    *result = ToolResult::new(json!({"output": tool_text}), vec![], false)
        .unwrap()
        .into();
    let mut second = bodies.last().unwrap().clone();
    let SessionFactBody::ToolResult {
        identity,
        effect_id,
        result: second_res,
        ..
    } = &mut second
    else {
        panic!("expected ToolResult");
    };
    *identity = ToolResultIdentity::new("owner", "second", "missing-1", "b".repeat(64)).unwrap();
    *effect_id = EffectId::new("second").unwrap();
    *second_res = ToolResult::new(json!({"ok": true}), vec![], false)
        .unwrap()
        .into();
    bodies.extend(tool_lifecycle(&second));
    bodies.push(second);
    bodies
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "Verifies 70%/80% hysteresis, non-oscillation across replay, 1M-window Expanded fidelity, emission-limit transition latch, serializer byte prefix identity, and v24/v25 checkpoint refusal together."
)]
fn latched_pressure_pruning_preserves_prefix_until_threshold_never_oscillates_and_refuses_legacy_checkpoints()
 {
    use rsi_agent_context::ContextPreparation;

    // 1. Controlled 3-turn byte-identical serializer prefix below 70% pressure,
    //    followed by 71k -> 63k -> 73k non-oscillation across live, checkpoint, and cold replay.
    let model = ModelRef::new("deployment", "model").unwrap();
    let alt_model = ModelRef::new("deployment", "other-model").unwrap();
    let options = rsi_ai_protocol::LanguageRequestOptions::default();
    let prof = profile(); // window 100k, default reserve 1k => W = 99k, 70% = 69,300, 80% = 79,200

    let mut state = cursor();
    let mut history = Vec::new();
    let big_tool_text = format!("PREFIX_HEAD_{}_PREFIX_TAIL", "a".repeat(20_000));
    let mut t1_bodies = completed_tool_batch_with_text(&big_tool_text);
    t1_bodies.extend(model_bodies(
        "interrupted",
        "t1-answer",
        ModelPurpose::Conversation,
        "Turn 1 answer.",
        Some(18_000),
        FinishReason::Stop,
    ));
    t1_bodies.push(SessionFactBody::TurnTerminal {
        turn_id: TurnId::new("interrupted").unwrap(),
        outcome: TurnOutcome::Completed,
        result: None,
    });
    t1_bodies.push(accepted("turn-2", "Follow-up 2"));
    append(&mut state, &mut history, t1_bodies);

    let ContextPreparation::Request(req_t2) =
        state.prepare(options.clone(), &model, &prof).unwrap()
    else {
        panic!("expected ordinary request below 70%");
    };
    let req_t2_json = serde_json::to_string(req_t2.messages()).unwrap();
    assert!(!req_t2_json.contains("middle pruned"));
    assert!(req_t2_json.contains(&big_tool_text));
    // Prefix through Turn 1's settled messages (everything before "Follow-up 2").
    let t1_settled_prefix =
        serde_json::to_vec(&req_t2.messages()[..req_t2.messages().len() - 1]).unwrap();

    append(
        &mut state,
        &mut history,
        vec![
            model_bodies(
                "turn-2",
                "t2-answer",
                ModelPurpose::Conversation,
                "Turn 2 answer.",
                Some(24_000),
                FinishReason::Stop,
            ),
            vec![
                SessionFactBody::TurnTerminal {
                    turn_id: TurnId::new("turn-2").unwrap(),
                    outcome: TurnOutcome::Completed,
                    result: None,
                },
                accepted("turn-3", "Follow-up 3"),
            ],
        ]
        .into_iter()
        .flatten()
        .collect(),
    );
    let ContextPreparation::Request(req_t3) =
        state.prepare(options.clone(), &model, &prof).unwrap()
    else {
        panic!("expected ordinary request on Turn 3");
    };
    assert_eq!(
        serde_json::to_vec(&req_t3.messages()[..req_t2.messages().len() - 1]).unwrap(),
        t1_settled_prefix,
        "Turn 3 shared prefix must remain byte-for-byte identical to Turn 2 for KV-cache reuse"
    );

    // 71k (>= 69,300, < 79,200) latches CanonicalPruned without triggering 80% compaction.
    append(
        &mut state,
        &mut history,
        model_bodies(
            "turn-3",
            "t3-71k",
            ModelPurpose::Conversation,
            "Reached 71k.",
            Some(71_000),
            FinishReason::Stop,
        ),
    );
    let ContextPreparation::Request(req_71k) =
        state.prepare(options.clone(), &model, &prof).unwrap()
    else {
        panic!("71k must latch pruning without triggering 80% compaction");
    };
    assert!(
        serde_json::to_string(req_71k.messages())
            .unwrap()
            .contains("middle pruned")
    );

    // Subsequent 63k (< 70%) after pruning shrinks prompt MUST NOT unlatch or oscillate,
    // including across checkpoint restore and cold Fact replay without checkpoints!
    append(
        &mut state,
        &mut history,
        model_bodies(
            "turn-3",
            "t3-63k",
            ModelPurpose::Conversation,
            "Shrank to 63k.",
            Some(63_000),
            FinishReason::Stop,
        ),
    );
    let ContextPreparation::Request(req_after_63k) =
        state.prepare(options.clone(), &model, &prof).unwrap()
    else {
        panic!("expected latched request at 63k");
    };
    let latched_wire = serde_json::to_string(req_after_63k.messages()).unwrap();
    assert!(latched_wire.contains("middle pruned"));

    let checkpoint = state.checkpoint().unwrap();
    let mut restored = state.restored(&checkpoint).unwrap();
    let ContextPreparation::Request(restored_req) =
        restored.prepare(options.clone(), &model, &prof).unwrap()
    else {
        panic!("expected latched restored request");
    };
    assert_eq!(
        serde_json::to_string(restored_req.messages()).unwrap(),
        latched_wire
    );

    let mut cold_replay = cursor();
    cold_replay
        .ingest(ContextPage::Canonical(&history))
        .unwrap();
    let ContextPreparation::Request(replayed_req) =
        cold_replay.prepare(options.clone(), &model, &prof).unwrap()
    else {
        panic!("expected latched cold-replayed request");
    };
    assert_eq!(
        serde_json::to_string(replayed_req.messages()).unwrap(),
        latched_wire
    );

    // Switching ModelRef resets the latch (since raw bytes < 4 MiB and usage for alt_model is absent).
    let ContextPreparation::Request(alt_req) =
        state.prepare(options.clone(), &alt_model, &prof).unwrap()
    else {
        panic!("expected Expanded request after switching ModelRef");
    };
    assert!(
        !serde_json::to_string(alt_req.messages())
            .unwrap()
            .contains("middle pruned")
    );

    // 2. Prior payload versions are refused without mutating the live cursor.
    let magic = b"rsi-agent-model-context-v8\0";
    let meta_len =
        u32::from_le_bytes(checkpoint[magic.len()..magic.len() + 4].try_into().unwrap()) as usize;
    let payload_offset = magic.len() + 4 + meta_len;
    let mut payload_json: serde_json::Value =
        serde_json::from_slice(&checkpoint[payload_offset..]).unwrap();
    assert_eq!(payload_json["version"], 28);
    let pos_before = state.through_seq();
    for legacy_version in [24_u32, 25_u32, 26_u32] {
        payload_json["version"] = json!(legacy_version);
        let mut legacy_envelope = checkpoint[..payload_offset].to_vec();
        legacy_envelope.extend_from_slice(&serde_json::to_vec(&payload_json).unwrap());
        assert!(state.restore(&legacy_envelope).is_err());
        assert_eq!(state.through_seq(), pos_before);
    }

    // 3. 1M-window model at ~4.5 MiB (> max_bytes / 2 = 4 MiB) keeps Expanded when reported usage < 70%,
    //    whereas missing usage at >= 4 MiB triggers the conservative byte fallback.
    let million_profile = LanguageProfile::new(
        1_000_000,
        4_096,
        32_768,
        ToolDialect::Responses,
        true,
        ImageToolResultCapability::No,
        vec![],
    )
    .unwrap();
    let huge_tool_text = "b".repeat(3_800_000);
    let second_text = "d".repeat(900_000);
    for (reported_tokens, expect_pruned) in [(Some(200_000), false), (None, true)] {
        let mut big_state = cursor();
        let mut big_history = Vec::new();
        let mut bodies = completed_tool_batch_with_text(&huge_tool_text);
        bodies.extend(model_bodies(
            "interrupted",
            "big-done",
            ModelPurpose::Conversation,
            "Processed blob.",
            reported_tokens,
            FinishReason::Stop,
        ));
        bodies.push(SessionFactBody::TurnTerminal {
            turn_id: TurnId::new("interrupted").unwrap(),
            outcome: TurnOutcome::Completed,
            result: None,
        });
        bodies.push(accepted("next", &second_text));
        append(&mut big_state, &mut big_history, bodies);
        assert!(
            big_state.raw_pressure().unwrap().bytes > ContextLimits::default().max_bytes / 2,
            "retained bytes must exceed half of retention_limits.max_bytes (4 MiB)"
        );
        let ContextPreparation::Request(req) = big_state
            .prepare(options.clone(), &model, &million_profile)
            .unwrap()
        else {
            panic!("expected request without summary");
        };
        assert_eq!(
            serde_json::to_string(req.messages())
                .unwrap()
                .contains("middle pruned"),
            expect_pruned,
            "reported_tokens={reported_tokens:?}"
        );
    }

    // 4. Transition fallback when Expanded exceeds emission_limits: latches and emits CanonicalPruned without summary.
    let tight_limits = ContextLimits::new(64, 80_000).unwrap();
    let mut transition_state = ModelContextState::open(
        Arc::new(DefaultContextBuilder::default()),
        header("instructions"),
        tight_limits,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    let mut transition_history = Vec::new();
    let medium_tool_text = "c".repeat(45_000);
    let mut bodies = completed_tool_batch_with_text(&medium_tool_text);
    bodies.extend(model_bodies(
        "interrupted",
        "med-done",
        ModelPurpose::Conversation,
        "Done.",
        Some(10_000),
        FinishReason::Stop,
    ));
    bodies.push(SessionFactBody::TurnTerminal {
        turn_id: TurnId::new("interrupted").unwrap(),
        outcome: TurnOutcome::Completed,
        result: None,
    });
    bodies.push(accepted("next", &"u".repeat(40_000)));
    append(&mut transition_state, &mut transition_history, bodies);
    // Reported usage (10k < 69.3k) starts in Expanded (~86 KB > 80 KB max_bytes),
    // which triggers the transition latch and emits CanonicalPruned (~46 KB <= 80 KB) without a summary!
    let ContextPreparation::Request(transition_req) = transition_state
        .prepare(options.clone(), &model, &prof)
        .unwrap()
    else {
        panic!("CanonicalPruned fits emission_limits without needing a summary");
    };
    assert!(
        serde_json::to_string(transition_req.messages())
            .unwrap()
            .contains("middle pruned")
    );
    // Subsequent call after shrinking or checkpointing remains latched!
    let ContextPreparation::Request(subsequent_req) = transition_state
        .prepare(options.clone(), &model, &prof)
        .unwrap()
    else {
        panic!("expected latched request");
    };
    assert!(
        serde_json::to_string(subsequent_req.messages())
            .unwrap()
            .contains("middle pruned")
    );

    // 5. R25: Cold Fact replay reconstructs missing-usage byte-pressure latch identically to live
    //    and checkpoint restore even after a subsequent low-token usage report (`Some(1_000)`).
    let mut live_r25 = ModelContextState::open(
        Arc::new(DefaultContextBuilder::default()),
        header("instructions"),
        tight_limits,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    let mut history_r25 = Vec::new();
    let mut t1_bodies = completed_tool_batch_with_text(&medium_tool_text);
    t1_bodies.extend(model_bodies(
        "interrupted",
        "r25-no-usage",
        ModelPurpose::Conversation,
        "Finished without usage.",
        None,
        FinishReason::Stop,
    ));
    t1_bodies.push(SessionFactBody::TurnTerminal {
        turn_id: TurnId::new("interrupted").unwrap(),
        outcome: TurnOutcome::Completed,
        result: None,
    });
    t1_bodies.push(accepted("r25-turn-2", "Follow up after missing usage"));
    append(&mut live_r25, &mut history_r25, t1_bodies);

    // Live Turn 2 prepares while usage is absent (`45k >= 40k` latches pruning), then finishes with `Some(1_000)`.
    let ContextPreparation::Request(live_t2_req) =
        live_r25.prepare(options.clone(), &model, &prof).unwrap()
    else {
        panic!("expected Turn 2 request");
    };
    assert!(
        serde_json::to_string(live_t2_req.messages())
            .unwrap()
            .contains("middle pruned")
    );

    let mut t2_bodies = model_bodies(
        "r25-turn-2",
        "r25-small-usage",
        ModelPurpose::Conversation,
        "Small usage reported.",
        Some(1_000),
        FinishReason::Stop,
    );
    t2_bodies.push(SessionFactBody::TurnTerminal {
        turn_id: TurnId::new("r25-turn-2").unwrap(),
        outcome: TurnOutcome::Completed,
        result: None,
    });
    t2_bodies.push(accepted("r25-turn-3", "Turn 3 check"));
    append(&mut live_r25, &mut history_r25, t2_bodies);

    let ContextPreparation::Request(live_t3_req) =
        live_r25.prepare(options.clone(), &model, &prof).unwrap()
    else {
        panic!("expected Turn 3 live request");
    };
    let live_t3_json = serde_json::to_string(live_t3_req.messages()).unwrap();
    assert!(live_t3_json.contains("middle pruned"));

    let r25_ckpt = live_r25.checkpoint().unwrap();
    let mut restored_r25 = ModelContextState::open(
        Arc::new(DefaultContextBuilder::default()),
        header("instructions"),
        tight_limits,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    restored_r25.restore(&r25_ckpt).unwrap();
    let ContextPreparation::Request(restored_t3_req) = restored_r25
        .prepare(options.clone(), &model, &prof)
        .unwrap()
    else {
        panic!("expected Turn 3 checkpoint-restored request");
    };
    assert_eq!(
        serde_json::to_string(restored_t3_req.messages()).unwrap(),
        live_t3_json
    );

    let mut cold_r25 = ModelContextState::open(
        Arc::new(DefaultContextBuilder::default()),
        header("instructions"),
        tight_limits,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    cold_r25
        .ingest(ContextPage::Canonical(&history_r25))
        .unwrap();
    let ContextPreparation::Request(cold_t3_req) =
        cold_r25.prepare(options, &model, &prof).unwrap()
    else {
        panic!("expected Turn 3 cold-replayed request");
    };
    assert_eq!(
        serde_json::to_string(cold_t3_req.messages()).unwrap(),
        live_t3_json,
        "R25: cold Fact replay must preserve pruning latch identically to live and checkpoint paths"
    );
}

#[test]
fn missing_usage_estimates_pressure_but_small_routes_skip_only_the_optional_trigger() {
    let model = ModelRef::new("deployment", "model").unwrap();
    let options = rsi_ai_protocol::LanguageRequestOptions::default();
    let route = |window| {
        LanguageProfile::new(
            window,
            1000,
            8192,
            ToolDialect::Responses,
            true,
            ImageToolResultCapability::No,
            vec![],
        )
        .unwrap()
    };
    let (state, _, _) = history(None);
    let plan = state
        .plan_compaction(&options, &model, &route(52_000), None, false)
        .unwrap()
        .unwrap();
    assert_eq!(plan.plan.trigger, CompactionTrigger::CanonicalLimit);
    for usage in [None, Some(95_000)] {
        let (mut state, _, _) = history(usage);
        let small = route(16_000);
        assert!(
            state
                .plan_compaction(&options, &model, &small, None, false)
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            state.prepare(options.clone(), &model, &small).unwrap(),
            rsi_agent_context::ContextPreparation::Request(_)
        ));
        assert!(
            state
                .plan_compaction(
                    &options,
                    &model,
                    &small,
                    Some(CompactionTrigger::ProviderContextLimit),
                    false
                )
                .unwrap()
                .is_some()
        );
    }
}
