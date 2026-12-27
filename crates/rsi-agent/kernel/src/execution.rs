use super::*;
use rsi_agent_session_protocol::{ApprovalPromptPolicy, SessionPermission};

pub(super) struct ClaimFactRead {
    after_seq: u64,
    limit: usize,
    durable_seq: u64,
    live_seq: u64,
    hidden_turns: BTreeSet<TurnId>,
    pending: Vec<Arc<SessionFact>>,
}

impl ClaimFactRead {
    pub(super) fn capture(
        kernel: &AgentKernel,
        claim: &TurnClaim,
        after_seq: u64,
        limit: usize,
    ) -> TurnResult<Self> {
        if limit == 0 || limit > MAXIMUM_FACTS_PER_READ {
            return Err(TurnError::Invalid(
                "Fact read limit is out of bounds".into(),
            ));
        }
        let state = lock_state(&kernel.inner);
        kernel.validate_claim(&state, claim)?;
        let session = state
            .sessions
            .get(claim.session_id())
            .expect("validated claim session exists");
        let claimed_index = session
            .turn_order
            .iter()
            .position(|turn_id| turn_id == claim.turn_id())
            .ok_or_else(|| TurnError::Invariant("claimed turn is missing from order".into()))?;
        let live_seq = session.live_seq().map_err(turn_kernel_error)?;
        if after_seq > live_seq {
            return Err(TurnError::Invalid("Fact cursor exceeds live tail".into()));
        }
        let durable_count =
            usize::try_from(session.durable_seq.saturating_sub(after_seq)).unwrap_or(limit);
        let pending_limit = limit.saturating_sub(durable_count);
        let pending_offset = usize::try_from(after_seq.saturating_sub(session.durable_seq))
            .expect("a live pending cursor fits the resident suffix");
        Ok(Self {
            after_seq,
            limit,
            durable_seq: session.durable_seq,
            live_seq,
            hidden_turns: session.turn_order[claimed_index + 1..]
                .iter()
                .cloned()
                .collect(),
            pending: session
                .pending
                .iter()
                .skip(pending_offset)
                .take(pending_limit)
                .cloned()
                .collect(),
        })
    }

    pub(super) async fn read(
        self,
        kernel: &AgentKernel,
        claim: &TurnClaim,
    ) -> TurnResult<ClaimFactPage> {
        let Self {
            after_seq,
            mut limit,
            durable_seq,
            live_seq,
            hidden_turns,
            pending,
        } = self;
        let mut facts = Vec::new();
        let mut through_seq = after_seq;
        let mut scanned = 0_usize;
        if after_seq < durable_seq {
            let (page, effective_limit) =
                read_facts_bounded(&kernel.inner, claim.session_id(), after_seq, limit)
                    .await
                    .map_err(turn_store_error)?;
            limit = effective_limit;
            scanned = page.facts.len();
            through_seq = page
                .facts
                .last()
                .map_or(after_seq, SessionFact::seq)
                .min(live_seq);
            facts.extend(page.facts.into_iter().filter_map(|fact| {
                (fact.seq() <= live_seq
                    && fact
                        .body()
                        .turn_id()
                        .is_none_or(|turn| !hidden_turns.contains(turn)))
                .then(|| Arc::new(fact))
            }));
        }
        kernel.validate_claim(&lock_state(&kernel.inner), claim)?;
        if scanned < limit && through_seq >= durable_seq && through_seq < live_seq {
            let pending_after = through_seq;
            for fact in pending
                .into_iter()
                .filter(|fact| fact.seq() > pending_after)
                .take(limit - scanned)
            {
                through_seq = fact.seq();
                if fact
                    .body()
                    .turn_id()
                    .is_none_or(|turn| !hidden_turns.contains(turn))
                {
                    facts.push(fact);
                }
            }
        }
        Ok(ClaimFactPage { facts, through_seq })
    }
}

impl AgentKernel {
    fn started_tool_authorities(
        &self,
        claim: &TurnClaim,
        effect_id: &EffectId,
        for_start: bool,
    ) -> TurnResult<rsi_agent_turn_protocol::ToolStartAuthorities> {
        let state = lock_state(&self.inner);
        let turn = self.validate_claim(&state, claim)?;
        let Some(ActiveEffect::Tool {
            started: true,
            origin,
            source_selection,
            source_tools,
            identity,
            program_role,
            ..
        }) = turn.effects.get(effect_id)
        else {
            return Err(TurnError::Invalid(
                "Tool caller requires an exact started Tool effect".into(),
            ));
        };
        let caller = self.inner.claim_issuer.tool_caller(
            claim,
            effect_id.clone(),
            identity.clone(),
            source_selection.as_ref().clone(),
            source_tools.clone(),
            turn.tool_source
                .as_ref()
                .expect("started Tool retains its model source")
                .model_intent_seq,
        )?;
        let background = if for_start
            && matches!(origin, rsi_agent_session_protocol::ToolOrigin::Model { .. })
        {
            let owner = turn.claim.as_ref().expect("validated claim has an owner");
            Some(
                owner
                    .background
                    .get_or_init(|| self.background_jobs(claim).map(Arc::new))
                    .clone()?,
            )
        } else {
            None
        };
        let program = (for_start
            && *program_role == rsi_tools_protocol::ToolProgramRole::Coordinator)
            .then(|| {
                Arc::clone(
                    state.sessions[claim.session_id()]
                        .program_scope
                        .get_or_init(Default::default),
                )
            });
        Ok(rsi_agent_turn_protocol::ToolStartAuthorities {
            caller,
            background,
            program,
        })
    }
}

#[async_trait]
impl TurnExecution for AgentKernel {
    async fn approval_policy(
        &self,
        claim: &TurnClaim,
        origin: &rsi_agent_session_protocol::ToolOrigin,
    ) -> TurnResult<rsi_agent_turn_protocol::ToolApprovalPolicy> {
        use rsi_agent_session_protocol::{PermissionState, ToolOrigin};
        use rsi_agent_turn_protocol::{ApprovalMode, ToolApprovalPolicy};

        if !self
            .composition(claim)?
            .domains()
            .contains(SessionPermission::DOMAIN)
        {
            return Ok(ToolApprovalPolicy::configured(claim.header()));
        }
        let state = self
            .domain_state(claim.session_id(), SessionPermission::DOMAIN)
            .await?
            .map(|(_, view)| PermissionState::from_snapshot(&view.snapshot))
            .transpose()
            .map_err(|error| TurnError::Invalid(error.to_string()))?
            .unwrap_or_default();
        let registry = lock_state(&self.inner);
        let turn = self.validate_claim(&registry, claim)?;
        let prompt = state.selection.map_or_else(
            || SessionPermission::initial_approval(claim.header()),
            |selection| selection.approval,
        );
        let mode = match prompt {
            ApprovalPromptPolicy::Never => ApprovalMode::Never,
            ApprovalPromptPolicy::Ask if state.auto_review => {
                let reviewer = match origin {
                    ToolOrigin::Model { effect_id } => turn
                        .tool_source
                        .as_ref()
                        .and_then(|source| source.reviewer(effect_id)),
                    ToolOrigin::Program {
                        parent_effect_id, ..
                    } => match turn.effects.get(parent_effect_id) {
                        Some(ActiveEffect::Tool {
                            started: true,
                            source_selection,
                            ..
                        }) => Some(source_selection.model.clone()),
                        _ => None,
                    },
                };
                ApprovalMode::Review(reviewer)
            }
            ApprovalPromptPolicy::Ask => ApprovalMode::Ask,
        };
        Ok(ToolApprovalPolicy {
            mode,
            rules: state.rules,
        })
    }

