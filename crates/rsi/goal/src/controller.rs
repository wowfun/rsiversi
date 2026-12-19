//! Bounded Host ownership; all durable transitions remain with the Session bridge.

use crate::{
    GoalControl, GoalControlReceipt, GoalController, GoalControllerContract, GoalDriverStage,
    GoalError, GoalLiveState, GoalLiveStream, GoalResult, GoalSession, GoalSnapshot,
};
use async_trait::async_trait;
use futures_util::FutureExt;
use rsi_agent_goal::{GoalAction, GoalPhase};
use rsi_agent_session_protocol::{
    CommandRevision, DomainRequestId, SessionCommandInvocation, SessionId,
};
use rsi_agent_turn_protocol::{
    ContinuationBinding, ContinuationLease, MessageState, SessionContinuationsContract,
    TurnServiceContract,
};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
};
use tokio::sync::{Mutex as AsyncMutex, Semaphore, watch};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

mod driver;
#[cfg(test)]
mod tests;

/// One Host-generation controller with finite driver, operation and observer retention.
#[derive(Clone, Debug)]
pub struct GoalService {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    admission: Mutex<()>,
    sessions: Mutex<BTreeMap<SessionId, Arc<Owner>>>,
    operations: Arc<Semaphore>,
    observers: Arc<Semaphore>,
    tasks: TaskTracker,
    stopped: CancellationToken,
    cleanup_errors: Mutex<Vec<String>>,
    stop_deadline: OnceLock<tokio::time::Instant>,
}

#[derive(Debug)]
struct Owner {
    gate: AsyncMutex<()>,
    live: Mutex<Option<Arc<Live>>>,
    status: watch::Sender<GoalLiveState>,
}

#[derive(Debug)]
struct Live {
    session: Arc<dyn GoalSession>,
    lease: ContinuationLease,
    activated_at: CommandRevision,
    stop: CancellationToken,
    pending: Mutex<Option<PendingMutation>>,
}

#[derive(Clone, Debug)]
struct PendingMutation {
    request: DomainRequestId,
    message: rsi_agent_session_protocol::MessageId,
    kind: &'static str,
    evidence: MutationEvidence,
}

#[derive(Clone, Debug)]
enum MutationEvidence {
    Baseline(String),
    Command(String),
}

impl Default for GoalService {
    fn default() -> Self {
        Self {
            inner: Arc::new(Inner {
                admission: Mutex::new(()),
                sessions: Mutex::new(BTreeMap::new()),
                operations: Arc::new(Semaphore::new(64)),
                observers: Arc::new(Semaphore::new(64)),
                tasks: TaskTracker::new(),
                stopped: CancellationToken::new(),
                cleanup_errors: Mutex::new(Vec::new()),
                stop_deadline: OnceLock::new(),
            }),
        }
    }
}

impl GoalService {
    fn owner(&self, session: &SessionId) -> GoalResult<Arc<Owner>> {
        if self.inner.stopped.is_cancelled() {
            return Err(GoalError::ShuttingDown);
        }
        let mut owners = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(owner) = owners.get(session) {
            return Ok(owner.clone());
        }
        if owners.len() >= 64 {
            owners.retain(|_, owner| {
                Arc::strong_count(owner) != 1
                    || owner.status.receiver_count() != 0
                    || owner.live().is_some()
            });
        }
        if owners.len() >= 64 {
            return Err(GoalError::Capacity);
        }
        let owner = Arc::new(Owner {
            gate: AsyncMutex::new(()),
            live: Mutex::new(None),
            status: watch::channel(GoalLiveState::default()).0,
        });
        owners.insert(session.clone(), owner.clone());
        Ok(owner)
    }

    /// Revokes, cancels and joins every driver before its Kernel dependencies withdraw.
    ///
    /// # Errors
    /// Reports exact cleanup failures; it does not assert that failed settlement persisted.
    pub async fn stop(&self) -> GoalResult<()> {
        {
            let _admission = self
                .inner
                .admission
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.inner
                .stop_deadline
                .get_or_init(|| tokio::time::Instant::now() + std::time::Duration::from_secs(30));
            self.inner.stopped.cancel();
            self.inner.operations.close();
            self.inner.observers.close();
            self.inner.tasks.close();
        }
        let owners = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for owner in owners {
            if let Some(live) = owner.live().as_ref() {
                live.lease.revoke();
            }
            owner.status.send_modify(|state| {
                state.available = false;
                state.armed = false;
            });
        }
        self.inner.tasks.wait().await;
        let errors = self
            .inner
            .cleanup_errors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if errors.is_empty() {
            Ok(())
        } else {
            Err(GoalError::Backend(errors.join("; ")))
        }
    }

