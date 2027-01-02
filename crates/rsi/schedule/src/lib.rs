//! Native Host ownership for bounded reminders.
#![deny(unsafe_code)]
#![warn(missing_docs)]
use async_trait::async_trait;
use futures_util::{FutureExt, StreamExt};
use rsi_agent_schedule::{
    DeliveryHolds, ReserveSchedule, SCHEDULE_DISPATCH, SCHEDULE_DOMAIN, SCHEDULE_RESERVE,
    SCHEDULE_SETTLE, ScheduleClock, ScheduleController, ScheduleControllerContract, ScheduleEpoch,
    ScheduleMark, ScheduleState, SettleSchedule, mutation_id, owner, request_id,
};
use rsi_agent_session_protocol::{
    CommandArguments, CommandRevision, ContinuationInput, ContributionId, DomainMutationSource,
    DomainRequestId, DomainStateView, MessageId, SessionCommandInvocation, SessionId,
};
use rsi_agent_store_protocol::{SessionStore, SessionStoreContract, StoreError};
use rsi_agent_turn_protocol::{
    AgentCallerAuthority, ContinuationAction, ContinuationBinding, ContinuationLease,
    DomainMutationReceipt, MessageState, SessionContinuations, SessionContinuationsContract,
    SessionProjections, SessionProjectionsContract, SubmitSession, TurnError, TurnExecution,
    TurnExecutionContract, TurnService, TurnServiceContract,
};
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalService, MetaError, PluginFactory, PreparedActivation,
};
use std::result::Result;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, Weak},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{Mutex as AsyncMutex, Semaphore, watch};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

mod api;
mod delivery;
mod workspace;
pub use api::{ScheduleApiFactory, WorkspaceScheduleOperation};
#[cfg(feature = "test-support")]
pub use delivery::DELIVERY_PHASE;
pub use workspace::{WORKSPACE_SCHEDULES_STORAGE_VERSION, WorkspaceScheduleContract};

/// Production UTC clock. Long timers recheck wall time at most a minute apart.
#[derive(Debug, Default)]
pub struct UtcClock;
#[async_trait]
impl ScheduleClock for UtcClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| u64::try_from(d.as_millis()).ok())
            .unwrap_or(0)
    }
    async fn wait_until(&self, at_ms: u64) {
        loop {
            let remaining = at_ms.saturating_sub(self.now_ms());
            if remaining == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(remaining.min(60_000))).await;
        }
    }
}

#[derive(Clone, Copy)]
enum DeliveryOwner {
    Session,
    Workspace,
}

#[derive(Debug, Default)]
struct Holds {
    session: watch::Sender<DeliveryHolds>,
    workspace: watch::Sender<DeliveryHolds>,
}

impl Holds {
    // The generation gate serializes admissions with release across both owners.
    // Only the first delivery to a destination starts an idle waiter.
    fn admit(&self, owner: DeliveryOwner, session: &SessionId, task: &DomainRequestId) -> bool {
        let (own, other) = match owner {
            DeliveryOwner::Session => (&self.session, &self.workspace),
            DeliveryOwner::Workspace => (&self.workspace, &self.session),
        };
        let mut first = false;
        own.send_if_modified(|rows| {
            let tasks = rows.entry(session.clone()).or_default();
            first = tasks.is_empty();
            tasks.insert(task.clone())
        });
        first && !other.borrow().contains_key(session)
    }

    fn counts(&self, session: &SessionId) -> [usize; 2] {
        [&self.session, &self.workspace]
            .map(|holds| holds.borrow().get(session).map_or(0, BTreeSet::len))
    }

    fn release(
        &self,
        session: &SessionId,
        observed: [usize; 2],
        timer: &tokio::sync::Notify,
    ) -> bool {
        // Under the gate, only this waiter can remove holds for this destination.
        if self.counts(session) != observed {
            return false;
        }
        let [reminders, tasks] = observed;
        let clear = |rows: &mut DeliveryHolds| {
            rows.remove(session);
        };
        if reminders != 0 {
            self.session.send_modify(clear);
        }
        if tasks != 0 {
            self.workspace.send_modify(clear);
            timer.notify_one();
        }
        true
    }
}

/// One generation's bounded set of live timer owners.
#[derive(Clone, Debug)]
pub struct ScheduleService {
    inner: Arc<Inner>,
}
#[derive(Debug)]
struct Inner {
    context: rsi_meta::Context,
    workspace: workspace::WorkspaceSchedules,
    holds: Holds,
    turns: Arc<dyn TurnService>,
    execution: Arc<dyn TurnExecution>,
    store: Arc<dyn SessionStore>,
    continuations: Arc<dyn SessionContinuations>,
    projections: Arc<dyn SessionProjections>,
    clock: Arc<dyn ScheduleClock>,
    epoch: ScheduleEpoch,
    stop: CancellationToken,
    gate: Mutex<()>,
    session_gates: Mutex<BTreeMap<SessionId, Weak<AsyncMutex<()>>>>,
    arming: Arc<Semaphore>,
    failures: Mutex<BTreeMap<SessionId, String>>,
    calendar: Mutex<Calendar>,
    changed: tokio::sync::Notify,
    capacity: Arc<Semaphore>,
    tasks: TaskTracker,
}
#[derive(Debug, Default)]
struct Calendar {
    pending: BTreeMap<SessionId, Alarm>,
    running: BTreeMap<SessionId, Running>,
    failed_tasks: usize,
}
#[derive(Debug)]
enum Alarm {
    Refresh,
    Next(ScheduleMark),
}

