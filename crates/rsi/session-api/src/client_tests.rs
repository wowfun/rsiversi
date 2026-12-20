#[path = "client_tests/queue.rs"]
mod queue;
use super::*;

#[path = "client_tests/commands.rs"]
mod commands;

#[path = "client_tests/draft.rs"]
mod draft;
#[path = "client_tests/export.rs"]
mod export;
#[path = "client_tests/jobs.rs"]
mod jobs;
#[path = "client_tests/models.rs"]
mod models;
#[path = "client_tests/projections.rs"]
mod projections;
#[path = "client_tests/resources.rs"]
mod resources;

#[tokio::test]
async fn schedule_history_rejects_oversized_or_impossible_confirmations() {
    use rsi_session_protocol::ScheduledTaskId;
    let remote = Remote::new();
    let delivery = json!({"message_id":"fresh", "occurrence_ms":1, "delivered_ms":2,
        "available_ms":60002,"target_session_id":"target","lifetime_round":1});
    remote.reply(&json!({"deliveries":vec![&delivery;21]}));
    let mut invalid = delivery.clone();
    invalid["lifetime_round"] = json!(101);
    remote.reply(&json!({"deliveries":[invalid]}));
    remote.reply(&json!({"deliveries":[delivery]}));
    let client = SessionClient::new(remote);
    let task = ScheduledTaskId {
        session_id: SessionId::new("source").unwrap(),
        id: rsi_agent_session_protocol::DomainRequestId::new("one").unwrap(),
    };
    for _ in 0..2 {
        assert!(client.scheduled_task_history(task.clone()).await.is_err());
    }
    assert_eq!(
        client
            .scheduled_task_history(task)
            .await
            .unwrap()
            .deliveries
            .len(),
        1
    );
}

#[tokio::test]
async fn schedule_catalog_rejects_unseen_pages_and_incomplete_streams() {
    let remote = Remote::new();
    remote.stream(&[
        json!({"kind":"complete","pages":0}),
        json!({"kind":"complete","pages":2}),
    ]);
    let client = SessionClient::new(remote.clone());
    let mut stream = client.observe_scheduled_tasks().await.unwrap();
    assert!(matches!(
        stream.next().await.unwrap().unwrap(),
        rsi_session_protocol::ScheduleCatalogUpdate::Complete { pages: 0 }
    ));
    assert!(stream.next().await.unwrap().is_err());
    remote.stream(&[]);
    assert!(
        client
            .observe_scheduled_tasks()
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .is_err()
    );
}
use futures_util::{StreamExt as _, stream};
use rsi_agent_session_protocol::{
    AgentControlRecord, AgentControlRecordBody, AgentMessageContent, AgentMessageSource,
    AgentPresetId, FrozenAgentSettings, MessageDelivery, MessageOptions, SessionFact,
    SessionFactBody, TurnId,
};
use rsi_agent_turn_protocol::{MessageState, SessionObservation};
use rsi_api_protocol::{
    ApiMessage, ApiOutput, ApiStream, ByteBudget, ConnectionDescription, EndpointId, HostEpoch,
    OperationClass, OperationSpec, RetainedBytes,
};
use rsi_session_protocol::SessionInput;
use rsi_session_protocol::SessionSummary;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

#[derive(Debug)]
struct Remote {
    description: ConnectionDescription,
    operations: Vec<OperationSpec>,
    input: ByteBudget,
    output: ByteBudget,
    replies: Mutex<VecDeque<rsi_api_protocol::Result<ApiOutput>>>,
    calls: AtomicUsize,
    requests: Mutex<Vec<(OperationSpec, Value)>>,
    gates: Mutex<VecDeque<Arc<Gate>>>,
}

fn stream_frames(remote: &Remote, frames: Vec<(Value, Vec<u8>)>) {
    let messages = frames
        .into_iter()
        .map(|(header, bytes)| {
            let mut item = remote.message(&header);
            item.binary = (!bytes.is_empty()).then(|| remote.output.copy(&bytes).unwrap());
            Ok(item)
        })
        .collect::<Vec<_>>();
    remote
        .replies
        .lock()
        .unwrap()
        .push_back(Ok(ApiOutput::Stream(ApiStream::new(stream::iter(
            messages,
        )))));
}

#[derive(Debug)]
struct Gate {
    entered: tokio::sync::Semaphore,
    release: tokio::sync::Semaphore,
}
impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            entered: tokio::sync::Semaphore::new(0),
            release: tokio::sync::Semaphore::new(0),
        })
    }
}
impl Remote {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            description: ConnectionDescription {
                wire_version: rsi_api_protocol::API_WIRE_VERSION,
                endpoint_id: EndpointId::from_bytes([1; 16]),
                host_epoch: HostEpoch::from_bytes([2; 16]),
            },
            operations: Operation::ALL.map(Operation::spec).into(),
            input: ByteBudget::default(),
            output: ByteBudget::default(),
            replies: Mutex::default(),
            calls: AtomicUsize::new(0),
            requests: Mutex::default(),
            gates: Mutex::default(),
        })
    }
    fn message(&self, value: &impl Serialize) -> ApiMessage {
        ApiMessage {
            json: self.output.encode(value, self.output.limit()).unwrap(),
            binary: None,
        }
    }
    fn reply(&self, value: &impl Serialize) {
        self.replies
            .lock()
            .unwrap()
            .push_back(Ok(ApiOutput::Reply(self.message(value))));
    }
    fn domain(&self, value: &impl Serialize) {
        self.replies.lock().unwrap().push_back(Err(ApiError::Domain(
            self.output.encode(value, 16 * 1024).unwrap(),
        )));
    }
    fn stream(&self, values: &[Value]) {
        self.replies
            .lock()
            .unwrap()
            .push_back(Ok(ApiOutput::Stream(ApiStream::new(stream::iter(
                values
                    .iter()
                    .map(|value| Ok(self.message(value)))
                    .collect::<Vec<_>>(),
            )))));
    }
}
#[async_trait]
impl ApiClient for Remote {
    fn description(&self) -> &ConnectionDescription {
        &self.description
    }
    async fn operations(&self) -> rsi_api_protocol::Result<rsi_api_protocol::OperationCatalog> {
        rsi_api_protocol::OperationCatalog::new(self.operations.clone())
    }
    fn input_budget(&self, _: OperationClass) -> ByteBudget {
        self.input.clone()
    }
    async fn call(
        &self,
        operation: &OperationSpec,
        input: RetainedBytes,
    ) -> rsi_api_protocol::Result<ApiOutput> {
        assert!(self.operations.contains(operation));
        self.calls.fetch_add(1, Ordering::AcqRel);
        self.requests.lock().unwrap().push((
            operation.clone(),
            if operation == &Operation::TerminalInput.spec() {
                serde_json::to_value(crate::terminal_input::decode(input.as_bytes()).unwrap())
                    .unwrap()
            } else {
                serde_json::from_slice(input.as_bytes()).unwrap()
            },
        ));
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("one scripted response per explicit request");
        let gate = self.gates.lock().unwrap().pop_front();
        if let Some(gate) = gate {
            gate.entered.add_permits(1);
            gate.release.acquire().await.unwrap().forget();
        }
        reply
    }
}
fn header() -> SessionHeader {
    SessionHeader::new_local(
        SessionId::new("session").unwrap(),
        1,
        "/workspace",
        AgentPresetId::new("standard").unwrap(),
        FrozenAgentSettings::new(
            "settings",
            "prompt",
            rsi_ai_protocol::ModelRef::new("fixture", "model").unwrap(),
            rsi_sandbox::SandboxMode::ReadOnly,
            false,
        )
        .unwrap(),
    )
    .unwrap()
}
async fn fixture() -> (Arc<Remote>, SessionClient, Arc<dyn SessionHandle>) {
    let remote = Remote::new();
    let client = SessionClient::new(remote.clone());
    remote.reply(&header());
    let handle = client.attach(header().session_id()).await.unwrap();
    (remote, client, handle)
}

