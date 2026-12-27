use super::*;

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn retained_admission_can_retry_capacity_after_producer_close() {
        // This unit seam tests admission with a retained proof. Live proof validation
        // and the owned resume retry loop are exercised by human_wait integration tests.
        let admission = SubmissionAdmission::new();
        let id = SessionId::new("retained").unwrap();
        let proof = AgentMutationLease {
            inner: Weak::new(),
            execution: None,
            session_id: id.clone(),
            turn_id: TurnId::new("turn").unwrap(),
            gate: Arc::default(),
        };
        let occupied = admission
            .slots
            .clone()
            .acquire_many_owned(u32::try_from(MAXIMUM_ACTIVE_SESSIONS).unwrap())
            .await
            .unwrap();
        admission.close();
        let Err(error) = admission.acquire_retained(&id, &proof).await else {
            panic!("capacity must remain bounded after close");
        };
        assert!(matches!(
            super::super::human_wait::WaitControlError::from(error),
            super::super::human_wait::WaitControlError::Retry(TurnError::Capacity)
        ));
        assert!(admission.sessions.lock().unwrap().is_empty());
        drop(occupied);
        let lease = admission.acquire_retained(&id, &proof).await.unwrap();
        assert!(matches!(
            admission.acquire(&id).await,
            Err(TurnError::ShuttingDown)
        ));
        drop(lease);
        assert!(admission.sessions.lock().unwrap().is_empty());
    }
}

pub(super) struct ClaimMutationGate {
    state: Mutex<ClaimMutationState>,
    drained: Notify,
    stopping: CancellationToken,
    pub(super) live_fence: Arc<AtomicBool>,
    terminal_drainer: AtomicBool,
}

impl Default for ClaimMutationGate {
    fn default() -> Self {
        Self::with_fence(Arc::new(AtomicBool::new(true)))
    }
}

#[derive(Default, Eq, PartialEq)]
enum MutationAdmission {
    #[default]
    Open,
    Closed,
    ReopenPending,
    TerminalAdmitted,
    Failed,
}

#[derive(Default)]
struct ClaimMutationState {
    admission: MutationAdmission,
    waiting: bool,
    // Only a coordinator can contain multiple waits inside one root call.
    program_wait: Option<Box<(EffectId, BTreeSet<MessageId>)>>,
    active: usize,
}