    async fn tool_working_directory(
        &self,
        caller: &AgentCallerAuthority,
        path: Option<&str>,
    ) -> TurnResult<rsi_agent_session_protocol::ExecutionCoordinates> {
        if caller.tool_effect_id().is_none() {
            return Err(TurnError::StaleClaim);
        }
        self.change_working_directory(caller.header(), path, Some(caller))
            .await
    }

    async fn refresh_working_directory(&self, claim: &mut TurnClaim) -> TurnResult<()> {
        let directory = {
            let state = lock_state(&self.inner);
            self.validate_claim(&state, claim)?;
            state.sessions[claim.session_id()].working_directory.clone()
        };
        let effective = self.ensure_coordinates(claim.header(), directory).await?;
        self.inner
            .claim_issuer
            .set_working_directory(claim, effective)
    }
    fn open_model_attempt(
        &self,
        claim: &TurnClaim,
        effect_id: EffectId,
        purpose: rsi_agent_session_protocol::ModelEventPurpose,
    ) -> TurnResult<Box<dyn rsi_agent_turn_protocol::ModelAttemptLease>> {
        model_live::open(self, claim, effect_id, purpose)
    }

    fn publish_controlled_work(
        &self,
        claim: &TurnClaim,
        source: rsi_agent_turn_protocol::ControlledWork,
    ) -> TurnResult<()> {
        let mut state = lock_state(&self.inner);
        self.validate_claim(&state, claim)?;
        state.controlled_work.publish(claim, source)
    }
    fn publish_job_status(
        &self,
        claim: &TurnClaim,
        source: Weak<dyn rsi_agent_turn_protocol::TurnJobStatusSource>,
    ) -> TurnResult<()> {
        let mut state = lock_state(&self.inner);
        self.validate_claim(&state, claim)?;
        let owner = state
            .sessions
            .get_mut(claim.session_id())
            .and_then(|session| session.turns.get_mut(claim.turn_id()))
            .and_then(|turn| turn.claim.as_mut())
            .ok_or(TurnError::StaleClaim)?;
        if owner.jobs.is_some() {
            return Err(TurnError::Invalid(
                "Jobs status source already published for claim".into(),
            ));
        }
        owner.jobs = Some(source);
        Ok(())
    }
    async fn request_step(
        &self,
        claim: &TurnClaim,
        domain: Option<&str>,
        pending: Vec<rsi_agent_session_protocol::SettledToolContext>,
        cancellation: CancellationToken,
    ) -> TurnResult<(
        rsi_agent_session_protocol::StepId,
        Option<rsi_agent_session_protocol::DomainStateView>,
    )> {
        self.capture_request_step(claim, domain, pending, cancellation)
            .await
    }
    async fn contribution_context(
        &self,
        claim: &TurnClaim,
        pending: Vec<rsi_agent_session_protocol::SettledToolContext>,
        cancellation: CancellationToken,
    ) -> TurnResult<rsi_agent_composition_protocol::ContributionContext> {
        self.capture_contribution_context(claim, pending, cancellation, None)
            .await
    }
    async fn tool_history(
        &self,
        caller: &AgentCallerAuthority,
        cancellation: CancellationToken,
    ) -> TurnResult<rsi_agent_composition_protocol::CapturedFactHistory> {
        if caller.tool_effect_id().is_none() || cancellation.is_cancelled() {
            return Err(TurnError::StaleClaim);
        }
        self.validate_agent_caller(caller)?;
        let marks = self
            .inner
            .store
            .read_watermarks(caller.session_id())
            .await
            .map_err(turn_store_error)?;
        self.validate_agent_caller(caller)?;
        if cancellation.is_cancelled() {
            return Err(TurnError::StaleClaim);
        }
        let through = marks.durable_fact_seq;
        Ok(rsi_agent_composition_protocol::CapturedFactHistory {
            through_seq: through,
            facts: captured_history::capture(self, caller.session_id(), through, cancellation),
        })
    }
    async fn tool_policy_context(
        &self,
        claim: &TurnClaim,
        origin: &rsi_agent_session_protocol::ToolOrigin,
        cancellation: CancellationToken,
    ) -> TurnResult<rsi_agent_composition_protocol::ContributionContext> {
        self.capture_contribution_context(claim, Vec::new(), cancellation, Some(origin))
            .await
    }
    async fn park_human_wait(
        &self,
        claim: &TurnClaim,
        executor: rsi_tools_protocol::ToolLaneParkingAuthority,
    ) -> TurnResult<Box<dyn rsi_agent_turn_protocol::HumanWait>> {
        self.park_human(claim, executor).await
    }
    fn register(&self, executor_id: String) -> TurnResult<ExecutorLease> {
        self.register_executor_internal(executor_id, None)
    }

    fn register_with_lanes(
        &self,
        executor_id: String,
        maximum_active_turns: usize,
    ) -> TurnResult<ExecutorLease> {
        if maximum_active_turns == 0 {
            return Err(TurnError::Invalid(
                "maximum_active_turns must be at least 1".into(),
            ));
        }
        self.register_executor_internal(executor_id, Some(maximum_active_turns))
    }