    async fn control_owned(
        &self,
        owner: &Arc<Owner>,
        session: Arc<dyn GoalSession>,
        request: &GoalControl,
        invocation: SessionCommandInvocation,
        activate_edit: bool,
    ) -> GoalResult<GoalControlReceipt> {
        let id = action_id(&request.action);
        if matches!(
            request.action,
            GoalAction::Pause { .. } | GoalAction::Cancel { .. }
        ) && let Some(live) = owner.live().as_deref()
            && live.accepts(id, request.expected_revision)
        {
            live.lease.revoke();
            owner.publish(
                live,
                GoalDriverStage::Stopping,
                None,
                Some("Scheduling paused; admitted work is settling".into()),
            );
        }
        let _gate = owner.gate.lock().await;
        if self.inner.stopped.is_cancelled() {
            return Err(GoalError::ShuttingDown);
        }
        let same_driver = || {
            owner
                .live()
                .as_ref()
                .is_some_and(|live| live.lease.binding().owner == *id)
        };
        let start_command = matches!(
            request.action,
            GoalAction::Create { .. } | GoalAction::Resume { .. }
        );
        if start_command && same_driver() {
            if let Some(receipt) = session.command_status(&request.request_id).await?
                && receipt.invocation_sha256() == invocation.digest().map_err(invalid)?
            {
                return Ok(GoalControlReceipt {
                    command: receipt,
                    live: owner.snapshot(),
                });
            }
            return Err(GoalError::Conflict);
        }
        let starts = start_command
            || (activate_edit
                && matches!(request.action, GoalAction::Edit { .. })
                && !same_driver());
        let receipt = match session.application_command(invocation).await {
            Ok(receipt) => receipt,
            Err(error) => match session.command_status(&request.request_id).await {
                Ok(Some(receipt))
                    if receipt.invocation_sha256()
                        == request.invocation()?.digest().map_err(invalid)? =>
                {
                    receipt
                }
                Ok(Some(_)) => return Err(GoalError::Conflict),
                Ok(None) => return Err(error),
                Err(_) => return Err(GoalError::OutcomeUnknown(request.request_id.to_string())),
            },
        };
        self.after_command(owner, session, &request.action, starts, receipt)
            .await
            .map_err(|error| {
                owner
                    .status
                    .send_modify(|state| state.detail = Some(bounded(&error.to_string())));
                GoalError::OutcomeUnknown(request.request_id.to_string())
            })
    }

    async fn after_command(
        &self,
        owner: &Arc<Owner>,
        session: Arc<dyn GoalSession>,
        action: &GoalAction,
        starts: bool,
        command: rsi_agent_session_protocol::SessionCommandReceipt,
    ) -> GoalResult<GoalControlReceipt> {
        if !starts && matches!(action, GoalAction::Edit { .. }) {
            return Ok(GoalControlReceipt {
                command,
                live: owner.snapshot(),
            });
        }
        let snapshot = session.snapshot().await?;
        let id = action_id(action);
        let current = snapshot.state.goal.as_ref();
        let addressed = current.filter(|goal| &goal.id == id);
        if starts {
            if snapshot.revision != command.revision() {
                let mut live = owner.snapshot();
                live.detail = Some(
                    "The command was followed by newer state; resume from the current revision"
                        .into(),
                );
                return Ok(GoalControlReceipt { command, live });
            }
            let goal = addressed
                .filter(|goal| goal.phase == GoalPhase::Active)
                .ok_or(GoalError::Conflict)?;
            owner.retire_previous(&self.inner.stopped).await?;
            let lease = session.arm(binding(&snapshot, goal)?).await?;
            self.start(owner, self.driver(session, lease, snapshot.revision))?;
        } else if matches!(action, GoalAction::Clear { .. }) {
            if current.is_none() {
                owner.retire_previous(&self.inner.stopped).await?;
            }
        } else if let Some(goal) = addressed
            && match action {
                GoalAction::Complete { .. } => goal.phase == GoalPhase::Completed,
                GoalAction::Block { .. } => goal.phase == GoalPhase::Blocked,
                _ => goal.phase != GoalPhase::Active,
            }
        {
            self.pause_owned(
                owner,
                session,
                &snapshot,
                goal,
                command.revision(),
                matches!(action, GoalAction::Cancel { .. }),
            )
            .await?;
        }
        Ok(GoalControlReceipt {
            command,
            live: owner.snapshot(),
        })
    }