impl Alarm {
    fn at(&self) -> u64 {
        match self {
            Self::Refresh => 0,
            Self::Next(mark) => mark.due_ms,
        }
    }
}

#[derive(Debug)]
struct Running {
    live: Arc<Live>,
    edited: bool,
}
#[derive(Debug)]
struct Live {
    lease: ContinuationLease,
    stop: CancellationToken,
    done: CancellationToken,
    _capacity: tokio::sync::OwnedSemaphorePermit,
}
impl ScheduleService {
    /// Builds a controller with an injectable UTC clock. Call `start` once
    /// its dependencies and cleanup have been registered.
    ///
    /// # Errors
    /// Returns an error if the workspace task store cannot be opened.
    pub async fn new(
        plan: &mut ActivationPlan,
        clock: Arc<dyn ScheduleClock>,
    ) -> rsi_meta::Result<Self> {
        let stop = CancellationToken::new();
        let store = plan.local::<SessionStoreContract>()?;
        let workspace = workspace::WorkspaceSchedules::open(plan).await?;
        workspace
            .reconcile(store.as_ref())
            .await
            .map_err(|e| MetaError::Activation(e.to_string()))?;
        Ok(Self {
            inner: Arc::new(Inner {
                context: plan.context().clone(),
                workspace,
                holds: Holds::default(),
                turns: plan.local::<TurnServiceContract>()?,
                execution: plan.local::<TurnExecutionContract>()?,
                store,
                continuations: plan.local::<SessionContinuationsContract>()?,
                projections: plan.local::<SessionProjectionsContract>()?,
                clock,
                epoch: ScheduleEpoch::new(stop.clone()),
                stop,
                gate: Mutex::new(()),
                session_gates: Mutex::new(BTreeMap::new()),
                arming: Arc::new(Semaphore::new(64)),
                failures: Mutex::new(BTreeMap::new()),
                calendar: Mutex::default(),
                changed: tokio::sync::Notify::new(),
                capacity: Arc::new(Semaphore::new(64)),
                tasks: TaskTracker::new(),
            }),
        })
    }
    /// Runs the generation's shared timer until shutdown.
    ///
    /// # Panics
    /// Starting requires an active Tokio runtime. The dispatcher panics if a
    /// previous panic poisoned the calendar mutex.
    pub fn start(self, startup: Option<tokio::sync::watch::Receiver<bool>>) {
        let dispatcher = self.clone();
        self.inner.tasks.spawn(async move {
            let mut failed = BTreeMap::new();
            let run = async {
                if let Some(mut ready) = startup
                    && ready.wait_for(|started| *started).await.is_err()
                {
                    return;
                }
                dispatcher.dispatch(&mut failed).await;
            };
            tokio::select! { biased; () = dispatcher.inner.stop.cancelled() => {}, () = run => {} }
            if !failed.is_empty() {
                dispatcher.inner.workspace.retain_current(&mut failed);
                dispatcher.inner.calendar.lock().unwrap().failed_tasks = failed.len();
            }
        });
    }
    /// Closes admission and joins all owned drivers before dependencies withdraw.
    ///
    /// # Errors
    /// Reports a driver that fails to settle within the shutdown deadline.
    ///
    /// # Panics
    /// Panics if a controller registry mutex was poisoned by a previous panic.
    pub async fn stop(&self) -> Result<(), String> {
        {
            let _gate = self.inner.gate.lock().unwrap();
            self.inner.stop.cancel();
            let mut calendar = self.inner.calendar.lock().unwrap();
            calendar.pending.clear();
            for Running { live, .. } in calendar.running.values() {
                live.lease.revoke();
                live.stop.cancel();
            }
            self.inner.tasks.close();
        }
        tokio::time::timeout(Duration::from_secs(30), self.inner.tasks.wait())
            .await
            .map_err(|_| "Schedule cleanup timed out")?;
        self.inner.workspace.domain.close().await;
        let failed_tasks = self.inner.calendar.lock().unwrap().failed_tasks;
        let failures = self.inner.failures.lock().unwrap();
        if failures.is_empty() && failed_tasks == 0 {
            Ok(())
        } else {
            Err(format!(
                "Schedule driver or cleanup failed for {} Session(s) and {failed_tasks} Workspace task(s)",
                failures.len()
            ))
        }
    }
    async fn snapshot(
        &self,
        session: &SessionId,
    ) -> Result<(DomainStateView, ScheduleState, u64), TurnError> {
        let (control_seq, view) = self
            .inner
            .turns
            .domain_state(session, SCHEDULE_DOMAIN)
            .await?
            .ok_or_else(|| TurnError::Invalid("Schedule domain unavailable".into()))?;
        let state = ScheduleState::from_snapshot(&view.snapshot).map_err(TurnError::Invalid)?;
        Ok((view, state, control_seq))
    }
    async fn settle(&self, live: &Live, input: ContinuationInput) -> Result<(), TurnError> {
        self.command(
            live,
            SCHEDULE_SETTLE,
            request_id(input.round, "settle").map_err(TurnError::Invalid)?,
            SettleSchedule {
                message_id: input.message_id,
                delivered_ms: None,
            },
            ContinuationAction::Settle,
            None,
        )
        .await
    }

