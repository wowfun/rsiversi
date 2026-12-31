//! Dispatch a response in order, overlapping only adjacent parallel-safe calls.
use super::*;
use futures_util::stream::FuturesUnordered;
use tokio::sync::{mpsc, watch};

type DriveResult<T> = std::result::Result<T, DriveFailure>;
type Completion = (
    usize,
    Arc<SessionFact>,
    ToolResultIdentity,
    DriveResult<ToolResult>,
);
const RESULT_QUEUE_BYTES: usize = 4 * 1024 * 1024;

impl ResponseCalls<'_> {
    fn can_overlap(&self) -> bool {
        match self {
            Self::Model(calls) => calls.len() > 1,
            Self::Reviewed(calls) => matches!(
                calls.as_slice(),
                [
                    (ToolPreparation::Ready(_), _),
                    (_, ToolScheduling::ParallelSafe),
                    ..
                ]
            ),
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Model(calls) => calls.len(),
            Self::Reviewed(calls) => calls.len(),
        }
    }
}

enum Outcome {
    Rejected(Box<SessionFactBody>),
    ShortCircuit(Box<ShortCircuitToolEffect>),
    Returned(Arc<SessionFact>, ToolResult),
    Retained(Arc<SessionFact>),
    Failed,
}

#[derive(Default)]
struct OrderedResults {
    ready: BTreeMap<usize, (Outcome, usize)>,
    next: usize,
    bytes: usize,
    retained: usize,
    failure: Option<DriveFailure>,
}

impl OrderedResults {
    fn receive(&mut self, batch: &ToolBatch<'_>, (index, intent, identity, result): Completion) {
        let (outcome, bytes) = match result {
            Ok(result) if index == self.next => (Outcome::Returned(intent, result), 0),
            Ok(result) => {
                if let Some(bytes) =
                    result.encoded_bytes_within(RESULT_QUEUE_BYTES.saturating_sub(self.bytes))
                {
                    (Outcome::Returned(intent, result), bytes)
                } else {
                    self.retained += 1;
                    (Outcome::Retained(intent), 0)
                }
            }
            Err(error) => {
                if matches!(
                    batch.composition.tools().query(&identity),
                    Ok(RetainedToolResult::Absent)
                ) {
                    batch.driver.clear_tracked_tool(batch.claim, &identity);
                }
                self.failure.get_or_insert(error);
                (Outcome::Failed, 0)
            }
        };
        self.bytes += bytes;
        self.ready.insert(index, (outcome, bytes));
    }

    async fn publish(
        &mut self,
        batch: &ToolBatch<'_>,
        fold: &mut ModelContextState,
        settled: &mut Vec<SettledToolCall>,
    ) {
        while let Some((outcome, bytes)) = self.ready.remove(&self.next) {
            self.next += 1;
            self.bytes -= bytes;
            let result = match outcome {
                Outcome::Rejected(body) => {
                    batch
                        .driver
                        .publish_tool_rejection(batch.claim, fold, *body)
                        .await
                }
                Outcome::ShortCircuit(short) => {
                    batch
                        .driver
                        .execute_short_circuit_tool(batch.claim, batch.composition, fold, *short)
                        .await
                }
                Outcome::Returned(intent, result) => {
                    batch
                        .driver
                        .publish_tool_result(batch.claim, batch.composition, fold, intent, result)
                        .await
                }
                Outcome::Retained(intent) => {
                    self.retained -= 1;
                    let SessionFactBody::ToolIntent { identity, .. } = intent.body() else {
                        unreachable!("a prepared Tool effect carries its published intent")
                    };
                    match batch.composition.tools().query(identity) {
                        Ok(RetainedToolResult::Returned(result)) => {
                            batch
                                .driver
                                .publish_tool_result(
                                    batch.claim,
                                    batch.composition,
                                    fold,
                                    intent,
                                    result,
                                )
                                .await
                        }
                        Ok(_) => Err(DriveFailure::Turn(TurnOutcome::Interrupted {
                            effect: Some(EffectKind::Tool),
                            reason:
                                "completed parallel Tool result unavailable from its pinned owner"
                                    .into(),
                        })),
                        Err(error) => Err(tool_failure(&error)),
                    }
                }
                Outcome::Failed => continue,
            };
            match result {
                Ok(call) => settled.push(call),
                Err(error) => {
                    self.failure.get_or_insert(error);
                }
            }
        }
    }
}