#[tokio::test]
async fn recorded_tool_is_a_single_attached_read() {
    let (remote, _, handle) = fixture().await;
    let request = serde_json::from_value(json!({
        "intent":{"seq":"3","field":{"kind":"tool_arguments"}},
        "result":{"seq":"5","field":{"kind":"tool_value"}}
    }))
    .unwrap();
    remote.reply(&envelope(json!({
        "contract":{"kind":"opaque"},
        "raw":{"text":"42","start":0,"end":2,"more":false}
    })));
    let result = handle.recorded_tool(request).await.unwrap();
    assert_eq!(result.raw.text, "42");
    assert_eq!(remote.calls.load(Ordering::SeqCst), 2); // attach and one finite read
}

#[tokio::test]
async fn repeated_header_reads_share_the_attached_snapshot() {
    let (remote, _, handle) = fixture().await;
    let first = handle.header().await.unwrap();
    let second = handle.header().await.unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(remote.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn summary_reads_keep_one_cut_and_reject_foreign_or_inconsistent_metadata() {
    let remote = Remote::new();
    let client = SessionClient::new(remote.clone());
    let expected = SessionSummary {
        prompt_title: Some("First prompt".into()),
        working_directory: None,
        header: header(),
        last_activity_ms: 2,
        durable_fact_seq: 7,
        durable_control_seq: 9,
    };
    let id = expected.header.session_id();
    remote.reply(&expected);
    assert_eq!(client.read_summary(id).await.unwrap(), expected);
    assert_eq!(remote.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        remote.requests.lock().unwrap()[0].0,
        Operation::ReadSummary.spec()
    );
    let mut stale = expected.clone();
    stale.last_activity_ms = 0;
    remote.reply(&stale);
    assert!(client.read_summary(id).await.is_err());
    remote.reply(&expected);
    assert!(
        client
            .read_summary(&SessionId::new("foreign").unwrap())
            .await
            .is_err()
    );
    assert_eq!(remote.calls.load(Ordering::SeqCst), 3);
    assert_eq!(remote.output.used(), 0);
}
fn envelope(body: Value) -> Value {
    let mut reply = json!({"target":"session"});
    reply["body"] = body;
    reply
}
fn submit() -> SubmitInput {
    SubmitInput {
        origin: rsi_session_protocol::SubmissionOrigin::User,
        attribution: None,
        reasoning_effort: None,
        delivery: MessageDelivery::NextTurn,
        message_id: MessageId::new("message").unwrap(),
        content: vec![SessionInput::Text {
            text: "hello".into(),
        }]
        .try_into()
        .unwrap(),
        model: None,
        sandbox: None,
    }
}
fn receipt() -> MessageReceipt {
    MessageReceipt {
        session_id: SessionId::new("session").unwrap(),
        message_id: MessageId::new("message").unwrap(),
        accepted_control_seq: 1,
        observed_fact_seq: 0,
        state: MessageState::Pending,
    }
}
fn fact(seq: u64) -> SessionFact {
    SessionFact::new(
        seq,
        1,
        SessionFactBody::CancelRequested {
            turn_id: TurnId::new("turn").unwrap(),
            reason: None,
        },
    )
    .unwrap()
}
fn observed_fact(seq: u64, durable: u64) -> Value {
    envelope(json!({"kind":"fact","fact":fact(seq),"durable_fact_seq":durable}))
}

#[tokio::test]
async fn surface_keeps_history_after_a_source_failure_and_checks_the_selected_view() {
    use rsi_session_protocol::{SurfaceSource, SurfaceUpdate, SurfaceView};
    let (remote, _, handle) = fixture().await;
    let cursor = ObservationCursor {
        fact_seq: 1,
        control_seq: 0,
    };
    let view = SurfaceView::published(cursor);
    let mut history = observed_fact(2, 7);
    history["source"] = json!("history");
    let mut stopped = envelope(json!({"kind":"backend"}));
    stopped["source"] = json!("model");
    stopped["stopped"] = json!(true);
    let mut interactions = envelope(json!({"approvals":[],"questions":[]}));
    interactions["source"] = json!("interactions");
    remote.stream(&[stopped.clone(), history.clone(), interactions, stopped]);
    let mut stream = handle.clone().observe_surface(view).await.unwrap();
    assert!(matches!(
        stream.next().await.unwrap().unwrap(),
        SurfaceUpdate::Stopped(SurfaceSource::Model, SessionError::Backend(_))
    ));
    assert!(matches!(stream.next().await.unwrap().unwrap(),
        SurfaceUpdate::History(SessionObservation::Fact { fact, .. }) if fact.seq() == 2));
    assert!(matches!(
        stream.next().await.unwrap().unwrap(),
        SurfaceUpdate::Interactions(_)
    ));
    assert!(stream.next().await.unwrap().is_err());
    drop(stream);
    assert_eq!(
        remote.requests.lock().unwrap().last().unwrap().0,
        Operation::SurfaceObserve.spec()
    );
    remote.stream(&[history.clone()]);
    let mut draft = handle
        .clone()
        .observe_surface(SurfaceView::draft())
        .await
        .unwrap();
    assert!(draft.next().await.unwrap().is_err());
    history["target"] = json!("foreign");
    remote.stream(&[history]);
    let mut foreign = handle.observe_surface(view).await.unwrap();
    assert!(foreign.next().await.unwrap().is_err());
}

#[tokio::test]
async fn subscription_handlers_admit_actual_delivery_bytes() {
    use rsi_api_protocol::{ApiContext, ApiHandler as _, ApiResponseCapacity, CallOrigin};
    for operation in [
        Operation::Observe,
        Operation::Interactions,
        Operation::SurfaceObserve,
        Operation::Projections,
    ] {
        let remote = Remote::new();
        let client = SessionClient::new(remote.clone());
        remote.reply(&header());
        let mut body = if matches!(operation, Operation::Observe | Operation::SurfaceObserve) {
            observed_fact(1, 1)
        } else if operation == Operation::Projections {
            envelope(projections::snapshot(
                rsi_agent_session_protocol::ProjectionCursor::Draft { revision: 0 },
            ))
        } else {
            envelope(json!({"approvals":[],"questions":[]}))
        };
        let mut second = if matches!(operation, Operation::Observe | Operation::SurfaceObserve) {
            observed_fact(2, 2)
        } else {
            body.clone()
        };
        if operation == Operation::SurfaceObserve {
            body["source"] = json!("history");
            second["source"] = json!("history");
        }
        remote.stream(&[body, second]);
        let input = envelope(if operation == Operation::SurfaceObserve {
            json!(rsi_session_protocol::SurfaceView::published(
                ObservationCursor::default()
            ))
        } else if operation == Operation::Observe {
            serde_json::to_value(ObservationCursor::default()).unwrap()
        } else {
            Value::Null
        });
        let input = json!({"target":input["target"],"input":input["body"]});
        let budget = ByteBudget::new(64 * 1024 * 1024).unwrap();
        let held_bytes = budget.limit() - 1_024;
        assert!(operation.spec().maximum_response_bytes > 1_024);
        let held = budget.reserve(held_bytes).unwrap();
        let handler = crate::server_stream::Handler {
            service: Arc::new(LocalIngress(Arc::new(client))),
            operation,
        };
        let output = handler
            .invoke(
                ApiContext {
                    credential_id: None,
                    origin: CallOrigin::Local,
                    retiring: tokio_util::sync::CancellationToken::new(),
                },
                remote.input.encode(&input, 16 * 1024).unwrap(),
                ApiResponseCapacity::Subscription {
                    budget: budget.clone(),
                    maximum: operation.spec().maximum_response_bytes,
                },
            )
            .await
            .unwrap();
        let ApiOutput::Stream(mut source) = output else {
            panic!("subscription")
        };
        assert_eq!(budget.used(), held_bytes, "idle source reserves no output");
        let item = source.next().await.unwrap().unwrap();
        assert!(item.json.len() < 1_024);
        assert!(item.json.allocation_weight() >= item.json.len());
        assert_eq!(budget.used(), held_bytes + item.json.allocation_weight());
        let clone = item.json.clone();
        drop(item);
        assert_eq!(budget.used(), held_bytes + clone.allocation_weight());
        drop(clone);
        let occupied = budget.reserve(budget.limit() - budget.used() - 1).unwrap();
        assert!(
            matches!(source.next().await.unwrap(), Err(ApiError::Capacity)),
            "actual encoded bytes must still be admitted"
        );
        drop(source);
        drop(occupied);
        drop(held);
        assert_eq!(budget.used(), 0);
    }
}

#[tokio::test]
async fn opened_observation_preserves_api_and_domain_failures() {
    let (remote, _, handle) = fixture().await;
    for (error, expected) in [
        (ApiError::Capacity, SessionError::Api(ApiError::Capacity)),
        (
            ApiError::ShuttingDown,
            SessionError::Api(ApiError::ShuttingDown),
        ),
        (
            ApiError::Domain(
                remote
                    .output
                    .encode(&json!({"code":"capacity"}), 1_024)
                    .unwrap(),
            ),
            SessionError::Capacity,
        ),
        (
            ApiError::Domain(
                remote
                    .output
                    .encode(&json!({"code":"shutting_down"}), 1_024)
                    .unwrap(),
            ),
            SessionError::ShuttingDown,
        ),
    ] {
        remote
            .replies
            .lock()
            .unwrap()
            .push_back(Ok(ApiOutput::Stream(ApiStream::new(stream::iter([Err(
                error,
            )])))));
        let mut source = handle.observe(ObservationCursor::default()).await.unwrap();
        assert_eq!(source.next().await.unwrap().unwrap_err(), expected);
        drop(source);
    }
    assert_eq!(remote.output.used(), 0);
}

#[tokio::test]
async fn submit_never_replays_and_preserves_caller_identity_when_reply_is_untrustworthy() {
    for change in 0..7 {
        let (remote, _, handle) = fixture().await;
        let mut reply = envelope(serde_json::to_value(receipt()).unwrap());
        match change {
            0 => reply["target"] = json!("foreign"),
            1 => reply["target"] = json!({"session_id":"session"}),
            2 => reply["body"]["message_id"] = json!("foreign"),
            3 => reply["body"]["accepted_control_seq"] = json!(0),
            4 => reply["body"]["extra"] = json!(true),
            5 => reply["body"]["state"]["extra"] = json!(true),
            6 => reply["extra"] = json!(true),
            _ => unreachable!(),
        }
        remote.reply(&reply);
        assert!(
            matches!(handle.submit(submit()).await, Err(SessionError::MessageOutcomeUnknown { session, message }) if session == "session" && message == "message"),
            "case {change}"
        );
        assert_eq!(remote.calls.load(Ordering::Acquire), 2);
        assert_eq!(remote.input.used() + remote.output.used(), 0);
    }
    let (remote, _, handle) = fixture().await;
    remote.domain(&json!({"code":"message_conflict","session":"foreign","message":"foreign"}));
    assert!(
        matches!(handle.submit(submit()).await, Err(SessionError::MessageOutcomeUnknown { session, message }) if session == "session" && message == "message")
    );
    remote
        .replies
        .lock()
        .unwrap()
        .push_back(Err(ApiError::OutcomeUnknown));
    assert!(matches!(
        handle.submit(submit()).await,
        Err(SessionError::MessageOutcomeUnknown { .. })
    ));
    assert_eq!(remote.calls.load(Ordering::Acquire), 3);
}

#[tokio::test]
async fn conversation_reads_preserve_the_owner_window_and_queue() {
    let (remote, _, handle) = fixture().await;
    let page = json!({
        "is_root":true, "durable_seq":17, "durable_control_seq":4,
        "before_seq":18, "next_before_seq":16, "entries":[], "running":true,
        "inbox_paused":true, "pending":[{"slot_id":"slot", "slot_seq":1,
            "message_id":"queued", "accepted_control_seq":3}]
    });
    remote.reply(&envelope(page.clone()));
    let received = handle.conversation_history_before(None, 2).await.unwrap();
    assert_eq!(serde_json::to_value(&*received).unwrap(), page);
    let requests = remote.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].0, Operation::ConversationHistory.spec());
    assert_eq!(
        requests[1].1,
        json!({"target":"session","input":{"before":null,"limit":2}})
    );
}