impl ClaimMutationGate {
    fn with_fence(live_fence: Arc<AtomicBool>) -> Self {
        Self {
            state: Mutex::new(ClaimMutationState::default()),
            drained: Notify::new(),
            stopping: CancellationToken::new(),
            live_fence,
            terminal_drainer: AtomicBool::new(false),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ClaimMutationState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn new_program_input(
        &self,
        root: &EffectId,
        pending: Vec<rsi_agent_store_protocol::StoreSelectedMessage>,
    ) -> Option<rsi_agent_session_protocol::AgentMessageSourceKind> {
        let mut state = self.lock();
        let previous = state.program_wait.as_deref().filter(|(id, _)| id == root);
        let source = pending
            .iter()
            .find(|message| previous.is_none_or(|(_, ids)| !ids.contains(&message.message_id)))?
            .source_kind;
        state.program_wait = Some(Box::new((
            root.clone(),
            pending
                .into_iter()
                .map(|message| message.message_id)
                .collect(),
        )));
        Some(source)
    }

    pub(super) fn is_ending(&self) -> bool {
        self.terminal_drainer.load(Ordering::Acquire)
    }

    pub(super) fn is_retiring(&self) -> bool {
        !self.live_fence.load(Ordering::Acquire)
    }

    pub(super) fn retire(&self) -> bool {
        self.live_fence.store(false, Ordering::Release);
        let drained = {
            let mut state = self.lock();
            if !matches!(
                state.admission,
                MutationAdmission::TerminalAdmitted | MutationAdmission::Failed
            ) {
                state.admission = MutationAdmission::Closed;
            }
            state.active == 0
        };
        self.stopping.cancel();
        drained
    }
}

pub(super) struct AgentMutationLease {
    execution: Option<rsi_execution::ExecutionOperation>,
    inner: Weak<KernelInner>,
    session_id: SessionId,
    turn_id: TurnId,
    gate: Arc<ClaimMutationGate>,
}

pub(super) struct WaitMutationLease(AgentMutationLease);

impl WaitMutationLease {
    pub(super) fn parked(&mut self) {
        self.0.execution.take();
    }
}

impl std::ops::Deref for WaitMutationLease {
    type Target = AgentMutationLease;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for WaitMutationLease {
    fn drop(&mut self) {
        self.0.gate.lock().waiting = false;
    }
}

pub(super) struct TerminalMutationDrain {
    inner: Weak<KernelInner>,
    session_id: SessionId,
    turn_id: TurnId,
    gate: Arc<ClaimMutationGate>,
}

impl TerminalMutationDrain {
    pub(super) fn admit(self) {
        self.gate.lock().admission = MutationAdmission::TerminalAdmitted;
    }
}

impl Drop for TerminalMutationDrain {
    fn drop(&mut self) {
        let inner = self.inner.upgrade();
        let mut kernel_state = inner.as_ref().map(|inner| lock_state(inner));
        let reopen = {
            let mut state = self.gate.lock();
            self.gate.terminal_drainer.store(false, Ordering::Release);
            if !matches!(
                state.admission,
                MutationAdmission::TerminalAdmitted | MutationAdmission::Failed
            ) {
                state.admission = MutationAdmission::ReopenPending;
            }
            state.can_reopen()
        };
        if reopen
            && let Some(turn) = kernel_state
                .as_mut()
                .and_then(|state| state.sessions.get_mut(&self.session_id))
                .and_then(|session| session.turns.get_mut(&self.turn_id))
        {
            reopen_drained_gate(turn, &self.gate);
        }
    }
}

impl ClaimMutationState {
    fn can_reopen(&self) -> bool {
        self.admission == MutationAdmission::ReopenPending && self.active == 0
    }
}

fn reopen_drained_gate(turn: &mut TurnControl, gate: &Arc<ClaimMutationGate>) {
    if !gate.is_retiring()
        && turn.terminal.is_none()
        && !turn.cancellation.is_cancelled()
        && let Some(owner) = &mut turn.claim
        && Arc::ptr_eq(&owner.mutations, gate)
    {
        owner.mutations = Arc::new(ClaimMutationGate::with_fence(gate.live_fence.clone()));
    }
}

impl AgentMutationLease {
    pub(super) fn stopping(&self) -> CancellationToken {
        self.gate.stopping.clone()
    }

    pub(super) fn fail_session(&self, error: &TurnError) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let mut state = lock_state(&inner);
        let Some(session) = state.sessions.get_mut(&self.session_id) else {
            return;
        };
        if !session
            .turns
            .get(&self.turn_id)
            .and_then(|turn| turn.claim.as_ref())
            .is_some_and(|owner| Arc::ptr_eq(&owner.mutations, &self.gate))
        {
            return;
        }
        // Permanent failure closes business admission while preserving explicit claim release.
        self.gate.lock().admission = MutationAdmission::Failed;
        self.gate.stopping.cancel();
        session.permanent_flush_error.get_or_insert_with(|| {
            bounded_diagnostic(&format!("retained mutation failed: {error}"))
        });
        session.flush_status.send_replace(FlushStatus {
            durable_seq: session.durable_seq,
            permanent_error: session.permanent_flush_error.clone(),
        });
        inner.claim_changed.notify_waiters();
        inner.process_pending_changed.notify_waiters();
    }

    pub(super) fn validate(
        &self,
        kernel: &AgentKernel,
        caller: &AgentCallerAuthority,
    ) -> TurnResult<()> {
        self.validated_state(kernel, caller).map(drop)
    }

    pub(super) fn validated_state<'a>(
        &self,
        kernel: &'a AgentKernel,
        caller: &AgentCallerAuthority,
    ) -> TurnResult<std::sync::MutexGuard<'a, KernelState>> {
        kernel.validate_issued_claim(caller.claim())?;
        let state = lock_state(&kernel.inner);
        if !rsi_counters::observe!(
            Verification,
            self.session_id == *caller.session_id()
                && self.turn_id == *caller.turn_id()
                && state
                    .sessions
                    .get(&self.session_id)
                    .and_then(|session| session.turns.get(&self.turn_id))
                    .and_then(|turn| turn.claim.as_ref())
                    .is_some_and(|owner| Arc::ptr_eq(&owner.mutations, &self.gate))
        ) {
            return Err(TurnError::StaleClaim);
        }
        Ok(state)
    }
}

