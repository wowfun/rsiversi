use rsi_agent_session_protocol::{
    ContributionId, ProjectionCursor, ProjectionEntry, ProjectionValue, SessionId,
    SessionProjectionSnapshot,
};
use serde_json::json;

#[test]
fn direct_views_preserve_serialized_content_and_apply_canonical_limits() {
    use rsi_agent_session_protocol::MAXIMUM_PROJECTION_VALUE_BYTES;
    let mut text = "\"".repeat((MAXIMUM_PROJECTION_VALUE_BYTES - 2) / 2);
    let value = ProjectionValue::from_bounded(&text).unwrap();
    assert_eq!(value, ProjectionValue::encode(&text).unwrap());
    assert_eq!(value.value(), &text);
    text.push('x');
    assert!(ProjectionValue::from_bounded(&text).is_err());
    assert!(ProjectionValue::encode(&text).is_err());

    let nested = (0..=rsi_ai_protocol::MAX_JSON_DEPTH)
        .fold(serde_json::Value::Null, |value, _| json!([value]));
    assert!(ProjectionValue::from_bounded(&nested).is_err());
}

#[test]
fn projecting_admitted_state_shares_json_and_applies_the_narrower_limit() {
    use rsi_agent_session_protocol::{DomainStateValue, MAXIMUM_PROJECTION_VALUE_BYTES};
    let mut text = "\\".repeat((MAXIMUM_PROJECTION_VALUE_BYTES - 2) / 2);
    let state = DomainStateValue::new(json!(text)).unwrap();
    let projection = ProjectionValue::try_from(state.clone()).unwrap();
    assert!(std::ptr::eq(state.value(), projection.value()));
    text.push('x');
    let over = DomainStateValue::new(json!(text)).unwrap();
    assert!(ProjectionValue::try_from(over).is_err());
}

#[test]
fn projection_values_are_complete_bounded_and_failures_are_isolated_entries() {
    let entry = ProjectionEntry::value(
        ContributionId::new("fixture.plan").unwrap(),
        ProjectionValue::new(json!({"active":true})).unwrap(),
    );
    let failed = ProjectionEntry::failed(
        ContributionId::new("fixture.failed").unwrap(),
        "codec unavailable",
    )
    .unwrap();
    let snapshot = SessionProjectionSnapshot::new(
        SessionId::new("session").unwrap(),
        "a".repeat(64),
        "b".repeat(64),
        ProjectionCursor::Durable {
            fact_seq: 8,
            control_seq: 5,
        },
        vec![entry.clone(), failed],
    )
    .unwrap();
    let snapshot = snapshot
        .with_generation_rejection(Some("candidate rejected".into()))
        .unwrap();
    assert_eq!(snapshot.generation_rejection(), Some("candidate rejected"));
    assert!(
        snapshot
            .clone()
            .with_generation_rejection(Some("x".repeat(4097)))
            .is_err()
    );
    let snapshot = snapshot.with_generation_rebuilding(true);
    assert!(snapshot.generation_rebuilding());
    for rebuilding in [false, true] {
        for reason in [None, Some("escaped \" Unicode 文".to_owned())] {
            let changed = snapshot
                .clone()
                .with_generation_rebuilding(rebuilding)
                .with_generation_rejection(reason)
                .unwrap();
            assert!(std::ptr::eq(snapshot.entries(), changed.entries()));
            assert_eq!(
                changed.encoded_len().unwrap(),
                serde_json::to_vec(&changed).unwrap().len()
            );
        }
    }
    let wire = serde_json::to_value(&snapshot).unwrap();
    let shared = snapshot.clone();
    assert!(std::ptr::eq(snapshot.entries(), shared.entries()));
    assert_eq!(serde_json::to_value(&shared).unwrap(), wire);
    assert_eq!(
        shared.encoded_len().unwrap(),
        serde_json::to_vec(&shared).unwrap().len()
    );
    assert_eq!(
        serde_json::from_value::<SessionProjectionSnapshot>(wire.clone()).unwrap(),
        snapshot
    );
    assert_eq!(snapshot.entries().len(), 2);
    let mut unknown = wire.clone();
    unknown["unrecognized"] = json!(true);
    assert!(serde_json::from_value::<SessionProjectionSnapshot>(unknown).is_err());
    let mut changed = wire.clone();
    changed["entries"][1] = changed["entries"][0].clone();
    assert!(serde_json::from_value::<SessionProjectionSnapshot>(changed).is_err());
    let mut changed = wire.clone();
    changed["entries"][0]["content"]["value"] = json!("x".repeat(64 * 1024));
    assert!(serde_json::from_value::<SessionProjectionSnapshot>(changed).is_err());
    let mut changed = wire;
    changed["header_sha256"] = json!("not-a-hash");
    assert!(serde_json::from_value::<SessionProjectionSnapshot>(changed).is_err());
    assert!(
        ProjectionEntry::failed(
            ContributionId::new("fixture.bad").unwrap(),
            "x".repeat(4097)
        )
        .is_err()
    );
    assert!(ProjectionEntry::failed(ContributionId::new("fixture.bad").unwrap(), "").is_err());
    assert!(
        SessionProjectionSnapshot::new(
            SessionId::new("session").unwrap(),
            "a".repeat(64),
            "b".repeat(64),
            ProjectionCursor::Draft { revision: 0 },
            vec![entry; 65]
        )
        .is_err()
    );
}

