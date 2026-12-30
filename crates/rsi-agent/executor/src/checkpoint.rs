//! Fair, bounded scheduling for optional per-Session context checkpoints.

use rsi_agent_composition_protocol::AgentCompositionPin;
use rsi_agent_context::{ContextLimits, ContextPage, ModelContextState};
use rsi_agent_session_protocol::SessionId;
use rsi_agent_turn_protocol::{CheckpointMinimum, ContextCheckpoint, TurnClaim, TurnExecution};
use rsi_counters::Mutex;
use std::collections::{BTreeMap, VecDeque};
use std::io::Write as _;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::Instant;

const MAXIMUM_PENDING_SESSIONS: usize = 256;
const CHECKPOINT_MAINTENANCE_TIMEOUT: Duration = Duration::from_secs(30);
const CHECKPOINT_QUIET_PERIOD: Duration = Duration::from_millis(200);

#[derive(Clone, Debug)]
pub(super) struct CheckpointRequest {
    claim: TurnClaim,
    limits: ContextLimits,
    composition: AgentCompositionPin,
    budget: rsi_agent_context::ContextBudget,
    minimum: CheckpointMinimum,
    submitted: Instant,
}

impl CheckpointRequest {
    pub(super) fn new(
        claim: TurnClaim,
        limits: ContextLimits,
        composition: AgentCompositionPin,
        budget: rsi_agent_context::ContextBudget,
        min_facts: u64,
        min_bytes: usize,
    ) -> Self {
        Self {
            claim,
            limits,
            composition,
            budget,
            submitted: Instant::now(),
            minimum: CheckpointMinimum {
                facts: min_facts,
                bytes: min_bytes,
            },
        }
    }

    fn open(&self) -> Result<ModelContextState, CheckpointFailure> {
        ModelContextState::open(
            self.composition.context_builder(),
            self.claim.header().clone(),
            self.limits,
            self.budget.clone(),
        )
        .map_err(|error| context_outcome(&error))
    }

    fn session_id(&self) -> &SessionId {
        self.claim.session_id()
    }
}

#[derive(Debug)]
struct SchedulerState {
    // The single writer leaves its key at the front until it finishes.
    queue: VecDeque<SessionId>,
    pending: BTreeMap<SessionId, CheckpointRequest>,
    accepting: bool,
    retained: Option<ModelContextState>,
}

/// One writer queue that coalesces per Session and stays fair across Sessions.
#[derive(Debug)]
pub(super) struct CheckpointScheduler {
    state: Mutex<SchedulerState>,
    changed: Notify,
}

