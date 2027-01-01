use crate::{
    client::{self, BoundSession, Handle},
    wire::{self, Failure, HandleReply, HandleRequest, Operation},
};
use futures_util::StreamExt as _;
use rsi_agent_session_protocol::{AgentControlRecord, SessionFact, SessionId};
use rsi_agent_turn_protocol::{ObservationCursor, SessionObservation, TurnError};
use rsi_api_protocol::{ApiError, ApiMessage, ApiOutput, ApiStream};
use rsi_session_protocol::SessionObservationStream;
use rsi_session_protocol::{InteractionStream, SessionError};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{collections::BTreeSet, sync::Arc};

pub(super) async fn open<I: Serialize + Sync>(
    handle: &Handle,
    operation: Operation,
    input: I,
) -> rsi_session_protocol::Result<(Arc<BoundSession>, ApiStream)> {
    let spec = operation.spec();
    let session = handle.session.clone();
    let request = HandleRequest {
        target: &session.target,
        input,
    };
    let input = session
        .state
        .api
        .input_budget(spec.class)
        .encode(&request, spec.maximum_request_bytes)
        .map_err(SessionError::Api)?;
    match session.state.api.call(&spec, input).await {
        Ok(ApiOutput::Stream(stream)) => Ok((session, stream)),
        Ok(ApiOutput::Reply(_)) => Err(client::malformed(operation)),
        Err(error) => Err(stream_error(operation, error)),
    }
}
pub(super) fn stream_error(operation: Operation, error: ApiError) -> SessionError {
    match error {
        ApiError::Domain(body) => rsi_counters::observe!(
            Serialization,
            serde_json::from_slice::<Failure>(body.as_bytes())
        )
        .map_err(|_| client::malformed(operation))
        .and_then(|failure| client::failure(operation, failure))
        .unwrap_or_else(|error| error),
        error => SessionError::Api(error),
    }
}
fn decode<T: DeserializeOwned>(
    target: &SessionId,
    operation: Operation,
    message: &ApiMessage,
) -> rsi_session_protocol::Result<T> {
    if message.binary.is_some() {
        return Err(client::malformed(operation));
    }
    rsi_counters::observe!(Serialization);
    let reply: HandleReply<T> = serde_json::from_slice(message.json.as_bytes())
        .map_err(|_| client::malformed(operation))?;
    if &reply.target != target {
        return Err(client::malformed(operation));
    }
    Ok(reply.body)
}
fn retention_error(error: &TurnError) -> SessionError {
    match error {
        TurnError::Capacity => SessionError::Capacity,
        _ => SessionError::Backend("Session observation retention failed".into()),
    }
}

pub(super) async fn scheduled_tasks(
    state: &client::State,
) -> rsi_session_protocol::Result<rsi_session_protocol::ScheduleCatalogStream> {
    use rsi_session_protocol::ScheduleCatalogUpdate;
    let operation = Operation::ScheduledTasksObserve;
    let spec = operation.spec();
    let input = state
        .api
        .input_budget(spec.class)
        .encode(&(), spec.maximum_request_bytes)
        .map_err(SessionError::Api)?;
    let ApiOutput::Stream(mut stream) = state
        .api
        .call(&spec, input)
        .await
        .map_err(|reason| stream_error(operation, reason))?
    else {
        return Err(client::malformed(operation));
    };
    Ok(Box::pin(async_stream::try_stream! {
        let mut available = 0u32;
        let mut previous = None;
        while let Some(message) = stream.next().await {
            let message = message.map_err(|reason| stream_error(operation, reason))?;
            if message.binary.is_some() { Err(client::malformed(operation))?; }
            let update: ScheduleCatalogUpdate = rsi_counters::observe!(Serialization, serde_json::from_slice(message.json.as_bytes()))
                .map_err(|_| client::malformed(operation))?;
            match &update {
                ScheduleCatalogUpdate::Page { index, sessions } => {
                    if *index > available || previous.is_some_and(|old| old >= *index)
                        || sessions.is_empty() || sessions.iter().any(|group| group.reminders.is_empty())
                        || rsi_session_protocol::ScheduledSession::validate_page(sessions, None, None).is_err() {
                        Err(client::malformed(operation))?;
                    }
                    previous = Some(*index);
                    if *index == available { available = available.checked_add(1).ok_or_else(|| client::malformed(operation))?; }
                }
                ScheduleCatalogUpdate::Complete { pages } => {
                    if *pages > available || previous.is_some_and(|index| index >= *pages) { Err(client::malformed(operation))?; }
                    available = *pages;
                    previous = None;
                }
            }
            drop(message);
            yield update;
        }
        Err(client::malformed(operation))?;
    }))
}

