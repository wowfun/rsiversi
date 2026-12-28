use rsi_ai_protocol::{AiError, DispatchStatus, ErrorKind, ErrorPhase};

#[test]
fn context_limit_has_a_stable_provider_neutral_code() {
    assert_eq!(ErrorKind::ContextLimit.code(), "provider.context_limit");
    assert_eq!(
        ErrorKind::from_code("provider.context_limit"),
        Some(ErrorKind::ContextLimit)
    );
    let error = AiError::new(
        ErrorKind::ContextLimit,
        ErrorPhase::Stream,
        DispatchStatus::Dispatched,
        "context limit",
    )
    .expect("error facts");
    let encoded = serde_json::to_value(&error).expect("serialize error");
    assert_eq!(encoded["kind"], "context_limit");
    assert_eq!(
        serde_json::from_value::<AiError>(encoded)
            .expect("deserialize error")
            .kind(),
        ErrorKind::ContextLimit
    );
}

#[test]
fn provider_error_revalidates_during_deserialization() {
    let error = AiError::new(
        ErrorKind::Server,
        ErrorPhase::FirstEvent,
        DispatchStatus::Dispatched,
        "safe",
    )
    .expect("error facts");
    let mut encoded = serde_json::to_value(error).unwrap();
    encoded["status"] = serde_json::json!(42);

    let error = serde_json::from_value::<AiError>(encoded)
        .expect_err("invalid HTTP status must not enter typed error facts");
    assert!(error.to_string().contains("HTTP status"), "{error}");
}

#[test]
fn invalid_optional_metadata_does_not_discard_or_replace_failure_facts() {
    let mut error = AiError::new(
        ErrorKind::Server,
        ErrorPhase::FirstEvent,
        DispatchStatus::Dispatched,
        "safe",
    )
    .expect("error facts");
    error.set_status(503).unwrap();
    error.set_request_id("request").unwrap();
    error.set_provider_code("busy").unwrap();
    let original = error.clone();
    assert!(
        error
            .set_status(42)
            .unwrap_err()
            .to_string()
            .contains("HTTP status")
    );
    assert!(error.set_request_id("invalid id").is_err());
    assert!(error.set_provider_code(&"x".repeat(256)).is_err());
    assert_eq!(error, original);
}