    async fn command(
        &self,
        live: &Live,
        command: &str,
        request_id: DomainRequestId,
        arguments: impl serde::Serialize,
        action: ContinuationAction,
        cut: Option<u64>,
    ) -> Result<(), TurnError> {
        let session = live.lease.session_id();
        let arguments = serde_json::to_value(arguments).expect("bounded Schedule command");
        let command =
            ContributionId::new(command).map_err(|e| TurnError::Invalid(e.to_string()))?;
        let arguments =
            CommandArguments::new(arguments).map_err(|e| TurnError::Invalid(e.to_string()))?;
        retry_contention(|| async {
            let prepared = self.inner.turns.prepare_resume(session).await?;
            let control_seq = if let Some(cut) = cut {
                cut
            } else {
                self.inner
                    .store
                    .read_watermarks(session)
                    .await
                    .map_err(|e| match e {
                        StoreError::ReadCapacity | StoreError::ValidationBusy => {
                            TurnError::Capacity
                        }
                        error => TurnError::Store(error.to_string()),
                    })?
                    .durable_control_seq
            };
            self.inner
                .continuations
                .execute(
                    &live.lease,
                    prepared,
                    SessionCommandInvocation {
                        command: command.clone(),
                        request_id: request_id.clone(),
                        expected_revision: CommandRevision::Durable { control_seq },
                        arguments: arguments.clone(),
                    },
                    action.clone(),
                )
                .await?;
            Ok(())
        })
        .await
    }
    async fn drive(
        &self,
        live: &Live,
        mut state: ScheduleState,
        mut control_seq: u64,
    ) -> Result<Option<Alarm>, String> {
        loop {
            if live.stop.is_cancelled() {
                return Ok(None);
            }
            if state.pending_delivery.is_some() {
                let pending = state.into_pending().ok_or("invalid pending delivery")?;
                self.deliver(live, pending).await?;
            } else if let Some(input) = state
                .reservation
                .take()
                .filter(|r| !r.settled)
                .map(|r| r.input)
            {
                drop(state);
                self.wait_terminal(live, &input.message_id, live.stop.clone())
                    .await?;
                tokio::select! {
                    () = live.stop.cancelled() => return Err("Schedule wait cancelled".into()),
                    result = self.inner.turns.wait_idle(live.lease.session_id()) => result.map_err(display)?,
                }
                self.settle(live, input).await.map_err(display)?;
            } else {
                let Some(mark) = state.next_mark() else {
                    return Ok(None);
                };
                let now = self.inner.clock.now_ms();
                if now < mark.due_ms || self.archived(live.lease.session_id()) {
                    return Ok(Some(Alarm::Next(mark)));
                }
                let (command, operation, action) = match state.due_input(now)? {
                    Some(input) => (
                        SCHEDULE_RESERVE,
                        "reserve",
                        ContinuationAction::Reserve(input),
                    ),
                    None => (SCHEDULE_DISPATCH, "dispatch", ContinuationAction::Dispatch),
                };
                let request = request_id(state.allocated_rounds + 1, operation)?;
                drop(state);
                match self
                    .command(
                        live,
                        command,
                        request,
                        ReserveSchedule { now_ms: now },
                        action,
                        Some(control_seq),
                    )
                    .await
                {
                    Ok(()) => {}
                    Err(TurnError::SessionBusy) => self
                        .inner
                        .continuations
                        .wait_idle(&live.lease, live.stop.clone())
                        .await
                        .map_err(display)?,
                    Err(error) => return Err(display(error)),
                }
            }
            (_, state, control_seq) = retry_contention(|| self.snapshot(live.lease.session_id()))
                .await
                .map_err(display)?;
        }
    }
    async fn validate_receipt(
        &self,
        caller: &AgentCallerAuthority,
        receipt: &DomainMutationReceipt,
    ) -> Result<(), String> {
        let effect = caller
            .tool_invocation()
            .ok_or("Schedule arm requires started Tool")?;
        if self
            .inner
            .execution
            .tool_caller(caller.claim(), effect)
            .map_err(display)?
            != *caller
            || receipt.session_id() != caller.session_id()
            || receipt.commit().request_id() != Some(&mutation_id(effect.1).map_err(display)?)
            || !matches!(receipt.commit().source(), DomainMutationSource::Turn { turn_id } if turn_id == caller.turn_id())
        {
            return Err("Schedule receipt does not belong to its exact Tool".into());
        }
        let canonical = self
            .inner
            .turns
            .domain_request(
                caller.session_id(),
                receipt.commit().request_id().expect("checked request"),
            )
            .await
            .map_err(display)?;
        if canonical.as_ref() != Some(receipt) {
            return Err("Schedule receipt is not canonical".into());
        }
        Ok(())
    }
    async fn wait_terminal(
        &self,
        live: &Live,
        message: &MessageId,
        stop: CancellationToken,
    ) -> Result<(), String> {
        let mut changes = self
            .inner
            .projections
            .watch_projection_changes(live.lease.session_id())
            .map_err(display)?;
        loop {
            if !self
                .delivery_active(live.lease.session_id(), message)
                .await?
            {
                break;
            }
            tokio::select! {
                () = stop.cancelled() => return Err("Schedule wait cancelled".into()),
                next = changes.next() => if next.is_none() { return Err("Schedule observation ended".into()); },
            }
        }
        Ok(())
    }
    async fn delivery_active(
        &self,
        session: &SessionId,
        message: &MessageId,
    ) -> Result<bool, String> {
        let receipt = retry_contention(|| self.inner.turns.message_status(session, message))
            .await
            .map_err(display)?;
        match receipt.state {
            MessageState::Pending => Ok(true),
            MessageState::Discarded { .. } => Ok(false),
            MessageState::Claimed { turn_id, .. } => {
                Ok(
                    retry_contention(|| self.inner.turns.outcome(session, &turn_id))
                        .await
                        .map_err(display)?
                        .is_none(),
                )
            }
        }
    }
    async fn finish(&self, live: &Live) -> Result<(), String> {
        live.lease.revoke();
        let (_, state, _) = retry_contention(|| self.snapshot(live.lease.session_id()))
            .await
            .map_err(display)?;
        if state.pending_delivery.is_none()
            && let Some(reservation) = state.reservation.filter(|r| !r.settled)
        {
            let receipt = self
                .inner
                .continuations
                .discard_if_pending(&live.lease, &reservation.input.message_id)
                .await
                .map_err(display)?;
            if let MessageState::Claimed { turn_id, .. } = receipt.state {
                self.inner
                    .turns
                    .cancel(live.lease.session_id(), &turn_id, None)
                    .await
                    .map_err(display)?;
            }
            self.wait_terminal(
                live,
                &reservation.input.message_id,
                CancellationToken::new(),
            )
            .await?;
            self.settle(live, reservation.input)
                .await
                .map_err(display)?;
        }
        Ok(())
    }
    fn record_failure(&self, session: &SessionId, problem: &str) {
        let mut failures = self.inner.failures.lock().unwrap();
        if !failures.contains_key(session) && failures.len() == 64 {
            failures.pop_first();
        }
        failures.insert(session.clone(), problem.chars().take(4096).collect());
    }
}
#[async_trait]
impl ScheduleController for ScheduleService {
    async fn retire_sessions(&self, sessions: &[SessionId]) {
        self.inner.workspace.retire(sessions).await;
        let _gate = self.inner.gate.lock().unwrap();
        for session in sessions {
            self.inner.calendar.lock().unwrap().pending.remove(session);
            self.inner.failures.lock().unwrap().remove(session);
            self.inner.holds.release(
                session,
                self.inner.holds.counts(session),
                &self.inner.changed,
            );
        }
        self.inner.changed.notify_one();
    }
    fn delivery_holds(&self) -> watch::Receiver<DeliveryHolds> {
        self.inner.holds.session.subscribe()
    }