    #[allow(clippy::too_many_lines)] // Select and seal the exact Turn, executor lane and execution tuple under one state cut.
    async fn claim(
        &self,
        executor_id: &str,
        cancellation: CancellationToken,
    ) -> TurnResult<Option<TurnClaim>> {
        loop {
            // Create the waiter before inspecting the queue so a notification
            // between the empty-queue check and `select!` is still observed.
            let claim_changed = self.inner.claim_changed.notified();
            {
                let mut state = lock_state(&self.inner);
                let registration_id = state
                    .executors
                    .get(executor_id)
                    .copied()
                    .ok_or(TurnError::StaleClaim)?;
                let candidates = state.claim_queue.len();
                for _ in 0..candidates {
                    let Some((session_id, turn_id)) = state.claim_queue.front().cloned() else {
                        break;
                    };
                    let claimable = state.sessions.get(&session_id).is_some_and(|session| {
                        session.permanent_flush_error.is_none()
                            && session.oldest_claimable() == Some(&turn_id)
                            && session
                                .turns
                                .get(&turn_id)
                                .is_some_and(|turn| turn.claim.is_none())
                    });
                    if !claimable {
                        state.claim_queue.pop_front();
                        state.queued.remove(&(session_id, turn_id));
                        continue;
                    }
                    let claim_id = state
                        .next_claim
                        .checked_add(1)
                        .ok_or_else(|| TurnError::Invariant("claim identity exhausted".into()))?;
                    let session = &state.sessions[&session_id];
                    let live_seq = session.live_seq().map_err(turn_kernel_error)?;
                    let turn = &session.turns[&turn_id];
                    let claim = self.inner.claim_issuer.bind_execution(
                        self.inner.claim_issuer.issue(
                            executor_id.into(),
                            claim_id,
                            session_id.clone(),
                            turn_id.clone(),
                            session.header.clone(),
                            turn.accepted_at_ms,
                            turn.accepted_seq,
                            live_seq,
                        ),
                        turn.execution.clone(),
                        session.workspace_environment.clone(),
                    );
                    let claim = match claim {
                        Ok(claim) => claim,
                        Err(error) => {
                            // A broken binding is a Session failure, not an executor failure.
                            let session = state.sessions.get_mut(&session_id).unwrap();
                            session.permanent_flush_error =
                                Some(format!("claim issuance quarantined Session: {error}"));
                            session.flush_status.send_replace(FlushStatus {
                                durable_seq: session.durable_seq,
                                permanent_error: session.permanent_flush_error.clone(),
                            });
                            for turn in session.turns.values_mut() {
                                turn.prepared_lane.take();
                            }
                            state.claim_queue.pop_front();
                            state.queued.remove(&(session_id, turn_id));
                            continue;
                        }
                    };
                    let prepared_lane = state
                        .sessions
                        .get_mut(&session_id)
                        .unwrap()
                        .turns
                        .get_mut(&turn_id)
                        .unwrap()
                        .prepared_lane
                        .take();
                    let tree_lane = if let Some(lane) = prepared_lane {
                        lane
                    } else {
                        let root = state.sessions[&session_id].header.agent_root_id().clone();
                        let pool = ready::tree_pool(&mut state, &root);
                        let Ok(permit) = Arc::clone(&pool).try_acquire_owned() else {
                            state.claim_queue.pop_front();
                            state.claim_queue.push_back((session_id, turn_id));
                            continue;
                        };
                        Arc::new(TreeClaimLane {
                            pool,
                            permit: Mutex::new(Some(permit)),
                        })
                    };
                    state.claim_queue.pop_front();
                    state.queued.remove(&(session_id.clone(), turn_id.clone()));
                    state.next_claim = claim_id;
                    let session = state
                        .sessions
                        .get_mut(&session_id)
                        .expect("claimable session was observed");
                    let turn = session
                        .turns
                        .get_mut(&turn_id)
                        .expect("claimable turn was observed");
                    let live_fence = Arc::new(AtomicBool::new(true));
                    turn.claim = Some(ClaimOwner {
                        background: std::sync::OnceLock::default(),
                        jobs: None,
                        mutations: Arc::new(mutation::ClaimMutationGate::with_fence(
                            live_fence.clone(),
                        )),
                        live_fence,
                        executor: executor_id.into(),
                        registration: registration_id,
                        claim: claim_id,
                        live_seq,
                        tree_lane,
                    });
                    return Ok(Some(claim));
                }
                if !state.accepting {
                    return Ok(None);
                }
            }
            self.activate_one_ready_message(&cancellation)?;
            tokio::select! {
                () = claim_changed => {}
                () = tokio::time::sleep(READY_SCHEDULER_FALLBACK_INTERVAL) => {}
                () = cancellation.cancelled() => return Ok(None),
                () = self.inner.stop_worker.cancelled() => return Ok(None),
            }
        }
    }