    async fn pause_owned(
        &self,
        owner: &Arc<Owner>,
        session: Arc<dyn GoalSession>,
        snapshot: &GoalSnapshot,
        goal: &rsi_agent_goal::Goal,
        revision: CommandRevision,
        cancel: bool,
    ) -> GoalResult<()> {
        let existing = {
            let slot = owner.live();
            if let Some(live) = slot.as_ref() {
                if !live.accepts(&goal.id, revision) {
                    return Ok(());
                }
                live.lease.revoke();
            } else if snapshot.revision != revision {
                return Ok(());
            }
            slot.clone()
        };
        let Some(reservation) = goal
            .reservation
            .as_ref()
            .filter(|reservation| reservation.settlement.is_none())
        else {
            return Ok(());
        };
        let receipt = session.message_status(&reservation.message_id).await?;
        if receipt.is_none() && !cancel {
            return Ok(());
        }
        let needs_driver = existing.is_none();
        let live = if let Some(live) = existing {
            live
        } else {
            let lease = session
                .retain_for_settlement(binding(snapshot, goal)?)
                .await?;
            self.driver(session.clone(), lease, snapshot.revision)
        };
        let Some(receipt) = receipt else {
            self.settle(
                owner,
                &live,
                &reservation.message_id,
                rsi_agent_goal::RoundSettlement::Abandoned,
            )
            .await?;
            owner.publish(&live, GoalDriverStage::Disarmed, None, None);
            return Ok(());
        };
        if receipt.state == MessageState::Pending {
            session
                .discard_if_pending(&live.lease, &reservation.message_id)
                .await?;
        }
        if cancel {
            session.cancel(&reservation.message_id).await?;
        }
        if needs_driver {
            self.start(owner, live)?;
        }
        Ok(())
    }

    fn driver(
        &self,
        session: Arc<dyn GoalSession>,
        lease: ContinuationLease,
        activated_at: CommandRevision,
    ) -> Arc<Live> {
        Arc::new(Live {
            session,
            lease,
            activated_at,
            stop: self.inner.stopped.child_token(),
            pending: Mutex::default(),
        })
    }

    fn start(&self, owner: &Arc<Owner>, live: Arc<Live>) -> GoalResult<()> {
        let _admission = self
            .inner
            .admission
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.inner.stopped.is_cancelled() {
            live.lease.revoke();
            return Err(GoalError::ShuttingDown);
        }
        {
            let mut slot = owner.live();
            *slot = Some(live.clone());
            let stage = if live.lease.is_armed() {
                GoalDriverStage::Reserving
            } else {
                GoalDriverStage::Stopping
            };
            owner.publish(&live, stage, None, None);
        }
        let owner = owner.clone();
        let controller = self.clone();
        self.inner.tasks.spawn(async move {
            let mut result = controller.run_driver(&owner, &live).await;
            let preempted = matches!(result, Err(GoalError::Disarmed));
            if preempted {
                result = Ok(());
            }
            live.lease.revoke();
            if controller.inner.stopped.is_cancelled() {
                result = controller.drain(&owner, &live, result).await;
            }
            let _gate = if live.stop.is_cancelled() { None } else {
                tokio::select! { biased; () = live.stop.cancelled() => None, guard = owner.gate.lock() => Some(guard) }
            };
            let finished = GoalLiveState {
                available: !controller.inner.stopped.is_cancelled(),
                armed: false,
                stage: if result.is_ok() {
                    GoalDriverStage::Disarmed
                } else {
                    GoalDriverStage::Failed
                },
                message_id: None,
                detail: result.err().map(|error| live.failure_detail(&error)).or_else(|| preempted.then(|| "Automatic scheduling was preempted. Resume Goal to reconcile the charged round, or Cancel to abandon unaccepted input.".into())),
            };
            // Release the lease before a replacement can observe the empty slot.
            let mut slot = owner.live();
            *slot = None;
            drop(live);
            owner.status.send_replace(finished);
        });
        Ok(())
    }

    async fn run_driver(&self, owner: &Owner, live: &Live) -> GoalResult<()> {
        let drive = std::panic::AssertUnwindSafe(self.drive(owner, live)).catch_unwind();
        tokio::pin!(drive);
        let completed = tokio::select! {
            biased;
            () = live.stop.cancelled() => {
                live.lease.revoke();
                if !self.inner.stopped.is_cancelled() {
                    // Cleared or replaced under the control gate.
                    return Ok(());
                }
                tokio::time::timeout_at(self.stop_deadline(), drive.as_mut()).await
                    .map_err(|_| live.deadline_error())?
            }
            result = drive.as_mut() => result,
        };
        completed.map_err(|_| GoalError::Backend("Goal driver panicked".into()))?
    }