    fn mark_tasks<'a>(
        &self,
        rows: &mut dyn Iterator<Item = (&'a SessionId, &'a mut Option<ScheduleMark>)>,
    ) {
        let workspace = self.inner.workspace.table.snapshot().ok();
        let mut reused = BTreeMap::new();
        if let Some(snapshot) = &workspace {
            for (_, task) in snapshot.entries() {
                if let Some(due) = task.reused_deadline() {
                    let pair = reused
                        .entry(task.destination())
                        .or_insert((due, &task.reminder));
                    if due < pair.0 {
                        *pair = (due, &task.reminder);
                    }
                }
            }
        }
        let calendar = self.inner.calendar.lock().unwrap();
        if reused.is_empty() && calendar.pending.is_empty() {
            return;
        }
        for (id, slot) in rows {
            let session = calendar.pending.get(id);
            if let Some(&(due_ms, rule)) = reused.get(id)
                && session.is_none_or(|alarm| alarm.at() > due_ms)
            {
                *slot = Some(ScheduleMark {
                    id: rule.id.clone(),
                    title: rule.title.clone(),
                    due_ms,
                    workspace: true,
                });
            } else if let Some(Alarm::Next(mark)) = session {
                *slot = Some(mark.clone());
            }
        }
    }

    async fn archive_activity(
        &self,
        session: &SessionId,
    ) -> Result<Vec<(DomainRequestId, String)>, String> {
        let mut activity = self.inner.workspace.archive_activity(session)?;
        let states = self
            .inner
            .store
            .read_domain_states(session, None, Some(SCHEDULE_DOMAIN))
            .await
            .map_err(display)?;
        if let Some(view) = states.states.first() {
            let state = ScheduleState::from_snapshot(&view.snapshot)?;
            activity.extend(
                state
                    .reminders
                    .iter()
                    .filter(|r| r.active)
                    .map(|r| (r.id.clone(), r.label().to_owned())),
            );
        }
        Ok(activity)
    }

    async fn check_operator_run(
        &self,
        session: &SessionId,
        task: &rsi_agent_session_protocol::DomainRequestId,
        previous: Option<&MessageId>,
    ) -> Result<(), String> {
        if self.inner.stop.is_cancelled() {
            return Err("Schedule runtime is stopping".into());
        }
        if self.archived(session) {
            return Err("The linked session is archived".into());
        }
        if self
            .inner
            .holds
            .session
            .borrow()
            .get(session)
            .is_some_and(|tasks| tasks.contains(task))
        {
            return Err("reminder execution is still active".into());
        }
        if let Some(message) = previous
            && self.delivery_active(session, message).await?
        {
            self.hold_delivery(session, task);
            return Err("reminder execution is still active".into());
        }
        Ok(())
    }

    fn hold_delivery(
        &self,
        session: &SessionId,
        task: &rsi_agent_session_protocol::DomainRequestId,
    ) {
        self.hold(DeliveryOwner::Session, session, task);
    }
    async fn refresh_pending(
        &self,
        session: &SessionId,
        activate: Option<rsi_agent_session_protocol::DomainRevision>,
    ) {
        let gate = self.session_gate(session);
        let _session = gate.lock().await;
        let pending = {
            let mut calendar = self.inner.calendar.lock().unwrap();
            if let Some(running) = calendar.running.get_mut(session) {
                running.edited = true;
                return;
            }
            calendar.pending.contains_key(session)
        };
        if !pending && activate.is_none() {
            return;
        }
        let (view, state, _) = match retry_contention(|| self.snapshot(session)).await {
            Ok(snapshot) => snapshot,
            Err(error) => return self.record_failure(session, &display(error)),
        };
        if !pending && activate != Some(view.revision) {
            return;
        }
        let _gate = self.inner.gate.lock().unwrap();
        if !self.inner.stop.is_cancelled() {
            self.inner.failures.lock().unwrap().remove(session);
            self.schedule(session, &state);
        }
    }

    fn epoch(&self) -> ScheduleEpoch {
        self.inner.epoch.clone()
    }
    fn clock(&self) -> Arc<dyn ScheduleClock> {
        self.inner.clock.clone()
    }
    fn armed(&self, session: &SessionId) -> bool {
        let calendar = self.inner.calendar.lock().unwrap();
        calendar.pending.contains_key(session)
            || calendar
                .running
                .get(session)
                .is_some_and(|running| running.live.lease.is_armed())
    }
    fn failure(&self, session: &SessionId) -> Option<String> {
        self.inner.failures.lock().unwrap().get(session).cloned()
    }
    async fn disarm_for_mutation(
        &self,
        epoch: &ScheduleEpoch,
        session: &SessionId,
    ) -> Result<bool, String> {
        if !epoch.same_epoch(&self.inner.epoch) || !epoch.is_open() {
            return Ok(false);
        }
        let gate = self.session_gate(session);
        let _session = gate.lock().await;
        let live = {
            let mut calendar = self.inner.calendar.lock().unwrap();
            calendar.pending.remove(session);
            let live = calendar
                .running
                .get(session)
                .map(|running| running.live.clone());
            if let Some(live) = &live {
                live.lease.revoke();
                live.stop.cancel();
            }
            live
        };
        self.inner.changed.notify_one();
        if let Some(live) = live {
            tokio::select! {
                () = self.inner.stop.cancelled() => return Ok(false),
                result = tokio::time::timeout(Duration::from_secs(25), live.done.cancelled()) => {
                    result.map_err(|_| "previous Schedule owner did not stop")?;
                }
            }
        }
        Ok(epoch.is_open())
    }
    async fn arm_after_commit(
        &self,
        epoch: &ScheduleEpoch,
        caller: &AgentCallerAuthority,
        receipt: &DomainMutationReceipt,
        cancellation: CancellationToken,
    ) -> Result<bool, String> {
        let (_tracked, _capacity) = {
            let _gate = self.inner.gate.lock().unwrap();
            if !epoch.same_epoch(&self.inner.epoch)
                || !epoch.is_open()
                || cancellation.is_cancelled()
            {
                return Ok(false);
            }
            (
                self.inner.tasks.token(),
                self.inner
                    .arming
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| "Schedule arming capacity exhausted")?,
            )
        };
        let gate = self.session_gate(caller.session_id());
        tokio::select! { biased;
            () = self.inner.stop.cancelled() => Ok(false),
            () = cancellation.cancelled() => Ok(false),
            result = async {
                let _session = gate.lock().await;
                self.arm(caller, receipt, epoch, &cancellation).await
            } => result,
        }
    }
}
impl ScheduleService {
    async fn arm(
        &self,
        caller: &AgentCallerAuthority,
        receipt: &DomainMutationReceipt,
        epoch: &ScheduleEpoch,
        cancellation: &CancellationToken,
    ) -> Result<bool, String> {
        self.validate_receipt(caller, receipt).await?;
        let (view, state, _) = self.snapshot(caller.session_id()).await.map_err(display)?;
        if receipt.commit().updates().len() != 1
            || receipt.commit().updates()[0].revision() != view.revision
            || receipt.commit().updates()[0].snapshot() != &view.snapshot
        {
            return Ok(false);
        }
        let _gate = self.inner.gate.lock().unwrap();
        if !epoch.is_open() || cancellation.is_cancelled() {
            return Ok(false);
        }
        let session = caller.session_id();
        self.inner.failures.lock().unwrap().remove(session);
        Ok(self.schedule(session, &state))
    }