impl Drop for AgentMutationLease {
    fn drop(&mut self) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let mut state = lock_state(&inner);
        let reopen = {
            let mut gate = self.gate.lock();
            gate.active = gate
                .active
                .checked_sub(1)
                .expect("every mutation lease releases once");
            if gate.active != 0 {
                return;
            }
            gate.can_reopen()
        };
        let retiring = self.gate.is_retiring();
        if (retiring || reopen)
            && let Some(turn) = state
                .sessions
                .get_mut(&self.session_id)
                .and_then(|session| session.turns.get_mut(&self.turn_id))
        {
            if retiring {
                if turn
                    .claim
                    .as_ref()
                    .is_some_and(|owner| Arc::ptr_eq(&owner.mutations, &self.gate))
                {
                    // Retirement already closed the gate. The final retained
                    // owner releases this exact claim without cancelling twice.
                    turn.claim = None;
                    if turn.terminal.is_none() {
                        enqueue(&mut state, self.session_id.clone(), self.turn_id.clone());
                    }
                }
            } else {
                reopen_drained_gate(turn, &self.gate);
            }
        }
        drop(state);
        self.gate.drained.notify_waiters();
        if retiring {
            inner.claim_changed.notify_waiters();
        }
    }
}

impl AgentKernel {
    pub(super) fn admit_wait_mutation(
        &self,
        caller: &AgentCallerAuthority,
    ) -> TurnResult<WaitMutationLease> {
        let mutation = self.admit_agent_mutation(caller, &CancellationToken::new())?;
        let already_waiting = {
            let mut state = mutation.gate.lock();
            std::mem::replace(&mut state.waiting, true)
        };
        if already_waiting {
            return Err(TurnError::Invalid(
                "claim already owns a retained wait".into(),
            ));
        }
        Ok(WaitMutationLease(mutation))
    }

    pub(super) fn admit_agent_mutation(
        &self,
        caller: &AgentCallerAuthority,
        cancellation: &CancellationToken,
    ) -> TurnResult<AgentMutationLease> {
        self.admit_domain_or_agent_mutation(caller, cancellation, false)
    }

    /// The caller has already staged and authenticated an exact single `ToolResult`
    /// under Session admission when `tool_settlement` is true.
    pub(super) fn admit_domain_or_agent_mutation(
        &self,
        caller: &AgentCallerAuthority,
        cancellation: &CancellationToken,
        tool_settlement: bool,
    ) -> TurnResult<AgentMutationLease> {
        let state = lock_state(&self.inner);
        if !state.accepting {
            return Err(TurnError::ShuttingDown);
        }
        let turn = self.validate_claim(&state, caller.claim())?;
        tool_origin::validate_caller(turn, caller)?;
        let gate = &turn
            .claim
            .as_ref()
            .expect("validated claim owner")
            .mutations;
        let mut admission = gate.lock();
        if (turn.cancellation.is_cancelled() && !tool_settlement) || cancellation.is_cancelled() {
            return Err(TurnError::Cancelled);
        }
        if admission.admission != MutationAdmission::Open {
            return Err(TurnError::StaleClaim);
        }
        let execution = if tool_settlement {
            None
        } else {
            execution_admission::admit(caller.header(), caller.execution())?
        };
        admission.active += 1;
        Ok(AgentMutationLease {
            execution,
            inner: Arc::downgrade(&self.inner),
            session_id: caller.session_id().clone(),
            turn_id: caller.turn_id().clone(),
            gate: Arc::clone(gate),
        })
    }

    pub(super) fn retain_terminal_mutation(
        &self,
        claim: &TurnClaim,
    ) -> TurnResult<AgentMutationLease> {
        let state = lock_state(&self.inner);
        let turn = self.validate_claim(&state, claim)?;
        let gate = &turn
            .claim
            .as_ref()
            .expect("validated claim owner")
            .mutations;
        let mut admission = gate.lock();
        if !matches!(
            admission.admission,
            MutationAdmission::Closed | MutationAdmission::TerminalAdmitted
        ) || admission.active != 0
        {
            return Err(TurnError::Invariant(
                "terminal mutation gate was not drained".into(),
            ));
        }
        admission.active += 1;
        Ok(AgentMutationLease {
            execution: None,
            inner: Arc::downgrade(&self.inner),
            session_id: claim.session_id().clone(),
            turn_id: claim.turn_id().clone(),
            gate: Arc::clone(gate),
        })
    }