#[tokio::test]
async fn conversation_reads_bind_the_requested_scan_even_when_every_row_is_filtered() {
    let (remote, _, handle) = fixture().await;
    let page = json!({
        "is_root":true, "durable_seq":25, "durable_control_seq":3,
        "before_seq":7, "next_before_seq":4, "entries":[], "running":false
    });
    remote.reply(&envelope(page.clone()));
    let received = handle
        .conversation_history_before(Some(7), 3)
        .await
        .unwrap();
    assert_eq!(received.next_before_seq, Some(4));
    for (key, value) in [
        ("before_seq", 6),
        ("durable_seq", 5),
        ("next_before_seq", 7),
        ("next_before_seq", 3),
        ("next_before_seq", 1),
    ] {
        let mut invalid = page.clone();
        invalid[key] = json!(value);
        remote.reply(&envelope(invalid));
        assert!(matches!(
            handle.conversation_history_before(Some(7), 3).await,
            Err(SessionError::Api(ApiError::Invalid(_)))
        ));
    }
    assert_eq!(remote.input.used() + remote.output.used(), 0);
}

#[tokio::test]
async fn finite_reads_reject_foreign_cursors_discontinuous_history_and_wrong_error_classes() {
    let (remote, _, handle) = fixture().await;
    let message = AgentMessage {
        message_id: MessageId::new("message").unwrap(),
        source: AgentMessageSource::Human { attribution: None },
        content: vec![AgentMessageContent::Text {
            text: "hello".into(),
        }],
        options: MessageOptions::default(),
    };
    remote.reply(&envelope(
        json!({"message":message,"accepted_control_seq":2}),
    ));
    assert!(matches!(
        handle.read_message(&message.message_id, 1).await,
        Err(SessionError::Api(ApiError::Invalid(_)))
    ));
    remote.reply(&envelope(
        json!({"before_seq":6,"durable_control_seq":3,"durable_seq":5,"has_more":true,"facts":[fact(3),fact(5)]}),
    ));
    assert!(matches!(
        handle.history_before(Some(6), 3).await,
        Err(SessionError::Api(ApiError::Invalid(_)))
    ));
    remote.domain(&json!({"code":"message_conflict","session":"session","message":"message"}));
    assert!(matches!(
        handle.message_status(&message.message_id).await,
        Err(SessionError::Api(ApiError::Invalid(_)))
    ));
    remote.reply(&envelope(json!({"accepted":true,"already_terminal":true})));
    assert!(matches!(
        handle
            .cancel(CancelTarget::Turn(TurnId::new("turn").unwrap()), None)
            .await,
        Err(SessionError::Api(ApiError::OutcomeUnknown))
    ));
    assert_eq!(remote.input.used() + remote.output.used(), 0);
}

