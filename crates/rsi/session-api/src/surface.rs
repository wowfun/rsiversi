use crate::{
    client::{self, Handle},
    client_stream,
    wire::{self, HandleRequest, Operation},
};
use futures_util::StreamExt;
use rsi_agent_session_protocol::SessionId;
use rsi_agent_turn_protocol::{ObservationCursor, SessionObservation};
use rsi_api_protocol::{ApiError, ApiMessage, ApiOutput, ApiStream, ByteBudget, RetainedBytes};
use rsi_session_protocol::{
    ConversationModelRequest, SessionService, SurfaceSource, SurfaceStream, SurfaceUpdate,
    SurfaceView,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeSet;

// A borrowed payload lets the decoder reserve the source's retention before materializing it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame<'a> {
    target: SessionId,
    source: SurfaceSource,
    #[serde(default)]
    stopped: bool,
    #[serde(borrow)]
    body: &'a serde_json::value::RawValue,
}
#[derive(Serialize)]
struct Outgoing<'a, T> {
    target: &'a SessionId,
    source: SurfaceSource,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    stopped: bool,
    body: T,
}
fn operation(source: SurfaceSource) -> Operation {
    match source {
        SurfaceSource::History => Operation::Observe,
        SurfaceSource::Model => Operation::ModelObserve,
        SurfaceSource::Interactions => Operation::Interactions,
        SurfaceSource::Projections => Operation::Projections,
        SurfaceSource::Goal => Operation::GoalObserve,
        SurfaceSource::BackgroundJobs => Operation::JobsObserve,
        SurfaceSource::AgentTerminals => Operation::TerminalShells,
    }
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "reason",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum SourceFailure {
    Domain(wire::Failure),
    Backend,
}

fn source_failure(
    error: rsi_session_protocol::SessionError,
) -> rsi_api_protocol::Result<SourceFailure> {
    match wire::failure(error) {
        Ok(reason) => Ok(SourceFailure::Domain(reason)),
        Err(ApiError::Capacity) => Ok(SourceFailure::Domain(wire::Failure::Capacity {})),
        Err(error @ (ApiError::Unauthorized | ApiError::ShuttingDown)) => Err(error),
        Err(_) => Ok(SourceFailure::Backend),
    }
}

fn frame<T: Serialize>(
    budget: &ByteBudget,
    target: &SessionId,
    source: SurfaceSource,
    stopped: bool,
    body: T,
) -> rsi_api_protocol::Result<ApiMessage> {
    let json = budget.encode(
        &Outgoing {
            target,
            source,
            stopped,
            body,
        },
        wire::surface_frame_limit(source),
    )?;
    Ok(ApiMessage { json, binary: None })
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum View {
    Records(SurfaceView),
    Chat(ObservationCursor),
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ChatHistory {
    ModelSettled {
        request: ConversationModelRequest,
        durable_fact_seq: u64,
    },
}

fn history(
    budget: &ByteBudget,
    target: &SessionId,
    view: &View,
    model: &rsi_agent_turn_protocol::ModelLiveEncoder,
    record: SessionObservation,
) -> rsi_api_protocol::Result<ApiMessage> {
    if matches!(view, View::Chat(_))
        && let SessionObservation::Fact {
            fact,
            durable_fact_seq,
        } = &record
        && model.delivered(target, fact)
        && let Some(request) = ConversationModelRequest::from_fact(fact)
        && request.purpose == Some(rsi_agent_session_protocol::ModelEventPurpose::Conversation)
    {
        return frame(
            budget,
            target,
            SurfaceSource::History,
            false,
            ChatHistory::ModelSettled {
                request,
                durable_fact_seq: *durable_fact_seq,
            },
        );
    }
    HistoryFrame::Surface.encode(budget, target, record)
}

pub(super) async fn serve(
    service: &dyn SessionService,
    input: RetainedBytes,
    budget: ByteBudget,
) -> rsi_api_protocol::Result<ApiOutput> {
    rsi_counters::observe!(Serialization);
    let request: HandleRequest<View> = serde_json::from_slice(input.as_bytes())
        .map_err(|_| ApiError::Invalid("invalid Session surface observation request".into()))?;
    let view = match request.input {
        View::Records(view) => view,
        View::Chat(cursor) => SurfaceView::published(cursor),
    };
    let result = async {
        service
            .attach(&request.target)
            .await?
            .observe_surface(view)
            .await
    }
    .await;
    let mut source = match wire::domain(result)? {
        Ok(source) => source,
        Err(error) => return Err(ApiError::Domain(budget.encode(&error, 8192)?)),
    };
    let target = request.target;
    Ok(ApiOutput::Stream(ApiStream::new(
        async_stream::try_stream! {
            let mut model = rsi_agent_turn_protocol::ModelLiveEncoder::default();
            while let Some(update) = source.next().await {
                let update = match wire::domain(update)? {
                    Ok(update) => update,
                    Err(error) => Err(ApiError::Domain(budget.encode(&error, 8192)?))?,
                };
                let message = match update {
                    SurfaceUpdate::History(record) => history(&budget, &target, &request.input, &model, record)?,
                    SurfaceUpdate::Interactions(value) => {
                        frame(&budget, &target, SurfaceSource::Interactions, false, value)?
                    }
                    SurfaceUpdate::Projections(value) => {
                        if value.snapshot().session_id() != &target
                        {
                            Err(ApiError::Backend(
                                "Session projection binding changed".into(),
                            ))?;
                        }
                        frame(&budget, &target, SurfaceSource::Projections, false, value)?
                    }
                    SurfaceUpdate::AgentTerminals(rows) => frame(&budget, &target, SurfaceSource::AgentTerminals, false, rows)?,
                    SurfaceUpdate::BackgroundJobs(rows) => frame(&budget, &target, SurfaceSource::BackgroundJobs, false, rows)?,
                    SurfaceUpdate::Goal(value) => {
                        frame(&budget, &target, SurfaceSource::Goal, false, value)?
                    }
                    SurfaceUpdate::Model(snapshot) => {
                        for page in model.pages(&snapshot) {
                            yield frame(&budget, &target, SurfaceSource::Model, false, page)?;
                        }
                        continue;
                    }
                    SurfaceUpdate::Stopped(kind, reason) => {
                        let failure = source_failure(reason)?;
                        frame(&budget, &target, kind, true, failure)?
                    }
                };
                yield message;
            }
        },
    )))
}

pub(super) enum HistoryFrame {
    Surface,
    Direct(usize),
}

impl HistoryFrame {
    fn replay<T: Serialize>(
        &self,
        budget: &ByteBudget,
        target: &SessionId,
        body: T,
    ) -> rsi_api_protocol::Result<ApiMessage> {
        match self {
            Self::Surface => frame(budget, target, SurfaceSource::History, false, body),
            Self::Direct(maximum) => Ok(ApiMessage {
                json: budget.encode(&wire::HandleReply { target, body }, *maximum)?,
                binary: None,
            }),
        }
    }

    // Session IDs have a closed ASCII grammar. The shared body is a compact
    // tagged object, so removing its opening brace flattens it after the two
    // numeric coordinates without parsing it or touching any other fields.
    pub(super) fn encode(
        self,
        budget: &ByteBudget,
        target: &SessionId,
        record: SessionObservation,
    ) -> rsi_api_protocol::Result<ApiMessage> {
        use arrayvec::ArrayString;
        use std::fmt::Write as _;

        let (source, maximum) = match self {
            Self::Surface => (
                r#","source":"history""#,
                wire::surface_frame_limit(SurfaceSource::History),
            ),
            Self::Direct(maximum) => ("", maximum),
        };
        let mut suffix = ArrayString::<96>::new();
        let (tag, seq, ms, encoded) = match &record {
            SessionObservation::Control {
                record,
                fact_cursor,
                durable_control_seq,
            } => {
                let Some(bytes) = record.encoded_body() else {
                    return self.replay(
                        budget,
                        target,
                        wire::Observation::<_, ()>::Control {
                            record: &**record,
                            fact_cursor: *fact_cursor,
                            durable_control_seq: *durable_control_seq,
                        },
                    );
                };
                write!(suffix, r#","fact_cursor":{fact_cursor},"durable_control_seq":{durable_control_seq}}}}}"#)
                    .expect("two decimal u64 cursors fit");
                (
                    r#""kind":"control","record""#,
                    record.seq(),
                    record.timestamp_ms(),
                    bytes,
                )
            }
            SessionObservation::Fact {
                fact,
                durable_fact_seq,
            } => {
                let Some(bytes) = fact.encoded_body() else {
                    return self.replay(
                        budget,
                        target,
                        wire::Observation::<(), _>::Fact {
                            fact: &**fact,
                            durable_fact_seq: *durable_fact_seq,
                        },
                    );
                };
                write!(suffix, r#","durable_fact_seq":{durable_fact_seq}}}}}"#)
                    .expect("one decimal u64 cursor fits");
                (
                    r#""kind":"fact","fact""#,
                    fact.seq(),
                    fact.timestamp_ms(),
                    bytes,
                )
            }
        };
        let mut prefix = ArrayString::<
            { rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES + 160 },
        >::new();
        write!(
            prefix,
            r#"{{"target":"{target}"{source},"body":{{{tag}:{{"seq":{seq},"timestamp_ms":{ms},"#
        )
        .expect("two decimal u64 coordinates and the fixed envelope fit");
        let payload = &encoded[1..];
        let size = prefix.len() + payload.len() + suffix.len();
        if size > maximum {
            return Err(ApiError::Invalid(
                "observation exceeds its frame limit".into(),
            ));
        }
        let mut receiver = budget.reserve(size)?.receive();
        receiver.append(prefix.as_bytes())?;
        receiver.append(payload)?;
        // Release the observation charge before yielding to a slow subscriber.
        drop(record);
        receiver.append(suffix.as_bytes())?;
        Ok(ApiMessage {
            json: receiver.finish(),
            binary: None,
        })
    }
}

fn body<T: DeserializeOwned>(frame: &Frame<'_>) -> rsi_session_protocol::Result<T> {
    rsi_counters::observe!(Serialization);
    serde_json::from_str(frame.body.get()).map_err(|_| client::malformed(Operation::SurfaceObserve))
}
pub(super) async fn open(
    handle: &Handle,
    view: SurfaceView,
) -> rsi_session_protocol::Result<SurfaceStream> {
    let operation = Operation::SurfaceObserve;
    let (session, mut stream) = client_stream::open(handle, operation, View::Records(view)).await?;
    let mut owners = BTreeSet::from([session.target.to_string()]);
    let mut history = client_stream::History::new(view.cursor());
    let mut model = client_stream::Models::default();
    let mut projection_cursor = None;
    let mut remaining = Some(view);
    Ok(Box::pin(async_stream::try_stream! {
        let state = &session.state;
        while let Some(message) = stream.next().await {
            let message = message.map_err(|e| client_stream::stream_error(operation, e))?;
            let frame: Frame<'_> = rsi_counters::observe!(Serialization, serde_json::from_slice(message.json.as_bytes()))
                .map_err(|_| client::malformed(operation))?;
            if message.binary.is_some()
                || frame.target != session.target
                || message.json.len() > wire::surface_frame_limit(frame.source)
                || !remaining.is_some_and(|sources| sources.includes(frame.source))
            {
                Err(client::malformed(operation))?;
            }
            let update = if frame.stopped {
                remaining = remaining.and_then(|sources| sources.without(frame.source));
                let error = match body(&frame)? {
                    SourceFailure::Domain(failure) => {
                        client::failure(self::operation(frame.source), failure)?
                    }
                    SourceFailure::Backend => {
                        rsi_session_protocol::SessionError::Backend("Session observation failed".into())
                    }
                };
                let error = if frame.source == SurfaceSource::Model {
                    std::mem::take(&mut model).finish().err().unwrap_or(error)
                } else {
                    error
                };
                SurfaceUpdate::Stopped(frame.source, error)
            } else {
                match frame.source {
                    SurfaceSource::History => {
                        SurfaceUpdate::History(history.retain(state, body(&frame)?)?)
                    }
                    SurfaceSource::Model => {
                        let Some(snapshot) = model.page(state, &session.target, body(&frame)?)? else {
                            continue;
                        };
                        SurfaceUpdate::Model(snapshot)
                    }
                    SurfaceSource::Interactions => {
                        let values: client_stream::Interactions = body(&frame)?;
                        drop(message);
                        yield SurfaceUpdate::Interactions(values.retain(&session, &mut owners).await?);
                        continue;
                    }
                    SurfaceSource::Projections => {
                        let admission = state.projections.reserve_decode()?;
                        SurfaceUpdate::Projections(client_stream::retain_projection(
                            admission,
                            &session.target,
                            &mut projection_cursor,
                            body(&frame)?,
                        )?)
                    }
                    SurfaceSource::AgentTerminals => {
                        let rows: Vec<_> = body(&frame)?;
                        rsi_session_protocol::terminal::AgentShell::validate_openings(&rows)
                            .map_err(|_| client::malformed(operation))?;
                        SurfaceUpdate::AgentTerminals(rows)
                    }
                    SurfaceSource::BackgroundJobs => {
                        SurfaceUpdate::BackgroundJobs(client_stream::job_roster(operation, body(&frame)?)?)
                    }
                    SurfaceSource::Goal => {
                        let value: rsi_goal::GoalLiveState = body(&frame)?;
                        value.validate().map_err(|_| client::malformed(operation))?;
                        SurfaceUpdate::Goal(value)
                    }
                }
            };
            drop(message);
            yield update;
        }
        model.finish()?;
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_agent_session_protocol::{
        AgentControlRecord, AgentControlRecordBody, EffectId, ModelAttemptPrefix, SessionFact,
        SessionFactBody, StepId, TurnId,
    };
    use rsi_agent_turn_protocol::{
        ModelLiveEncoder, ModelLiveSnapshot, ModelLiveStatus, ObservationRetention,
    };
    use std::sync::Arc;

    fn fact() -> SessionFact {
        SessionFact::new(
            u64::MAX,
            u64::MAX,
            SessionFactBody::StepStarted {
                turn_id: TurnId::new("turn").unwrap(),
                step_id: StepId::new("step").unwrap(),
            },
        )
        .unwrap()
    }

    fn expected<T: Serialize>(surface: bool, target: &SessionId, body: T) -> Vec<u8> {
        if surface {
            serde_json::to_vec(&Outgoing {
                target,
                source: SurfaceSource::History,
                stopped: false,
                body,
            })
            .unwrap()
        } else {
            serde_json::to_vec(&wire::HandleReply { target, body }).unwrap()
        }
    }

    fn large_reply(
        target: &SessionId,
    ) -> (ModelLiveSnapshot, ModelAttemptPrefix, Arc<SessionFact>) {
        use rsi_agent_session_protocol::{ModelAttemptBuilder, ModelEventPurpose};
        use rsi_ai_protocol::{ContentDelta, ContentStart, FinishReason, LanguageEvent};

        let turn = TurnId::new("t").unwrap();
        let effect = EffectId::new("e").unwrap();
        let mut attempt = ModelAttemptBuilder::new();
        attempt
            .push(
                2,
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        attempt
            .push(
                5,
                LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Text("界".repeat(100_000)),
                },
            )
            .unwrap();
        let partial = attempt.prefix();
        attempt
            .push(9, LanguageEvent::ContentFinished { index: 0 })
            .unwrap();
        attempt
            .push(
                17,
                LanguageEvent::Finished {
                    reason: FinishReason::Stop,
                    replay: None,
                },
            )
            .unwrap();
        let snapshot = ModelLiveSnapshot {
            session_id: target.clone(),
            turn_id: turn.clone(),
            effect_id: effect.clone(),
            purpose: ModelEventPurpose::Conversation,
            after_seq: 5,
            revision: 1,
            prefix: attempt.prefix(),
            status: ModelLiveStatus::Streaming,
        };
        let value = Arc::new(
            SessionFact::new(
                7,
                11,
                SessionFactBody::ModelAttemptSettled {
                    turn_id: turn,
                    effect_id: effect,
                    purpose: ModelEventPurpose::Conversation,
                    attempt: attempt.finish(true).unwrap(),
                },
            )
            .unwrap(),
        );
        (snapshot, partial, value)
    }

    #[test]
    fn chat_reuses_only_the_complete_attempt_named_by_its_delivered_receipt() {
        let target = SessionId::new("session").unwrap();
        let (mut snapshot, partial, value) = large_reply(&target);
        let retention = ObservationRetention::default();
        let budget = ByteBudget::new(1_048_576).unwrap();
        let render = |view: &View, encoder: &ModelLiveEncoder| {
            let frame = history(
                &budget,
                &target,
                view,
                encoder,
                SessionObservation::Fact {
                    fact: retention.retain_fact(Arc::clone(&value)).unwrap(),
                    durable_fact_seq: 9,
                },
            )
            .unwrap();
            assert_eq!(retention.retained_bytes(), 0);
            serde_json::from_slice::<serde_json::Value>(frame.json.as_bytes()).unwrap()
        };
        let view = SurfaceView::published(ObservationCursor::default());
        let chat = View::Chat(view.cursor());
        let records = View::Records(view);
        let mut model = ModelLiveEncoder::default();
        let full = render(&records, &model);
        assert_eq!(full["body"]["fact"], serde_json::to_value(&value).unwrap());
        assert_eq!(render(&chat, &model), full);
        assert!(model.pages(&snapshot).count() > 1);
        assert_eq!(render(&chat, &model), full);

        let marker = ModelLiveSnapshot {
            prefix: ModelAttemptPrefix::default(),
            revision: 2,
            status: ModelLiveStatus::Committed { fact_seq: 7 },
            ..snapshot.clone()
        };
        assert_eq!(model.pages(&marker).count(), 1);
        assert_eq!(render(&records, &model), full);
        let result = render(&chat, &model);
        assert_eq!(
            result["body"],
            serde_json::json!({
                "kind":"model_settled", "durable_fact_seq":9,
                "request":{"seq":7,"timestamp_ms":11,"turn_id":"t","effect_id":"e",
                    "purpose":"conversation","settled_seq":7,"first_output_ms":5,
                    "elapsed_ms":17,"finish_reason":"stop"}
            })
        );
        assert!(!model.delivered(&SessionId::new("other").unwrap(), &value));
        for changed in [
            ModelLiveSnapshot {
                status: ModelLiveStatus::Committed { fact_seq: 8 },
                ..marker.clone()
            },
            ModelLiveSnapshot {
                effect_id: EffectId::new("other").unwrap(),
                ..marker.clone()
            },
            ModelLiveSnapshot {
                status: ModelLiveStatus::Abandoned,
                ..marker.clone()
            },
        ] {
            let mut other = ModelLiveEncoder::default();
            assert!(other.pages(&snapshot).count() > 1);
            assert_eq!(other.pages(&changed).count(), 1);
            assert_eq!(render(&chat, &other), full);
        }
        let mut slow = ModelLiveEncoder::default();
        snapshot.prefix = partial;
        assert!(slow.pages(&snapshot).count() > 1);
        assert_eq!(slow.pages(&marker).count(), 1);
        assert_eq!(render(&chat, &slow), full);
    }

    #[test]
    fn slow_subscriber_keeps_its_api_charge_and_releases_the_source_before_delivery() {
        let target =
            SessionId::new("x".repeat(rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES))
                .unwrap();
        for surface in [false, true] {
            let retention = ObservationRetention::default();
            let value = Arc::new(fact());
            let expected = expected(
                surface,
                &target,
                wire::Observation::<(), _>::Fact {
                    fact: &*value,
                    durable_fact_seq: u64::MAX,
                },
            );
            let budget = ByteBudget::new(expected.len()).unwrap();
            let old = Arc::downgrade(&value);
            let observe = |value| SessionObservation::Fact {
                fact: retention.retain_fact(value).unwrap(),
                durable_fact_seq: u64::MAX,
            };
            let frame = || {
                if surface {
                    HistoryFrame::Surface
                } else {
                    HistoryFrame::Direct(expected.len())
                }
            };
            let message = frame().encode(&budget, &target, observe(value)).unwrap();
            assert_eq!(message.json.as_bytes(), expected);
            assert!(old.upgrade().is_none());
            assert_eq!(retention.retained_bytes(), 0);
            let delayed = message.json.into_bytes();
            assert_eq!(budget.used(), expected.len());
            assert!(matches!(
                frame().encode(&budget, &target, observe(Arc::new(fact()))),
                Err(ApiError::Capacity)
            ));
            assert_eq!(retention.retained_bytes(), 0);
            drop(delayed);
            assert_eq!(budget.used(), 0);

            let original = fact();
            let replay = SessionFact::from_durable_parts(
                original.seq(),
                original.timestamp_ms(),
                original.body().clone(),
                original.indexed_length(),
            )
            .unwrap();
            assert_eq!(original, replay);
            let message = frame()
                .encode(&budget, &target, observe(Arc::new(replay)))
                .unwrap();
            assert_eq!(message.json.as_bytes(), expected);
        }
    }

    #[test]
    fn control_envelopes_keep_both_cursors_and_match_the_serde_wire_bytes() {
        let target = SessionId::new("session:live").unwrap();
        let retention = ObservationRetention::default();
        for surface in [false, true] {
            let value = Arc::new(
                AgentControlRecord::new(u64::MAX, u64::MAX, AgentControlRecordBody::InboxPaused)
                    .unwrap(),
            );
            let expected = expected(
                surface,
                &target,
                wire::Observation::<_, ()>::Control {
                    record: &*value,
                    fact_cursor: u64::MAX,
                    durable_control_seq: u64::MAX,
                },
            );
            let replay = AgentControlRecord::from_durable_parts(
                value.seq(),
                value.timestamp_ms(),
                value.body().clone(),
                value.encoded_len(),
            )
            .unwrap();
            assert!(replay.encoded_body().is_none());
            assert_eq!(replay, *value);
            for value in [value, Arc::new(replay)] {
                let old = Arc::downgrade(&value);
                let record = retention
                    .retain_controls(vec![value])
                    .unwrap()
                    .pop()
                    .unwrap();
                let observation = SessionObservation::Control {
                    record,
                    fact_cursor: u64::MAX,
                    durable_control_seq: u64::MAX,
                };
                let frame = if surface {
                    HistoryFrame::Surface
                } else {
                    HistoryFrame::Direct(expected.len())
                };
                let budget = ByteBudget::new(expected.len()).unwrap();
                let message = frame.encode(&budget, &target, observation).unwrap();
                assert_eq!(message.json.as_bytes(), expected);
                assert!(old.upgrade().is_none());
                assert_eq!(retention.retained_bytes(), 0);
                assert_eq!(budget.used(), expected.len());
                drop(message);
                assert_eq!(budget.used(), 0);
            }
        }
    }
}