    fn session_gate(&self, session: &SessionId) -> Arc<AsyncMutex<()>> {
        let mut gates = self.inner.session_gates.lock().unwrap();
        gates.retain(|_, gate| gate.strong_count() > 0);
        if let Some(gate) = gates.get(session).and_then(Weak::upgrade) {
            return gate;
        }
        let gate = Arc::new(AsyncMutex::new(()));
        gates.insert(session.clone(), Arc::downgrade(&gate));
        gate
    }

    fn schedule(&self, session: &SessionId, state: &ScheduleState) -> bool {
        let at = if state.pending_id().is_some() {
            Some(Alarm::Refresh)
        } else {
            state.next_mark().map(Alarm::Next)
        };
        let armed = at.is_some();
        let mut calendar = self.inner.calendar.lock().unwrap();
        if let Some(at) = at {
            calendar.pending.insert(session.clone(), at);
        } else {
            calendar.pending.remove(session);
        }
        self.inner.changed.notify_one();
        armed
    }

    fn archived(&self, session: &SessionId) -> bool {
        self.inner
            .context
            .lookup_local::<rsi_navigation::NavigationContract>()
            .is_some_and(|owner| owner.archived_sessions().contains(session))
    }

    fn archive_view(
        &self,
    ) -> Option<(
        tokio::sync::watch::Receiver<()>,
        rsi_navigation::ArchivedSessions,
    )> {
        let owner = self
            .inner
            .context
            .lookup_local::<rsi_navigation::NavigationContract>()?;
        // Subscribe before sampling so a concurrent archive always wakes this reader.
        Some((owner.archive_changes(), owner.archived_sessions()))
    }