impl CheckpointScheduler {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(SchedulerState {
                queue: VecDeque::new(),
                pending: BTreeMap::new(),
                accepting: true,
                retained: None,
            }),
            changed: Notify::new(),
        }
    }

    pub(super) fn take_for_claim(
        &self,
        claim: &TurnClaim,
        builder: &rsi_agent_context::ContextBuilderIdentity,
        limits: ContextLimits,
    ) -> Option<ModelContextState> {
        let fold = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retained
            .take()?;
        let through = fold.through_seq();
        (through < claim.accepted_seq()
            && through <= claim.live_seq()
            && fold.reusable_for(claim.header(), builder, limits))
        .then_some(fold)
    }

    pub(super) fn schedule(&self, request: CheckpointRequest, retained: Option<ModelContextState>) {
        let _retired;
        let session_id = request.session_id();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.accepting {
            return;
        }
        if let Some(fold) = retained {
            _retired = state.retained.replace(fold);
        }
        if let Some(pending) = state.pending.get_mut(session_id) {
            *pending = request;
            return;
        }
        if state.queue.front() == Some(session_id) {
            state.pending.insert(session_id.clone(), request);
            return;
        }
        if state.queue.len() >= MAXIMUM_PENDING_SESSIONS {
            return;
        }
        let wake = state.queue.is_empty();
        state.queue.push_back(session_id.clone());
        state.pending.insert(session_id.clone(), request);
        drop(state);
        if wake {
            self.changed.notify_one();
        }
    }

    fn encode_retained(
        &self,
        request: &CheckpointRequest,
        target: u64,
    ) -> Option<Result<Option<ContextCheckpoint>, CheckpointFailure>> {
        let fold = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retained
            .take_if(|fold| fold.header().session_id() == request.session_id())?;
        // No builder callbacks or encoding under the queue lock. A newer Turn
        // may publish its own prefix in the meantime and always takes priority.
        let result = (fold.through_seq() == target
            && fold.reusable_for(
                request.claim.header(),
                request.composition.context_builder().identity(),
                request.limits,
            ))
        .then(|| encode(&fold));
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.retained.is_none() {
            state.retained = Some(fold);
        }
        result
    }

    pub(super) fn close(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.accepting = false;
        drop(state);
        self.changed.notify_waiters();
    }

    async fn next(&self) -> Option<CheckpointRequest> {
        let mut waited = false;
        loop {
            // Register the close generation before checking the queue.
            let changed = self.changed.notified();
            let deadline = {
                let mut state = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let SchedulerState {
                    queue,
                    pending,
                    accepting,
                    ..
                } = &mut *state;
                if let Some(session_id) = queue.front() {
                    let request = &pending[session_id];
                    let due = request.submitted + CHECKPOINT_QUIET_PERIOD;
                    if !*accepting || request.minimum.facts == 1 || due <= Instant::now() {
                        return pending.remove(session_id);
                    }
                    if waited {
                        // A newer request moved this deadline while we slept.
                        // Let other Sessions use their elapsed quiet time.
                        queue.rotate_left(1);
                        waited = false;
                        continue;
                    }
                    Some(due)
                } else if *accepting {
                    None
                } else {
                    return None;
                }
            };
            if let Some(deadline) = deadline {
                tokio::select! {
                    () = changed => {}
                    () = tokio::time::sleep_until(deadline) => waited = true,
                }
            } else {
                changed.await;
            }
        }
    }

    fn finish(&self, session_id: &SessionId) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = state.queue.pop_front().expect("checkpoint in flight");
        debug_assert_eq!(&active, session_id);
        if state.pending.contains_key(&active) {
            state.queue.push_back(active);
        }
    }
}

struct InFlightCheckpoint<'a> {
    scheduler: &'a CheckpointScheduler,
    session_id: &'a SessionId,
}

impl Drop for InFlightCheckpoint<'_> {
    fn drop(&mut self) {
        self.scheduler.finish(self.session_id);
    }
}

