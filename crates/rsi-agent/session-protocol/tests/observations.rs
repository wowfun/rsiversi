// Process-wide counters require an isolated test binary.
#![cfg(feature = "parity-counters")]

#[test]
fn dedicated_length_passes_count_once_with_and_without_a_finite_limit() {
    use rsi_agent_session_protocol::{bounded_compact_json_len, compact_json_len};
    use rsi_counters::Category::{Budgets, Counting, Serialization};

    rsi_counters::snapshot(true);
    assert_eq!(compact_json_len("树").unwrap(), 5);
    assert_eq!(bounded_compact_json_len("树", 5).unwrap(), 5);
    assert!(bounded_compact_json_len("树", 4).is_err());
    let counts = rsi_counters::snapshot(true);
    assert_eq!(counts[Counting as usize], 3);
    assert_eq!(counts[Serialization as usize], 3);
    assert_eq!(counts[Budgets as usize], 2);
}