    async fn prepare_composition(
        &self,
        claim: &TurnClaim,
    ) -> TurnResult<Option<Box<dyn rsi_agent_turn_protocol::PreparedCompositionUpdate>>> {
        let cancellation = self.cancellation(claim)?.child_token();
        let _cancel = cancellation.clone().drop_guard();
        let result = tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(TurnError::Cancelled),
            result = tokio::time::timeout(generations::PREPARATION_BUDGET, self.prepare_generation(claim, &cancellation)) => {
                if let Ok(result) = result {
                    result
                } else {
                    let mut state = lock_state(&self.inner);
                    self.validate_claim(&state, claim)?;
                    state.sessions.get_mut(claim.session_id()).expect("validated Session")
                        .generation_deferred_turn = Some(claim.turn_id().clone());
                    Err(TurnError::Composition("plugin preparation exceeded 30 seconds; retrying next Turn".into()))
                }
            }
        };
        if let Err(TurnError::Composition(reason)) = &result {
            // Retirement can invalidate diagnostic publication after preparation
            // settles. Preserve the original candidate rejection.
            let _ = self.reject_composition(claim, reason);
        }
        result
    }

    fn set_composition_rebuilding(&self, claim: &TurnClaim, rebuilding: bool) -> TurnResult<()> {
        let mut state = lock_state(&self.inner);
        self.validate_claim(&state, claim)?;
        let session = state
            .sessions
            .get_mut(claim.session_id())
            .expect("validated Session");
        if session.generation_rebuilding == rebuilding {
            return Ok(());
        }
        session.generation_rebuilding = rebuilding;
        drop(state);
        self.inner
            .session_changes
            .runtime_changed(claim.session_id());
        Ok(())
    }
    fn reject_composition(&self, claim: &TurnClaim, reason: &str) -> TurnResult<()> {
        let mut state = lock_state(&self.inner);
        self.validate_claim(&state, claim)?;
        let session = state
            .sessions
            .get_mut(claim.session_id())
            .expect("validated Session");
        if let Some(attempt) = &mut session.generation_attempt
            && attempt.turn_id == *claim.turn_id()
        {
            attempt.rejected = true;
        }
        let rejection = &mut session.generation_rejection;
        let reason = bounded_diagnostic(reason);
        if rejection.as_ref() == Some(&reason) {
            return Ok(());
        }
        *rejection = Some(reason);
        drop(state);
        self.inner
            .session_changes
            .runtime_changed(claim.session_id());
        Ok(())
    }

    fn composition(&self, claim: &TurnClaim) -> TurnResult<AgentCompositionPin> {
        let (composition, output) = {
            let state = lock_state(&self.inner);
            let turn = self.validate_claim(&state, claim)?;
            if let Some(composition) = &turn.claim_composition {
                return Ok(composition.clone());
            }
            let session = &state.sessions[claim.session_id()];
            (
                session.composition.clone(),
                structured::contract(claim.header(), turn).cloned(),
            )
        };
        // Provider catalog callbacks and schema construction must not hold the global lock.
        let composition = super::generations::narrow(claim, composition, output)?;
        let program_roles = composition.tools().program_roles();
        let mut state = lock_state(&self.inner);
        self.validate_claim(&state, claim)?;
        let turn = state
            .sessions
            .get_mut(claim.session_id())
            .and_then(|session| session.turns.get_mut(claim.turn_id()))
            .ok_or(TurnError::StaleClaim)?;
        // A concurrent reader may have installed the one retained reporting runtime.
        if turn.claim_composition.is_none() {
            turn.program_roles = Arc::new(program_roles);
        }
        Ok(turn.claim_composition.get_or_insert(composition).clone())
    }

    fn agent_caller(&self, claim: &TurnClaim) -> TurnResult<AgentCallerAuthority> {
        let state = lock_state(&self.inner);
        self.validate_claim(&state, claim)?;
        self.inner.claim_issuer.agent_caller(claim)
    }

    fn tool_caller(
        &self,
        claim: &TurnClaim,
        effect_id: &EffectId,
    ) -> TurnResult<AgentCallerAuthority> {
        self.started_tool_authorities(claim, effect_id, false)
            .map(|authorities| authorities.caller)
    }

    fn tool_start_authorities(
        &self,
        claim: &TurnClaim,
        effect_id: &EffectId,
    ) -> TurnResult<rsi_agent_turn_protocol::ToolStartAuthorities> {
        self.started_tool_authorities(claim, effect_id, true)
    }

    async fn tool_settlement_domains(
        &self,
        claim: &TurnClaim,
        effect_id: &EffectId,
    ) -> TurnResult<Vec<rsi_agent_session_protocol::DomainStateView>> {
        self.tool_caller(claim, effect_id)?;
        let domains = self.domain_states(claim.session_id()).await?;
        self.tool_caller(claim, effect_id)?;
        Ok(domains)
    }

    async fn open_fork_history(
        &self,
        claim: &TurnClaim,
    ) -> TurnResult<Arc<dyn rsi_agent_turn_protocol::ForkHistoryReader>> {
        fork_history::open(self, claim, false)
            .await?
            .ok_or(TurnError::StaleClaim)
    }

    #[allow(clippy::too_many_lines)] // Safe-boundary entry atomically binds ordered messages, context, and one new Step.
    async fn claim_pending_step_messages(&self, claim: &TurnClaim) -> TurnResult<usize> {
        {
            let state = lock_state(&self.inner);
            if self.validate_claim(&state, claim)?.activation_id.is_none() {
                return Ok(0);
            }
        }
        let _admission = self
            .inner
            .submission_admission
            .acquire(claim.session_id())
            .await?;
        let scan =
            read_mailbox_selection(&self.inner, claim.session_id(), MailboxSelection::Step).await?;
        let pending = scan.pending;
        if pending.is_empty() {
            return Ok(0);
        }
        let live_seq = {
            let state = lock_state(&self.inner);
            self.validate_claim(&state, claim)?;
            state
                .sessions
                .get(claim.session_id())
                .ok_or(TurnError::StaleClaim)?
                .live_seq()
                .map_err(turn_kernel_error)?
        };
        self.flush(claim, live_seq).await?;
        let (expected_fact_seq, activation_id, current_step, original) = {
            let state = lock_state(&self.inner);
            let turn = self.validate_claim(&state, claim)?;
            if turn_is_ending(turn) || turn.cancel_requested {
                return Ok(0);
            }
            let session = state
                .sessions
                .get(claim.session_id())
                .expect("validated claim session exists");
            (
                session.durable_seq,
                turn.activation_id.clone().ok_or_else(|| {
                    TurnError::Invalid(
                        "next-Step Agent message requires an activation-owned Turn".into(),
                    )
                })?,
                turn.current_step.clone().ok_or_else(|| {
                    TurnError::Invariant(
                        "activation-owned Turn has no open Step at a safe boundary".into(),
                    )
                })?,
                clone_turn_control(turn),
            )
        };
        let next_step = rsi_agent_session_protocol::StepId::new(format!(
            "step-message-{}",
            pending[0].accepted_control_seq
        ))
        .map_err(|error| TurnError::Invalid(error.to_string()))?;
        let mut bodies = Vec::new();
        if let Some(source) = original
            .tool_source
            .as_ref()
            .and_then(|source| source.pending_source())
        {
            bodies.push(SessionFactBody::ToolCallsSuperseded {
                turn_id: claim.turn_id().clone(),
                source_model_effect_id: source.clone(),
            });
        }
        bodies.extend([
            SessionFactBody::StepEnded {
                turn_id: claim.turn_id().clone(),
                step_id: current_step,
                outcome: StepOutcome::Completed,
            },
            SessionFactBody::StepStarted {
                turn_id: claim.turn_id().clone(),
                step_id: next_step.clone(),
            },
        ]);
        let input_fact_offset = bodies.len();
        let timestamp_ms = self.inner.clock.now_ms().max(1);
        let facts = bodies
            .into_iter()
            .enumerate()
            .map(|(offset, body)| {
                SessionFact::new(
                    expected_fact_seq
                        .checked_add(
                            u64::try_from(offset)
                                .map_err(|_| {
                                    TurnError::Invariant("Fact offset exceeds u64".into())
                                })?
                                .checked_add(1)
                                .ok_or_else(|| {
                                    TurnError::Invariant("Fact offset exhausted".into())
                                })?,
                        )
                        .ok_or_else(|| TurnError::Invariant("Fact sequence exhausted".into()))?,
                    timestamp_ms,
                    body,
                )
                .map_err(|error| TurnError::Invalid(error.to_string()))
            })
            .collect::<TurnResult<Vec<_>>>()?;
        let mut staged = original;
        for fact in &facts {
            apply_executor_body(&mut staged, fact.body(), fact.seq())?;
        }
        let first_input_seq = expected_fact_seq
            .checked_add(input_fact_offset as u64 + 1)
            .ok_or_else(|| TurnError::Invariant("Fact sequence exhausted".into()))?;
        let final_fact_seq = first_input_seq
            .checked_add(pending.len() as u64 - 1)
            .ok_or_else(|| TurnError::Invariant("Fact sequence exhausted".into()))?;
        for seq in first_input_seq..=final_fact_seq {
            super::turn_state::apply_claimed_input(&mut staged, &next_step, seq)?;
        }
        let controls = pending
            .iter()
            .enumerate()
            .map(|(offset, entry)| {
                let control_offset = u64::try_from(offset)
                    .map_err(|_| TurnError::Invariant("control offset exceeds u64".into()))?;
                let control_offset = control_offset
                    .checked_add(1)
                    .ok_or_else(|| TurnError::Invariant("control offset exhausted".into()))?;
                AgentControlRecord::new(
                    scan.durable_control_seq
                        .checked_add(control_offset)
                        .ok_or_else(|| TurnError::Invariant("control sequence exhausted".into()))?,
                    timestamp_ms,
                    AgentControlRecordBody::MessageClaimed {
                        message_id: entry.message_id.clone(),
                        activation_id: activation_id.clone(),
                        turn_id: claim.turn_id().clone(),
                        step_id: next_step.clone(),
                        claimed_fact_seq: first_input_seq + offset as u64,
                    },
                )
                .map_err(|error| TurnError::Invalid(error.to_string()))
            })
            .collect::<TurnResult<Vec<_>>>()?;
        let facts = facts.into_iter().map(Arc::new).collect::<Vec<_>>();
        self.inner
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: claim.session_id().clone(),
                    expected_fact_seq,
                    expected_control_seq: scan.durable_control_seq,
                    header: None,
                    facts: facts.clone(),
                    controls,
                }],
                required_active_activations: Vec::new(),
                quiescent_descendants_of: None,
            })
            .await
            .map_err(turn_store_error)?;
        {
            let mut state = lock_state(&self.inner);
            self.validate_claim(&state, claim)?;
            let session = state
                .sessions
                .get_mut(claim.session_id())
                .expect("validated claim session exists");
            if session.durable_seq != expected_fact_seq || !session.pending.is_empty() {
                return Err(TurnError::Invariant(
                    "resident session changed across next-Step message commit".into(),
                ));
            }
            let turn = session
                .turns
                .get_mut(claim.turn_id())
                .expect("validated claim turn exists");
            install_staged_turn(turn, staged);
            session.durable_seq = final_fact_seq;
            session.flush_status.send_replace(FlushStatus {
                durable_seq: session.durable_seq,
                permanent_error: session.permanent_flush_error.clone(),
            });
            publish_live_watermarks(session);
        }
        Ok(pending.len())
    }

    async fn close_current_step(&self, claim: &TurnClaim, outcome: &TurnOutcome) -> TurnResult<()> {
        let step_id = {
            let state = lock_state(&self.inner);
            self.validate_claim(&state, claim)?.current_step.clone()
        };
        let Some(step_id) = step_id else {
            return Ok(());
        };
        let step_outcome = if matches!(outcome, TurnOutcome::Completed) {
            StepOutcome::Completed
        } else {
            StepOutcome::Stopped {
                reason: bounded_diagnostic(&format!("Turn ended with {outcome:?}")),
            }
        };
        let mut bodies = vec![SessionFactBody::StepEnded {
            turn_id: claim.turn_id().clone(),
            step_id,
            outcome: step_outcome,
        }];
        loop {
            match self.publish(claim, bodies).await? {
                PublishAttempt::Published(_) => return Ok(()),
                PublishAttempt::FlushRequired { unpublished } => {
                    let live_seq = lock_state(&self.inner)
                        .sessions
                        .get(claim.session_id())
                        .ok_or(TurnError::StaleClaim)?
                        .live_seq()
                        .map_err(turn_kernel_error)?;
                    self.flush(claim, live_seq).await?;
                    bodies = unpublished;
                }
            }
        }
    }

    async fn finish_turn(
        &self,
        claim: &TurnClaim,
        outcome: &TurnOutcome,
    ) -> TurnResult<Arc<SessionFact>> {
        if let Some(terminal) = self.finish_activation_claim(claim, outcome).await? {
            return Ok(terminal);
        }
        self.finish_direct_claim(claim, outcome).await
    }

    async fn read_facts(
        &self,
        claim: &TurnClaim,
        after_seq: u64,
        limit: usize,
    ) -> TurnResult<ClaimFactPage> {
        ClaimFactRead::capture(self, claim, after_seq, limit)?
            .read(self, claim)
            .await
    }

    async fn read_checkpoint_facts(
        &self,
        claim: &TurnClaim,
        after_seq: u64,
        limit: usize,
        minimum: rsi_agent_turn_protocol::CheckpointMinimum,
    ) -> TurnResult<Option<rsi_agent_turn_protocol::CheckpointFactPage>> {
        self.validate_issued_claim(claim)?;
        if limit == 0 || limit > MAXIMUM_FACTS_PER_READ {
            return Err(TurnError::Invalid(
                "checkpoint Fact read limit is out of bounds".into(),
            ));
        }
        let resident_tail = {
            let state = lock_state(&self.inner);
            if let Some(session) = state.sessions.get(claim.session_id()) {
                if session.live_seq().map_err(turn_kernel_error)? != session.durable_seq {
                    return Ok(None);
                }
                Some(session.durable_seq)
            } else {
                None
            }
        };
        let Some(target) = self
            .inner
            .store
            .checkpoint_target(
                claim.session_id(),
                claim.turn_id(),
                after_seq,
                minimum.facts,
                minimum.bytes,
            )
            .await
            .map_err(turn_store_error)?
        else {
            return Ok(None);
        };
        if resident_tail.is_some_and(|tail| tail != target) {
            return Ok(None);
        }
        let (page, _) = read_facts_bounded(&self.inner, claim.session_id(), after_seq, limit)
            .await
            .map_err(turn_store_error)?;
        if page.durable_seq != target {
            return Ok(None);
        }
        Ok(Some(rsi_agent_turn_protocol::CheckpointFactPage {
            facts: page.facts.into_iter().map(Arc::new).collect(),
            durable_seq: target,
        }))
    }

    async fn open_checkpoint_fork_history(
        &self,
        claim: &TurnClaim,
    ) -> TurnResult<Option<Arc<dyn rsi_agent_turn_protocol::ForkHistoryReader>>> {
        fork_history::open(self, claim, true).await
    }

    async fn read_context_checkpoint(
        &self,
        session_id: &SessionId,
        reservation: rsi_api_protocol::ByteAdmission,
    ) -> TurnResult<Option<ContextCheckpoint>> {
        let global = self.inner.store_read_admission.clone();
        let permits = Arc::new(std::sync::Mutex::new(Vec::new()));
        let retained_permits = permits.clone();
        let pressured = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let declined = pressured.clone();
        let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let admission_closed = closed.clone();
        let admission = rsi_api_protocol::ByteAdmission::new(move |bytes| {
            // ByteAdmission rejects lengths above 64 MiB before invoking this callback.
            let permit = global
                .try_acquire_many_owned(u32::try_from(bytes).expect("bounded checkpoint bytes"))
                .map_err(|error| {
                    if matches!(error, tokio::sync::TryAcquireError::NoPermits) {
                        declined.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    match error {
                        tokio::sync::TryAcquireError::Closed => {
                            admission_closed.store(true, std::sync::atomic::Ordering::Relaxed);
                            rsi_api_protocol::ApiError::Unavailable
                        }
                        tokio::sync::TryAcquireError::NoPermits => {
                            rsi_api_protocol::ApiError::Capacity
                        }
                    }
                })?;
            let credit = reservation.reserve(bytes)?;
            retained_permits
                .lock()
                .expect("checkpoint permit lock")
                .push(permit);
            Ok(credit)
        });
        let store = self.inner.store.clone();
        let id = session_id.clone();
        let lease = match store.prepare_session(&id).await {
            Ok(lease) => lease,
            Err(StoreError::NotFound(_)) => return Ok(None),
            Err(error) => return Err(turn_store_error(error)),
        };
        let checkpoint = tokio::spawn(async move {
            let _lease = lease;
            let result = store.read_context_checkpoint(&id, admission).await;
            drop(permits);
            result
        })
        .await
        .map_err(|error| TurnError::Invariant(format!("checkpoint read worker failed: {error}")))?;
        let checkpoint = match checkpoint {
            Err(_) if closed.load(std::sync::atomic::Ordering::Relaxed) => {
                return Err(TurnError::Store(
                    "Kernel Store-read admission closed".into(),
                ));
            }
            Ok(value) => value,
            Err(StoreError::NotFound(_)) => return Ok(None),
            Err(StoreError::ReadCapacity)
                if pressured.load(std::sync::atomic::Ordering::Relaxed) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(turn_store_error(error)),
        };
        Ok(checkpoint.map(|checkpoint| ContextCheckpoint {
            header_fingerprint: checkpoint.header_fingerprint,
            through_seq: checkpoint.through_seq,
            bytes: checkpoint.bytes,
        }))
    }

    async fn write_context_checkpoint(
        &self,
        claim: &TurnClaim,
        checkpoint: ContextCheckpoint,
    ) -> TurnResult<bool> {
        self.validate_issued_claim(claim)?;
        let expected_fingerprint = claim.header().fingerprint();
        if checkpoint.header_fingerprint != expected_fingerprint {
            return Err(TurnError::Invalid(
                "checkpoint header fingerprint changed session identity".into(),
            ));
        }
        if checkpoint.bytes.len() > self.inner.limits.maximum_store_read_bytes {
            return Ok(false);
        }
        {
            let state = lock_state(&self.inner);
            if let Some(session) = state.sessions.get(claim.session_id())
                && (!self
                    .inner
                    .claim_issuer
                    .validates_header(claim, &session.header)
                    || session.durable_seq != checkpoint.through_seq
                    || session.live_seq().map_err(turn_kernel_error)? != checkpoint.through_seq)
            {
                return Ok(false);
            }
        }
        if read_stored_outcome(&self.inner, claim.session_id(), claim.turn_id())
            .await?
            .is_none()
        {
            return Ok(false);
        }
        let write = WriteContextCheckpoint {
            session_id: claim.session_id().clone(),
            expected_durable_seq: checkpoint.through_seq,
            checkpoint: StoredContextCheckpoint {
                header_fingerprint: checkpoint.header_fingerprint,
                through_seq: checkpoint.through_seq,
                bytes: checkpoint.bytes,
            },
        };
        match self.inner.store.write_context_checkpoint(write).await {
            Ok(()) => Ok(true),
            Err(StoreError::Conflict { .. }) => Ok(false),
            Err(error) => Err(turn_store_error(error)),
        }
    }

    async fn commit_domains(
        &self,
        claim: &TurnClaim,
        mutation: rsi_agent_turn_protocol::DomainMutation,
    ) -> TurnResult<rsi_agent_turn_protocol::DomainPublication> {
        self.commit_turn_domains(claim, mutation, None).await
    }

    async fn commit_tool_domains(
        &self,
        caller: &AgentCallerAuthority,
        mutation: rsi_agent_turn_protocol::DomainMutation,
    ) -> TurnResult<rsi_agent_turn_protocol::DomainMutationReceipt> {
        if !mutation.facts.is_empty() {
            return Err(TurnError::Invalid(
                "started-Tool domain mutations cannot append executor Facts".into(),
            ));
        }
        self.commit_turn_domains(caller.claim(), mutation, Some(caller))
            .await
            .map(|publication| publication.receipt)
    }

    async fn publish(
        &self,
        claim: &TurnClaim,
        mut bodies: Vec<SessionFactBody>,
    ) -> TurnResult<PublishAttempt> {
        if bodies.is_empty() || bodies.len() > MAXIMUM_STORE_BATCH_FACTS {
            return Err(TurnError::Invalid(
                "Fact publication batch is empty or too large".into(),
            ));
        }
        {
            let state = lock_state(&self.inner);
            let turn = self.validate_claim(&state, claim)?;
            validate_publication_gate(turn, &bodies)?;
        }
        for body in &bodies {
            evidence::validate_references(
                self.inner.store.as_ref(),
                &self.inner.evidence_cache,
                claim.session_id(),
                body,
            )
            .await?;
        }
        let _terminal_drain = if bodies
            .iter()
            .any(|body| matches!(body, SessionFactBody::TurnTerminal { .. }))
        {
            {
                let state = lock_state(&self.inner);
                if self.validate_claim(&state, claim)?.activation_id.is_some() {
                    return Err(TurnError::Invalid(
                        "activation terminal requires finish_turn".into(),
                    ));
                }
            }
            Some(self.drain_agent_mutations(claim).await?)
        } else {
            None
        };
        let deadline = Instant::now() + DURABILITY_WAIT_TIMEOUT;
        loop {
            let process_capacity_changed = self.inner.process_pending_changed.notified();
            tokio::pin!(process_capacity_changed);
            let _enabled = process_capacity_changed.as_mut().enable();
            let admission = self
                .inner
                .submission_admission
                .acquire(claim.session_id())
                .await?;
            validate_model_identities(self, claim, &bodies).await?;
            let attempted = try_publish_once(self, claim, bodies)?;
            drop(admission);
            match attempted {
                PublishAdmission::Complete(result) => return Ok(result),
                PublishAdmission::ProcessPressure(unpublished) => {
                    bodies = unpublished;
                    self.inner.flush_requested.notify_one();
                    tokio::select! {
                        () = &mut process_capacity_changed => {}
                        () = self.inner.stop_worker.cancelled() => {
                            return Err(TurnError::ShuttingDown);
                        }
                        () = tokio::time::sleep_until(deadline) => {
                            return Err(TurnError::Capacity);
                        }
                    }
                }
            }
        }
    }

    async fn flush(&self, claim: &TurnClaim, through_seq: u64) -> TurnResult<u64> {
        let status = {
            let state = lock_state(&self.inner);
            self.validate_claim(&state, claim)?;
            let session = state
                .sessions
                .get(claim.session_id())
                .expect("validated claim session exists");
            let live_seq = session.live_seq().map_err(turn_kernel_error)?;
            if through_seq == 0 || through_seq > live_seq {
                return Err(TurnError::Invalid(
                    "flush target is zero or exceeds the live tail".into(),
                ));
            }
            session.flush_status.subscribe()
        };
        self.inner.flush_requested.notify_one();
        self.wait_on_flush_status(status, through_seq)
            .await
            .map_err(turn_kernel_error)
    }

    fn cancellation(&self, claim: &TurnClaim) -> TurnResult<CancellationToken> {
        let state = lock_state(&self.inner);
        let turn = self.validate_claim(&state, claim)?;
        Ok(turn.cancellation.clone())
    }

    fn release(&self, claim: &TurnClaim) -> TurnResult<()> {
        let mut state = lock_state(&self.inner);
        self.validate_claim(&state, claim)?;
        let turn = state
            .sessions
            .get_mut(claim.session_id())
            .expect("validated claim session exists")
            .turns
            .get_mut(claim.turn_id())
            .expect("validated claim turn exists");
        if super::turn_state::retire_claim(turn) {
            enqueue(
                &mut state,
                claim.session_id().clone(),
                claim.turn_id().clone(),
            );
        }
        drop(state);
        self.inner.claim_changed.notify_waiters();
        Ok(())
    }
}