#[tokio::test]
async fn observation_checks_each_cursor_and_retains_decoded_payload_after_wire_release() {
    let (remote, client, handle) = fixture().await;
    let control = AgentControlRecord::new(
        1,
        1,
        AgentControlRecordBody::MessagePromoted {
            message_id: MessageId::new("message").unwrap(),
        },
    )
    .unwrap();
    remote.stream(&[
        observed_fact(1, 4),
        envelope(
            json!({"kind":"control","record":control,"fact_cursor":2,"durable_control_seq":1}),
        ),
        observed_fact(2, 3),
    ]);
    let mut stream = handle.observe(ObservationCursor::default()).await.unwrap();
    let first = stream.next().await.unwrap().unwrap();
    let SessionObservation::Fact { fact: held, .. } = first else {
        panic!("Fact")
    };
    let held_clone = held.clone();
    assert_eq!(
        client.state.observations.retained_bytes(),
        held.encoded_len()
    );
    assert!(matches!(
        stream.next().await.unwrap().unwrap(),
        SessionObservation::Control { fact_cursor: 2, .. }
    ));
    assert!(matches!(
        stream.next().await.unwrap(),
        Err(SessionError::Api(ApiError::Invalid(_)))
    ));
    drop(stream);
    assert_eq!(remote.output.used(), 0);
    drop(held);
    assert_eq!(
        client.state.observations.retained_bytes(),
        held_clone.encoded_len()
    );
    drop(held_clone);
    assert_eq!(client.state.observations.retained_bytes(), 0);
    for invalid in [observed_fact(2, 2), observed_fact(1, 0), {
        let mut value = observed_fact(1, 1);
        value["target"] = json!("foreign");
        value
    }] {
        remote.stream(&[invalid]);
        let mut stream = handle.observe(ObservationCursor::default()).await.unwrap();
        assert!(matches!(
            stream.next().await.unwrap(),
            Err(SessionError::Api(ApiError::Invalid(_)))
        ));
    }
    assert_eq!(
        remote.output.used() + client.state.observations.retained_bytes(),
        0
    );
}

