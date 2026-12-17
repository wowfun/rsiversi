use rsi_agent_composition_protocol::CommandInput;
use rsi_agent_session_protocol::{
    AgentMessageContent, CommandArguments, CommandRevision, ContributionId, DomainRequestId,
    MessageDelivery, SessionCommandInvocation,
};

#[test]
fn publication_moves_callback_content_and_counts_the_exact_escaped_wire_bytes() {
    let invocation = SessionCommandInvocation {
        command: ContributionId::new("test.input").unwrap(),
        request_id: DomainRequestId::new("test-message").unwrap(),
        expected_revision: CommandRevision::Draft { revision: 0 },
        arguments: CommandArguments::new(serde_json::Value::Null).unwrap(),
    };
    let text = "quote \" and newline\n".repeat(500);
    let original = text.as_ptr();
    let inputs = vec![CommandInput {
        delivery: MessageDelivery::Steer,
        content: vec![AgentMessageContent::Text { text }],
        attribution: None,
    }];
    let mut batch = CommandInput::prepare(&invocation, inputs).unwrap();
    let message = batch.pop().unwrap();
    let encoded = serde_json::to_vec(&message).unwrap().len();
    let retained = message.clone();
    assert!(std::sync::Arc::ptr_eq(&message.message, &retained.message));
    let maximum = (rsi_agent_session_protocol::MAXIMUM_COMMAND_INPUT_BYTES - 1) / (encoded + 1);
    assert!(maximum < rsi_agent_session_protocol::MAXIMUM_COMMAND_INPUTS);
    let output = CommandInput {
        delivery: message.delivery,
        content: message.message.content.clone(),
        attribution: None,
    };
    CommandInput::prepare(&invocation, vec![output.clone(); maximum]).unwrap();
    assert!(CommandInput::prepare(&invocation, vec![output; maximum + 1]).is_err());
    let AgentMessageContent::Text { text } = &message.message.content[0] else {
        panic!("expected callback text");
    };
    assert_eq!(
        text.as_ptr(),
        original,
        "durable command copied the text allocation"
    );
    assert_eq!(message.delivery, MessageDelivery::Steer);
}
#[test]
fn steering_outputs_fit_at_the_actual_wire_limit_and_fail_one_byte_later() {
    use rsi_agent_session_protocol::{
        DomainMutationSource, DomainStateCommit, MAXIMUM_COMMAND_INPUT_BYTES,
    };
    let invocation = SessionCommandInvocation {
        command: ContributionId::new("test.input").unwrap(),
        request_id: DomainRequestId::new("test-message").unwrap(),
        expected_revision: CommandRevision::Durable { control_seq: 1 },
        arguments: CommandArguments::new(serde_json::Value::Null).unwrap(),
    };
    let build = |bytes: usize| {
        (0..4)
            .map(|i| CommandInput {
                delivery: MessageDelivery::Steer,
                content: vec![AgentMessageContent::Text {
                    text: "k".repeat(bytes / 4 + usize::from(i < bytes % 4)),
                }],
                attribution: None,
            })
            .collect::<Vec<_>>()
    };
    let prepare = |bytes| CommandInput::prepare(&invocation, build(bytes));
    let overhead = serde_json::to_vec(&prepare(4).unwrap()).unwrap().len() - 4;
    let maximum = MAXIMUM_COMMAND_INPUT_BYTES - overhead;
    let exact = prepare(maximum).unwrap();
    assert_eq!(
        serde_json::to_vec(&exact).unwrap().len(),
        MAXIMUM_COMMAND_INPUT_BYTES
    );
    assert!(prepare(maximum + 1).is_err());
    let mut held = exact.clone();
    for item in &mut held {
        item.delivery = MessageDelivery::NextStep;
    }
    assert!(
        DomainStateCommit::new_with_command_inputs(
            None,
            DomainMutationSource::Baseline,
            vec![],
            held
        )
        .is_err()
    );
    DomainStateCommit::new_with_command_inputs(
        Some(invocation.request_id.clone()),
        DomainMutationSource::Command { invocation },
        vec![],
        exact,
    )
    .unwrap();
}

#[test]
fn dropping_a_command_owner_preserves_the_publication_phase() {
    use rsi_agent_composition_protocol::{CommandOutcomeEvidence, CommandOutcomeOwner};

    let before = CommandOutcomeOwner::default();
    let view = before.view();
    drop(before);
    assert!(matches!(
        view.evidence().as_deref(),
        Some(CommandOutcomeEvidence::Rejected)
    ));

    let mut publishing = CommandOutcomeOwner::default();
    let view = publishing.view();
    publishing.begin_publication();
    drop(publishing);
    assert!(view.evidence().is_none());

    let mut rejected = CommandOutcomeOwner::default();
    let view = rejected.view();
    rejected.rejected();
    let recorded = view.evidence().unwrap();
    rejected.rejected();
    drop(rejected);
    assert!(std::sync::Arc::ptr_eq(&recorded, &view.evidence().unwrap()));
}