fn turn_is_ending(turn: &TurnControl) -> bool {
    turn.claim
        .as_ref()
        .is_some_and(|claim| claim.mutations.is_ending())
}

fn validate_publication_gate(turn: &TurnControl, bodies: &[SessionFactBody]) -> TurnResult<()> {
    if turn_is_ending(turn)
        && !bodies
            .iter()
            .any(|body| matches!(body, SessionFactBody::TurnTerminal { .. }))
    {
        return Err(TurnError::Invalid("Turn is finishing".into()));
    }
    Ok(())
}

pub(super) enum PublishAdmission {
    Complete(PublishAttempt),
    ProcessPressure(Vec<SessionFactBody>),
}

pub(super) struct StagedExecutionFacts {
    pub(super) turn: TurnControl,
    pub(super) facts: Vec<SessionFact>,
    pub(super) bytes: usize,
}

pub(super) fn stage_execution_facts(
    kernel: &AgentKernel,
    claim: &TurnClaim,
    mut turn: TurnControl,
    base_seq: u64,
    bodies: Vec<SessionFactBody>,
) -> TurnResult<StagedExecutionFacts> {
    let mut facts = Vec::with_capacity(bodies.len());
    let mut bytes = 0_usize;
    let mut next_seq = base_seq;
    for body in bodies {
        validate_intent_price(claim.header(), &body)?;
        if body.turn_id() != Some(claim.turn_id()) {
            return Err(TurnError::Invalid(
                "executor Fact changed the claimed turn identity".into(),
            ));
        }
        let body = canonicalize_terminal(body, turn.cancel_requested);
        validate_tool_admission(claim.header(), &turn, &body, Some(&turn.program_roles))?;
        super::structured::validate_conclusion(claim.header(), &turn, &body)?;
        next_seq = next_seq
            .checked_add(1)
            .ok_or_else(|| TurnError::Invariant("Fact sequence exhausted".into()))?;
        apply_executor_body(&mut turn, &body, next_seq)?;
        let fact = SessionFact::new(next_seq, kernel.inner.clock.now_ms().max(1), body)
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
        if let SessionFactBody::ToolResult {
            conclusion: Some(conclusion),
            ..
        } = fact.body()
        {
            turn.conclusion = Some((fact.seq(), conclusion.clone()));
        }
        bytes = bytes
            .checked_add(fact.encoded_len())
            .ok_or_else(|| TurnError::Invalid("Fact bytes overflowed".into()))?;
        facts.push(fact);
    }
    Ok(StagedExecutionFacts { turn, facts, bytes })
}