#[tokio::test]
async fn interactions_reject_foreign_questions_and_release_bytes_only_after_last_snapshot() {
    let (remote, client, handle) = fixture().await;
    let question = rsi_user_questions_protocol::QuestionRequest::new(
        "question".into(),
        "session".into(),
        "turn".into(),
        vec![rsi_user_questions_protocol::Question {
            id: "one".into(),
            prompt: "Continue?".into(),
            options: vec![],
        }],
        None,
    )
    .unwrap();
    let question = rsi_session_protocol::PendingQuestion {
        request: question,
        deadline_ms: Some(1700000000000),
    };
    remote.stream(&[envelope(json!({"approvals":[],"questions":[question]}))]);
    let mut stream = handle.observe_interactions().await.unwrap();
    let snapshot = stream.next().await.unwrap().unwrap();
    let clone = snapshot.clone();
    assert_eq!(remote.output.used(), 0);
    assert!(client.state.interactions.retained_bytes() > 0);
    drop(stream);
    drop(snapshot);
    assert!(client.state.interactions.retained_bytes() > 0);
    drop(clone);
    assert_eq!(client.state.interactions.retained_bytes(), 0);
    let mut foreign = serde_json::to_value(&question).unwrap();
    foreign["request"]["session_id"] = "foreign".into();
    for questions in [json!([foreign]), json!([question, question])] {
        remote.stream(&[envelope(json!({"approvals":[],"questions":questions}))]);
        let mut stream = handle.observe_interactions().await.unwrap();
        assert!(matches!(
            stream.next().await.unwrap(),
            Err(SessionError::Api(ApiError::Invalid(_)))
        ));
    }
    assert_eq!(
        remote.output.used() + client.state.interactions.retained_bytes(),
        0
    );
}

fn descendant_approvals_fixture(
    foreign: bool,
) -> (
    Vec<rsi_session_protocol::PendingApproval>,
    StoreAgentSubtreeSnapshot,
) {
    use rsi_agent_store_protocol::{StoreAgentDescendantStatus, StoreAgentSessionStatus};
    let status = |session_id| StoreAgentSessionStatus {
        inbox_paused: false,
        last_settled_control_seq: 0,
        session_id,
        durable_control_seq: 0,
        has_open_turn: false,
        has_active_activation: false,
        has_waking_message: false,
        has_active_program: false,
    };
    let descendants = (1..=255)
        .map(|index| {
            let task_name = format!("child-{index:03}");
            StoreAgentDescendantStatus {
                execution_owner: rsi_agent_session_protocol::ExecutionOwner::TurnActivation {
                    session_id: header().session_id().clone(),
                    turn_id: rsi_agent_session_protocol::TurnId::new("parent-turn").unwrap(),
                },
                status: status(SessionId::new(&task_name).unwrap()),
                parent_session_id: header().session_id().clone(),
                path: rsi_agent_session_protocol::AgentPath::new(vec![index]).unwrap(),
                task_name,
            }
        })
        .collect::<Vec<_>>();
    let approvals = descendants
        .iter()
        .map(|child| rsi_session_protocol::PendingApproval {
            deadline_ms: None,
            request: rsi_approval_protocol::ApprovalRequest {
                review: None,
                id: "approval".into(),
                subject: rsi_approval_protocol::ApprovalSubject::new(
                    child.status.session_id.as_str(),
                    "turn",
                    "effect",
                )
                .unwrap(),
                action: "write".into(),
                reason: "verify membership".into(),
            },
        })
        .collect::<Vec<_>>();
    let tree = StoreAgentSubtreeSnapshot {
        session: status(header().session_id().clone()),
        descendants: if foreign { vec![] } else { descendants },
    };
    tree.validate().unwrap();
    (approvals, tree)
}

#[tokio::test]
async fn subtree_matches_the_requested_root_and_validates_activity_cursors() {
    let (remote, _, handle) = fixture().await;
    let (_, mut tree) = descendant_approvals_fixture(true);
    let expected = tree.session.session_id.clone();
    tree.session.session_id = SessionId::new("foreign").unwrap();
    remote.reply(&envelope(json!(&tree)));
    assert!(matches!(
        handle.agent_subtree().await,
        Err(SessionError::Api(ApiError::Invalid(_)))
    ));
    tree.session.session_id = expected;
    tree.session.last_settled_control_seq = 1;
    remote.reply(&envelope(json!(tree)));
    assert!(matches!(
        handle.agent_subtree().await,
        Err(SessionError::Api(ApiError::Invalid(_)))
    ));
}

#[tokio::test]
async fn descendant_approvals_use_one_validated_tree_and_reuse_its_membership() {
    for foreign in [false, true] {
        let (remote, client, handle) = fixture().await;
        let (approvals, tree) = descendant_approvals_fixture(foreign);
        let snapshot = envelope(json!({"approvals":approvals,"questions":[]}));
        remote.stream(&[snapshot.clone(), snapshot]);
        remote.reply(&envelope(json!(tree)));
        let mut stream = handle.observe_interactions().await.unwrap();
        if foreign {
            assert!(stream.next().await.unwrap().is_err());
        } else {
            for _ in 0..2 {
                assert_eq!(stream.next().await.unwrap().unwrap().approvals().len(), 255);
            }
            assert!(stream.next().await.is_none());
        }
        // One attach, one subscription, one subtree read for all 255 owners and both snapshots.
        assert_eq!(remote.calls.load(Ordering::Acquire), 3);
        drop(stream);
        assert_eq!(
            remote.output.used() + client.state.interactions.retained_bytes(),
            0
        );
    }
}

#[test]
fn session_proxy_keeps_local_call_versions_without_constructor_admission() {
    let versions = [
        (Operation::Create, 12),
        (Operation::WorkspaceConversation, 1),
        (Operation::ChatImportLimits, 1),
        (Operation::ImportChat, 1),
        (Operation::Attach, 9),
        (Operation::Recent, 11),
        (Operation::DraftSnapshot, 10),
        (Operation::SelectPreset, 10),
        (Operation::AgentSubtree, 1),
        (Operation::Inspect, 10),
        (Operation::Submit, 8),
        (Operation::Observe, 10),
        (Operation::History, 11),
        (Operation::ConversationHistory, 14),
        (Operation::InheritedHistory, 2),
        (Operation::ReadMessage, 7),
        (Operation::ReadSummary, 1),
        (Operation::DiscardDraftInputs, 2),
        (Operation::MutateQueue, 3),
        (Operation::ModelObserve, 6),
        (Operation::SurfaceObserve, 8),
        (Operation::Projections, 4),
        (Operation::MessageStatus, 4),
    ];
    for (operation, version) in versions {
        let current = operation.spec();
        assert_eq!(current.id.version(), version);
        let mut remote = Remote::new();
        let operations = &mut Arc::get_mut(&mut remote).unwrap().operations;
        let advertised = operations
            .iter_mut()
            .find(|spec| spec.id == current.id)
            .unwrap();
        advertised.id =
            rsi_api_protocol::OperationId::new("session", current.id.name(), version + 1).unwrap();
        let proxy = SessionClient::new(remote.clone());
        assert!(Arc::ptr_eq(
            &proxy.state.api,
            &(remote as Arc<dyn ApiClient>)
        ));
    }
    let _proxy = SessionClient::new(Remote::new());
}