    async fn drain(&self, owner: &Owner, live: &Live, result: GoalResult<()>) -> GoalResult<()> {
        let pending = live
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some();
        let deadline = self.stop_deadline();
        let cleanup = if tokio::time::Instant::now() >= deadline {
            Err(live.deadline_error())
        } else {
            tokio::time::timeout_at(deadline, self.finish_shutdown(owner, live))
                .await
                .unwrap_or_else(|_| Err(live.deadline_error()))
        };
        let outcome = match cleanup {
            Ok(()) if pending || matches!(result, Err(GoalError::ShuttingDown)) => Ok(()),
            Ok(()) => result,
            Err(error) => Err(error),
        };
        if let Err(error) = &outcome {
            self.inner
                .cleanup_errors
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(live.failure_detail(error));
        }
        outcome
    }

    fn stop_deadline(&self) -> tokio::time::Instant {
        *self
            .inner
            .stop_deadline
            .get()
            .expect("stop publishes deadline before cancellation")
    }
}

impl Live {
    fn accepts(&self, id: &DomainRequestId, revision: CommandRevision) -> bool {
        use CommandRevision::{Draft, Durable};
        // Publication preserves the driver, but starts a separate durable cursor.
        self.lease.binding().owner == *id
            && match (self.activated_at, revision) {
                (Draft { revision: start }, Draft { revision }) => revision >= start,
                (Durable { control_seq: start }, Durable { control_seq }) => control_seq >= start,
                (Draft { .. }, Durable { .. }) => true,
                (Durable { .. }, Draft { .. }) => false,
            }
    }

    fn failure_detail(&self, error: &GoalError) -> String {
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        bounded(&pending.as_ref().map_or_else(
            || error.to_string(),
            |pending| {
                format!(
                    "Unresolved {} request {} message {}: {error}",
                    pending.kind, pending.request, pending.message
                )
            },
        ))
    }
    fn deadline_error(&self) -> GoalError {
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        GoalError::Backend(pending.as_ref().map_or_else(
            || "Goal cleanup exceeded its deadline".into(),
            |pending| {
                format!(
                    "Goal cleanup exceeded its deadline with unresolved {} request {} message {}",
                    pending.kind, pending.request, pending.message
                )
            },
        ))
    }
}

impl Owner {
    /// Called under the control gate after the old Goal lost its durable slot.
    async fn retire_previous(&self, shutdown: &CancellationToken) -> GoalResult<()> {
        let mut status = {
            let slot = self.live();
            let Some(live) = slot.as_ref() else {
                return Ok(());
            };
            let status = self.status.subscribe();
            live.lease.revoke();
            live.stop.cancel();
            status
        };
        while self.live().is_some() {
            tokio::select! {
                () = shutdown.cancelled() => return Err(GoalError::ShuttingDown),
                changed = status.changed() => changed.map_err(|_| GoalError::ShuttingDown)?,
            }
        }
        Ok(())
    }
    fn disarm_live(&self) -> bool {
        let slot = self.live();
        let Some(live) = slot.as_ref() else {
            return false;
        };
        live.lease.revoke();
        self.status
            .send_if_modified(|state| std::mem::take(&mut state.armed));
        true
    }
    fn live(&self) -> MutexGuard<'_, Option<Arc<Live>>> {
        self.live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn snapshot(&self) -> GoalLiveState {
        let slot = self.live();
        let mut state = self.status.borrow().clone();
        state.armed = slot.as_ref().is_some_and(|live| live.lease.is_armed());
        state
    }
    fn publish(
        &self,
        live: &Live,
        stage: GoalDriverStage,
        message_id: Option<rsi_agent_session_protocol::MessageId>,
        detail: Option<String>,
    ) {
        self.status.send_replace(GoalLiveState {
            available: !live.stop.is_cancelled(),
            armed: live.lease.is_armed(),
            stage,
            message_id,
            detail,
        });
    }
}

fn admission_error(error: &tokio::sync::TryAcquireError) -> GoalError {
    match error {
        tokio::sync::TryAcquireError::Closed => GoalError::ShuttingDown,
        tokio::sync::TryAcquireError::NoPermits => GoalError::Capacity,
    }
}

