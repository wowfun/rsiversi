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
}
