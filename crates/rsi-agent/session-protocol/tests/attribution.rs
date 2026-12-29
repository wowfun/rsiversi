use rsi_agent_session_protocol::*;
use serde_json::json;

fn input() -> AgentMessage {
    AgentMessage {
        message_id: MessageId::new("native-identity").unwrap(),
        source: AgentMessageSource::Human {
            attribution: Some(MessageAttribution {
                id: "原始 ID:可以重复使用".into(),
                source: json!({"kind":"plugin:followup","meta":[true,4,"值"]}),
            }),
        },
        content: vec![
            AgentMessageContent::Text {
                text: "first".into(),
            },
            AgentMessageContent::Text {
                text: "第二块".into(),
            },
        ],
        options: MessageOptions::default(),
    }
}

#[test]
fn claimed_parts_move_content_and_attribution_without_cloning() {
    let message = input();
    let expected_source = message.claimed_source();
    let content_buffer = message.content.as_ptr();
    let AgentMessageSource::Human {
        attribution: Some(attribution),
    } = &message.source
    else {
        panic!("fixture attribution");
    };
    let id_buffer = attribution.id.as_ptr();
    let (source, content) = message.into_claimed_parts();
    assert_eq!(source, expected_source);
    assert_eq!(content.as_ptr(), content_buffer);
    let InputMessageSource::Human {
        attribution: Some(attribution),
        ..
    } = source
    else {
        panic!("claimed attribution");
    };
    assert_eq!(attribution.id.as_ptr(), id_buffer);
}

#[test]
fn direct_ingress_keeps_native_identity_original_attribution_and_delivery() {
    let message = input();
    message.validate().unwrap();
    assert_eq!(message.source.kind(), AgentMessageSourceKind::Human);
    let source = message.claimed_source();
    let InputMessageSource::Human {
        message_id,
        attribution,
    } = &source
    else {
        panic!("direct ingress must retain its origin");
    };
    assert_eq!(message_id, &message.message_id);
    assert_eq!(attribution.as_ref().unwrap().id, "原始 ID:可以重复使用");
    let fact = SessionFact::new(
        1,
        1,
        SessionFactBody::InputMessageClaimed {
            turn_id: TurnId::new("turn").unwrap(),
            step_id: StepId::new("step").unwrap(),
            source,
            content: message.content.clone(),
        },
    )
    .unwrap();
    assert_eq!(
        serde_json::from_value::<SessionFact>(serde_json::to_value(&fact).unwrap()).unwrap(),
        fact
    );
    for (delivery, target, bound) in [
        (MessageDelivery::NextTurn, MessageTarget::NextTurn, None),
        (MessageDelivery::Steer, MessageTarget::NextTurn, None),
        (
            MessageDelivery::Steer,
            MessageTarget::NextStep,
            Some(TurnId::new("active").unwrap()),
        ),
    ] {
        delivery
            .validate_route(&message, target, bound.as_ref())
            .unwrap();
    }
}

#[test]
fn escaped_attribution_fits_exactly_through_16_kib() {
    let mut attribution = MessageAttribution {
        id: "字\t\u{7}\\".into(),
        source: json!({"quoted\\key":["\u{7}",true,null],"padding":""}),
    };
    let remaining = 16 * 1024 - serde_json::to_vec(&attribution).unwrap().len();
    attribution.source["padding"] = json!("x".repeat(remaining));
    let encoded = serde_json::to_vec(&attribution).unwrap();
    assert_eq!(encoded.len(), 16 * 1024);
    assert_eq!(
        serde_json::from_slice::<MessageAttribution>(&encoded).unwrap(),
        attribution
    );
    attribution.source["padding"] = json!("x".repeat(remaining + 1));
    assert_eq!(
        attribution.validate(),
        Err(SessionError::Invalid(
            "message attribution exceeds 16 KiB".into()
        ))
    );
}

#[test]
fn attribution_is_bounded_on_decode_and_at_each_durable_input_boundary() {
    let message = input();
    for invalid in [
        json!({"id":"", "source":null}),
        json!({"id":"界".repeat(86), "source":null}),
        json!({"id":"nul\0byte", "source":null}),
        json!({"id":"safe", "source":{"data":"x".repeat(16 * 1024)}}),
        json!({"id":"safe", "source":null, "authority":true}),
    ] {
        assert!(serde_json::from_value::<MessageAttribution>(invalid.clone()).is_err());
        let mut wire = serde_json::to_value(&message).unwrap();
        wire["source"]["attribution"] = invalid;
        assert!(serde_json::from_value::<AgentMessage>(wire).is_err());
    }
    let mut invalid = message;
    let AgentMessageSource::Human {
        attribution: Some(attribution),
    } = &mut invalid.source
    else {
        unreachable!()
    };
    attribution.id.clear();
    assert!(invalid.validate().is_err());
    assert!(
        SessionFact::new(
            1,
            1,
            SessionFactBody::InputMessageClaimed {
                turn_id: TurnId::new("turn").unwrap(),
                step_id: StepId::new("step").unwrap(),
                source: invalid.claimed_source(),
                content: invalid.content,
            }
        )
        .is_err()
    );
}