impl ToolBatch<'_> {
    async fn execute(&self, index: usize, effect: PreparedToolEffect) -> Completion {
        let result = self
            .driver
            .start_tool_raw(
                &effect.effect_id,
                effect.prepared,
                &effect.identity,
                self.composition,
                self.claim,
                self.jobs,
                ToolScheduling::ParallelSafe,
                self.policy.sandbox,
                self.cancellation,
                self.stop,
                None,
            )
            .await;
        (index, effect.intent, effect.identity, result)
    }

    pub(super) async fn dispatch(
        &mut self,
        mut calls: ResponseCalls<'_>,
        fold: &mut ModelContextState,
    ) -> DriveResult<Vec<SettledToolCall>> {
        let limit = self.driver.parallelism.limit().await?;
        let mut settled = Vec::with_capacity(calls.len());
        let single = calls.len() == 1;
        while calls.len() != 0 {
            if matches!(calls, ResponseCalls::Model(_)) {
                self.driver
                    .turns
                    .refresh_working_directory(self.claim)
                    .await
                    .map_err(fatal)?;
            }
            let scheduling = self.next_scheduling(&mut calls, single).await;
            if scheduling == ToolScheduling::ParallelSafe && limit > 1 && calls.can_overlap() {
                self.run_parallel(&mut calls, limit, fold, &mut settled)
                    .await?;
            } else {
                let pending = self.prepare_next(&mut calls, scheduling).await?;
                settled.push(self.run_tool(fold, pending, scheduling).await?);
            }
        }
        Ok(settled)
    }

    async fn run_tool(
        &self,
        fold: &mut ModelContextState,
        pending: ToolPreparation,
        scheduling: ToolScheduling,
    ) -> DriveResult<SettledToolCall> {
        let claim = &*self.claim;
        let composition = self.composition;
        let pending = match pending {
            ToolPreparation::Ready(pending) => pending,
            ToolPreparation::ShortCircuit(short) => {
                return self
                    .driver
                    .execute_short_circuit_tool(claim, composition, fold, short)
                    .await;
            }
            ToolPreparation::Rejected(body) => {
                return self.driver.publish_tool_rejection(claim, fold, *body).await;
            }
        };
        let prepared = self
            .driver
            .publish_tool_start(claim, composition, fold, pending)
            .await?;
        let identity = prepared.identity;
        let (result, nested_results) = match self
            .driver
            .start_tool(
                &prepared.effect_id,
                prepared.prepared,
                &identity,
                composition,
                claim,
                self.jobs,
                scheduling,
                self.policy,
                self.cancellation,
                self.stop,
                match prepared.intent.body() {
                    SessionFactBody::ToolIntent {
                        program_role: rsi_tools_protocol::ToolProgramRole::Coordinator,
                        arguments,
                        ..
                    } => Some((
                        &mut *fold,
                        super::program::coordinator_sandbox(self.policy.sandbox, arguments),
                    )),
                    _ => None,
                },
            )
            .await
        {
            Ok(result) => result,
            Err(failure) => {
                if matches!(
                    composition.tools().query(&identity),
                    Ok(RetainedToolResult::Absent)
                ) {
                    self.driver.clear_tracked_tool(claim, &identity);
                }
                return Err(failure);
            }
        };
        let fact = self
            .driver
            .publish_tool_result(claim, composition, fold, prepared.intent, result)
            .await?;
        if !nested_results.is_empty() {
            self.driver
                .after_tools(
                    claim,
                    composition,
                    fold,
                    None,
                    &nested_results,
                    self.cancellation,
                    self.stop,
                )
                .await?;
        }
        Ok(fact)
    }

    async fn next_scheduling(&self, calls: &mut ResponseCalls<'_>, single: bool) -> ToolScheduling {
        match calls {
            ResponseCalls::Reviewed(prepared) => prepared.as_slice()[0].1,
            ResponseCalls::Model(proposed) => {
                let (call, registered) = &proposed.as_slice()[0];
                if single {
                    *registered
                } else {
                    self.composition
                        .call_scheduling(call, *registered, self.cancellation)
                        .await
                }
            }
        }
    }

    async fn prepare_next(
        &self,
        calls: &mut ResponseCalls<'_>,
        scheduling: ToolScheduling,
    ) -> DriveResult<ToolPreparation> {
        let pending = match calls {
            ResponseCalls::Reviewed(prepared) => prepared.next().expect("scheduled call").0,
            ResponseCalls::Model(proposed) => {
                let call = proposed.next().expect("scheduled call").0;
                self.driver
                    .prepare_tool_call(
                        &rsi_agent_session_protocol::ToolOrigin::Model {
                            effect_id: self.source.clone(),
                        },
                        self.claim,
                        self.composition,
                        ToolInput::Model(call),
                        scheduling,
                        false,
                        self.policy,
                        self.cancellation,
                        self.stop,
                    )
                    .await?
            }
        };
        if self.stop.is_cancelled() {
            return Err(DriveFailure::Stopped);
        }
        if self.cancellation.is_cancelled() {
            return Err(DriveFailure::Turn(TurnOutcome::Cancelled));
        }
        Ok(pending)
    }

    async fn prepare(
        &self,
        remaining: &mut ResponseCalls<'_>,
        mut admitted: watch::Receiver<usize>,
        ready: mpsc::Sender<(usize, DriveResult<ToolPreparation>)>,
    ) {
        for index in 0..remaining.len() {
            if admitted.wait_for(|end| index < *end).await.is_err() {
                return;
            }
            // The first call was just classified by dispatch. A new barrier
            // stays in the queue until all already started siblings drain.
            if index != 0
                && self.next_scheduling(remaining, false).await != ToolScheduling::ParallelSafe
            {
                return;
            }
            let outcome = self
                .prepare_next(remaining, ToolScheduling::ParallelSafe)
                .await;
            let failed = outcome.is_err();
            if ready.send((index, outcome)).await.is_err() || failed {
                return;
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn run_parallel(
        &self,
        remaining: &mut ResponseCalls<'_>,
        batch_limit: usize,
        fold: &mut ModelContextState,
        settled: &mut Vec<SettledToolCall>,
    ) -> DriveResult<()> {
        let count = remaining.len();
        let limit = batch_limit.min(count);
        let mut running = FuturesUnordered::new();
        let mut results = OrderedResults::default();
        {
            let (admission, horizon) = watch::channel(0);
            let (sender, mut ready) = mpsc::channel(limit);
            let preparation = self.prepare(remaining, horizon, sender);
            let dispatch = async {
                let mut admitted = 0;
                let mut received = 0;
                let mut wave = Vec::new();
                loop {
                    results.publish(self, fold, settled).await;
                    if self.stop.is_cancelled() {
                        results.failure.get_or_insert(DriveFailure::Stopped);
                    } else if self.cancellation.is_cancelled() {
                        results
                            .failure
                            .get_or_insert(DriveFailure::Turn(TurnOutcome::Cancelled));
                    }
                    if results.failure.is_some() {
                        break;
                    }
                    let occupied = running.len() + (admitted - received);
                    let free = (limit - occupied).min(2 * limit - occupied - results.ready.len());
                    if admitted < count
                        && free > 0
                        && results.retained == 0
                        && results.bytes < RESULT_QUEUE_BYTES
                    {
                        admitted += free.min(count - admitted);
                        admission.send_replace(admitted);
                    }
                    tokio::select! { biased;
                        Some(completed) = running.next() => {
                            results.receive(self, completed);
                            continue;
                        }
                        n = ready.recv_many(&mut wave, admitted - received), if admitted > received => {
                            if n == 0 { break; }
                            received += n;
                        }
                        else => break,
                    }
                    let mut pending = Vec::with_capacity(wave.len());
                    for (index, outcome) in wave.drain(..) {
                        match outcome {
                            Ok(ToolPreparation::Ready(effect)) => pending.push((index, effect)),
                            Ok(ToolPreparation::ShortCircuit(short)) => {
                                let bytes = if index == results.next {
                                    0
                                } else {
                                    short
                                        .result
                                        .encoded_bytes_within(usize::MAX)
                                        .unwrap_or(RESULT_QUEUE_BYTES)
                                };
                                results.bytes = results.bytes.saturating_add(bytes);
                                results
                                    .ready
                                    .insert(index, (Outcome::ShortCircuit(Box::new(short)), bytes));
                            }
                            Ok(ToolPreparation::Rejected(body)) => {
                                let bytes = if index == results.next {
                                    0
                                } else {
                                    rsi_agent_session_protocol::compact_json_len(&*body)
                                        .unwrap_or(RESULT_QUEUE_BYTES)
                                };
                                results.bytes = results.bytes.saturating_add(bytes);
                                results
                                    .ready
                                    .insert(index, (Outcome::Rejected(body), bytes));
                            }
                            Err(error) => {
                                results.failure = Some(error);
                            }
                        }
                    }
                    if results.failure.is_some()
                        || pending.is_empty()
                        || self.stop.is_cancelled()
                        || self.cancellation.is_cancelled()
                    {
                        continue;
                    }
                    match self
                        .driver
                        .publish_parallel_tool_starts(self.claim, self.composition, fold, pending)
                        .await
                    {
                        Ok(effects) => running.extend(
                            effects
                                .into_iter()
                                .map(|(index, effect)| self.execute(index, effect)),
                        ),
                        Err(error) => {
                            results.failure = Some(error);
                        }
                    }
                }
            };
            // Preparation and publication both use Session admission. Keep polling
            // them on this task while either is waiting on the other's transaction.
            tokio::pin!(dispatch);
            tokio::select! {
                () = &mut dispatch => {},
                () = preparation => dispatch.await,
            }
        }
        while let Some(completed) = running.next().await {
            results.receive(self, completed);
            results.publish(self, fold, settled).await;
        }
        results.failure.map_or(Ok(()), Err)
    }
}
