//! Fair, bounded scheduling for optional per-Session context checkpoints.

use hashlink::{LinkedHashMap, linked_hash_map::RawEntryMut};
use rsi_agent_composition_protocol::AgentCompositionPin;
use rsi_agent_context::{ContextLimits, ContextPage, ModelContextState};
use rsi_agent_session_protocol::SessionId;
use rsi_agent_turn_protocol::{CheckpointMinimum, ContextCheckpoint, TurnClaim, TurnExecution};
use rsi_counters::Mutex;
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
    ready_at: Option<Instant>,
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
            ready_at: (min_facts > 1).then(|| Instant::now() + CHECKPOINT_QUIET_PERIOD),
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
struct ActiveSession {
    session: SessionId,
    replacement: Option<CheckpointRequest>,
}

#[derive(Debug)]
struct SchedulerState {
    queue: LinkedHashMap<SessionId, CheckpointRequest>,
    active: Option<ActiveSession>,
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
                queue: LinkedHashMap::new(),
                active: None,
                accepting: true,
                retained: None,
            }),
            changed: Notify::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SchedulerState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn retain(&self, fold: ModelContextState) {
        let _retired = self.lock().retained.replace(fold);
    }

    pub(super) fn take_for_claim(
        &self,
        claim: &TurnClaim,
        builder: &rsi_agent_context::ContextBuilderIdentity,
        limits: ContextLimits,
    ) -> Option<ModelContextState> {
        let _withdrawn;
        let fold = {
            let mut state = self.lock();
            if let Some(active) = &mut state.active
                && &active.session == claim.session_id()
            {
                _withdrawn = active
                    .replacement
                    .take_if(|request| request.ready_at.is_some());
            } else if !state.queue.is_empty()
                && let RawEntryMut::Occupied(entry) =
                    state.queue.raw_entry_mut().from_key(claim.session_id())
                && entry.get().ready_at.is_some()
            {
                _withdrawn = Some(entry.remove());
            }
            state.retained.take()?
        };
        let through = fold.through_seq();
        (through < claim.accepted_seq()
            && through <= claim.live_seq()
            && fold.reusable_for(claim.header(), builder, limits))
        .then_some(fold)
    }

    pub(super) fn schedule(&self, request: CheckpointRequest, retained: Option<ModelContextState>) {
        let _retired;
        let _replaced;
        let session_id = request.session_id();
        let mut state = self.lock();
        if !state.accepting {
            return;
        }
        if let Some(fold) = retained {
            _retired = state.retained.replace(fold);
        }
        if let Some(active) = &mut state.active
            && &active.session == session_id
        {
            _replaced = active.replacement.replace(request);
            return;
        }
        let wake = state.active.is_none() && (state.queue.is_empty() || request.ready_at.is_none());
        if state.queue.len() + usize::from(state.active.is_some()) == MAXIMUM_PENDING_SESSIONS
            && !state.queue.contains_key(session_id)
        {
            return;
        }
        _replaced = state.queue.replace(session_id.clone(), request);
        drop(state);
        if wake {
            self.changed.notify_one();
        }
    }

    fn with_retained<T>(
        &self,
        request: &CheckpointRequest,
        target: u64,
        use_prefix: impl FnOnce(&mut ModelContextState) -> T,
    ) -> Option<T> {
        let mut fold = self
            .lock()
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
        .then(|| use_prefix(&mut fold));
        let mut state = self.lock();
        if state.retained.is_none() {
            state.retained = Some(fold);
        }
        result
    }

    pub(super) fn close(&self) {
        let mut state = self.lock();
        state.accepting = false;
        drop(state);
        self.changed.notify_waiters();
    }

    async fn next(&self) -> Option<CheckpointRequest> {
        loop {
            // Register the close generation before checking the queue.
            let changed = self.changed.notified();
            let deadline = {
                let mut state = self.lock();
                let SchedulerState {
                    queue,
                    active,
                    accepting,
                    ..
                } = &mut *state;
                if !*accepting && queue.is_empty() {
                    return None;
                }
                let now = Instant::now();
                let mut wake = None;
                for (id, request) in queue.iter() {
                    if *accepting
                        && let Some(due) = request.ready_at
                        && due > now
                    {
                        wake = Some(due.min(wake.unwrap_or(due)));
                        continue;
                    }
                    let session = id.clone();
                    let request = queue.remove(&session);
                    *active = Some(ActiveSession {
                        session,
                        replacement: None,
                    });
                    return request;
                }
                wake
            };
            if let Some(deadline) = deadline {
                tokio::select! {
                    () = changed => {}
                    () = tokio::time::sleep_until(deadline) => {}
                }
            } else {
                changed.await;
            }
        }
    }

    fn finish(&self, session_id: &SessionId) {
        let mut state = self.lock();
        let active = state.active.take().expect("checkpoint in flight");
        debug_assert_eq!(&active.session, session_id);
        if let Some(next) = active.replacement {
            state.queue.insert(active.session, next);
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
        let through_seq = checkpoint.through_seq;
        let stored = tokio::time::timeout_at(
            deadline,
            turns.write_context_checkpoint(&request.claim, checkpoint),
        )
        .await
        .map_err(|_| ("write", CheckpointFailure::Timeout))?
        .map_err(|error| ("write", turn_outcome(&error)))?;
        if stored {
            scheduler.with_retained(
                request,
                through_seq,
                ModelContextState::checkpoint_published,
            );
        }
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
    if let Some(result) =
        scheduler.with_retained(request, target.durable_seq(), |fold| encode(fold))
    {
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
        make_request(session, turn, 1)
    }

    fn delayed(session: &str, turn: usize) -> CheckpointRequest {
        make_request(session, turn, crate::DEFAULT_CHECKPOINT_MIN_FACTS)
    }

    fn make_request(session: &str, turn: usize, minimum: u64) -> CheckpointRequest {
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
            minimum,
            1,
        )
    }

    #[tokio::test(start_paused = true)]
    async fn busy_session_yields_to_a_quiet_one_and_shutdown_skips_the_wait() {
        use tokio::time::{Instant, advance};
        let scheduler = CheckpointScheduler::new();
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

    #[tokio::test(start_paused = true)]
    async fn withdrawing_a_sleeping_head_preserves_the_order_of_other_sessions() {
        let scheduler = CheckpointScheduler::new();
        scheduler.schedule(delayed("busy", 1), None);
        let first = scheduler.next();
        tokio::pin!(first);
        assert!(futures_util::poll!(&mut first).is_pending());
        tokio::time::advance(Duration::from_millis(100)).await;
        scheduler.schedule(delayed("first", 1), None);
        scheduler.schedule(delayed("second", 1), None);
        let resumed = request("busy", 2);
        scheduler.take_for_claim(
            &resumed.claim,
            resumed.composition.context_builder().identity(),
            resumed.limits,
        );
        assert_eq!(first.await.unwrap().session_id().as_str(), "first");
    }

    #[tokio::test(start_paused = true)]
    async fn an_immediate_checkpoint_wakes_a_writer_waiting_on_another_session() {
        let scheduler = CheckpointScheduler::new();
        scheduler.schedule(delayed("delayed", 1), None);
        let start = Instant::now();
        let first = scheduler.next();
        tokio::pin!(first);
        assert!(futures_util::poll!(&mut first).is_pending());
        scheduler.schedule(request("forced", 1), None);
        assert_eq!(first.await.unwrap().session_id().as_str(), "forced");
        assert_eq!(start.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn claim_withdraws_queued_and_replacement_work_but_keeps_immediate_checkpoints() {
        let scheduler = CheckpointScheduler::new();
        scheduler.schedule(request("active", 1), None);
        let running = scheduler.next().await.unwrap();
        scheduler.schedule(delayed("active", 2), None);
        scheduler.schedule(delayed("busy", 1), None);
        scheduler.schedule(request("other", 1), None);
        scheduler.schedule(request("forced", 1), None);
        for id in ["active", "busy", "forced"] {
            let next = request(id, 3);
            scheduler.take_for_claim(
                &next.claim,
                next.composition.context_builder().identity(),
                next.limits,
            );
        }
        scheduler.close();
        scheduler.finish(running.session_id());
        for id in ["other", "forced"] {
            let ready = scheduler.next().await.unwrap();
            assert_eq!(ready.session_id().as_str(), id);
            scheduler.finish(ready.session_id());
        }
        assert!(scheduler.next().await.is_none());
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