    async fn dispatch(&self, failed: &mut BTreeMap<DomainRequestId, u64>) {
        while !self.inner.stop.is_cancelled() {
            if self
                .inner
                .workspace
                .reconcile(self.inner.store.as_ref())
                .await
                .is_err()
            {
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
            let (next, workspace, mut archives_changed) = {
                let (changes, archived) = self.archive_view().unzip();
                let calendar = self.inner.calendar.lock().unwrap();
                let next = calendar
                    .pending
                    .iter()
                    .filter(|(id, _)| archived.as_ref().is_none_or(|rows| !rows.contains(id)))
                    .min_by_key(|(_, alarm)| alarm.at())
                    .map(|(session, alarm)| (session.clone(), alarm.at()));
                drop(calendar);
                let workspace = self.inner.workspace.next(
                    &self.inner.holds.workspace.borrow(),
                    failed,
                    |session| archived.as_ref().is_some_and(|rows| rows.contains(session)),
                );
                (next, workspace, changes)
            };
            let deadline = next
                .as_ref()
                .map(|(_, at)| *at)
                .into_iter()
                .chain(workspace.as_ref().map(|(_, at)| *at))
                .min();
            let now = self.inner.clock.now_ms();
            if let Some((task, _)) = workspace.filter(|(_, at)| Some(*at) == deadline && *at <= now)
            {
                if let Err(revision) = self.dispatch_workspace(&task, now).await {
                    self.inner.workspace.retain_current(failed);
                    failed.insert(task.id, revision);
                }
                continue;
            }
            let Some((session, at)) = next.filter(|(_, at)| *at <= now) else {
                tokio::select! {
                    () = self.inner.changed.notified() => {},
                    () = async { self.inner.clock.wait_until(deadline.expect("pending deadline")).await }, if deadline.is_some() => {},
                    _ = async { archives_changed.as_mut().expect("navigation available").changed().await }, if archives_changed.is_some() => {},
                }
                continue;
            };
            let Ok(permit) = self.inner.capacity.clone().acquire_owned().await else {
                return;
            };
            let gate = self.session_gate(&session);
            let _session = gate.lock().await;
            if self
                .inner
                .calendar
                .lock()
                .unwrap()
                .pending
                .get(&session)
                .map(Alarm::at)
                != Some(at)
            {
                continue;
            }
            if let Err(problem) = self.start_due(&session, permit).await {
                self.inner.calendar.lock().unwrap().pending.remove(&session);
                self.record_failure(&session, &problem);
            }
        }
    }

    async fn start_due(
        &self,
        session: &SessionId,
        permit: tokio::sync::OwnedSemaphorePermit,
    ) -> Result<(), String> {
        if self.archived(session) {
            return Ok(());
        }
        let (view, state, control_seq) = retry_contention(|| self.snapshot(session))
            .await
            .map_err(display)?;
        let recovery = state.pending_id().is_some();
        if !recovery
            && state
                .next_due()
                .is_none_or(|at| at > self.inner.clock.now_ms())
        {
            self.schedule(session, &state);
            return Ok(());
        }
        let binding = ContinuationBinding {
            domain: view.snapshot.identity().clone(),
            owner: owner(),
            revision: view.revision,
            snapshot_sha256: view.snapshot.sha256().map_err(display)?,
        };
        drop(view);
        let lease = retry_contention(|| async {
            let prepared = SubmitSession::Resume(self.inner.turns.prepare_resume(session).await?);
            if recovery && state.pending_delivery.is_none() {
                self.inner
                    .continuations
                    .arm_for_recovery(prepared, binding.clone())
                    .await
            } else {
                self.inner
                    .continuations
                    .arm(prepared, binding.clone())
                    .await
            }
        })
        .await;
        let lease = match lease {
            Ok(lease) => lease,
            Err(TurnError::ContinuationDisarmed) => {
                let (current, state, _) = retry_contention(|| self.snapshot(session))
                    .await
                    .map_err(display)?;
                if current.revision == binding.revision {
                    return Err(display(TurnError::ContinuationDisarmed));
                }
                self.schedule(session, &state);
                return Ok(());
            }
            Err(error) => return Err(display(error)),
        };
        let live = Arc::new(Live {
            lease,
            stop: self.inner.stop.child_token(),
            done: CancellationToken::new(),
            _capacity: permit,
        });
        let _gate = self.inner.gate.lock().unwrap();
        if self.inner.stop.is_cancelled() {
            live.lease.revoke();
            return Ok(());
        }
        {
            let mut calendar = self.inner.calendar.lock().unwrap();
            calendar.pending.remove(session);
            calendar.running.insert(
                session.clone(),
                Running {
                    live: live.clone(),
                    edited: false,
                },
            );
        }
        self.inner
            .tasks
            .spawn(self.clone().run_due(live, state, control_seq));
        Ok(())
    }

    async fn run_due(self, live: Arc<Live>, state: ScheduleState, control_seq: u64) {
        let result = tokio::select! { biased;
            () = live.stop.cancelled() => Ok(None),
            result = std::panic::AssertUnwindSafe(self.drive(&live, state, control_seq)).catch_unwind() =>
                result.unwrap_or_else(|_| Err("Schedule driver panicked".into())),
        };
        let cleanup = if result.is_err() || live.stop.is_cancelled() {
            tokio::time::timeout(Duration::from_secs(20), self.finish(&live))
                .await
                .unwrap_or_else(|_| Err("Schedule reservation cleanup timed out".into()))
        } else {
            live.lease.revoke();
            Ok(())
        };
        let session = live.lease.session_id();
        let mut calendar = self.inner.calendar.lock().unwrap();
        let running = calendar
            .running
            .remove(session)
            .expect("driver owns its calendar entry");
        // A change can commit between the final snapshot and this handoff.
        // Reuse the dispatcher to read the current deadline after release.
        match result.and_then(|next| {
            cleanup.map(|()| {
                if running.edited {
                    Some(Alarm::Refresh)
                } else {
                    next
                }
            })
        }) {
            Ok(Some(at)) if !live.stop.is_cancelled() => {
                calendar.pending.insert(session.clone(), at);
            }
            Err(problem) => self.record_failure(session, &problem),
            _ => {}
        }
        drop(calendar);
        live.done.cancel();
        self.inner.changed.notify_one();
    }

    fn hold(&self, owner: DeliveryOwner, session: &SessionId, task: &DomainRequestId) {
        let _gate = self.inner.gate.lock().unwrap();
        if self.inner.stop.is_cancelled() || !self.inner.holds.admit(owner, session, task) {
            return;
        }
        let service = self.clone();
        let session = session.clone();
        self.inner.tasks.spawn(async move {
            let inner = &service.inner;
            loop {
                let counts = inner.holds.counts(&session);
                tokio::select! { biased;
                    () = inner.stop.cancelled() => return,
                    result = inner.turns.wait_idle(&session) => {
                        if let Err(error) = result { service.record_failure(&session, &display(error)); }
                    }
                }
                let _gate = inner.gate.lock().unwrap();
                if inner.holds.release(&session, counts, &inner.changed) {
                    break;
                }
            }
        });
    }

    async fn restore_delivery(
        &self,
        owner: DeliveryOwner,
        session: &SessionId,
        task: &DomainRequestId,
        message: &MessageId,
    ) {
        match self.delivery_active(session, message).await {
            Ok(true) => self.hold(owner, session, task),
            Ok(false) => {}
            Err(problem) => self.record_failure(session, &problem),
        }
    }

    async fn restore(&self) -> Result<(), String> {
        const PAGE_SIZE: usize = 64;
        let mut after = None;
        loop {
            let page = self
                .inner
                .store
                .list_edited_domain_sessions(SCHEDULE_DOMAIN, after.as_ref(), PAGE_SIZE)
                .await
                .map_err(display)?;
            page.validate(after.as_ref(), PAGE_SIZE).map_err(display)?;
            for session in page.sessions {
                let selected =
                    retry_contention(|| self.inner.turns.domain_state(&session, SCHEDULE_DOMAIN))
                        .await;
                match selected.map_err(display).and_then(|row| {
                    row.map(|(_, row)| ScheduleState::from_snapshot(&row.snapshot))
                        .transpose()
                }) {
                    Ok(Some(state)) => {
                        for reminder in &state.reminders {
                            if let Some(last) = &reminder.last_delivery
                                && last.target_session_id.is_none()
                                && state
                                    .reservation
                                    .as_ref()
                                    .is_none_or(|r| r.input.message_id != last.message_id)
                            {
                                self.restore_delivery(
                                    DeliveryOwner::Session,
                                    &session,
                                    &reminder.id,
                                    &last.message_id,
                                )
                                .await;
                            }
                        }
                        self.schedule(&session, &state);
                    }
                    Ok(None) => {}
                    Err(problem) => self.record_failure(&session, &problem),
                }
                after = Some(session);
            }
            if !page.has_more {
                return self.restore_workspace_deliveries().await;
            }
        }
    }
}
fn display(error: impl std::fmt::Display) -> String {
    error.to_string()
}
/// Publishes one native Host-generation controller with a production UTC clock.
#[derive(Clone, Debug)]
pub struct ScheduleControllerFactory {
    clock: Arc<dyn ScheduleClock>,
    startup: Option<tokio::sync::watch::Receiver<bool>>,
}
impl Default for ScheduleControllerFactory {
    fn default() -> Self {
        Self {
            clock: Arc::new(UtcClock),
            startup: None,
        }
    }
}
impl ScheduleControllerFactory {
    /// Selects the exact UTC source and timer implementation for this Host.
    pub fn with_clock(clock: Arc<dyn ScheduleClock>) -> Self {
        Self {
            clock,
            startup: None,
        }
    }
    /// Waits for a composed Host's startup owners before delivering retained reminders.
    #[must_use]
    pub fn with_startup(mut self, ready: Option<tokio::sync::watch::Receiver<bool>>) -> Self {
        self.startup = ready;
        self
    }
}
#[async_trait]
impl PluginFactory for ScheduleControllerFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() {
            return Err(MetaError::InvalidInput(
                "Schedule controller configuration must be null".into(),
            ));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<rsi_storage_domain::DomainFacilityContract>()
            .requiring_local::<SessionStoreContract>()
            .requiring_local::<TurnServiceContract>()
            .requiring_local::<TurnExecutionContract>()
            .requiring_local::<SessionContinuationsContract>()
            .requiring_local::<SessionProjectionsContract>())
    }
    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let service = ScheduleService::new(&mut plan, self.clock.clone()).await?;
        service.restore().await.map_err(MetaError::InvalidInput)?;
        let shared = Arc::new(service.clone());
        plan.provide_locals([
            LocalService::new::<ScheduleControllerContract>(shared.clone()),
            LocalService::new::<WorkspaceScheduleContract>(shared.clone()),
        ])?;
        plan.defer(
            "stop Schedule controllers",
            Box::new(move || Box::pin(async move { shared.stop().await })),
        )?;
        service.start(self.startup.clone());
        Ok(())
    }
}