pub(super) fn validate_executor_fact_ownership(bodies: &[SessionFactBody]) -> TurnResult<()> {
    if bodies
        .iter()
        .any(|body| matches!(body, SessionFactBody::ToolCallsSuperseded { .. }))
    {
        return Err(TurnError::Invalid(
            "Tool supersession is owned by Kernel message entry".into(),
        ));
    }
    Ok(())
}

// The caller holds Session submission admission through validation and publication.
// Pending intents stay resident until their Store commit, so checking them before
// the durable index covers a concurrent flush without retaining the Turn history.
async fn validate_model_identities(
    kernel: &AgentKernel,
    claim: &TurnClaim,
    bodies: &[SessionFactBody],
) -> TurnResult<()> {
    let mut identities = std::collections::BTreeSet::new();
    for body in bodies {
        if let SessionFactBody::ModelIntent { effect_id, .. } = body
            && !identities.insert(effect_id)
        {
            return Err(TurnError::Invalid(
                "model effect identity was reused within a Turn".into(),
            ));
        }
    }
    if identities.is_empty() {
        return Ok(());
    }
    {
        let state = lock_state(&kernel.inner);
        kernel.validate_claim(&state, claim)?;
        let session = state
            .sessions
            .get(claim.session_id())
            .expect("validated claim session exists");
        if session.pending.iter().any(|fact| {
            matches!(fact.body(), SessionFactBody::ModelIntent { turn_id, effect_id, .. }
            if turn_id == claim.turn_id() && identities.contains(effect_id))
        }) {
            return Err(TurnError::Invalid(
                "model effect identity was reused within a Turn".into(),
            ));
        }
    }
    for effect in identities {
        if kernel
            .inner
            .store
            .contains_model_intent(claim.session_id(), claim.turn_id(), effect)
            .await
            .map_err(turn_store_error)?
        {
            return Err(TurnError::Invalid(
                "model effect identity was reused within a Turn".into(),
            ));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_lines)] // Staging keeps budget, intent fences, and speculative suffix mutation all-or-nothing.
pub(super) fn try_publish_once(
    kernel: &AgentKernel,
    claim: &TurnClaim,
    bodies: Vec<SessionFactBody>,
) -> TurnResult<PublishAdmission> {
    validate_executor_fact_ownership(&bodies)?;
    let (original, base_seq) = {
        let state = lock_state(&kernel.inner);
        let original = kernel.validate_claim(&state, claim)?;
        validate_publication_gate(original, &bodies)?;
        if !state.accepting {
            return Err(TurnError::ShuttingDown);
        }
        let session = &state.sessions[claim.session_id()];
        if let Some(error) = &session.permanent_flush_error {
            return Err(TurnError::Flush(error.clone()));
        }
        for body in &bodies {
            validate_intent_price(&session.header, body)?;
        }
        (
            clone_turn_control(original),
            session.live_seq().map_err(turn_kernel_error)?,
        )
    };
    let terminal_publication = bodies
        .iter()
        .any(|body| matches!(body, SessionFactBody::TurnTerminal { .. }));
    let StagedExecutionFacts {
        turn: mut staged,
        facts,
        bytes: added_bytes,
    } = stage_execution_facts(kernel, claim, original, base_seq, bodies)?;
    let mut state = lock_state(&kernel.inner);
    let turn = kernel.validate_claim(&state, claim)?;
    if !terminal_publication && turn_is_ending(turn) {
        return Err(TurnError::Invalid("Turn is finishing".into()));
    }
    if !state.accepting {
        return Err(TurnError::ShuttingDown);
    }
    let session = state
        .sessions
        .get_mut(claim.session_id())
        .expect("validated claim session exists");
    if let Some(error) = &session.permanent_flush_error {
        return Err(TurnError::Flush(error.clone()));
    }
    if session.live_seq().map_err(turn_kernel_error)? != base_seq {
        return Err(TurnError::Invariant(
            "publication tail changed while Session admission was held".into(),
        ));
    }
    let projected_pending_bytes = session
        .pending_bytes
        .checked_add(added_bytes)
        .ok_or_else(|| TurnError::Invariant("pending Fact bytes overflowed".into()))?;
    if added_bytes > MAXIMUM_PENDING_FACT_BYTES
        || added_bytes > kernel.inner.limits.maximum_process_pending_fact_bytes
    {
        return Err(TurnError::Invalid(
            "Fact publication batch exceeds an empty pending-byte budget".into(),
        ));
    }
    if projected_pending_bytes > MAXIMUM_PENDING_FACT_BYTES
        || projected_pending_bytes > kernel.inner.limits.maximum_process_pending_fact_bytes
    {
        return Ok(PublishAdmission::Complete(PublishAttempt::FlushRequired {
            unpublished: facts.into_iter().map(SessionFact::into_body).collect(),
        }));
    }
    let receipt = kernel
        .inner
        .claim_issuer
        .published(claim, facts.into_iter().map(Arc::new).collect())?;
    match reserve_atomic_capacity(
        &kernel.inner.process_pending_bytes,
        added_bytes,
        kernel.inner.limits.maximum_process_pending_fact_bytes,
    ) {
        Ok(()) => {}
        Err(KernelError::Capacity(_)) => {
            return Ok(PublishAdmission::ProcessPressure(
                receipt
                    .into_facts()
                    .into_iter()
                    .map(|fact| Arc::unwrap_or_clone(fact).into_body())
                    .collect(),
            ));
        }
        Err(error) => return Err(turn_kernel_error(error)),
    }
    let facts = receipt.facts();
    if staged.terminal.is_some() {
        staged.terminal_seq = facts.last().map(|fact| fact.seq());
    }
    install_staged_turn(
        session
            .turns
            .get_mut(claim.turn_id())
            .expect("validated claim turn exists"),
        staged,
    );
    for fact in facts {
        session.pending_bytes = session
            .pending_bytes
            .checked_add(fact.encoded_len())
            .expect("the complete batch pending-byte projection was validated");
        session.pending.push_back(fact.clone());
    }
    publish_live_watermarks(session);
    Ok(PublishAdmission::Complete(PublishAttempt::Published(
        receipt,
    )))
}

pub(super) fn validate_intent_price(
    header: &SessionHeader,
    body: &SessionFactBody,
) -> TurnResult<()> {
    if let SessionFactBody::ModelIntent {
        snapshot,
        price_quote,
        ..
    } = body
        && price_quote.as_ref() != header.settings().pricing().resolve(snapshot)
    {
        return Err(TurnError::Invalid(
            "model price quote differs from frozen Session pricing".into(),
        ));
    }
    Ok(())
}

/// Frozen Tool restrictions are authoritative at publication and durable replay,
/// independently of the Executor's filtered catalog. Only a live claim supplies
/// Local program roles. Captured application registrations survive replay.
/// The initial report helper
/// is installed by Kernel outside that ordinary catalog for its exact activation.
pub(super) fn validate_tool_admission(
    header: &SessionHeader,
    turn: &TurnControl,
    body: &SessionFactBody,
    local_roles: Option<&BTreeMap<String, rsi_tools_protocol::ToolProgramRole>>,
) -> TurnResult<()> {
    if let SessionFactBody::ToolResult {
        effect_id, result, ..
    } = body
        && !result.additional_contexts.is_empty()
        && !matches!(
            turn.effects.get(effect_id),
            Some(ActiveEffect::Tool {
                started: true,
                origin: rsi_agent_session_protocol::ToolOrigin::Model { .. },
                ..
            })
        )
    {
        return Err(TurnError::Invalid(
            "deferred tool context requires a started model-origin tool".into(),
        ));
    }
    let registration = match body {
        SessionFactBody::ToolIntent {
            name,
            identity,
            origin,
            program_role,
            ..
        }
        | SessionFactBody::ToolRejected {
            name,
            identity,
            origin,
            program_role,
            ..
        } => Some((name, identity, origin, program_role)),
        _ => None,
    };
    if let Some((name, id, origin, role)) = registration {
        if let Some(owner) = turn.application.get(name) {
            if owner != id.owner_id()
                || *role != rsi_tools_protocol::ToolProgramRole::Unavailable
                || !matches!(origin, rsi_agent_session_protocol::ToolOrigin::Model { .. })
            {
                return Err(TurnError::Invalid(
                    "application Tool differs from its captured request registration".into(),
                ));
            }
        } else if turn
            .application
            .values()
            .any(|owner| owner == id.owner_id())
        {
            return Err(TurnError::Invalid(
                "application Tool owner belongs to another name".into(),
            ));
        } else if let Some(roles) = local_roles
            && roles.get(name).copied().unwrap_or_default() != *role
        {
            return Err(TurnError::Invalid(
                "Tool program role disagrees with the frozen Local catalog".into(),
            ));
        }
    }
    if let SessionFactBody::ToolIntent { name, .. } = body
        && header
            .delegation_policy()
            .is_some_and(|policy| !policy.tools().contains(name))
        && !(name == rsi_agent_session_protocol::REPORT_RESULT_TOOL
            && super::structured::contract(header, turn).is_some())
    {
        return Err(TurnError::Invalid(
            "ToolIntent is outside the frozen delegation policy".into(),
        ));
    }
    Ok(())
}
