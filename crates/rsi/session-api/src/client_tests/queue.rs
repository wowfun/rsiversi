use super::*;
use rsi_agent_session_protocol::{
    QueueMutation, QueueMutationOutcome, QueueMutationReceipt, QueueMutationRequest,
    QueueOperationId, QueueSlotId,
};

#[tokio::test]
async fn idle_wait_uses_one_session_bound_read_and_preserves_retirement() {
    let (remote, _, handle) = fixture().await;
    remote.reply(&envelope(Value::Null));
    let before = remote.calls.load(Ordering::Acquire);
    handle.wait_idle().await.unwrap();
    {
        let requests = remote.requests.lock().unwrap();
        let (operation, request) = requests.last().unwrap();
        assert_eq!(operation, &Operation::WaitIdle.spec());
        assert_eq!(operation.class, rsi_api_protocol::OperationClass::Data);
        assert_eq!(
            Operation::Cancel.spec().class,
            rsi_api_protocol::OperationClass::Control
        );
        assert!(request["input"].is_null());
    }
    assert_eq!(remote.calls.load(Ordering::Acquire), before + 1);
    remote
        .replies
        .lock()
        .unwrap()
        .push_back(Err(ApiError::ShuttingDown));
    assert!(matches!(
        handle.wait_idle().await,
        Err(SessionError::Api(ApiError::ShuttingDown))
    ));
    assert_eq!(remote.calls.load(Ordering::Acquire), before + 2);
}
fn request() -> QueueMutationRequest {
    QueueMutationRequest {
        operation_id: QueueOperationId::new("edit").unwrap(),
        slot_id: QueueSlotId::new("original").unwrap(),
        expected_message_id: MessageId::new("original").unwrap(),
        mutation: QueueMutation::Replace {
            new_message_id: MessageId::new("successor").unwrap(),
            content: vec![AgentMessageContent::Text {
                text: "complete replacement".into(),
            }],
        },
    }
}
fn receipt() -> QueueMutationReceipt {
    let (request, request_fingerprint) = request().freeze().unwrap().into_parts();
    QueueMutationReceipt {
        operation_id: request.operation_id,
        request_fingerprint,
        slot_id: request.slot_id,
        expected_message_id: request.expected_message_id,
        control_seq: 4,
        outcome: QueueMutationOutcome::Replaced {
            message_id: MessageId::new("successor").unwrap(),
            accepted_control_seq: 3,
        },
    }
}

#[tokio::test]
async fn queue_mutation_rejects_foreign_or_malformed_replies_without_implicit_replay() {
    for change in 0..11 {
        let (remote, _, handle) = fixture().await;
        let mut reply = envelope(serde_json::to_value(receipt()).unwrap());
        match change {
            0 => reply["target"] = json!("foreign"),
            1 => reply["target"] = json!({"session_id":"session"}),
            2 => reply["body"]["operation_id"] = json!("foreign"),
            3 => reply["body"]["request_fingerprint"] = json!("b".repeat(64)),
            4 => reply["body"]["expected_message_id"] = json!("foreign"),
            5 => reply["body"]["slot_id"] = json!("foreign"),
            6 => reply["body"]["outcome"]["message_id"] = json!("foreign"),
            7 => reply["body"]["outcome"] = json!({"result":"withdrawn"}),
            8 => reply["body"]["extra"] = json!(true),
            9 => reply["body"]["control_seq"] = json!(0),
            10 => reply["body"]["outcome"]["accepted_control_seq"] = json!(4),
            _ => unreachable!(),
        }
        remote.reply(&reply);
        let before = remote.calls.load(Ordering::SeqCst);
        assert!(
            matches!(handle.mutate_queue(request().freeze().unwrap()).await,Err(SessionError::QueueOutcomeUnknown {operation_id}) if operation_id.as_str()=="edit"),
            "case {change}"
        );
        assert_eq!(remote.calls.load(Ordering::SeqCst), before + 1);
        remote.reply(&envelope(json!(receipt())));
        assert_eq!(
            handle
                .queue_mutation_status(&request().operation_id)
                .await
                .unwrap(),
            Some(receipt())
        );
    }
}

#[tokio::test]
async fn resume_queue_binds_a_single_control_mutation_to_the_displayed_cut() {
    let (remote, _, handle) = fixture().await;
    let request = rsi_agent_session_protocol::QueueResumeRequest {
        operation_id: QueueOperationId::new("resume").unwrap(),
        expected_control_seq: 8,
    };
    let before = remote.calls.load(Ordering::SeqCst);
    for (expected, actual) in [(8, 9), (8, 11), (9, 10), (8, 0)] {
        remote.reply(&envelope(
            json!({"operation_id":"resume","expected_control_seq":expected,"control_seq":actual}),
        ));
        let result = handle.resume_queue(request.clone()).await;
        if expected == 8 && actual != 0 {
            assert_eq!(result.unwrap().resumed(), actual == 9);
        } else {
            assert!(
                matches!(result, Err(SessionError::QueueOutcomeUnknown{operation_id}) if operation_id==request.operation_id)
            );
        }
    }
    assert_eq!(remote.calls.load(Ordering::SeqCst), before + 4);
    let requests = remote.requests.lock().unwrap();
    let (operation, value) = requests.last().unwrap();
    assert_eq!(operation, &Operation::ResumeQueue.spec());
    assert_eq!(operation.class, rsi_api_protocol::OperationClass::Control);
    assert_eq!(value["input"], json!(request));
}

#[tokio::test]
async fn queue_status_absence_is_read_only_and_success_binds_the_exact_request() {
    let (remote, _, handle) = fixture().await;
    remote.reply(&envelope(Value::Null));
    assert!(
        handle
            .queue_mutation_status(&request().operation_id)
            .await
            .unwrap()
            .is_none()
    );
    remote.reply(&envelope(json!(receipt())));
    assert_eq!(
        handle
            .mutate_queue(request().freeze().unwrap())
            .await
            .unwrap(),
        receipt()
    );
}