#[async_trait]
impl GoalController for GoalService {
    async fn control_with_activation(
        &self,
        session: Arc<dyn GoalSession>,
        request: GoalControl,
        activate_edit: bool,
    ) -> GoalResult<GoalControlReceipt> {
        let invocation = request.invocation()?;
        let permit = self
            .inner
            .operations
            .clone()
            .try_acquire_owned()
            .map_err(|error| admission_error(&error))?;
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let controller = self.clone();
        {
            let _admission = self
                .inner
                .admission
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let owner = self.owner(session.session_id())?;
            self.inner.tasks.spawn(async move {
                let _permit = permit;
                let unknown = || Err(GoalError::OutcomeUnknown(request.request_id.to_string()));
                let call = std::panic::AssertUnwindSafe(controller.control_owned(&owner, session, &request, invocation,activate_edit)).catch_unwind();
                let result = tokio::select! {
                    biased;
                    () = controller.inner.stopped.cancelled() => unknown(),
                    result = tokio::time::timeout(std::time::Duration::from_secs(30), call) => match result {
                        Ok(Ok(result)) => result,
                        Ok(Err(_)) | Err(_) => unknown(),
                    }
                };
                let _ = sender.send(result);
            });
        }
        receiver
            .await
            .map_err(|_| GoalError::Backend("Goal control result owner disappeared".into()))?
    }

    async fn disarm(&self, session: &SessionId) -> GoalResult<()> {
        if self.inner.stopped.is_cancelled() {
            return Err(GoalError::ShuttingDown);
        }
        let owner = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session)
            .cloned();
        if let Some(owner) = owner
            && !owner.disarm_live()
        {
            // An admitted create/resume may still be installing its lease under the gate.
            let _gate = owner.gate.lock().await;
            owner.disarm_live();
        }
        Ok(())
    }

    fn status(&self, session: &SessionId) -> GoalResult<GoalLiveState> {
        if self.inner.stopped.is_cancelled() {
            return Err(GoalError::ShuttingDown);
        }
        Ok(self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session)
            .map_or_else(GoalLiveState::default, |owner| owner.snapshot()))
    }

    fn observe(&self, session: &SessionId) -> GoalResult<GoalLiveStream> {
        let permit = self
            .inner
            .observers
            .clone()
            .try_acquire_owned()
            .map_err(|error| admission_error(&error))?;
        let owner = self.owner(session)?;
        let mut receiver = owner.status.subscribe();
        let stopped = self.inner.stopped.clone();
        Ok(Box::pin(async_stream::try_stream! {
            let _permit = permit;
            loop {
                receiver.borrow_and_update();
                yield owner.snapshot();
                tokio::select! {
                    () = stopped.cancelled() => { yield GoalLiveState { available: false, ..GoalLiveState::default() }; break; }
                    changed = receiver.changed() => if changed.is_err() { break; },
                }
            }
        }))
    }
}

fn action_id(action: &GoalAction) -> &DomainRequestId {
    match action {
        GoalAction::Create { id, .. }
        | GoalAction::Edit { id, .. }
        | GoalAction::Clear { id }
        | GoalAction::Resume { id }
        | GoalAction::Pause { id }
        | GoalAction::Cancel { id }
        | GoalAction::Block { id, .. }
        | GoalAction::Complete { id, .. } => id,
    }
}

fn binding(
    snapshot: &GoalSnapshot,
    goal: &rsi_agent_goal::Goal,
) -> GoalResult<ContinuationBinding> {
    Ok(ContinuationBinding {
        domain: snapshot.domain.snapshot.identity().clone(),
        owner: goal.id.clone(),
        revision: snapshot.domain.revision,
        snapshot_sha256: snapshot.domain.snapshot.sha256().map_err(invalid)?,
    })
}
fn invalid(error: impl std::fmt::Display) -> GoalError {
    GoalError::Invalid(bounded(&error.to_string()))
}
fn bounded(text: &str) -> String {
    let mut output = String::new();
    for character in text
        .chars()
        .filter(|character| !character.is_control() || matches!(character, '\n' | '\t'))
    {
        if output.len() + character.len_utf8() > 4096 {
            break;
        }
        output.push(character);
    }
    output
}

/// Ordinary Host plugin; the declared Kernel dependencies outlive its driver cleanup.
#[derive(Clone, Copy, Debug, Default)]
pub struct GoalControllerFactory;

#[async_trait]
impl PluginFactory for GoalControllerFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() {
            return Err(MetaError::InvalidInput(
                "Goal controller configuration must be null".into(),
            ));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<SessionContinuationsContract>()
            .requiring_local::<TurnServiceContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let continuations = plan.local::<SessionContinuationsContract>()?;
        let turns = plan.local::<TurnServiceContract>()?;
        let service = Arc::new(GoalService::default());
        let supply = plan
            .context()
            .provide_local::<GoalControllerContract>(service.clone())?;
        plan.defer(
            "stop Goal controllers",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    let result = service.stop().await.map_err(|error| error.to_string());
                    drop((continuations, turns));
                    result
                })
            }),
        )
    }
}