#[tokio::test]
async fn binary_terminal_input_preserves_partial_and_uncertain_receipts() {
    use rsi_session_protocol::terminal::{
        InputReceipt, InputState, Operation as PtyOperation, Reply, Request,
    };
    let (remote, _, handle) = fixture().await;
    let request = Request::Operate {
        operation: PtyOperation::Input {
            terminal: "tty".into(),
            attachment: "writer".into(),
            epoch: 9,
            sequence: 1,
            bytes: vec![0, 255, 3],
        },
    };
    let before = remote.calls.load(Ordering::SeqCst);
    for (seq, accepted) in [(1, 2), (2, 1), (1, 4)] {
        let reply = Reply::Input(InputReceipt {
            epoch: 9,
            sequence: seq,
            result: InputState::Accepted { bytes: accepted },
        });
        remote.reply(&envelope(serde_json::to_value(&reply).unwrap()));
        let result = handle.terminal(request.clone()).await;
        if seq == 1 && accepted == 2 {
            assert_eq!(result.unwrap(), reply);
        } else {
            assert!(matches!(
                result,
                Err(SessionError::Api(ApiError::OutcomeUnknown))
            ));
        }
    }
    assert_eq!(remote.calls.load(Ordering::SeqCst), before + 3);
    assert_eq!(
        remote.requests.lock().unwrap().last().unwrap().0,
        Operation::TerminalInput.spec()
    );
    assert_eq!(remote.input.used(), 0);
}

#[tokio::test]
async fn terminal_output_uses_a_bounded_subscription_and_preserves_typed_failures() {
    use rsi_session_protocol::terminal::{
        Operation as TerminalOperation, OutputPage, Phase, PtyError, Reply, Request, Size, Terminal,
    };
    let (remote, _, handle) = fixture().await;
    let request = Request::Operate {
        operation: TerminalOperation::Read {
            terminal: "terminal".into(),
            attachment: "view".into(),
            stream_epoch: 1,
            cursor: 0,
            wait_for_output: false,
        },
    };
    let reply = Reply::Output(OutputPage {
        terminal: Terminal {
            sandbox: rsi_sandbox::SandboxMode::WorkspaceWrite,
            id: "terminal".into(),
            size: Size {
                rows: 24,
                columns: 80,
            },
            phase: Phase::Running,
            controller: None,
            controller_epoch: 1,
            can_hand_back: false,
        },
        attachment: "view".into(),
        stream_epoch: 1,
        reset: false,
        cursor: 0,
        next_cursor: 3,
        text: "界".into(),
    });
    let target = header().session_id().clone();
    let metadata = &json!(&reply)["value"];
    let frame = json!(HandleReply {
        target: target.clone(),
        body: metadata
    });
    remote.stream(std::slice::from_ref(&frame));
    assert_eq!(handle.terminal(request.clone()).await.unwrap(), reply);
    {
        let requests = remote.requests.lock().unwrap();
        let (spec, read) = requests.last().unwrap();
        assert_eq!(spec.class, OperationClass::Subscription);
        assert_eq!(read["input"]["format"], "text");
        assert_eq!(read["input"]["attachment"], "view");
        assert_eq!(read["input"]["wait_for_output"], false);
    }
    let max = rsi_session_protocol::terminal::MAXIMUM_OUTPUT_PAGE_BYTES;
    let mut escaped = frame.clone();
    escaped["body"]["text"] = json!("\0".repeat(max));
    escaped["body"]["next_cursor"] = json!(max);
    let spec = Operation::TerminalOutput.spec();
    assert!(
        remote
            .output
            .encode(&escaped, spec.maximum_response_bytes)
            .is_ok()
    );
    remote.stream(&[escaped]);
    let page = handle.terminal(request.clone()).await.unwrap();
    assert!(matches!(page, Reply::Output(page) if page.text.as_bytes() == vec![0; max]));

    let mut continuation = frame.clone();
    continuation["body"]["cursor"] = json!(3);
    continuation["body"]["next_cursor"] = json!(6);
    let mut reset = frame.clone();
    reset["body"]["reset"] = json!(true);
    reset["body"]["stream_epoch"] = json!(2);
    remote.stream(&[frame.clone(), continuation, reset.clone(), reset]);
    let mut pages = handle
        .observe_terminal_output(request.clone())
        .await
        .unwrap();
    assert_eq!(pages.next().await.unwrap().unwrap().text, "界");
    assert_eq!(pages.next().await.unwrap().unwrap().next_cursor, 6);
    assert!(pages.next().await.unwrap().unwrap().reset);
    assert!(pages.next().await.unwrap().is_err(), "repeated reset");
    remote.domain(&Failure::Terminal {
        error: PtyError::Unavailable("closed".into()),
    });
    assert!(matches!(
        handle.terminal(request.clone()).await,
        Err(SessionError::Terminal(PtyError::Unavailable(_)))
    ));
    stream_frames(&remote, vec![(frame.clone(), vec![0xff; 3])]);
    assert!(handle.terminal(request.clone()).await.is_err());
    let mut short = frame;
    short["body"]["text"] = json!("x");
    remote.stream(&[short]);
    assert!(handle.terminal(request.clone()).await.is_err());
    remote.stream(&[]);
    assert!(handle.terminal(request.clone()).await.is_err());
    remote.stream(&[json!(HandleReply {
        target: SessionId::new("foreign").unwrap(),
        body: metadata
    })]);
    assert!(handle.terminal(request).await.is_err());
    assert_eq!(remote.output.used(), 0);
}

