use rsi_approval_protocol::{ApprovalOutcome, ApprovalRequest, MAXIMUM_APPROVAL_FIELD_BYTES};
use serde_json::json;

#[test]
fn approval_deserialization_revalidates_request_and_outcome_bounds() {
    let oversized = "x".repeat(MAXIMUM_APPROVAL_FIELD_BYTES + 1);
    assert!(
        serde_json::from_value::<ApprovalRequest>(json!({
            "subject": {
                "session_id": "session-1",
                "turn_id": "turn-1",
                "effect_id": "effect-1"
            },
            "id": oversized,
            "action": "run",
            "reason": "needed"
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<ApprovalOutcome>(json!({
            "decision": "deny",
            "answerer": "",
            "reason": null
        }))
        .is_err()
    );

    for field in ["session_id", "turn_id", "effect_id"] {
        let mut subject = serde_json::Map::from_iter([
            ("session_id".into(), json!("session-1")),
            ("turn_id".into(), json!("turn-1")),
            ("effect_id".into(), json!("effect-1")),
        ]);
        subject.insert(field.into(), json!(oversized));
        assert!(
            serde_json::from_value::<ApprovalRequest>(json!({
                "subject": subject,
                "id": "approval-1",
                "action": "run",
                "reason": "needed"
            }))
            .is_err(),
            "oversized {field} must be rejected at the wire boundary"
        );
    }
}

fn request_with(
    review: rsi_approval_protocol::ApprovalReview,
) -> rsi_approval_protocol::Result<ApprovalRequest> {
    ApprovalRequest::new(
        rsi_approval_protocol::ApprovalSubject::new("session", "turn", "effect")?,
        "call".into(),
        "write".into(),
        "Review the prepared change".into(),
        Some(review),
    )
}

fn review() -> rsi_approval_protocol::ApprovalReview {
    rsi_approval_protocol::ApprovalReview {
        can_remember: false,
        execution: None,
        arguments: json!({}),
        cwd: std::env::temp_dir().display().to_string(),
        sandbox: "workspace-write".into(),
        request_sha256: "a".repeat(64),
    }
}

#[test]
fn prepared_review_rejects_relative_cwd_and_unknown_sandbox_policy() {
    let mut fields = review();
    fields.sandbox = "maybe-confined".into();
    assert!(request_with(fields).is_err());
    let mut fields = review();
    fields.cwd = "relative".into();
    assert!(request_with(fields).is_err());
}

#[test]
fn admission_charges_the_exact_shared_request_at_the_argument_boundary() {
    const LIMIT: usize = 4 * 1024 * 1024;
    let mut fields = review();
    fields.arguments = json!("x".repeat(LIMIT - 2));
    let request = request_with(fields).unwrap();
    let copy = request.clone();
    assert!(std::ptr::eq(
        request.review().unwrap(),
        copy.review().unwrap()
    ));
    let bytes = serde_json::to_vec(&request).unwrap();
    assert!(bytes.len() > LIMIT);
    assert_eq!(copy.encoded_len(), bytes.len());
    let decoded: ApprovalRequest = serde_json::from_slice(&bytes).unwrap();
    assert!(decoded == request, "the complete review must round-trip");
    assert_eq!(decoded.encoded_len(), bytes.len());

    let mut fields = review();
    fields.arguments = json!("x".repeat(LIMIT - 1));
    assert!(request_with(fields).is_err());
    let mut wire = serde_json::to_value(request).unwrap();
    wire["review"]["arguments"] = json!("\\n".repeat(LIMIT / 2));
    assert!(serde_json::from_value::<ApprovalRequest>(wire).is_err());
}
