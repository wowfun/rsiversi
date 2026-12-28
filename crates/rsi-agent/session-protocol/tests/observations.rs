// Process-wide counters require an isolated test binary.
#![cfg(feature = "parity-counters")]

#[test]
fn length_passes_and_domain_admission_count_attempted_operations_only() {
    use rsi_agent_session_protocol::{
        CommandArguments, DomainStateValue, MAXIMUM_DOMAIN_STATE_BYTES,
        MAXIMUM_PROJECTION_VALUE_BYTES, ProjectionValue, bounded_compact_json_len,
        compact_json_len,
    };
    use rsi_counters::Category::{Budgets, Counting, Serialization, Verification};

    rsi_counters::snapshot(true);
    assert_eq!(compact_json_len("树").unwrap(), 5);
    assert_eq!(bounded_compact_json_len("树", 5).unwrap(), 5);
    assert!(bounded_compact_json_len("树", 4).is_err());
    let counts = rsi_counters::snapshot(true);
    assert_eq!(counts[Counting as usize], 3);
    assert_eq!(counts[Serialization as usize], 3);
    assert_eq!(counts[Budgets as usize], 2);

    // A bounded typed write and its JSON parse. Validation measures the parsed value.
    let value = DomainStateValue::encode("树").unwrap();
    assert_eq!(value.encoded_len(), 5);
    let counts = rsi_counters::snapshot(true);
    assert_eq!(counts[Serialization as usize], 2);
    assert_eq!(counts[Verification as usize], 1);
    assert_eq!(counts[Counting as usize], 1);
    assert_eq!(counts[Budgets as usize], 3);

    assert!(DomainStateValue::encode(&"x".repeat(MAXIMUM_DOMAIN_STATE_BYTES)).is_err());
    let counts = rsi_counters::snapshot(true);
    assert_eq!(counts[Serialization as usize], 1);
    assert_eq!(counts[Verification as usize], 0);
    assert_eq!(counts[Counting as usize], 0);
    assert_eq!(counts[Budgets as usize], 1);

    let value = ProjectionValue::from_bounded("树").unwrap();
    assert_eq!(value.value(), "树");
    let counts = rsi_counters::snapshot(true);
    assert_eq!(counts[Serialization as usize], 1);
    assert_eq!(counts[Verification as usize], 1);
    assert_eq!(counts[Counting as usize], 1);
    assert_eq!(counts[Budgets as usize], 3);

    // A prebuilt value applies structure, domain size and projection size limits.
    let value = serde_json::Value::String("x".repeat(MAXIMUM_PROJECTION_VALUE_BYTES));
    assert!(ProjectionValue::new(value).is_err());
    let counts = rsi_counters::snapshot(true);
    assert_eq!(counts[Serialization as usize], 0);
    assert_eq!(counts[Verification as usize], 1);
    assert_eq!(counts[Counting as usize], 1);
    assert_eq!(counts[Budgets as usize], 3);

    CommandArguments::new(serde_json::json!({"key":"树"})).unwrap();
    let counts = rsi_counters::snapshot(true);
    assert_eq!(counts[Serialization as usize], 0);
    assert_eq!(counts[Verification as usize], 1);
    assert_eq!(counts[Counting as usize], 1);
    assert_eq!(counts[Budgets as usize], 2);

    indexed_facts_reuse_the_admitted_length();
    model_prefix_reuses_complete_run_lengths();
    one_hundred_thousand_character_reply_keeps_usage_without_a_second_length_scan();
}

fn indexed_facts_reuse_the_admitted_length() {
    use rsi_agent_session_protocol::{ImportedReply, SessionFact, SessionFactBody};
    let original = SessionFact::new(
        1,
        2,
        SessionFactBody::ImportedExchange {
            title: None,
            asked_at_ms: 1,
            question: "Hi".to_owned(),
            reply: ImportedReply::Missing {},
        },
    )
    .unwrap();
    let length = original.indexed_length();
    rsi_counters::snapshot(true);
    let restored = SessionFact::from_durable_parts(1, 2, original.body().clone(), length).unwrap();
    assert_eq!(restored, original);
    let counts = rsi_counters::snapshot(true);
    assert_eq!(counts[rsi_counters::Category::Budgets as usize], 0);
}

fn one_hundred_thousand_character_reply_keeps_usage_without_a_second_length_scan() {
    use rsi_agent_session_protocol::{ModelAttemptBuilder, ModelAttemptLog};
    use rsi_ai_protocol::{ContentDelta, ContentStart, FinishReason, LanguageEvent, TokenUsage};
    use rsi_counters::Category::{Budgets, Counting, Verification};

    let mut builder = ModelAttemptBuilder::new();
    builder
        .push(
            0,
            LanguageEvent::ContentStarted {
                index: 0,
                content: ContentStart::Text,
            },
        )
        .unwrap();
    let fragment = "ab\n\\".repeat(100);
    for timestamp in 1..=250 {
        builder
            .push(
                timestamp,
                LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Text(fragment.clone()),
                },
            )
            .unwrap();
    }
    builder
        .push(251, LanguageEvent::ContentFinished { index: 0 })
        .unwrap();
    let usage = TokenUsage::new(32, 25_000, Some(16), Some(8), Some(50)).unwrap();
    builder.push(252, LanguageEvent::Usage { usage }).unwrap();
    builder
        .push(
            253,
            LanguageEvent::Finished {
                reason: FinishReason::Stop,
                replay: None,
            },
        )
        .unwrap();
    let attempt = builder.finish(true).unwrap();
    let bytes = serde_json::to_vec(&attempt).unwrap();

    rsi_counters::snapshot(true);
    let restored: ModelAttemptLog = serde_json::from_slice(&bytes).unwrap();
    let counts = rsi_counters::snapshot(true);
    assert_eq!(restored.usage(), Some(usage));
    assert!(restored.eq(&attempt), "restored model attempt changed");
    assert_eq!(
        (
            counts[Verification as usize],
            counts[Counting as usize],
            counts[Budgets as usize]
        ),
        (1, 0, 1)
    );
}

fn model_prefix_reuses_complete_run_lengths() {
    use rsi_agent_session_protocol::ModelAttemptBuilder;
    use rsi_ai_protocol::{ContentDelta, ContentStart, LanguageEvent};
    use rsi_counters::Category::{Budgets, Counting, Serialization};

    let mut builder = ModelAttemptBuilder::new();
    builder
        .push(
            0,
            LanguageEvent::ContentStarted {
                index: 0,
                content: ContentStart::Text,
            },
        )
        .unwrap();
    for delta in ["a", "树"] {
        builder
            .push(
                0,
                LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Text(delta.into()),
                },
            )
            .unwrap();
    }
    let prefix = builder.prefix();
    let counts = rsi_counters::snapshot(true);
    assert_eq!(counts[Serialization as usize], 0);
    assert_eq!(counts[Counting as usize], 3);
    // One stream capacity per input, then byte and fragment caps per delta.
    assert_eq!(counts[Budgets as usize], 7);

    assert_eq!(prefix.live_pages_after(0)[0].len(), 2);
    let counts = rsi_counters::snapshot(true);
    assert_eq!(counts[Counting as usize], 0);
    // Two whole-record fit decisions and one page continuation.
    assert_eq!(counts[Budgets as usize], 3);

    assert_eq!(prefix.live_pages_after(2)[0].len(), 1);
    let counts = rsi_counters::snapshot(true);
    assert_eq!(counts[Counting as usize], 1);
    assert_eq!(counts[Budgets as usize], 1);
}