#[tokio::test]
async fn terminal_catalog_and_rename_validate_wire_contract() {
    use rsi_session_protocol::terminal::{
        Binding, Catalog, Phase, Reply, Request, ShellOption, Size, Terminal,
    };
    let (remote, _, handle) = fixture().await;
    let catalog = Catalog {
        location: rsi_workspace_protocol::ExecutionLocation::Local,
        sandbox: rsi_sandbox::SandboxMode::WorkspaceWrite,
        program: "/bin/bash".into(),
        arguments: vec!["--noprofile".into(), "--norc".into(), "-i".into()],
        cwd: "/workspace".into(),
        shells: vec![ShellOption {
            id: "bash".into(),
            label: "Bash".into(),
            program: "/bin/bash".into(),
            arguments: vec!["--noprofile".into(), "--norc".into(), "-i".into()],
            is_default: true,
        }],
        bindings: vec![Binding {
            key: "tab-1".into(),
            shell: "bash".into(),
            title: Some("Dev".into()),
            terminal: Terminal {
                sandbox: rsi_sandbox::SandboxMode::WorkspaceWrite,
                id: "pty-1".into(),
                size: Size {
                    rows: 24,
                    columns: 80,
                },
                phase: Phase::Running,
                controller: Some("writer".into()),
                controller_epoch: 1,
                can_hand_back: false,
            },
        }],
    };
    remote.reply(&envelope(serde_json::to_value(&catalog).unwrap()));
    assert_eq!(handle.terminal_catalog().await.unwrap(), catalog);
    assert_eq!(
        remote.requests.lock().unwrap().last().unwrap().0,
        Operation::TerminalShells.spec()
    );
    remote.reply(&envelope(serde_json::to_value(Reply::Done).unwrap()));
    assert_eq!(
        handle
            .terminal(Request::Rename {
                key: "tab-1".into(),
                title: "Build".into(),
            })
            .await
            .unwrap(),
        Reply::Done
    );
    assert_eq!(
        remote.requests.lock().unwrap().last().unwrap().0,
        Operation::Terminal.spec()
    );
    assert_eq!(remote.output.used(), 0);
}

#[derive(Debug)]
struct LocalIngress(Arc<dyn SessionService>);
#[async_trait]
impl rsi_session_protocol::SessionIngress for LocalIngress {
    async fn device_drafts(
        &self,
        _: &rsi_api_protocol::AuthenticatedDevice,
        _: Option<&rsi_workspace_protocol::WorkspaceId>,
    ) -> rsi_session_protocol::Result<Vec<rsi_session_protocol::DeviceDraft>> {
        panic!("local-only fixture cannot enumerate device drafts")
    }
    fn scoped(&self, origin: rsi_api_protocol::CallOrigin) -> Arc<dyn SessionService> {
        assert!(matches!(origin, rsi_api_protocol::CallOrigin::Local));
        self.0.clone()
    }
}

#[tokio::test]
async fn cancellation_receipts_reject_foreign_runs_without_replay() {
    let (remote, _, handle) = fixture().await;
    let run = rsi_agent_session_protocol::ProgramRunId::new("program-requested").unwrap();
    for status in ["accepted", "already_terminal", "orphaned_requires_restart"] {
        for foreign in [false, true] {
            let mut receipt = json!({"status":status,"run_id":if foreign {"program-foreign"} else {run.as_str()},"control_seq":1});
            match status {
                "already_terminal" => receipt["outcome"] = json!({"status":"completed"}),
                "orphaned_requires_restart" => receipt["cancellation_requested"] = json!(false),
                _ => {}
            }
            remote.reply(&envelope(receipt));
            let before = remote.calls.load(Ordering::SeqCst);
            let reply = handle.cancel_workflow(&run).await;
            assert_eq!(remote.calls.load(Ordering::SeqCst), before + 1);
            if foreign {
                assert!(reply.is_err());
            } else {
                assert_eq!(reply.unwrap().run_id(), &run);
            }
        }
    }
}

#[tokio::test]
async fn retained_workflow_history_allows_paging_and_reading_a_run() {
    use rsi_session_protocol::{WorkflowList, WorkflowRead};

    let (remote, _, handle) = fixture().await;
    let mut pages = Vec::new();
    let mut cursor = None;
    for seq in (1..=17).rev() {
        let run = json!({
            "session_id": "session", "run_id": format!("program-{seq}"),
            "accepted_control_seq": seq.to_string(), "control_seq": seq.to_string(), "started": true,
            "detached": false, "cancelling": false, "orphaned": false,
            "children": 0, "settled_children": 0,
            "script_ref": {"sha256": "a".repeat(64), "bytes": 1},
        });
        let next = (seq > 1).then(|| {
            json!({
                "seed_control_seq": "17", "before_accepted_control_seq": seq.to_string()
            })
        });
        remote.reply(&envelope(
            json!({"seed_control_seq":"17", "runs":[run], "next":next}),
        ));
        let page = handle
            .list_workflows(WorkflowList { cursor, limit: 1 })
            .await
            .unwrap();
        cursor = page.next.clone();
        pages.push(page);
    }
    let first = &pages[0].runs[0];
    remote.reply(&envelope(
        json!({"run":first, "children":[], "children_offset":0}),
    ));
    let detail = handle
        .read_workflow(WorkflowRead {
            run_id: first.run_id.clone(),
            expected_control_seq: Some(first.control_seq),
            children_offset: 0,
            result_offset: None,
            script_offset: None,
        })
        .await
        .unwrap();
    assert_eq!(detail.run.run_id, first.run_id);
    assert_eq!(pages.last().unwrap().runs[0].accepted_control_seq, 1);
    assert_eq!(remote.output.used(), 0);
}

#[test]
fn workflow_failures_are_bound_to_their_actual_operations() {
    for operation in Operation::ALL {
        let unavailable = crate::client::failure(
            operation,
            Failure::WorkflowUnavailable {
                reason: rsi_session_protocol::WorkflowRuntimeKind::Absent,
            },
        );
        assert_eq!(
            unavailable.is_ok(),
            matches!(
                operation,
                Operation::Create
                    | Operation::WorkspaceConversation
                    | Operation::SelectPreset
                    | Operation::SelectPublishedPreset
                    | Operation::Submit
                    | Operation::Image
            ),
            "{operation:?}"
        );
        let unknown = crate::client::failure(
            operation,
            Failure::WorkflowOutcomeUnknown {
                session: rsi_agent_session_protocol::SessionId::new("workflow-session").unwrap(),
                run: rsi_agent_session_protocol::ProgramRunId::new("workflow-run").unwrap(),
            },
        );
        assert_eq!(
            unknown.is_ok(),
            operation == Operation::CancelWorkflow,
            "{operation:?}"
        );
    }
}

