use rsi_agent_session_protocol::{
    ContributionId, EffectId, MessageId, SessionFact, SessionFactBody, ToolRejection, TurnId,
};
use rsi_conversation::{BlockIdentity, OutputRef, ToolOutcome, ToolPhase, ToolState};
use rsi_tools_protocol::{ToolResult, ToolResultIdentity};
use serde_json::json;

fn fact(seq: u64, kind: &str, owner: &str) -> SessionFact {
    let turn_id = TurnId::new("same").unwrap();
    let effect_id = EffectId::new("effect").unwrap();
    let identity = ToolResultIdentity::new(owner, "invoke", "call", "a".repeat(64)).unwrap();
    let body = match kind {
        "intent" => SessionFactBody::ToolIntent { origin: rsi_agent_session_protocol::ToolOrigin::Model { effect_id: EffectId::new("source-model").unwrap() },
 program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
            turn_id, effect_id, identity, name: "bash".into(), arguments: json!({"command":"exit 7"}), approval: None, parallel_safe: false,
        },
        "started" => SessionFactBody::ToolStarted { turn_id, effect_id, identity },
        "rejected" => SessionFactBody::ToolRejected {
            additional_contexts: Vec::new(),
            origin: rsi_agent_session_protocol::ToolOrigin::Model { effect_id: EffectId::new("source-model").unwrap() },
            program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
            turn_id, effect_id, identity, name: "bash".into(), arguments: json!({"command":"exit 7"}),
            rejection: ToolRejection::PolicyDenied { contribution_id: ContributionId::new("fixture.policy").unwrap(), reason: "denied".into() },
        },
        "result" => SessionFactBody::ToolResult {
            turn_id, effect_id, identity, result: ToolResult::new(json!({"exit_code":7,"stdout":{"full_output":format!("{}-{}", "0".repeat(64), "a".repeat(32))},"stderr":{"full_output":"x".repeat(1024*1024)}}), vec![], false).unwrap(),
            conclusion: None,
        },
        _ => unreachable!(),
    };
    SessionFact::new(seq, 1, body).unwrap()
}

#[test]
fn partial_tool_lifecycle_preserves_exact_pairing_and_repairs_only_missing_intent() {
    let intent = fact(4, "intent", "owner");
    let started = fact(5, "started", "owner");
    let result = fact(6, "result", "owner");
    let mut state = ToolState::from_fact(&intent).unwrap();
    assert_eq!(state.phase, ToolPhase::Prepared);
    assert!(state.intent_present);
    state.observe(&started);
    assert_eq!(state.phase, ToolPhase::Running);
    state.observe(&result);
    assert_eq!(state.phase, ToolPhase::Settled(ToolOutcome::ProcessFailed));
    assert_eq!(state.title(), "bash · command failed · exit 7");
    let complete = serde_json::to_value(&state).unwrap();
    let mut suffix = ToolState::from_fact(&result).unwrap();
    assert!(!suffix.intent_present);
    assert!(suffix.name.is_none());
    assert!(suffix.arguments.is_none());
    assert_eq!(
        suffix.outputs[0].as_ref().unwrap().as_str(),
        format!("{}-{}", "0".repeat(64), "a".repeat(32))
    );
    assert!(
        suffix.outputs[1].is_none(),
        "invalid large output ID is never retained"
    );
    assert!(suffix.owned_bytes() < 2048);
    suffix.observe(&intent);
    suffix.observe(&started);
    suffix.observe(&result);
    assert_eq!(serde_json::to_value(&suffix).unwrap(), complete);
    assert!(!suffix.observe(&fact(7, "result", "other-owner")));
    assert_eq!(serde_json::to_value(&suffix).unwrap(), complete);
    assert_ne!(
        suffix.key(),
        ToolState::from_fact(&fact(6, "result", "other-owner"))
            .unwrap()
            .key()
    );
}

#[test]
fn rejection_has_arguments_and_provenance_without_inventing_started_or_intent() {
    let rejected = ToolState::from_fact(&fact(4, "rejected", "owner")).unwrap();
    assert_eq!(rejected.phase, ToolPhase::Rejected);
    assert_eq!(rejected.title(), "bash · rejected · exit 7");
    assert!(!rejected.intent_present);
    assert!(rejected.arguments.is_some());
    assert!(rejected.rejection.is_some());
    assert!(rejected.result.is_none());
}