pub(super) async fn terminal_output(
    handle: &Handle,
    request: rsi_session_protocol::terminal::Request,
) -> rsi_session_protocol::Result<
    impl futures_util::Stream<
        Item = rsi_session_protocol::Result<rsi_session_protocol::terminal::OutputPage>,
    > + use<>,
> {
    use rsi_session_protocol::terminal::{
        Operation as PtyOperation, OutputPage, PtyError, Request,
    };
    let Request::Operate {
        operation:
            PtyOperation::Read {
                terminal,
                attachment,
                stream_epoch,
                cursor,
                wait_for_output,
            },
    } = request
    else {
        return Err(PtyError::Invalid(
            "terminal output observation accepts only read operations".into(),
        )
        .into());
    };
    let mut read = wire::TerminalRead {
        format: wire::TerminalFormat::Text,
        terminal,
        attachment,
        stream_epoch,
        cursor,
        wait_for_output,
    };
    let op = Operation::TerminalOutput;
    let (session, mut source) = open(handle, op, &read).await?;
    Ok(async_stream::try_stream! {
        while let Some(message) = source.next().await {
            let message = message.map_err(|error| stream_error(op, error))?;
            let page: OutputPage = decode(&session.target, op, &message)?;
            drop(message);
            page.validate().map_err(|_| client::malformed(op))?;
            if !page.follows(&read.terminal, &read.attachment, read.stream_epoch, read.cursor) {
                Err(client::malformed(op))?;
            }
            read.stream_epoch = page.stream_epoch;
            read.cursor = page.next_cursor;
            yield page;
        }
    })
}

pub(super) fn job_roster(
    operation: Operation,
    rows: Vec<rsi_session_protocol::JobRosterRow>,
) -> rsi_session_protocol::Result<Vec<rsi_session_protocol::JobRosterRow>> {
    if rows.len() > rsi_session_protocol::MAXIMUM_BACKGROUND_JOBS
        || rows.iter().any(|r| r.validate().is_err())
    {
        return Err(client::malformed(operation));
    }
    Ok(rows)
}

pub(super) async fn jobs(
    handle: &Handle,
) -> rsi_session_protocol::Result<rsi_session_protocol::BackgroundJobsStream> {
    let operation = Operation::JobsObserve;
    let (session, mut source) = open(handle, operation, ()).await?;
    Ok(Box::pin(async_stream::try_stream! {
        while let Some(message) = source.next().await {
            let message = message.map_err(|error| stream_error(operation, error))?;
            let rows = job_roster(operation, decode(&session.target, operation, &message)?)?;
            drop(message);
            yield rows;
        }
    }))
}

pub(super) async fn job_output(
    handle: &Handle,
    job: &rsi_session_protocol::JobOutputTarget,
) -> rsi_session_protocol::Result<rsi_session_protocol::JobOutputStream> {
    let operation = Operation::ObserveJobOutput;
    let (session, mut source) = open(handle, operation, job).await?;
    Ok(Box::pin(async_stream::try_stream! {
        while let Some(message) = source.next().await {
            let message = message.map_err(|error| stream_error(operation, error))?;
            let sample: rsi_agent_turn_protocol::JobPreview = decode(&session.target, operation, &message)?;
            drop(message);
            for tail in [&sample.stdout, &sample.stderr] {
                tail.validate(rsi_session_protocol::JOB_OUTPUT_TAIL_BYTES).map_err(|_|client::malformed(operation))?;
            }
            yield sample;
        }
    }))
}

pub(super) async fn goal(
    handle: &Handle,
) -> rsi_session_protocol::Result<rsi_session_protocol::GoalStream> {
    let operation = Operation::GoalObserve;
    let (session, mut source) = open(handle, operation, ()).await?;
    Ok(Box::pin(async_stream::try_stream! {
        while let Some(message) = source.next().await {
            let message = message.map_err(|error| stream_error(operation, error))?;
            let state: rsi_goal::GoalLiveState = decode(&session.target, operation, &message)?;
            state.validate().map_err(|_| client::malformed(operation))?;
            drop(message);
            yield state;
        }
    }))
}