#[tokio::test]
async fn recent_continuation_accepts_empty_scans_and_rejects_stale_or_foreign_visible_cuts() {
    let remote = Remote::new();
    let client = SessionClient::new(remote.clone());
    let cursor = RecentSessionCursor {
        token: "1".repeat(32),
        after: None,
    };
    remote.reply(&RecentSessionPage {
        sessions: vec![],
        has_more: true,
        next: Some(cursor.clone()),
    });
    assert_eq!(
        client.list_recent(None, 1).await.unwrap().next,
        Some(cursor.clone())
    );
    for next in [
        Some(cursor.clone()),
        None,
        Some(RecentSessionCursor {
            token: "2".repeat(32),
            after: Some(rsi_session_protocol::RecentSessionPosition {
                created_at_ms: 1,
                session_id: SessionId::new("hidden").unwrap(),
            }),
        }),
    ] {
        remote.reply(&RecentSessionPage {
            sessions: vec![],
            has_more: true,
            next,
        });
        assert!(client.list_recent(Some(&cursor), 1).await.is_err());
    }
    let row = SessionSummary {
        prompt_title: None,
        working_directory: None,
        header: header(),
        last_activity_ms: 1,
        durable_fact_seq: 0,
        durable_control_seq: 0,
    };
    remote.reply(&RecentSessionPage {
        sessions: vec![row],
        has_more: false,
        next: None,
    });
    let final_page = client.list_recent(Some(&cursor), 1).await.unwrap();
    assert!(!final_page.has_more && final_page.next.is_none());
    let malformed = RecentSessionCursor {
        token: "wrong".into(),
        after: None,
    };
    let before = remote.calls.load(Ordering::SeqCst);
    assert!(client.list_recent(Some(&malformed), 1).await.is_err());
    assert_eq!(remote.calls.load(Ordering::SeqCst), before);
}

#[tokio::test]
async fn recent_pages_reject_wrong_order_request_bounds_and_visible_successor() {
    fn row(id: &str, time: u64) -> SessionSummary {
        SessionSummary {
            prompt_title: None,
            working_directory: None,
            header: SessionHeader::new_local(
                SessionId::new(id).unwrap(),
                time,
                "/workspace",
                AgentPresetId::new("standard").unwrap(),
                header().settings().clone(),
            )
            .unwrap(),
            last_activity_ms: time,
            durable_fact_seq: 0,
            durable_control_seq: 0,
        }
    }
    let newer = row("newer", 2);
    let older = row("older", 1);
    let remote = Remote::new();
    let client = SessionClient::new(remote.clone());
    let after = RecentSessionCursor {
        token: "1".repeat(32),
        after: Some(newer.cursor()),
    };
    let valid = RecentSessionPage {
        sessions: vec![older.clone()],
        has_more: true,
        next: Some(RecentSessionCursor {
            token: "2".repeat(32),
            after: Some(older.cursor()),
        }),
    };
    remote.reply(&valid);
    assert_eq!(client.list_recent(Some(&after), 1).await.unwrap(), valid);
    let mut ascending = valid.clone();
    ascending.sessions = vec![older.clone(), newer.clone()];
    let mut duplicate = valid.clone();
    duplicate.sessions = vec![older.clone(), older.clone()];
    let mut foreign = valid.clone();
    foreign.next.as_mut().unwrap().after = Some(newer.cursor());
    let mut malformed = valid.clone();
    malformed.next.as_mut().unwrap().token = "Z".repeat(32);
    let mut missing = valid.clone();
    missing.next = None;
    let mut unexpected = valid.clone();
    unexpected.has_more = false;
    let mut too_many = valid.clone();
    too_many.sessions = vec![newer.clone(), older];
    for (page, cursor, limit) in [
        (ascending, None, 2),
        (duplicate, None, 2),
        (foreign, Some(&after), 1),
        (malformed, Some(&after), 1),
        (missing, Some(&after), 1),
        (unexpected, Some(&after), 1),
        (too_many, None, 1),
        (valid.clone(), valid.next.as_ref(), 1),
    ] {
        remote.reply(&page);
        assert!(client.list_recent(cursor, limit).await.is_err());
    }
}

#[tokio::test]
async fn recent_reads_preserve_listing_watermarks_and_reject_regressing_activity() {
    let remote = Remote::new();
    let client = SessionClient::new(remote.clone());
    let reply = json!({
        "sessions": [{
            "header": header(),
            "last_activity_ms": 5,
            "durable_fact_seq": 7,
            "durable_control_seq": 11,
        }],
        "has_more": false,
        "next": null,
    });
    remote.reply(&reply);
    let page = client.list_recent(None, 1).await.unwrap();
    assert_eq!(serde_json::to_value(page).unwrap(), reply);

    let mut regressing = reply.clone();
    regressing["sessions"][0]["last_activity_ms"] = json!(0);
    remote.reply(&regressing);
    assert!(client.list_recent(None, 1).await.is_err());
    for key in [
        "last_activity_ms",
        "durable_fact_seq",
        "durable_control_seq",
    ] {
        let mut missing = reply.clone();
        missing["sessions"][0].as_object_mut().unwrap().remove(key);
        remote.reply(&missing);
        assert!(client.list_recent(None, 1).await.is_err(), "{key}");
    }
}

#[tokio::test]
async fn recent_cursor_rejects_zero_creation_before_dispatch() {
    let remote = Remote::new();
    let client = SessionClient::new(remote.clone());
    let cursor = RecentSessionCursor {
        token: "1".repeat(32),
        after: Some(rsi_session_protocol::RecentSessionPosition {
            created_at_ms: 0,
            session_id: SessionId::new("invalid-time").unwrap(),
        }),
    };
    let before = remote.calls.load(Ordering::SeqCst);
    assert!(client.list_recent(Some(&cursor), 1).await.is_err());
    assert_eq!(remote.calls.load(Ordering::SeqCst), before);
}

#[path = "client_tests/maintenance.rs"]
mod maintenance;