async fn retry_contention<T, F, Fut>(mut operation: F) -> Result<T, TurnError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, TurnError>>,
{
    for retry in 0..=6 {
        match operation().await {
            Err(error)
                if error.is_continuation_contention()
                    && error != TurnError::SessionBusy
                    && retry < 6 =>
            {
                tokio::time::sleep(Duration::from_millis(10 << retry)).await;
            }
            result => return result,
        }
    }
    unreachable!("last attempt always returns")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_idle_wait_rechecks_both_owners_and_signals_only_the_changed_catalog() {
        let holds = Holds::default();
        let timer = tokio::sync::Notify::new();
        let dest = SessionId::new("same-session").unwrap();
        let id = DomainRequestId::new("same-task").unwrap();
        let mut reminders = holds.session.subscribe();
        let mut tasks = holds.workspace.subscribe();

        assert!(holds.admit(DeliveryOwner::Workspace, &dest, &id));
        assert!(!reminders.has_changed().unwrap());
        assert!(tasks.borrow_and_update()[&dest].contains(&id));
        let busy = holds.counts(&dest);
        assert!(!holds.admit(DeliveryOwner::Session, &dest, &id));
        assert!(reminders.borrow_and_update()[&dest].contains(&id));
        assert!(!holds.release(&dest, busy, &timer));
        assert!(!reminders.has_changed().unwrap());
        assert!(!tasks.has_changed().unwrap());
        assert!(holds.release(&dest, holds.counts(&dest), &timer));
        assert!(timer.notified().now_or_never().is_some());
        assert!(reminders.has_changed().unwrap() && reminders.borrow_and_update().is_empty());
        assert!(tasks.has_changed().unwrap() && tasks.borrow_and_update().is_empty());

        assert!(holds.admit(DeliveryOwner::Session, &dest, &id));
        assert!(holds.release(&dest, holds.counts(&dest), &timer));
        assert!(!tasks.has_changed().unwrap());
        assert!(timer.notified().now_or_never().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn contention_retries_fresh_operation_and_is_bounded() {
        let calls = std::cell::Cell::new(0);
        let result = retry_contention(|| {
            calls.set(calls.get() + 1);
            std::future::ready(if calls.get() < 3 {
                Err(TurnError::Capacity)
            } else {
                Ok(42)
            })
        })
        .await;
        assert_eq!(result, Ok(42));
        assert_eq!(calls.get(), 3);
        calls.set(0);
        let start = tokio::time::Instant::now();
        let result: Result<(), _> = retry_contention(|| {
            calls.set(calls.get() + 1);
            std::future::ready(Err(TurnError::Capacity))
        })
        .await;
        assert_eq!(result, Err(TurnError::Capacity));
        assert_eq!(calls.get(), 7);
        assert_eq!(start.elapsed(), Duration::from_millis(630));
    }
    #[tokio::test]
    async fn uncertain_commit_and_idle_wait_are_never_replayed() {
        for error in [
            TurnError::DomainOutcomeUnknown {
                request_id: "uncertain".into(),
            },
            TurnError::SessionBusy,
        ] {
            let calls = std::cell::Cell::new(0);
            let result: Result<(), _> = retry_contention(|| {
                calls.set(calls.get() + 1);
                std::future::ready(Err(error.clone()))
            })
            .await;
            assert_eq!(result, Err(error));
            assert_eq!(calls.get(), 1);
        }
    }
}
