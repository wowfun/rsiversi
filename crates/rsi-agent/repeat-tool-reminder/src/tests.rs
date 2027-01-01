use super::*;
use rsi_agent_composition_protocol::{DomainCatalog, DomainError, SettledToolCall};
use rsi_agent_session_protocol::{
    DomainIdentity, DomainSnapshot, DomainStateValue, EffectId, ToolOrigin, ToolRejection, TurnId,
};
use rsi_tools_protocol::{ToolProgramRole, ToolResult, ToolResultIdentity};
use serde_json::{Value, json};

#[derive(Clone, Copy)]
enum Outcome {
    Ok,
    Error,
    Rejected,
}

fn call(name: &str, arguments: Value, outcome: Outcome) -> SettledToolCall {
    let turn_id = TurnId::new("turn").unwrap();
    let effect_id = EffectId::new("effect").unwrap();
    let identity = ToolResultIdentity::new("owner", "invocation", "call", "a".repeat(64)).unwrap();
    let origin = ToolOrigin::Model {
        effect_id: EffectId::new("model").unwrap(),
    };
    let program_role = ToolProgramRole::Unavailable;
    let fact = |seq, body| Arc::new(SessionFact::new(seq, 1, body).unwrap());
    if matches!(outcome, Outcome::Rejected) {
        return SettledToolCall::Rejected(fact(
            1,
            SessionFactBody::ToolRejected {
                turn_id,
                effect_id,
                identity,
                origin,
                program_role,
                arguments: arguments.try_into().unwrap(),
                name: name.into(),
                additional_contexts: vec![],
                rejection: ToolRejection::PolicyDenied {
                    contribution_id: ContributionId::new("fixture.deny").unwrap(),
                    reason: "denied".into(),
                },
            },
        ));
    }
    SettledToolCall::Returned {
        intent: fact(
            1,
            SessionFactBody::ToolIntent {
                turn_id: turn_id.clone(),
                effect_id: effect_id.clone(),
                identity: identity.clone(),
                origin,
                program_role,
                name: name.into(),
                arguments: arguments.try_into().unwrap(),
                approval: None,
                parallel_safe: true,
            },
        ),
        result: fact(
            2,
            SessionFactBody::ToolResult {
                turn_id,
                effect_id,
                identity,
                result: ToolResult::new(json!({}), vec![], matches!(outcome, Outcome::Error))
                    .unwrap()
                    .into(),
                conclusion: None,
            },
        ),
    }
}

#[test]
fn default_thresholds_include_refusals_and_errors_and_stop_after_eight() {
    let config = Arc::new(Config::default());
    let mut observe = Arc::clone(&config).start();
    for n in 1..=12 {
        let call = call(
            "read",
            json!({"path":"src"}),
            [Outcome::Ok, Outcome::Error, Outcome::Rejected][n % 3],
        );
        assert_eq!(observe(&call).is_some(), matches!(n, 3 | 5 | 8));
    }
    let mut fresh = config.start();
    for n in 1..=3 {
        assert_eq!(
            fresh(&call("read", json!({"path":"src"}), Outcome::Ok)).is_some(),
            n == 3
        );
    }
}

#[test]
fn recursive_object_order_and_filtered_calls_are_transparent() {
    let config = Config::parse(
        &json!({"thresholds":[2],"include":["read","ignored","write"],"exclude":["ignored"]}),
    )
    .unwrap();
    let mut observe = Arc::new(config).start();
    let read = || call("read", json!({"a":{"x":1,"y":2},"b":3}), Outcome::Ok);
    assert!(observe(&read()).is_none());
    for name in ["ignored", "outside"] {
        assert!(observe(&call(name, json!({}), Outcome::Error)).is_none());
    }
    assert!(
        observe(&call(
            "read",
            json!({"b":3,"a":{"y":2,"x":1}}),
            Outcome::Rejected
        ))
        .is_some()
    );
    assert!(
        observe(&call(
            "write",
            json!({"a":{"x":1,"y":2},"b":3}),
            Outcome::Ok
        ))
        .is_none()
    );
    assert!(observe(&read()).is_none());
    assert!(observe(&read()).is_some());
}

#[test]
fn changed_arguments_replace_the_only_retained_request() {
    let mut observe = Arc::new(Config::parse(&json!({"thresholds":[2]})).unwrap()).start();
    let mut last = std::sync::Weak::<SessionFact>::new();
    for arg in [
        json!([1, 2]),
        json!([2, 1]),
        json!(1),
        json!(1.0),
        serde_json::from_str("1.00").unwrap(),
        json!(u64::MAX - 1),
        json!(u64::MAX),
        json!("x".repeat(100_000) + "A"),
        json!("x".repeat(100_000) + "B"),
    ] {
        let call = call("read", json!({"key":arg}), Outcome::Ok);
        assert!(observe(&call).is_none());
        assert!(last.upgrade().is_none());
        last = Arc::downgrade(call.request());
    }
    assert!(last.upgrade().is_some());
    drop(observe);
    assert!(last.upgrade().is_none());
}

#[test]
fn persistence_retired_cursors_are_neither_options_nor_live_domain_state() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../tests/fixtures/persistence/repeat_reminder-v1.json"
    ))
    .unwrap();
    let samples = fixture["payload"]["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 2);
    let catalog = DomainCatalog::new([]).unwrap();
    for raw in samples {
        let payload = serde_json::from_str(raw.as_str().unwrap()).unwrap();
        assert!(RepeatToolReminderFactory.prepare(&payload).is_err());
        let snapshot = DomainSnapshot::new(
            DomainIdentity::new(CONTRIBUTION, 1).unwrap(),
            DomainStateValue::new(payload).unwrap(),
        );
        assert!(matches!(
            catalog.validate_complete_states([&snapshot]),
            Err(DomainError::Unsupported(_))
        ));
    }
}

#[test]
fn configuration_rejects_ambiguous_or_unbounded_values() {
    for value in [
        json!({"unknown":true}),
        json!({"thresholds":[]}),
        json!({"thresholds":[1]}),
        json!({"thresholds":[2,2]}),
        json!({"thresholds":[1_000_001]}),
        json!({"thresholds":(2..35).collect::<Vec<_>>()}),
        json!({"include":["a","a"]}),
        json!({"exclude":["has space"]}),
        json!({"include":(0..65).map(|n|format!("tool{n}")).collect::<Vec<_>>()}),
    ] {
        assert!(
            RepeatToolReminderFactory.prepare(&value).is_err(),
            "{value}"
        );
    }
    assert!(
        RepeatToolReminderFactory
            .prepare(&ConfigValue::Null)
            .is_ok()
    );
    assert!(
        RepeatToolReminderFactory
            .prepare(&json!({"thresholds":[1_000_000,2],"include":[]}))
            .is_ok()
    );
}