#[test]
fn projection_cursors_track_both_durable_horizons_and_never_return_to_a_draft() {
    let draft = ProjectionCursor::Draft { revision: 3 };
    let durable = ProjectionCursor::Durable {
        fact_seq: 8,
        control_seq: 5,
    };
    assert!(durable.can_follow(draft));
    assert!(!draft.can_follow(durable));
    assert!(!ProjectionCursor::Draft { revision: 2 }.can_follow(draft));
    assert!(
        ProjectionCursor::Durable {
            fact_seq: 8,
            control_seq: 6
        }
        .can_follow(durable)
    );
    assert!(
        ProjectionCursor::Durable {
            fact_seq: 9,
            control_seq: 5
        }
        .can_follow(durable)
    );
    assert!(
        !ProjectionCursor::Durable {
            fact_seq: 9,
            control_seq: 4
        }
        .can_follow(durable)
    );
    assert!(
        !ProjectionCursor::Durable {
            fact_seq: 7,
            control_seq: 6
        }
        .can_follow(durable)
    );
}

#[test]
fn retained_length_matches_the_wire_at_the_value_and_producer_limits() {
    use rsi_agent_session_protocol::{
        AgentPresetId, MAXIMUM_AGENT_IDENTIFIER_BYTES, MAXIMUM_PROJECTION_VALUE_BYTES,
        MAXIMUM_SESSION_PROJECTIONS,
    };
    let value =
        ProjectionValue::new(json!("x".repeat(MAXIMUM_PROJECTION_VALUE_BYTES - 2))).unwrap();
    let width = MAXIMUM_AGENT_IDENTIFIER_BYTES;
    let entries = (0..MAXIMUM_SESSION_PROJECTIONS)
        .map(|n| {
            ProjectionEntry::value(
                ContributionId::new(format!("{n:0width$}")).unwrap(),
                value.clone(),
            )
        })
        .collect();
    for entries in [
        vec![],
        vec![
            ProjectionEntry::value(
                ContributionId::new("one").unwrap(),
                ProjectionValue::new(json!({"中文":[null, 1e-4, "\t\"\n\\"]})).unwrap(),
            ),
            ProjectionEntry::failed(
                ContributionId::new("two:failure").unwrap(),
                "escaped \" \\ 文",
            )
            .unwrap(),
        ],
        entries,
    ] {
        let snapshot = SessionProjectionSnapshot::with_preset(
            SessionId::new("session").unwrap(),
            "a".repeat(64),
            "b".repeat(64),
            Some(AgentPresetId::new("standard").unwrap()),
            false,
            ProjectionCursor::Draft { revision: u64::MAX },
            entries,
        )
        .unwrap();
        for reason in [None, Some("x".to_string())] {
            let changed = snapshot.clone().with_generation_rejection(reason).unwrap();
            let wire = serde_json::to_vec(&changed).unwrap();
            assert_eq!(changed.encoded_len().unwrap(), wire.len());
            assert_eq!(
                serde_json::from_slice::<SessionProjectionSnapshot>(&wire).unwrap(),
                changed
            );
        }
    }
}

#[test]
fn preset_selection_is_only_reported_before_the_first_published_fact() {
    let snapshot = SessionProjectionSnapshot::with_preset(
        SessionId::new("prompt").unwrap(),
        "a".repeat(64),
        "b".repeat(64),
        Some(rsi_agent_session_protocol::AgentPresetId::new("standard").unwrap()),
        true,
        ProjectionCursor::Durable {
            fact_seq: 0,
            control_seq: 1,
        },
        Vec::new(),
    )
    .unwrap();
    let mut wire = serde_json::to_value(&snapshot).unwrap();
    assert_eq!(wire["preset_selectable"], true);
    assert_eq!(
        serde_json::from_value::<SessionProjectionSnapshot>(wire.clone()).unwrap(),
        snapshot
    );
    wire["cursor"]["fact_seq"] = json!(1);
    assert!(serde_json::from_value::<SessionProjectionSnapshot>(wire.clone()).is_err());
    wire.as_object_mut().unwrap().remove("preset_selectable");
    let fixed = serde_json::from_value::<SessionProjectionSnapshot>(wire).unwrap();
    assert!(!fixed.preset_selectable());
    assert!(
        serde_json::to_value(fixed)
            .unwrap()
            .get("preset_selectable")
            .is_none()
    );
}
