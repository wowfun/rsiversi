use super::*;
use futures_util::StreamExt as _;
use rsi_api_protocol::{
    ApiClient, ApiError, ApiMessage, ApiOutput, ApiStream, ByteBudget, ConnectionDescription,
    EndpointId, HostEpoch, OperationClass, OperationSpec, RetainedBytes,
};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
};
#[derive(Debug)]
struct Api {
    operations: Vec<OperationSpec>,
    description: ConnectionDescription,
    calls: Mutex<Vec<serde_json::Value>>,
    invoked: Arc<tokio::sync::Notify>,
    replies: Mutex<VecDeque<rsi_api_protocol::Result<ApiOutput>>>,
    source_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
}
#[async_trait]
impl ApiClient for Api {
    fn description(&self) -> &ConnectionDescription {
        &self.description
    }
    async fn operations(&self) -> rsi_api_protocol::Result<rsi_api_protocol::OperationCatalog> {
        rsi_api_protocol::OperationCatalog::new(self.operations.clone())
    }
    fn input_budget(&self, _: OperationClass) -> ByteBudget {
        ByteBudget::default()
    }
    async fn call(
        &self,
        _: &OperationSpec,
        input: RetainedBytes,
    ) -> rsi_api_protocol::Result<ApiOutput> {
        let input: serde_json::Value = serde_json::from_slice(input.as_bytes()).unwrap();
        if input.get("ticket").is_some() {
            self.invoked.notify_one();
        }
        let gate = if input.get("name").is_some() {
            self.source_gate.lock().unwrap().clone()
        } else {
            None
        };
        if let Some(gate) = gate {
            gate.notified().await;
        }
        self.calls.lock().unwrap().push(input);
        self.replies.lock().unwrap().pop_front().unwrap()
    }
}
fn message(value: &impl Serialize) -> ApiMessage {
    ApiMessage {
        json: ByteBudget::default()
            .encode(value, rsi_ui_api::MAXIMUM_ITEM_BYTES)
            .unwrap(),
        binary: None,
    }
}
fn item(revision: u64) -> rsi_ui_api::Item {
    rsi_ui_api::Item {
        selection: 0,
        snapshot: rsi_ui::ModelSnapshot {
            presentation: rsi_ui::PresentationIdentity {
                reference: rsi_ui::UiReference {
                    application: "fixture".into(),
                    target: "actual".into(),
                    contribution: "language".into(),
                    name: "query".into(),
                },
                epoch: "generation".into(),
            },
            revision,
            model: rsi_ui::UiModel::standard(UiView {
                title: "Language".into(),
                elements: vec![
                    UiElement::Input {
                        name: "path".into(),
                        label: "File".into(),
                        value: "src/main.rs".into(),
                        multiline: false,
                    },
                    UiElement::Button {
                        action: "query".into(),
                        label: "Find definition".into(),
                        value: serde_json::json!({"operation":"definition"}),
                    },
                ],
            }),
        },
        ticket: Some(format!("ticket-{revision}")),
    }
}
fn fixture(
    replies: Vec<rsi_api_protocol::Result<ApiOutput>>,
    invoked: Arc<tokio::sync::Notify>,
) -> (Reader, Arc<Api>) {
    let api = Arc::new(Api {
        operations: rsi_ui_api::operations().to_vec(),
        description: ConnectionDescription {
            wire_version: rsi_api_protocol::API_WIRE_VERSION,
            endpoint_id: EndpointId::from_bytes([1; 16]),
            host_epoch: HostEpoch::from_bytes([2; 16]),
        },
        calls: Mutex::new(vec![]),
        invoked,
        replies: Mutex::new(replies.into()),
        source_gate: Mutex::new(None),
    });
    (
        Reader {
            revision: "reader".into(),
            scope: ExportScope {
                kind: "session".into(),
                key: "actual-session".into(),
            },
            client: UiClient::new(api.clone()),
            state: tokio::sync::Mutex::new(State::default()),
            published: std::sync::Mutex::new(None),
            stop: CancellationToken::new(),
        },
        api,
    )
}
fn responses(invoked: Arc<tokio::sync::Notify>) -> Vec<rsi_api_protocol::Result<ApiOutput>> {
    vec![
        Ok(ApiOutput::Reply(message(
            &serde_json::json!({"entries":[{"bundle":"language","surface":"query","title":"Code intelligence"}],"next":null}),
        ))),
        Ok(ApiOutput::Stream(ApiStream::new(
            futures_util::stream::once(async { Ok(message(&item(1))) })
                .chain(futures_util::stream::once(async move {
                    invoked.notified().await;
                    Ok(message(&item(2)))
                }))
                .chain(futures_util::stream::pending()),
        ))),
    ]
}
async fn opened(reader: &Reader) -> (State, UiModel) {
    let mut state = State::default();
    read(
        reader,
        &mut state,
        Operation::List { after: None },
        BTreeMap::new(),
    )
    .await
    .unwrap();
    let view = read(
        reader,
        &mut state,
        Operation::Open {
            bundle: "language".into(),
            surface: "query".into(),
        },
        BTreeMap::new(),
    )
    .await
    .unwrap();
    (state, view)
}
fn action(model: &UiModel, label: &str) -> Operation {
    let value = model
        .standard_view
        .as_ref()
        .unwrap()
        .elements
        .iter()
        .find_map(|element| match element {
            UiElement::Button {
                label: actual,
                value,
                ..
            } if actual == label => Some(value.clone()),
            _ => None,
        })
        .unwrap();
    serde_json::from_value::<Request>(value).unwrap().operation
}
#[tokio::test]
async fn captured_scope_exact_ticket_and_close_without_forwarding_fields() {
    let invoked = Arc::new(tokio::sync::Notify::new());
    let mut replies = responses(invoked.clone());
    replies.push(Ok(ApiOutput::Reply(message(&true))));
    let (reader, api) = fixture(replies, invoked);
    let (mut state, view) = opened(&reader).await;
    let refreshed = read(
        &reader,
        &mut state,
        action(&view, "Find definition"),
        [("path".into(), "src/lib.rs".into())].into(),
    )
    .await
    .unwrap();
    assert!(matches!(&state, State::Remote(remote) if remote.source.revision == 2));
    {
        let calls = api.calls.lock().unwrap();
        assert_eq!(calls[0]["scope"]["key"], "actual-session");
        assert_eq!(calls[1]["selections"][0]["scope"]["key"], "actual-session");
        assert_eq!(calls[2]["ticket"], "ticket-1");
        assert_eq!(calls[2]["input"]["fields"]["path"], "src/lib.rs");
        assert_eq!(calls[2]["action"]["action"], "query");
    }
    read(
        &reader,
        &mut state,
        action(&refreshed, "Close service view"),
        [("path".into(), "discarded".into())].into(),
    )
    .await
    .unwrap();
    assert!(matches!(&state, State::Initial));
    assert_eq!(api.calls.lock().unwrap().len(), 3);
}
#[tokio::test]
async fn old_presentation_and_outcome_unknown_never_replay_ticket() {
    let invoked = Arc::new(tokio::sync::Notify::new());
    let mut replies = responses(invoked.clone());
    replies.push(Err(ApiError::OutcomeUnknown));
    let (reader, api) = fixture(replies, invoked);
    let (mut state, view) = opened(&reader).await;
    let Operation::Invoke {
        snapshot, button, ..
    } = action(&view, "Find definition")
    else {
        panic!()
    };
    assert!(matches!(
        read(
            &reader,
            &mut state,
            Operation::Invoke {
                application: "old".into(),
                snapshot,
                button,
            },
            BTreeMap::new()
        )
        .await,
        Err(UiError::Retired)
    ));
    assert!(matches!(&state, State::Remote(_)));
    assert_eq!(api.calls.lock().unwrap().len(), 2);
    assert!(
        read(
            &reader,
            &mut state,
            action(&view, "Find definition"),
            BTreeMap::new()
        )
        .await
        .is_err()
    );
    assert!(matches!(&state, State::Initial));
    assert!(matches!(
        read(
            &reader,
            &mut state,
            action(&view, "Find definition"),
            BTreeMap::new()
        )
        .await,
        Err(UiError::Retired)
    ));
    assert_eq!(api.calls.lock().unwrap().len(), 3);
}
#[tokio::test]
async fn unlisted_target_does_not_open_remote_observation() {
    let (reader, api) = fixture(vec![], Arc::new(tokio::sync::Notify::new()));
    assert!(
        read(
            &reader,
            &mut State::default(),
            Operation::Open {
                bundle: "foreign".into(),
                surface: "query".into()
            },
            BTreeMap::new()
        )
        .await
        .is_err()
    );
    assert!(api.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn queued_model_change_is_shown_before_an_old_form_can_invoke() {
    let invoked = Arc::new(tokio::sync::Notify::new());
    let mut replies = responses(invoked.clone());
    replies[1] = Ok(ApiOutput::Stream(ApiStream::new(
        futures_util::stream::iter(vec![Ok(message(&item(1))), Ok(message(&item(2)))])
            .chain(futures_util::stream::pending()),
    )));
    replies.push(Ok(ApiOutput::Reply(message(&true))));
    let (reader, api) = fixture(replies, invoked);
    let (mut state, view) = opened(&reader).await;
    let changed = tokio::time::timeout(
        Duration::from_millis(100),
        read(
            &reader,
            &mut state,
            action(&view, "Find definition"),
            [("path".into(), "old-input.rs".into())].into(),
        ),
    )
    .await
    .expect("cached view must be reconciled without invoking")
    .unwrap();
    assert!(changed.standard_view.unwrap().elements.iter().any(
        |element| matches!(element,UiElement::Text{text} if text.contains("Service view changed"))
    ));
    assert_eq!(api.calls.lock().unwrap().len(), 2);
    assert!(matches!(&state, State::Remote(remote) if remote.source.revision == 2));
}

#[tokio::test]
async fn an_oversized_proxy_model_releases_remote_state_and_publishes_a_recovery_view() {
    let invoked = Arc::new(tokio::sync::Notify::new());
    let mut replies = responses(invoked.clone());
    let mut large = item(2);
    large.snapshot.model.data = serde_json::Value::String(String::new());
    let envelope = serde_json::to_vec(&large.snapshot).unwrap().len();
    large.snapshot.model.data =
        serde_json::Value::String("x".repeat(rsi_ui::MAXIMUM_VIEW_BYTES - envelope - 128));
    large.snapshot.validate().unwrap();
    replies[1] = Ok(ApiOutput::Stream(ApiStream::new(
        futures_util::stream::iter(vec![Ok(message(&item(1))), Ok(message(&large))])
            .chain(futures_util::stream::pending()),
    )));
    let (reader, api) = fixture(replies, invoked);
    let (mut state, old) = opened(&reader).await;
    let view = read(
        &reader,
        &mut state,
        action(&old, "Find definition"),
        BTreeMap::new(),
    )
    .await
    .unwrap();
    assert!(view.standard_view.unwrap().elements.iter().any(|element| matches!(element, UiElement::Text {text} if text.contains("Service view unavailable"))));
    assert!(matches!(&state, State::Initial));
    let model = local_model(&reader);
    assert!(model.sources.is_empty() && model.data.is_null());
    assert!(
        reader
            .published
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .remote
            .is_none()
    );
    assert!(matches!(
        read(
            &reader,
            &mut state,
            action(&old, "Find definition"),
            BTreeMap::new()
        )
        .await,
        Err(UiError::Retired)
    ));
    assert_eq!(api.calls.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn standard_model_sources_keep_the_exact_remote_revision_and_close_boundary() {
    let runtime = rsi_meta::Runtime::default();
    assert!(matches!(
        Surface.render(&runtime.root()),
        Err(UiError::Invalid(_))
    ));
    let invoked = Arc::new(tokio::sync::Notify::new());
    let mut replies = responses(invoked.clone());
    let mut shown = item(1);
    shown.snapshot.model.data =
        serde_json::json!({"image":{"source":"shot.png","bytes":4,"width":1280,"height":720}});
    shown.snapshot.model.sources.push(rsi_ui::ModelSource {
        name: "shot.png".into(),
        title: "Screenshot".into(),
        media_type: "image/png".into(),
    });
    replies[1] = Ok(ApiOutput::Stream(ApiStream::new(
        futures_util::stream::once(async move { Ok(message(&shown)) })
            .chain(futures_util::stream::pending()),
    )));
    let mut binary = message(&serde_json::json!({"bytes":4}));
    binary.binary = Some(ByteBudget::default().copy(&[1, 2, 3, 4]).unwrap());
    replies.push(Ok(ApiOutput::Reply(binary)));
    let (reader, api) = fixture(replies, invoked);
    let (state, displayed) = opened(&reader).await;
    *reader.state.lock().await = state;
    let model = local_model(&reader);
    assert_eq!(model.sources[0].name, "shot.png");
    assert_eq!(model.data["image"]["width"], 1280);
    assert!(
        source(&reader, "undeclared.png".into(), 0, 4)
            .await
            .is_err()
    );
    assert!(source(&reader, "shot.png".into(), 0, 65537).await.is_err());
    assert_eq!(api.calls.lock().unwrap().len(), 2);
    // A pending remote action owns State until its response settles. Rendering
    // and source reads must still use the last committed presentation.
    let pending_action = reader.state.lock().await;
    assert_eq!(local_model(&reader).data, displayed.data);
    assert_eq!(
        source(&reader, "shot.png".into(), 0, 4).await.unwrap(),
        [1, 2, 3, 4]
    );
    drop(pending_action);
    let request = api.calls.lock().unwrap().last().unwrap().clone();
    assert_eq!(request["revision"], 1);
    assert_eq!(request["presentation"]["epoch"], "generation");
    assert_eq!(request["name"], "shot.png");
    let release = Arc::new(tokio::sync::Notify::new());
    *api.source_gate.lock().unwrap() = Some(release.clone());
    let mut binary = message(&serde_json::json!({"bytes":4}));
    binary.binary = Some(ByteBudget::default().copy(&[1, 2, 3, 4]).unwrap());
    api.replies
        .lock()
        .unwrap()
        .push_back(Ok(ApiOutput::Reply(binary)));
    let pending_source = source(&reader, "shot.png".into(), 0, 4);
    tokio::pin!(pending_source);
    assert!(futures_util::poll!(&mut pending_source).is_pending());
    read(
        &reader,
        &mut *reader.state.lock().await,
        Operation::Close,
        BTreeMap::new(),
    )
    .await
    .unwrap();
    release.notify_one();
    assert!(matches!(pending_source.await, Err(UiError::Retired)));
    assert!(source(&reader, "shot.png".into(), 0, 4).await.is_err());
    assert_eq!(api.calls.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn opening_a_view_discards_the_catalog_and_only_displays_known_buttons() {
    let invoked = Arc::new(tokio::sync::Notify::new());
    let (reader, api) = fixture(responses(invoked.clone()), invoked);
    let (mut state, displayed) = opened(&reader).await;
    let old_entry = Operation::Open {
        bundle: "language".into(),
        surface: "query".into(),
    };
    assert!(
        read(&reader, &mut state, old_entry, BTreeMap::new())
            .await
            .is_err()
    );
    let mut unknown = action(&displayed, "Find definition");
    let Operation::Invoke { button, .. } = &mut unknown else {
        panic!()
    };
    *button = 1;
    assert!(
        read(&reader, &mut state, unknown, BTreeMap::new())
            .await
            .is_err()
    );
    assert!(matches!(state, State::Remote(_)));
    assert_eq!(api.calls.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_ticket_refresh_cannot_replace_the_displayed_payload_or_inflate_it_past_the_limit() {
    let invoked = Arc::new(tokio::sync::Notify::new());
    let mut replies = responses(invoked.clone());
    let mut first = item(1);
    let mut refreshed = first.clone();
    refreshed.ticket = Some("replacement".into());
    let payload = serde_json::Value::String("x".repeat(rsi_ui::MAXIMUM_INPUT_BYTES - 64));
    let view = first.snapshot.model.standard_view.as_mut().unwrap();
    let UiElement::Button { value, .. } = &mut view.elements[1] else {
        panic!()
    };
    *value = payload.clone();
    first.snapshot.validate().unwrap();
    let signal = invoked.clone();
    replies[1] = Ok(ApiOutput::Stream(ApiStream::new(
        futures_util::stream::iter([Ok(message(&first)), Ok(message(&refreshed))]).chain(
            futures_util::stream::once(async move {
                signal.notified().await;
                Ok(message(&item(2)))
            }),
        ),
    )));
    replies.push(Ok(ApiOutput::Reply(message(&true))));
    let (reader, api) = fixture(replies, invoked);
    let (mut state, displayed) = opened(&reader).await;
    assert!(serde_json::to_vec(&displayed).unwrap().len() < 1024);
    read(
        &reader,
        &mut state,
        action(&displayed, "Find definition"),
        BTreeMap::new(),
    )
    .await
    .unwrap();
    let calls = api.calls.lock().unwrap();
    assert_eq!(calls[2]["ticket"], "replacement");
    assert_eq!(calls[2]["input"]["value"], payload);
}