#[test]
fn semantic_identity_kinds_and_validated_output_references_remain_distinct() {
    let turn = TurnId::new("same").unwrap();
    let message = MessageId::new("same").unwrap();
    assert_ne!(
        BlockIdentity::TurnInput { turn: &turn }.key(),
        BlockIdentity::Message { message: &message }.key()
    );
    assert_ne!(
        BlockIdentity::TurnInput { turn: &turn }.key(),
        BlockIdentity::Terminal { turn: &turn }.key()
    );
    for invalid in [
        "",
        "a",
        "A012345678901234567890123456789012",
        "a01234567890123456789012345678901/",
        "../../private",
    ] {
        assert!(OutputRef::parse(invalid).is_none());
    }
    assert!(OutputRef::parse(&format!("{}-{}", "1".repeat(64), "2".repeat(32))).is_some());
    assert!(OutputRef::parse(&"1".repeat(32)).is_none());
}

#[test]
fn delegation_navigation_requires_exact_intent_and_successful_bounded_result() {
    let intent = |owner, name: &str| {
        let mut body = fact(4, "intent", owner).body().clone();
        if let SessionFactBody::ToolIntent { name: stored, .. } = &mut body {
            *stored = name.into();
        }
        SessionFact::new(4, 1, body).unwrap()
    };
    let result = |conversation: &str, is_error| {
        let mut body = fact(6, "result", "owner").body().clone();
        if let SessionFactBody::ToolResult { result, .. } = &mut body {
            *result =
                ToolResult::new(json!({"conversation": conversation}), vec![], is_error).unwrap();
        }
        SessionFact::new(6, 1, body).unwrap()
    };
    let mut state = ToolState::from_fact(&result("external_exact", false)).unwrap();
    assert_eq!(state.external_conversation(), None);
    assert!(!state.observe(&intent("foreign", "external_agent")));
    assert_eq!(state.external_conversation(), None);
    assert!(state.observe(&intent("owner", "external_agent")));
    assert_eq!(state.external_conversation(), Some("external_exact"));
    assert_eq!(state.phase, ToolPhase::Settled(ToolOutcome::Completed));
    for (id, failed, name) in [
        ("external_exact", true, "external_agent"),
        ("external_exact", false, "bash"),
        ("../../private", false, "external_agent"),
        ("", false, "external_agent"),
        (&"x".repeat(1024 * 1024), false, "external_agent"),
    ] {
        let mut state = ToolState::from_fact(&intent("owner", name)).unwrap();
        state.observe(&result(id, failed));
        assert_eq!(state.external_conversation(), None);
        assert!(state.owned_bytes() < 2048);
    }
}

#[test]
fn created_task_requires_its_successful_result_and_exact_intent_in_either_read_order() {
    let mut body = fact(6, "result", "owner").body().clone();
    let SessionFactBody::ToolResult { result, .. } = &mut body else {
        unreachable!()
    };
    *result = ToolResult::new(json!({
        "status":"created_armed","request_id":"new-task","state":{"reminders":[
            {"id":"older-task","prompt":"Wrong task","interval_ms":null},
            {"id":"new-task","prompt":"\n  Review changes  \nKeep the details in the Session","interval_ms":3_600_000}
        ]}
    }),vec![],false).unwrap();
    let settled = SessionFact::new(6, 1, body.clone()).unwrap();
    let mut intent_body = fact(4, "intent", "owner").body().clone();
    let SessionFactBody::ToolIntent { name, .. } = &mut intent_body else {
        unreachable!()
    };
    *name = "schedule_create".into();
    let intent = SessionFact::new(4, 1, intent_body).unwrap();
    for (first, second) in [(&settled, &intent), (&intent, &settled)] {
        let mut state = ToolState::from_fact(first).unwrap();
        assert!(state.schedule_creation().is_none());
        state.observe(second);
        let created = state.schedule_creation().unwrap();
        assert_eq!(created.id, "new-task");
        assert_eq!(created.title, "Review changes");
        assert_eq!(
            created.recurrence,
            rsi_conversation::ScheduleCadence::Every {
                interval_ms: 3_600_000
            }
        );
    }
    let mut other = ToolState::from_fact(&settled).unwrap();
    other.observe(&fact(4, "intent", "owner"));
    assert!(other.schedule_creation().is_none());
    let SessionFactBody::ToolResult { result, .. } = &mut body else {
        unreachable!()
    };
    result.is_error = true;
    let mut failed = ToolState::from_fact(&intent).unwrap();
    failed.observe(&SessionFact::new(6, 1, body).unwrap());
    assert!(failed.schedule_creation().is_none());
}