pub(super) async fn run_checkpoint_writer(
    turns: Arc<dyn TurnExecution>,
    scheduler: Arc<CheckpointScheduler>,
) {
    while let Some(request) = scheduler.next().await {
        let in_flight = InFlightCheckpoint {
            scheduler: &scheduler,
            session_id: request.session_id(),
        };
        let result = save_checkpoint(&scheduler, &turns, &request).await;
        drop(in_flight);
        if let Err((phase, failure)) = result
            && failure != CheckpointFailure::Declined
        {
            let warning = format!(
                "{}\n",
                serde_json::json!({
                    "event": "executor_checkpoint_failed",
                    "session": request.session_id(),
                    "phase": phase,
                    "reason": failure
                })
            );
            let _ = std::io::stderr().lock().write_all(warning.as_bytes());
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CheckpointFailure {
    Declined,
    Capacity,
    Storage,
    Invalid,
    Cancelled,
    Timeout,
}

pub(super) async fn save_checkpoint(
    scheduler: &CheckpointScheduler,
    turns: &Arc<dyn TurnExecution>,
    request: &CheckpointRequest,
) -> Result<(), (&'static str, CheckpointFailure)> {
    let deadline = tokio::time::Instant::now() + CHECKPOINT_MAINTENANCE_TIMEOUT;
    let checkpoint = tokio::time::timeout_at(
        deadline,
        build_context_checkpoint(scheduler, turns, request),
    )
    .await
    .unwrap_or(Err(CheckpointFailure::Timeout))
    .map_err(|failure| ("rebuild", failure))?;
    if let Some(checkpoint) = checkpoint {
        tokio::time::timeout_at(
            deadline,
            turns.write_context_checkpoint(&request.claim, checkpoint),
        )
        .await
        .map_err(|_| ("write", CheckpointFailure::Timeout))?
        .map_err(|error| ("write", turn_outcome(&error)))?;
    }
    Ok(())
}

fn turn_outcome(error: &rsi_agent_turn_protocol::TurnError) -> CheckpointFailure {
    use rsi_agent_turn_protocol::TurnError;
    match error {
        TurnError::Capacity => CheckpointFailure::Capacity,
        TurnError::Cancelled => CheckpointFailure::Cancelled,
        TurnError::StaleClaim | TurnError::ShuttingDown => CheckpointFailure::Declined,
        TurnError::Store(_) | TurnError::Flush(_) => CheckpointFailure::Storage,
        _ => CheckpointFailure::Invalid,
    }
}
fn context_outcome(error: &rsi_agent_context::ContextError) -> CheckpointFailure {
    match error {
        rsi_agent_context::ContextError::Capacity => CheckpointFailure::Capacity,
        _ => CheckpointFailure::Invalid,
    }
}

async fn seed_checkpoint(
    turns: &Arc<dyn TurnExecution>,
    request: &CheckpointRequest,
    fold: &mut ModelContextState,
) -> Result<Option<CheckpointMinimum>, CheckpointFailure> {
    let Some(reader) = turns
        .open_checkpoint_fork_history(&request.claim)
        .await
        .map_err(|error| turn_outcome(&error))?
    else {
        return Ok(None);
    };
    let mut minimum = request.minimum;
    for source in reader.sources() {
        fold.ingest(ContextPage::ForkSource(source))
            .map_err(|error| context_outcome(&error))?;
        let origin = source.history_origin().ok_or(CheckpointFailure::Invalid)?;
        let mut parent_cursor = origin.resolved_after_seq;
        while parent_cursor < origin.resolved_fact_seq {
            let page = reader
                .read_facts(
                    source.session_id(),
                    parent_cursor,
                    rsi_agent_session_protocol::MAXIMUM_FACTS_PER_READ,
                )
                .await
                .map_err(|error| turn_outcome(&error))?;
            let Some(page) = page else { return Ok(None) };

            if page.through_parent_seq <= parent_cursor {
                return Err(CheckpointFailure::Invalid);
            }
            minimum.facts = minimum.facts.saturating_sub(page.facts.len() as u64);
            if minimum.facts > 0 && minimum.bytes > 0 {
                for fact in &page.facts {
                    minimum.bytes = minimum.bytes.saturating_sub(fact.encoded_len());
                    if minimum.bytes == 0 {
                        break;
                    }
                }
            }
            fold.ingest(ContextPage::ForkSeed(&page.facts))
                .map_err(|error| context_outcome(&error))?;
            parent_cursor = page.through_parent_seq;
        }
    }
    fold.ingest(ContextPage::FinishSeed)
        .map_err(|error| context_outcome(&error))?;
    Ok(Some(minimum))
}

async fn build_context_checkpoint(
    scheduler: &CheckpointScheduler,
    turns: &Arc<dyn TurnExecution>,
    request: &CheckpointRequest,
) -> Result<Option<ContextCheckpoint>, CheckpointFailure> {
    let checkpoint = read_checkpoint(turns, request.claim.session_id(), &request.budget)
        .await
        .map_err(|error| turn_outcome(&error))?;
    let mut minimum = request.minimum;
    let inherited = request.claim.header().history_origin().is_some();
    let mut restored = None;
    if checkpoint.is_some() || inherited {
        let mut fold = request.open()?;
        if let Some(checkpoint) = checkpoint {
            checkpoint
                .restore_into(&mut fold)
                .map_err(|error| context_outcome(&error))?;
        }
        if inherited && fold.through_seq() == 0 {
            let Some(remaining) = seed_checkpoint(turns, request, &mut fold).await? else {
                return Ok(None);
            };
            minimum = remaining;
        }
        restored = Some(fold);
    }
    let mut cursor = restored.as_ref().map_or(0, ModelContextState::through_seq);
    let Some(target) = turns
        .checkpoint_target(&request.claim, cursor, minimum)
        .await
        .map_err(|error| turn_outcome(&error))?
    else {
        return Ok(None);
    };
    if let Some(result) = scheduler.encode_retained(request, target.durable_seq()) {
        return result;
    }
    let mut fold = match restored {
        Some(fold) => fold,
        None => request.open()?,
    };
    while cursor < target.durable_seq() {
        let Some(facts) = turns
            .read_checkpoint_facts(&target, cursor)
            .await
            .map_err(|error| turn_outcome(&error))?
        else {
            return Ok(None);
        };
        fold.ingest(ContextPage::Canonical(&facts))
            .map_err(|error| context_outcome(&error))?;
        let through = fold.through_seq();
        if through <= cursor || through > target.durable_seq() {
            return Err(CheckpointFailure::Invalid);
        }
        cursor = through;
    }
    encode(&fold)
}

fn encode(fold: &ModelContextState) -> Result<Option<ContextCheckpoint>, CheckpointFailure> {
    let bytes = match fold.checkpoint() {
        Ok(bytes) => bytes,
        Err(rsi_agent_context::ContextError::CheckpointPendingModel) => return Ok(None),
        Err(error) => return Err(context_outcome(&error)),
    };
    let through_seq = fold.through_seq();
    Ok(Some(ContextCheckpoint {
        header_fingerprint: fold.header_fingerprint().to_owned(),
        through_seq,
        bytes,
    }))
}

/// Admission travels into the actual Store worker, including after waiter cancellation.
pub(super) async fn read_checkpoint(
    turns: &Arc<dyn TurnExecution>,
    id: &SessionId,
    budget: &rsi_agent_context::ContextBudget,
) -> rsi_agent_turn_protocol::Result<Option<ContextCheckpoint>> {
    turns
        .read_context_checkpoint(id, budget.checkpoint_read())
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lost_checkpoint_authority_is_a_decline() {
        for error in [TurnError::StaleClaim, TurnError::ShuttingDown] {
            assert_eq!(turn_outcome(&error), CheckpointFailure::Declined);
        }
    }
    use rsi_agent_session_protocol::{AgentPresetId, FrozenAgentSettings, SessionHeader, TurnId};
    use rsi_agent_turn_protocol::{TurnClaimIssuer, TurnError};
    use rsi_ai_protocol::ModelRef;
    use rsi_sandbox::SandboxMode;

    fn request(session: &str, turn: usize) -> CheckpointRequest {
        let session_id = SessionId::new(session).unwrap();
        let turn_id = TurnId::new(format!("turn-{turn}")).unwrap();
        let header = SessionHeader::new_local(
            session_id.clone(),
            1,
            "/tmp",
            AgentPresetId::new("test-agent").unwrap(),
            FrozenAgentSettings::new(
                "test",
                "system",
                ModelRef::new("test", "model").unwrap(),
                SandboxMode::WorkspaceWrite,
                false,
            )
            .unwrap(),
        )
        .unwrap();
        CheckpointRequest::new(
            TurnClaimIssuer::new().issue(
                "executor".into(),
                u64::try_from(turn).unwrap(),
                session_id,
                turn_id,
                Arc::new(header),
                1,
                1,
                1,
            ),
            ContextLimits::default(),
            crate::tests::context_pin(),
            rsi_agent_context::ContextBudget::default(),
            1,
            1,
        )
    }

    #[tokio::test(start_paused = true)]
    async fn busy_session_yields_to_a_quiet_one_and_shutdown_skips_the_wait() {
        use tokio::time::{Instant, advance};
        let scheduler = CheckpointScheduler::new();
        let delayed = |session, turn| {
            let mut request = request(session, turn);
            request.minimum.facts = crate::DEFAULT_CHECKPOINT_MIN_FACTS;
            request
        };
        let start = Instant::now();
        scheduler.schedule(delayed("active", 1), None);
        scheduler.schedule(delayed("quiet", 1), None);
        let first = scheduler.next();
        tokio::pin!(first);
        assert!(futures_util::poll!(&mut first).is_pending());
        advance(Duration::from_millis(100)).await;
        scheduler.schedule(delayed("active", 2), None);
        let ready = first.await.unwrap();
        assert_eq!(ready.session_id().as_str(), "quiet");
        assert_eq!(start.elapsed(), Duration::from_millis(200));
        scheduler.finish(ready.session_id());

        let next = scheduler.next();
        tokio::pin!(next);
        assert!(futures_util::poll!(&mut next).is_pending());
        scheduler.close();
        let latest = next.await.unwrap();
        assert_eq!(latest.claim.turn_id().as_str(), "turn-2");
        assert_eq!(start.elapsed(), Duration::from_millis(200));
    }

    #[tokio::test]
    async fn queued_updates_keep_their_original_fifo_position() {
        let scheduler = CheckpointScheduler::new();
        scheduler.schedule(request("session-a", 1), None);
        scheduler.schedule(request("session-b", 1), None);
        scheduler.schedule(request("session-a", 2), None);

        let first = scheduler.next().await.unwrap();
        assert_eq!(first.session_id().as_str(), "session-a");
        assert_eq!(first.claim.turn_id().as_str(), "turn-2");
        scheduler.finish(first.session_id());
        let second = scheduler.next().await.unwrap();
        assert_eq!(second.session_id().as_str(), "session-b");
    }

    #[tokio::test]
    async fn an_in_flight_update_requeues_once_behind_other_sessions() {
        let scheduler = CheckpointScheduler::new();
        scheduler.schedule(request("session-a", 1), None);
        scheduler.schedule(request("session-b", 1), None);
        let first = scheduler.next().await.unwrap();
        assert_eq!(first.session_id().as_str(), "session-a");
        scheduler.schedule(request("session-a", 2), None);
        scheduler.schedule(request("session-a", 3), None);
        scheduler.finish(first.session_id());

        let second = scheduler.next().await.unwrap();
        assert_eq!(second.session_id().as_str(), "session-b");
        scheduler.finish(second.session_id());
        let third = scheduler.next().await.unwrap();
        assert_eq!(third.session_id().as_str(), "session-a");
        assert_eq!(third.claim.turn_id().as_str(), "turn-3");
    }

    #[tokio::test]
    async fn capacity_counts_the_in_flight_key_and_still_accepts_its_update() {
        let scheduler = CheckpointScheduler::new();
        scheduler.schedule(request("session-active", 1), None);
        let active = scheduler.next().await.unwrap();
        scheduler.schedule(request("session-active", 2), None);
        for index in 0..MAXIMUM_PENDING_SESSIONS - 1 {
            scheduler.schedule(request(&format!("session-{index}"), 1), None);
        }
        scheduler.schedule(request("session-active", 3), None);
        scheduler.schedule(request("session-over-capacity", 1), None);
        scheduler.finish(active.session_id());
        scheduler.close();
        for index in 0..MAXIMUM_PENDING_SESSIONS - 1 {
            let queued = scheduler.next().await.unwrap();
            assert_eq!(queued.session_id().as_str(), format!("session-{index}"));
            scheduler.finish(queued.session_id());
        }
        let update = scheduler.next().await.unwrap();
        assert_eq!(update.session_id(), active.session_id());
        assert_eq!(update.claim.turn_id().as_str(), "turn-3");
        scheduler.finish(update.session_id());
        assert!(scheduler.next().await.is_none());
    }

    #[tokio::test]
    async fn close_drains_admitted_work_and_rejects_later_requests() {
        let scheduler = CheckpointScheduler::new();
        scheduler.schedule(request("session-a", 1), None);
        let active = scheduler.next().await.unwrap();
        scheduler.schedule(request("session-b", 1), None);
        scheduler.schedule(request("session-a", 2), None);
        scheduler.close();
        scheduler.schedule(request("session-c", 1), None);
        scheduler.finish(active.session_id());

        let second = scheduler.next().await.unwrap();
        assert_eq!(second.session_id().as_str(), "session-b");
        scheduler.finish(second.session_id());
        let third = scheduler.next().await.unwrap();
        assert_eq!(third.session_id().as_str(), "session-a");
        assert_eq!(third.claim.turn_id().as_str(), "turn-2");
        scheduler.finish(third.session_id());
        assert!(scheduler.next().await.is_none());
    }
}
