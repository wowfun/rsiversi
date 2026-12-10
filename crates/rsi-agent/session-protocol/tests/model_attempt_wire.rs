use rsi_agent_session_protocol::ModelAttemptLog;
use rsi_ai_protocol::{ContentDelta, ContentStart, FinishReason, LanguageEvent};

#[test]
fn compact_v2_golden_is_shared_with_the_offline_evidence_reader() {
    let expected = ModelAttemptLog::from_events(
        [
            (
                10,
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            ),
            (
                12,
                LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Text("界🦀".into()),
                },
            ),
            (20, LanguageEvent::ContentFinished { index: 0 }),
            (
                22,
                LanguageEvent::Finished {
                    reason: FinishReason::MaxTokens,
                    replay: None,
                },
            ),
        ],
        true,
    )
    .unwrap();
    let golden: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/model-attempt-v2.json")).unwrap();
    assert_eq!(serde_json::to_value(&expected).unwrap(), golden);
    let decoded: ModelAttemptLog = serde_json::from_value(golden).unwrap();
    assert_eq!(decoded, expected);
}

#[test]
fn settled_fact_lengths_match_the_exact_wire_at_decimal_boundaries() {
    use rsi_agent_session_protocol::{
        DomainRequestId, EffectId, ManualCompactionEvent, ModelEventPurpose, SessionFact,
        SessionFactBody, TurnId,
    };

    let attempt: ModelAttemptLog =
        serde_json::from_str(include_str!("fixtures/model-attempt-v2.json")).unwrap();
    let effect_id = EffectId::new("settled").unwrap();
    for body in [
        SessionFactBody::ModelAttemptSettled {
            turn_id: TurnId::new("turn").unwrap(),
            effect_id: effect_id.clone(),
            attempt: attempt.clone(),
            purpose: ModelEventPurpose::Conversation,
        },
        SessionFactBody::ManualCompaction {
            command_id: DomainRequestId::new("compact").unwrap(),
            effect_id,
            event: ManualCompactionEvent::Settled { attempt },
        },
    ] {
        body.validate().unwrap();
        for (seq, timestamp) in [(1, 9), (9, 10), (10, 99), (100, u64::MAX), (u64::MAX, 1)] {
            let fact = SessionFact::new(seq, timestamp, body.clone()).unwrap();
            let wire = serde_json::to_vec(&fact).unwrap();
            assert_eq!(fact.encoded_len(), wire.len());
            assert_eq!(serde_json::from_slice::<SessionFact>(&wire).unwrap(), fact);
        }
    }
}