#[test]
fn calendar_creation_keeps_the_expression_and_zone_in_the_original_turn() {
    let mut body = fact(6, "result", "owner").body().clone();
    let SessionFactBody::ToolResult { result, .. } = &mut body else {
        unreachable!()
    };
    *result = ToolResult::new(
        json!({
            "status":"created_armed", "request_id":"weekdays", "state":{"reminders":[{
                "id":"weekdays", "prompt":"Daily notes", "recurrence":{
                    "kind":"cron", "expression":"30 9 * * 1-5", "time_zone":"America/New_York"
                }
            }]}
        }),
        vec![],
        false,
    )
    .unwrap();
    let mut intent = fact(4, "intent", "owner").body().clone();
    let SessionFactBody::ToolIntent { name, .. } = &mut intent else {
        unreachable!()
    };
    *name = "schedule_create".into();
    let mut state = ToolState::from_fact(&SessionFact::new(4, 1, intent).unwrap()).unwrap();
    state.observe(&SessionFact::new(6, 1, body).unwrap());
    assert_eq!(
        state.schedule_creation().unwrap().recurrence,
        rsi_conversation::ScheduleCadence::Cron {
            expression: "30 9 * * 1-5".into(),
            time_zone: "America/New_York".into(),
        }
    );
}

#[test]
fn program_origin_survives_suffix_repair_and_is_visible_without_a_model_source() {
    let mut body = fact(4, "intent", "owner").body().clone();
    let origin = rsi_agent_session_protocol::ToolOrigin::Program {
        parent_effect_id: EffectId::new("coordinator").unwrap(),
        ordinal: 7,
    };
    if let SessionFactBody::ToolIntent {
        origin: stored,
        program_role,
        ..
    } = &mut body
    {
        *stored = origin.clone();
        *program_role = rsi_tools_protocol::ToolProgramRole::Callable;
    }
    let intent = SessionFact::new(4, 1, body).unwrap();
    let mut state = ToolState::from_fact(&fact(6, "result", "owner")).unwrap();
    assert!(state.observe(&intent));
    assert_eq!(state.origin, Some(origin));
    assert!(state.title().starts_with("Program · "));
    assert_eq!(
        serde_json::to_value(&state).unwrap()["origin"]["ordinal"],
        7
    );
}

#[test]
fn detached_workflow_card_reports_invocation_return_without_claiming_run_completion() {
    let mut intent = fact(4, "intent", "owner").body().clone();
    if let SessionFactBody::ToolIntent { name, .. } = &mut intent {
        *name = "run_workflow".into();
    }
    let intent = SessionFact::new(4, 1, intent).unwrap();
    let mut result = fact(6, "result", "owner").body().clone();
    if let SessionFactBody::ToolResult { result, .. } = &mut result {
        *result = rsi_tools_protocol::ToolResult::new(
            serde_json::to_value(rsi_agent_session_protocol::WorkflowInvocationResult::<
                serde_json::Value,
            >::running(
                rsi_agent_session_protocol::WorkflowRunLocator {
                    run_id: rsi_agent_session_protocol::ProgramRunId::new("program-fixture")
                        .unwrap(),
                    session_id: rsi_agent_session_protocol::SessionId::new("workflow-session")
                        .unwrap(),
                },
            ))
            .unwrap(),
            vec![],
            false,
        )
        .unwrap();
    }
    let result = SessionFact::new(6, 1, result).unwrap();
    let mut card = ToolState::from_fact(&intent).unwrap();
    card.observe(&result);
    assert_eq!(
        card.title(),
        "run_workflow · invocation returned · detached"
    );
    assert_eq!(
        card.workflow_run.as_ref().unwrap().as_str(),
        "program-fixture"
    );
    let mut suffix = ToolState::from_fact(&result).unwrap();
    assert!(
        suffix.workflow_run.is_none(),
        "a result alone does not identify its Tool"
    );
    suffix.observe(&intent);
    assert_eq!(
        suffix.workflow_run, card.workflow_run,
        "loading the exact intent must repair navigation without reloading the result"
    );
    assert_eq!(suffix.title(), card.title());
    let mut foreign = intent.body().clone();
    if let SessionFactBody::ToolIntent { name, .. } = &mut foreign {
        *name = "foreign_tool".into();
    }
    let foreign = SessionFact::new(4, 1, foreign).unwrap();
    let mut unlinked = result.body().clone();
    if let SessionFactBody::ToolResult { result, .. } = &mut unlinked {
        result.value = serde_json::json!({});
    }
    let unlinked = SessionFact::new(6, 1, unlinked).unwrap();
    let rejected = fact(4, "rejected", "owner");
    for foreign in [&foreign, &rejected] {
        let mut baseline = ToolState::from_fact(foreign).unwrap();
        baseline.observe(&unlinked);
        for result_first in [true, false] {
            let mut observed =
                ToolState::from_fact(if result_first { &result } else { foreign }).unwrap();
            observed.observe(if result_first { foreign } else { &result });
            assert!(observed.workflow_run.is_none());
            assert_eq!(
                observed.owned_bytes(),
                baseline.owned_bytes(),
                "foreign Tool retains no workflow candidate in either load order"
            );
        }
    }
}