pub(super) async fn draft(
    handle: &Handle,
) -> rsi_session_protocol::Result<rsi_session_protocol::DraftRevisionStream> {
    let operation = Operation::DraftObserve;
    let (session, mut source) = open(handle, operation, ()).await?;
    Ok(Box::pin(async_stream::try_stream! {
        let mut previous = None;
        while let Some(message) = source.next().await {
            let message = message.map_err(|error| stream_error(operation, error))?;
            let revision: Option<u64> = decode(&session.target, operation, &message)?;
            if let Some(next) = revision {
                if previous.is_some_and(|old| next <= old) { Err(client::malformed(operation))?; }
                previous = Some(next);
            }
            drop(message);
            yield revision;
            if revision.is_none() { return; }
        }
        Err(client::malformed(operation))?;
    }))
}

pub(super) async fn projections(
    handle: &Handle,
) -> rsi_session_protocol::Result<rsi_session_protocol::ProjectionStream> {
    let operation = Operation::Projections;
    let (session, mut source) = open(handle, operation, ()).await?;
    Ok(Box::pin(async_stream::try_stream! {
        let mut cursor = None;
        while let Some(message) = source.next().await {
            let message = message.map_err(|error| stream_error(operation, error))?;
            let reservation = session.state.projections.reserve_decode()?;
            let snapshot: rsi_agent_session_protocol::SessionProjectionSnapshot = decode(&session.target, operation, &message)?;
            let retained = retain_projection(reservation, &session.target, &mut cursor, snapshot)?;
            drop(message);
            yield retained;
        }
    }))
}
pub(super) fn retain_projection(
    reservation: rsi_session_protocol::ProjectionCollection,
    target: &SessionId,
    cursor: &mut Option<rsi_agent_session_protocol::ProjectionCursor>,
    snapshot: rsi_agent_session_protocol::SessionProjectionSnapshot,
) -> rsi_session_protocol::Result<rsi_session_protocol::ProjectionSnapshot> {
    if snapshot.session_id() != target
        || cursor.is_some_and(|previous| !snapshot.cursor().can_follow(previous))
    {
        return Err(client::malformed(Operation::Projections));
    }
    *cursor = Some(snapshot.cursor());
    reservation.retain(snapshot)
}