    pub(super) async fn drain_agent_mutations(
        &self,
        claim: &TurnClaim,
    ) -> TurnResult<TerminalMutationDrain> {
        let drain = {
            let state = lock_state(&self.inner);
            let turn = self.validate_claim(&state, claim)?;
            let gate = Arc::clone(
                &turn
                    .claim
                    .as_ref()
                    .expect("validated claim owner")
                    .mutations,
            );
            {
                let mut admission = gate.lock();
                if gate.is_ending() || admission.admission == MutationAdmission::Failed {
                    return Err(TurnError::StaleClaim);
                }
                gate.terminal_drainer.store(true, Ordering::Release);
                if admission.admission != MutationAdmission::TerminalAdmitted {
                    admission.admission = MutationAdmission::Closed;
                }
            }
            gate.stopping.cancel();
            TerminalMutationDrain {
                inner: Arc::downgrade(&self.inner),
                session_id: claim.session_id().clone(),
                turn_id: claim.turn_id().clone(),
                gate,
            }
        };
        tokio::time::timeout(DURABILITY_WAIT_TIMEOUT, async {
            loop {
                // notify_waiters reaches every Notified created before the check.
                let notified = drain.gate.drained.notified();
                if drain.gate.lock().active == 0 {
                    break;
                }
                notified.await;
            }
        })
        .await
        .map_err(|_| {
            TurnError::Flush("source mutations did not drain before terminal deadline".into())
        })?;
        Ok(drain)
    }

    pub(super) async fn owned_commit<T: Send + 'static>(
        &self,
        work: impl std::future::Future<Output = TurnResult<T>> + Send + 'static,
    ) -> TurnResult<T> {
        let task = {
            let state = lock_state(&self.inner);
            if !state.accepting {
                return Err(TurnError::ShuttingDown);
            }
            self.inner.tasks.spawn(work)
        };
        task.await.map_err(|error| {
            TurnError::Invariant(format!("admitted Kernel task failed: {error}"))
        })?
    }
}

impl AgentKernel {
    pub(super) async fn interrupt_descendant(
        &self,
        caller: &AgentCallerAuthority,
        session_id: &SessionId,
        turn_id: &TurnId,
        cancellation: &CancellationToken,
    ) -> TurnResult<CancelResult> {
        let admission = self.inner.submission_admission.acquire(session_id).await?;
        let admission = self.ensure_session_loaded(session_id, admission).await?;
        let wait = {
            let state = lock_state(&self.inner);
            let session = state
                .sessions
                .get(session_id)
                .ok_or_else(|| TurnError::SessionNotFound(session_id.to_string()))?;
            DurabilityWait::tail(session)?
        };
        let live_seq = wait.through_seq;
        self.wait_for_durable(wait)
            .await
            .map_err(turn_kernel_error)?;
        let fact = {
            let state = lock_state(&self.inner);
            let Some(session) = state.sessions.get(session_id) else {
                return Ok(CancelResult {
                    accepted: false,
                    already_terminal: true,
                });
            };
            let Some(turn) = session.turns.get(turn_id) else {
                return Ok(CancelResult {
                    accepted: false,
                    already_terminal: true,
                });
            };
            if turn.terminal.is_some() || turn.cancel_requested {
                return Ok(CancelResult {
                    accepted: false,
                    already_terminal: turn.terminal.is_some(),
                });
            }
            next_fact(
                &self.inner,
                session,
                SessionFactBody::CancelRequested {
                    turn_id: turn_id.clone(),
                    reason: None,
                },
            )
            .map_err(turn_kernel_error)?
        };
        let expected_control_seq = control_tail(&self.inner, session_id).await?;
        let source = self.admit_agent_mutation(caller, cancellation)?;
        let kernel = self.clone();
        let session_id = session_id.clone();
        self.owned_commit(async move {
            let _admission = admission;
            let _source = source;
            kernel
                .inner
                .commit_agent(AtomicAgentCommit {
                    sessions: vec![AtomicSessionAppend {
                        session_id: session_id.clone(),
                        expected_fact_seq: live_seq,
                        expected_control_seq,
                        header: None,
                        facts: vec![Arc::clone(&fact)],
                        controls: Vec::new(),
                    }],
                    required_active_activations: Vec::new(),
                    quiescent_descendants_of: None,
                })
                .await
                .map_err(turn_store_error)?;
            kernel.install_committed_cancellations(
                &session_id,
                live_seq,
                std::slice::from_ref(&fact),
            )?;
            kernel.inner.claim_changed.notify_waiters();
            Ok(CancelResult {
                accepted: true,
                already_terminal: false,
            })
        })
        .await
    }
}