pub(super) async fn observe(
    handle: &Handle,
    cursor: ObservationCursor,
) -> rsi_session_protocol::Result<SessionObservationStream> {
    let (session, mut source) = open(handle, Operation::Observe, cursor).await?;
    let mut history = History::new(cursor);
    Ok(Box::pin(async_stream::try_stream! {
        while let Some(message) = source.next().await {
            let message = message.map_err(|error| stream_error(Operation::Observe, error))?;
            let update: wire::Observation<AgentControlRecord, SessionFact> = decode(&session.target, Operation::Observe, &message)?;
            let retained = history.retain(&session.state, update)?;
            drop(message);
            yield retained;
        }
    }))
}
pub(super) struct History {
    observed: ObservationCursor,
    durable: ObservationCursor,
}
impl History {
    pub(super) fn new(cursor: ObservationCursor) -> Self {
        Self {
            observed: cursor,
            durable: cursor,
        }
    }
    pub(super) fn retain(
        &mut self,
        state: &client::State,
        update: wire::Observation<AgentControlRecord, SessionFact>,
    ) -> rsi_session_protocol::Result<SessionObservation> {
        Ok(match update {
            wire::Observation::Control {
                record,
                fact_cursor,
                durable_control_seq,
            } => {
                advance(
                    &mut self.observed.control_seq,
                    &mut self.durable.control_seq,
                    record.seq(),
                    durable_control_seq,
                )?;
                let record = state
                    .observations
                    .retain_controls(vec![Arc::new(record)])
                    .map_err(|error| retention_error(&error))?
                    .pop()
                    .expect("one admitted control");
                SessionObservation::Control {
                    record,
                    fact_cursor,
                    durable_control_seq,
                }
            }
            wire::Observation::Fact {
                fact,
                durable_fact_seq,
            } => {
                advance(
                    &mut self.observed.fact_seq,
                    &mut self.durable.fact_seq,
                    fact.seq(),
                    durable_fact_seq,
                )?;
                let fact = state
                    .observations
                    .retain_fact(Arc::new(fact))
                    .map_err(|error| retention_error(&error))?;
                SessionObservation::Fact {
                    fact,
                    durable_fact_seq,
                }
            }
        })
    }
}
fn advance(
    observed: &mut u64,
    durable: &mut u64,
    sequence: u64,
    watermark: u64,
) -> rsi_session_protocol::Result<()> {
    if observed.checked_add(1) != Some(sequence) || watermark < sequence || watermark < *durable {
        return Err(client::malformed(Operation::Observe));
    }
    *observed = sequence;
    *durable = watermark;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Interactions {
    approvals: Vec<rsi_session_protocol::PendingApproval>,
    questions: Vec<rsi_session_protocol::PendingQuestion>,
    response: Option<rsi_session_protocol::PendingResponse>,
}
impl Interactions {
    pub(super) async fn retain(
        self,
        handle: &BoundSession,
        verified: &mut BTreeSet<String>,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::InteractionSnapshot> {
        if self
            .questions
            .iter()
            .any(|q| q.request.session_id() != handle.target.as_str())
            || self
                .response
                .as_ref()
                .is_some_and(|r| r.request.session_id != handle.target)
        {
            return Err(client::malformed(Operation::Interactions));
        }
        let retained = handle
            .state
            .interactions
            .retain(self.approvals, self.questions, self.response)
            .map_err(|error| match error {
                SessionError::Invalid(_) => client::malformed(Operation::Interactions),
                other => other,
            })?;
        handle.verify_owners(retained.approvals(), verified).await?;
        Ok(retained)
    }
}
pub(super) async fn interactions(
    handle: &Handle,
) -> rsi_session_protocol::Result<InteractionStream> {
    let (session, mut source) = open(handle, Operation::Interactions, ()).await?;
    let mut verified = BTreeSet::from([session.target.to_string()]);
    Ok(Box::pin(async_stream::try_stream! {
        while let Some(message) = source.next().await {
            let message = message.map_err(|error| stream_error(Operation::Interactions, error))?;
            let body: Interactions = decode(&session.target, Operation::Interactions, &message)?;
            drop(message);
            let retained = body.retain(&session, &mut verified).await?;
            yield retained;
        }
    }))
}

pub(super) async fn export(
    handle: &Handle,
    options: rsi_session_protocol::export::ExportOptions,
) -> rsi_session_protocol::Result<rsi_session_protocol::export::ExportStream> {
    use rsi_session_protocol::export::{ExportEvent, ExportVerifier};
    let operation = Operation::Export;
    let (session, mut source) = open(handle, operation, &options).await?;
    Ok(Box::pin(async_stream::try_stream! {
        let mut verifier = ExportVerifier::default();
        while let Some(message) = source.next().await {
            let message = message.map_err(|error| stream_error(operation, error))?;
            let event: ExportEvent = decode(&session.target, operation, &message)?;
            verifier.accept(&event, Some((&session.target, &options)))?;
            drop(message);
            yield event;
        }
        verifier.finish()?;
    }))
}

pub(super) async fn models(
    handle: &Handle,
) -> rsi_session_protocol::Result<rsi_session_protocol::ModelLiveStream> {
    let operation = Operation::ModelObserve;
    let (session, mut source) = open(handle, operation, ()).await?;
    Ok(Box::pin(async_stream::try_stream! {
        let mut model = Models::default();
        while let Some(message) = source.next().await {
            let message = message.map_err(|error| stream_error(operation, error))?;
            let page: rsi_agent_turn_protocol::ModelLivePage = decode(&session.target, operation, &message)?;
            if let Some(snapshot) = model.page(&session.state, &session.target, page)? {
                drop(message);
                yield snapshot;
            }
        }
        model.finish()?;
    }))
}

#[derive(Default)]
pub(super) struct Models(rsi_agent_turn_protocol::ModelLiveDecoder);

impl Models {
    pub(super) fn page(
        &mut self,
        state: &client::State,
        target: &SessionId,
        page: rsi_agent_turn_protocol::ModelLivePage,
    ) -> rsi_session_protocol::Result<Option<rsi_agent_turn_protocol::ObservedModel>> {
        if &page.session_id != target {
            return Err(client::malformed(Operation::ModelObserve));
        }
        self.0
            .push(&state.observations, page)
            .map_err(|error| match error {
                TurnError::Capacity => SessionError::Capacity,
                _ => client::malformed(Operation::ModelObserve),
            })
    }

    pub(super) fn finish(&self) -> rsi_session_protocol::Result<()> {
        self.0
            .finish()
            .map_err(|_| client::malformed(Operation::ModelObserve))
    }
}
