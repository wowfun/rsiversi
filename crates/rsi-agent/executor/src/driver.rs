use super::*;
use rsi_tools_protocol::{ToolDecision, ToolGate};

impl Driver {
    pub(super) async fn is_archived(
        &self,
        header: &rsi_agent_session_protocol::SessionHeader,
    ) -> rsi_agent_turn_protocol::Result<bool> {
        match self
            .scope
            .lookup_local::<rsi_agent_turn_protocol::SessionArchiveContract>()
        {
            Some(archive) => archive.is_archived(header).await,
            None => Ok(false),
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(super) async fn run_claim(
        &self,
        mut claim: TurnClaim,
        stop: &CancellationToken,
        observation_slot: Option<OwnedSemaphorePermit>,
    ) {
        let (tracker, observation) = controlled_work::Tracker::new();
        if self
            .turns
            .publish_controlled_work(&claim, observation.clone())
            .is_err()
        {
            // A predecessor may still be settling. No execution was admitted and
            // a registry conflict is not a durable failure of the Turn.
            tokio::select! { biased;
                () = stop.cancelled() => {},
                () = tokio::time::sleep(Duration::from_millis(25)) => {},
            }
            let _ignored = self.turns.release(&claim);
            return;
        }
        if claim.workspace_environment().is_some()
            && let Some(owner) = self
                .scope
                .lookup_local::<rsi_agent_turn_protocol::WorkspaceEnvironmentContract>()
            && let Err(error) = claim.readmit_workspace(owner.as_ref()).await
        {
            let _ = publish_terminal(
                &*self.turns,
                &self.config,
                &claim,
                failure_outcome("workspace.admission", bounded(&error.to_string())),
            )
            .await;
            drop(tracker);
            let _ignored = self.turns.release(&claim);
            return;
        }
        let guard = tracker.guard();
        let key = (claim.session_id().clone(), claim.turn_id().clone());
        self.controlled_work
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                key.clone(),
                RunningTurn {
                    claim: Some(claim.clone()),
                    work: tracker,
                    tools: BTreeMap::new(),
                    region: None,
                },
            );
        let observed = if let Some(observer) = &self.observer {
            let deadline = tokio::time::Instant::now() + observation::OBSERVATION_WAIT;
            let recovered =
                Self::observation_recovered(self.turns.as_ref(), &claim, stop, deadline).await;
            let start = rsi_agent_turn_protocol::ExecutionObservationStart {
                header: claim.header().clone(),
                execution: claim.execution().cloned(),
                turn: claim.turn_id().clone(),
                claim: claim.claim_id(),
                accepted_seq: claim.accepted_seq(),
                live_seq: claim.live_seq(),
                recovered,
            };
            let admission = {
                let token = stop.child_token();
                let _guard = token.clone().drop_guard();
                tokio::select! { biased;
                    () = stop.cancelled() => Err("observation admission cancelled".to_owned()),
                    result = tokio::time::timeout_at(deadline, observer.observe(start, token)) =>
                        result.unwrap_or_else(|_| Err("observation admission deadline elapsed".into())),
                }
            };
            let interval = match admission {
                Ok(interval) => interval,
                Err(error) => {
                    self.close_region(&claim).await;
                    let _ = publish_terminal(
                        &*self.turns,
                        &self.config,
                        &claim,
                        failure_outcome("observation.admission", bounded(&error)),
                    )
                    .await;
                    self.controlled_work
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&key);
                    drop(guard);
                    let _ignored = self.turns.release(&claim);
                    return;
                }
            };
            let flight = observation::BeginFlight::spawn(interval.clone(), stop, deadline);
            let drive = self.run_observed_claim(&mut claim, stop);
            observation::OBSERVATION.scope(flight.clone(), drive).await;
            Some((interval, flight.finish_after_drive().await))
        } else {
            self.run_observed_claim(&mut claim, stop).await;
            None
        };
        // Only observation ownership is dropped. Tools retains uncertain effects.
        let running = self
            .controlled_work
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&key);
        if let Some(region) = running.and_then(|turn| turn.region) {
            region.cancel.cancel();
            region.done.cancelled().await;
        }
        guard.confirm();
        let _ignored = self.turns.release(&claim);
        if let Some((interval, began)) = observed {
            self.observations.finish(
                interval,
                began,
                observation,
                stop.clone(),
                observation_slot.expect("observed claims reserve an interval slot"),
            );
        }
    }

    pub(super) async fn observation_recovered(
        turns: &dyn TurnExecution,
        claim: &TurnClaim,
        stop: &CancellationToken,
        deadline: tokio::time::Instant,
    ) -> bool {
        let mut after = claim.accepted_seq();
        let mut count = 0;
        while after < claim.live_seq() {
            let reading =
                tokio::time::timeout_at(deadline, turns.read_facts(claim, after, 3 - count));
            let page = tokio::select! { biased;
                () = stop.cancelled() => None,
                result = reading => result.ok().and_then(std::result::Result::ok),
            };
            let Some(page) = page else { return true };
            count += page.facts.len();
            if count > 2
                || page.through_seq <= after
                || page.facts.iter().any(|fact| {
                    !matches!(
                        fact.body(),
                        SessionFactBody::StepStarted { .. }
                            | SessionFactBody::InputMessageClaimed { .. }
                    )
                })
            {
                return true;
            }
            after = page.through_seq;
        }
        false
    }

    async fn run_observed_claim(&self, claim: &mut TurnClaim, stop: &CancellationToken) {
        let Some((job_scope, _job_status)) = self.prepare_jobs(claim).await else {
            return;
        };
        let job_scope = Some(job_scope);
        let mut composition = match self.turns.composition(claim) {
            Ok(composition) => composition,
            Err(error) => {
                self.finish_context_error(claim, job_scope.as_ref(), error.to_string())
                    .await;
                return;
            }
        };
        let claim_stop = stop.child_token();
        let limits = self.context_limits();
        let reused = self
            .retained_context
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .and_then(|cached| {
                cached.into_matching_fold(
                    claim.session_id(),
                    composition.context_builder().identity(),
                    limits,
                    claim.header(),
                    claim.accepted_seq(),
                    claim.live_seq(),
                )
            });
        let mut fold = match reused {
            Some(fold) => fold,
            None => match ModelContextState::open(
                composition.context_builder(),
                claim.header().clone(),
                limits,
                self.context_budget.clone(),
            ) {
                Ok(fold) => fold,
                Err(error) => {
                    let _ignored = self
                        .finish(
                            claim,
                            job_scope.as_ref(),
                            failure_outcome(
                                if matches!(error, rsi_agent_context::ContextError::Capacity) {
                                    "context.capacity"
                                } else {
                                    "context.invalid"
                                },
                                error.to_string(),
                            ),
                        )
                        .await;
                    return;
                }
            },
        };
        let drive = {
            let driving = self.drive(
                claim,
                &mut composition,
                job_scope.as_ref(),
                &claim_stop,
                &mut fold,
            );
            tokio::pin!(driving);
            select_drive_or_stop(&claim_stop, driving.as_mut()).await
        };
        self.settle_drive(
            claim,
            &composition,
            job_scope.as_ref(),
            drive,
            fold,
            limits,
            stop,
        )
        .await;
    }

    pub(super) async fn claim_next(
        &self,
        stop: &CancellationToken,
    ) -> std::result::Result<Option<TurnClaim>, TurnError> {
        self.reap_retirement_tasks();
        self.turns
            .claim(&self.config.executor_id, stop.clone())
            .await
    }

    pub(super) fn acquire_job_scope(
        &self,
        claim: &TurnClaim,
    ) -> std::result::Result<JobScopeAuthority, String> {
        let id = JobScopeId::new(
            "rsi.agent.turn",
            [claim.session_id().as_str(), claim.turn_id().as_str()],
        )
        .map_err(|error| error.to_string())?;
        self.jobs
            .acquire_scope(id)
            .map_err(|error| error.to_string())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn settle_drive(
        &self,
        claim: &TurnClaim,
        composition: &AgentCompositionPin,
        job_scope: Option<&JobScopeAuthority>,
        drive: std::result::Result<(), DriveFailure>,
        mut fold: ModelContextState,
        limits: ContextLimits,
        stop: &CancellationToken,
    ) {
        let (outcome, settled_identity) = match drive {
            Ok(()) | Err(DriveFailure::Stopped) => return,
            Err(DriveFailure::Turn(outcome)) => (outcome, None),
            Err(DriveFailure::SettledTool { outcome, identity }) => (outcome, Some(identity)),
            Err(DriveFailure::Fatal(message)) => (
                TurnOutcome::Failed {
                    code: "executor.internal".into(),
                    message,
                },
                None,
            ),
        };
        if let Ok(terminal) = self.finish(claim, job_scope, outcome).await {
            let can_retain = if terminal.seq() == fold.through_seq() + 1 {
                fold.ingest(ContextPage::Canonical(std::slice::from_ref(&terminal)))
                    .is_ok()
            } else {
                fold.through_seq() > 0 && fold.through_seq() < terminal.seq()
            };
            if can_retain {
                *self
                    .retained_context
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(RetainedContext {
                    session_id: claim.session_id().clone(),
                    builder: composition.context_builder().identity().clone(),
                    limits,
                    fold,
                });
            }
            self.request_checkpoint(claim, composition);
            self.retire_tracked_tools(claim, composition, settled_identity.as_ref(), stop);
        }
    }

    pub(super) async fn drive(
        &self,
        claim: &mut TurnClaim,
        composition: &mut AgentCompositionPin,
        job_scope: Option<&JobScopeAuthority>,
        stop: &CancellationToken,
        fold: &mut ModelContextState,
    ) -> std::result::Result<(), DriveFailure> {
        let state = self.load_claim(claim, fold, None).await?;
        match state.ending {
            ScannedEnding::Terminal => return Ok(()),
            ScannedEnding::StructuredResult => {
                return Err(DriveFailure::Turn(TurnOutcome::Completed));
            }
            ScannedEnding::Open => {}
        }
        if state.completed_model_without_successor {
            return Err(DriveFailure::Turn(TurnOutcome::Interrupted {
                effect: Some(EffectKind::Model),
                reason: "a completed model effect lacks a durable terminal or successor intent"
                    .into(),
            }));
        }
        if !state.effects.is_empty() || state.image.is_some() {
            self.turns
                .refresh_working_directory(claim)
                .await
                .map_err(fatal)?;
        }
        let recovered_waiver = self
            .resume_effects(claim, composition, fold, state.effects, stop)
            .await?;

        if let Some((model, request)) = state.image {
            return self.run_image(claim, fold, model, request, stop).await;
        }

        let turn_policy = state.turn_policy.ok_or_else(|| {
            failed(
                "executor.invalid_history",
                "Language turn lacks a resolved execution policy",
            )
        })?;
        let model = state
            .model
            .map(|model| rsi_agent_session_protocol::ModelSelection {
                model,
                reasoning_effort: state.reasoning_effort,
            });
        self.run_language(
            claim,
            composition,
            job_scope,
            fold,
            model,
            turn_policy,
            match state.request {
                ModelRequest::Initial => ModelRequest::Initial,
                _ if !state.pending_model_calls.is_empty() => ModelRequest::ToolFollowup,
                _ if recovered_waiver => ModelRequest::Stopping,
                request => request,
            },
            state.max_tokens,
            stop,
        )
        .await
    }

    async fn claim_step_messages(
        &self,
        claim: &TurnClaim,
        fold: &mut ModelContextState,
    ) -> std::result::Result<bool, DriveFailure> {
        let added = self
            .turns
            .claim_pending_step_messages(claim)
            .await
            .map_err(fatal)?
            > 0;
        if added {
            self.sync_fold(claim, fold).await?;
        }
        Ok(added)
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)] // Keep one visible model/Tool durability loop over the exact claim authorities.
    async fn run_language(
        &self,
        claim: &mut TurnClaim,
        composition: &mut AgentCompositionPin,
        job_scope: Option<&JobScopeAuthority>,
        fold: &mut ModelContextState,
        explicit_selection: Option<rsi_agent_session_protocol::ModelSelection>,
        turn_policy: ResolvedTurnPolicy,
        mut request: ModelRequest,
        mut max_tokens: bool,
        stop: &CancellationToken,
    ) -> std::result::Result<(), DriveFailure> {
        let mut slot = AttemptSlot::First;
        let mut selection =
            rsi_agent_session_protocol::ModelSelection::baseline(claim.header().settings());
        let mut transcript = rsi_agent_auto_review::Transcript::default();
        let mut advice = Vec::new();
        let mut request_composition = composition.clone();
        let mut prepared_options = None;
        let mut origin = rsi_ai_protocol::LanguageCallOrigin {
            active_session: true,
            session_id: Some(claim.session_id().to_string()),
            ..Default::default()
        };
        loop {
            if stop.is_cancelled() {
                return Err(DriveFailure::Stopped);
            }
            let cancellation = self.turns.cancellation(claim).map_err(fatal)?;
            if cancellation.is_cancelled() {
                return Err(DriveFailure::Turn(TurnOutcome::Cancelled));
            }
            if matches!(slot, AttemptSlot::First) {
                drop(prepared_options.take());
                if request != ModelRequest::ToolFollowup {
                    origin.tool_replay = None;
                }
                self.turns
                    .refresh_working_directory(claim)
                    .await
                    .map_err(fatal)?;
                self.claim_step_messages(claim, fold).await?;
                if request == ModelRequest::Stopping
                    && !fold.has_pending_tool_inputs()
                    && fold
                        .claimed_inputs(claim.turn_id())
                        .map_err(fatal)?
                        .is_empty()
                {
                    let continued = if let Some(application) =
                        request_composition.request_callbacks()
                    {
                        let token = cancellation.child_token();
                        let _guard = token.clone().drop_guard();
                        tokio::select! { biased;
                            () = stop.cancelled() => return Err(DriveFailure::Stopped),
                            () = cancellation.cancelled() => return Err(DriveFailure::Turn(TurnOutcome::Cancelled)),
                            result = tokio::time::timeout(
                                contributions::STAGE_DEADLINE,
                                AssertUnwindSafe(application.turn_stopping(token)).catch_unwind(),
                            ) => {
                                result
                                    .map_err(|_| failed("application.turn_stopping_timeout", "application turn-stopping deadline"))?
                                    .map_err(|_| failed("application.turn_stopping_panic", "application turn-stopping panicked"))?
                                    .map_err(|error| failed("application.turn_stopping", bounded(&error.to_string())))?;
                            }
                        }
                        self.claim_step_messages(claim, fold).await?
                    } else {
                        false
                    };
                    if !continued {
                        return Err(DriveFailure::Turn(if max_tokens {
                            TurnOutcome::MaxTokens
                        } else {
                            TurnOutcome::Completed
                        }));
                    }
                }
                // The batch and stopping callbacks have settled. Release their
                // application view before the source admits a replacement capture.
                drop(std::mem::replace(
                    &mut request_composition,
                    composition.clone(),
                ));
                tokio::select! {
                    () = stop.cancelled() => return Err(DriveFailure::Stopped),
                    () = cancellation.cancelled() => return Err(DriveFailure::Turn(TurnOutcome::Cancelled)),
                    result = self.refresh_composition(claim, composition, fold, &mut advice) => result?,
                }
                if !advice.is_empty() && fold.claimed_inputs(claim.turn_id()).map_err(fatal)?.iter().any(|fact| matches!(fact.body(),
                    SessionFactBody::InputMessageClaimed { source: rsi_agent_session_protocol::InputMessageSource::Human { .. }, .. }
                )) {
                    advice.clear();
                }
                let selected_tools;
                (request_composition, selection, selected_tools) = self
                    .before_step(
                        claim,
                        composition,
                        fold,
                        explicit_selection.as_ref(),
                        request != ModelRequest::ToolFollowup,
                        &cancellation,
                        stop,
                    )
                    .await
                    .map_err(|failure| match failure {
                        DriveFailure::Turn(TurnOutcome::Completed) if max_tokens => {
                            DriveFailure::Turn(TurnOutcome::MaxTokens)
                        }
                        other => other,
                    })?;
                prepared_options = Some(self.prepare_request_options(
                    claim,
                    &request_composition,
                    &selection,
                    selected_tools,
                )?);
            }
            let composition = &request_composition;
            request = ModelRequest::ToolFollowup;
            let prepared = prepared_options
                .as_ref()
                .expect("a fresh request prepares options before its retry series");
            let (source_model_effect_id, attempt) = match self
                .run_model_attempt(
                    claim,
                    prepared,
                    fold,
                    &selection,
                    &mut origin,
                    &slot,
                    &cancellation,
                    stop,
                )
                .await?
            {
                ModelAttempt::ContextLimit => {
                    return Err(failed(
                        "context.limit",
                        "ordinary request exceeded context after recovery",
                    ));
                }
                ModelAttempt::Retry(retry) => {
                    slot = AttemptSlot::Scheduled(retry);
                    continue;
                }
                ModelAttempt::Incomplete { .. } => {
                    max_tokens = true;
                    slot = AttemptSlot::First;
                    request = ModelRequest::Stopping;
                    continue;
                }
                ModelAttempt::Output {
                    effect, attempt, ..
                } => (effect, attempt),
            };
            if cancellation.is_cancelled() {
                return Err(DriveFailure::Turn(TurnOutcome::Cancelled));
            }
            slot = AttemptSlot::First;
            if !matches!(
                attempt.terminal(),
                LanguageEvent::Finished {
                    reason: FinishReason::ToolCalls,
                    ..
                }
            ) {
                request = ModelRequest::Stopping;
                continue;
            }
            if self.claim_step_messages(claim, fold).await? {
                continue;
            }
            let calls = attempt.tool_calls().map_err(fatal)?;
            let tools = composition.tools();
            let mut scheduled = VecDeque::with_capacity(calls.len());
            let total_calls = calls.len();
            let catalog = &prepared.catalog;
            for (index, call) in calls.enumerate() {
                if catalog.sdk_only
                    && tools.program_role(call.name)
                        == Some(rsi_tools_protocol::ToolProgramRole::Callable)
                {
                    return Err(failed(
                        "UNKNOWN_TOOL",
                        format!("Use tools.{} inside run_code", call.name),
                    ));
                }
                if !catalog.admits(call.name) {
                    return Err(failed(
                        "tool.not_admitted",
                        format!("Tool '{}' was not selected for this Step", call.name),
                    ));
                }
                let scheduling = tools.scheduling(call.name).ok_or_else(|| {
                    failed(
                        "tool.not_found",
                        format!("Tool '{}' is absent from the sealed catalog", call.name),
                    )
                })?;
                if scheduling == ToolScheduling::ExclusiveFinal && index + 1 != total_calls {
                    return Err(failed(
                        "tool.exclusive_final_not_last",
                        format!(
                            "Tool '{}' must be the last call in provider source order",
                            call.name
                        ),
                    ));
                }
                scheduled.push_back((ToolInput::Model(call), scheduling));
            }
            let review = self.turns.response_policy(claim).map_err(review::failure)?;
            let mut exhausted = false;
            if let Some(policy) = review {
                self.turns
                    .refresh_working_directory(claim)
                    .await
                    .map_err(fatal)?;
                exhausted = self
                    .gate_response(
                        claim,
                        composition,
                        &source_model_effect_id,
                        &selection,
                        &mut scheduled,
                        prepared.options.tools(),
                        turn_policy,
                        &policy,
                        &mut transcript,
                        &cancellation,
                        stop,
                    )
                    .await?;
            }
            let parallel_limit = self.parallelism.limit().await?;
            let mut settled = Vec::with_capacity(total_calls);
            while let Some((mut call, registered)) = scheduled.pop_front() {
                if !matches!(call, ToolInput::Prepared(_)) {
                    self.turns
                        .refresh_working_directory(claim)
                        .await
                        .map_err(fatal)?;
                }
                let scheduling = if total_calls == 1 {
                    registered
                } else {
                    call.scheduling(composition, registered, &cancellation)
                        .await
                };
                match scheduling {
                    ToolScheduling::Exclusive | ToolScheduling::ExclusiveFinal => {
                        settled.push(
                            self.run_tool(
                                &source_model_effect_id,
                                claim,
                                composition,
                                job_scope,
                                fold,
                                call,
                                scheduling,
                                turn_policy,
                                &cancellation,
                                stop,
                            )
                            .await?,
                        );
                    }
                    ToolScheduling::ParallelSafe => {
                        self.run_parallel_tools(
                            &source_model_effect_id,
                            claim,
                            composition,
                            job_scope,
                            fold,
                            call,
                            &mut scheduled,
                            parallel_limit,
                            turn_policy,
                            &cancellation,
                            stop,
                            &mut settled,
                        )
                        .await?;
                    }
                }
            }
            self.after_tools(
                claim,
                composition,
                fold,
                Some(&mut advice),
                &settled,
                &cancellation,
                stop,
            )
            .await?;
            if exhausted {
                return Err(failed(
                    rsi_agent_session_protocol::auto_review::EXHAUSTED,
                    "Automatic review storage is full.",
                ));
            }
            if settled.iter().any(|call| {
                matches!(call.settlement().body(),
                SessionFactBody::ToolResult { result, .. } if result.concludes_turn)
            }) {
                request = ModelRequest::Stopping;
            }
        }
    }

    pub(super) async fn resume_effects(
        &self,
        claim: &TurnClaim,
        composition: &AgentCompositionPin,
        fold: &mut ModelContextState,
        effects: Vec<ResumeEffect>,
        stop: &CancellationToken,
    ) -> std::result::Result<bool, DriveFailure> {
        let mut followup_waived = false;
        for effect in effects {
            match effect {
                ResumeEffect::Model { started, .. } => {
                    return Err(DriveFailure::Turn(TurnOutcome::Interrupted {
                        effect: started.then_some(EffectKind::Model),
                        reason: "executor generation changed during a prepared model effect".into(),
                    }));
                }
                ResumeEffect::Image { started, .. } => {
                    return Err(DriveFailure::Turn(TurnOutcome::Interrupted {
                        effect: started.then_some(EffectKind::Image),
                        reason: "executor generation changed during a prepared Image effect".into(),
                    }));
                }
                ResumeEffect::Tool { started: false, .. } => {
                    return Err(DriveFailure::Turn(TurnOutcome::Interrupted {
                        effect: None,
                        reason: "executor generation changed before a prepared Tool started".into(),
                    }));
                }
                ResumeEffect::Tool {
                    intent,
                    started: true,
                    ..
                } => {
                    followup_waived |= self
                        .recover_tool(claim, composition, fold, intent, stop)
                        .await?;
                }
            }
        }
        Ok(followup_waived)
    }

    pub(super) async fn run_image(
        &self,
        claim: &TurnClaim,
        fold: &mut ModelContextState,
        model: ModelRef,
        request: ImageRequest,
        stop: &CancellationToken,
    ) -> std::result::Result<(), DriveFailure> {
        if stop.is_cancelled() {
            return Err(DriveFailure::Stopped);
        }
        let cancellation = self.turns.cancellation(claim).map_err(fatal)?;
        if cancellation.is_cancelled() {
            return Err(DriveFailure::Turn(TurnOutcome::Cancelled));
        }
        let _execution = admit_claim_execution(claim).map_err(|failure| *failure)?;
        let expected_outputs = usize::from(request.count());
        let prepared = tokio::select! {
            biased;
            () = stop.cancelled() => return Err(DriveFailure::Stopped),
            () = cancellation.cancelled() => return Err(DriveFailure::Turn(TurnOutcome::Cancelled)),
            result = self.image.prepare(model, request) =>
                result.map_err(|error| image_ai_failure(&error, Vec::new()))?,
        };
        if stop.is_cancelled() {
            return Err(DriveFailure::Stopped);
        }
        if cancellation.is_cancelled() {
            return Err(DriveFailure::Turn(TurnOutcome::Cancelled));
        }
        let snapshot = prepared.snapshot().clone();
        let effect_id = next_effect_id().map_err(fatal)?;
        self.publish_durable(
            claim,
            fold,
            vec![
                SessionFactBody::ImageIntent {
                    turn_id: claim.turn_id().clone(),
                    effect_id: effect_id.clone(),
                    snapshot,
                },
                SessionFactBody::ImageStarted {
                    turn_id: claim.turn_id().clone(),
                    effect_id: effect_id.clone(),
                },
            ],
        )
        .await?;

        let combined = combine_cancellation(&cancellation, stop);
        let stream = match prepared.start(combined.token()).await {
            Ok(stream) => stream,
            Err(error) => {
                combined.cancel();
                if stop.is_cancelled() {
                    return Err(DriveFailure::Stopped);
                }
                return Err(image_ai_failure(&error, Vec::new()));
            }
        };
        self.consume_image_stream(
            fold,
            ImageStreamContext {
                claim,
                effect_id: &effect_id,
                expected_outputs,
                stop,
                combined,
            },
            stream,
        )
        .await
    }

    pub(super) async fn consume_image_stream(
        &self,
        fold: &mut ModelContextState,
        attempt: ImageStreamContext<'_>,
        mut stream: rsi_ai_protocol::ImageStream,
    ) -> std::result::Result<(), DriveFailure> {
        let ImageStreamContext {
            claim,
            effect_id,
            expected_outputs,
            stop,
            combined,
        } = attempt;
        let mut assembler = ImageAssembler::new();
        let mut media = Vec::with_capacity(expected_outputs);
        loop {
            let event = match stream.next().await {
                Some(Ok(event)) => event,
                Some(Err(error)) => {
                    combined.cancel();
                    if stop.is_cancelled() {
                        return Err(DriveFailure::Stopped);
                    }
                    return Err(image_ai_failure(&error, media));
                }
                None => {
                    combined.cancel();
                    return Err(image_operation_failure(
                        media,
                        "provider.missing_terminal",
                        "Image stream ended without a terminal event",
                    ));
                }
            };
            let completed_index = match &event {
                ImageEvent::OutputFinished { index } => Some(*index),
                ImageEvent::OutputStarted { .. }
                | ImageEvent::OutputChunk { .. }
                | ImageEvent::Usage { .. }
                | ImageEvent::Finished => None,
            };
            assembler.push(&event).map_err(|error| {
                image_operation_failure(media.clone(), error.code(), error.to_string())
            })?;
            if let Some(index) = completed_index {
                let output = assembler.take_completed(index).ok_or_else(|| {
                    image_operation_failure(
                        media.clone(),
                        "stream.missing_output",
                        "closed Image output was not retained",
                    )
                })?;
                let reference =
                    self.media
                        .import_image(output.bytes.into())
                        .await
                        .map_err(|error| {
                            image_operation_failure(
                                media.clone(),
                                "media.commit",
                                error.to_string(),
                            )
                        })?;
                self.publish_durable(
                    claim,
                    fold,
                    vec![SessionFactBody::ImageOutput {
                        turn_id: claim.turn_id().clone(),
                        effect_id: effect_id.clone(),
                        index,
                        media: reference.clone(),
                    }],
                )
                .await?;

                media.push(reference);
            }
            if matches!(event, ImageEvent::Finished) {
                combined.cancel();
                let completed_outputs = assembler.completed_count();
                let _output = assembler.finish().map_err(|error| {
                    image_operation_failure(media.clone(), error.code(), error.to_string())
                })?;
                if completed_outputs != expected_outputs || media.len() != expected_outputs {
                    return Err(image_operation_failure(
                        media,
                        "provider.output_count",
                        "Image provider returned a different number of outputs than requested",
                    ));
                }
                return Err(DriveFailure::Turn(TurnOutcome::Completed));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    // One attempt binds the resident generation to its durable fold, model, retry ordinal, and cancellation fences.
    #[allow(clippy::too_many_lines)] // Prepared settings, request evidence and dispatch share one effect transaction.
    pub(super) async fn run_model_effect(
        &self,
        claim: &TurnClaim,
        mut request: rsi_ai_protocol::LanguageRequest,
        purpose: rsi_agent_session_protocol::ModelPurpose,
        fold: &mut ModelContextState,
        selection: &rsi_agent_session_protocol::ModelSelection,
        profile: &rsi_ai_protocol::LanguageProfile,
        origin: &mut rsi_ai_protocol::LanguageCallOrigin,
        slot: &AttemptSlot,
        cancellation: &CancellationToken,
        stop: &CancellationToken,
    ) -> std::result::Result<ModelAttempt, DriveFailure> {
        if request.settings().reasoning_effort() != selection.reasoning_effort.as_ref() {
            return Err(failed(
                "context.settings",
                "context builder changed the selected reasoning effort",
            ));
        }
        let expected_cap = match &purpose {
            rsi_agent_session_protocol::ModelPurpose::Conversation => claim
                .header()
                .settings()
                .output_budgets()
                .cap(&selection.model)
                .or(profile.default_output_tokens()),
            rsi_agent_session_protocol::ModelPurpose::ContextCompaction(plan) => {
                Some(plan.maximum_output_tokens)
            }
        };
        if request.settings().max_output_tokens() != expected_cap {
            return Err(failed(
                "context.settings",
                "context builder changed the selected output cap",
            ));
        }
        let _execution = admit_claim_execution(claim).map_err(|failure| *failure)?;
        if self
            .is_archived(claim.header())
            .await
            .map_err(|error| failed("session.archive", error.to_string()))?
        {
            return Err(DriveFailure::Turn(TurnOutcome::Blocked));
        }
        let lowered_cap = matches!(
            purpose,
            rsi_agent_session_protocol::ModelPurpose::Conversation
        ) && request.fit_output_cap(profile);
        let prepared_result = tokio::select! { biased;
            () = stop.cancelled() => return Err(DriveFailure::Stopped),
            () = cancellation.cancelled() => return Err(DriveFailure::Turn(TurnOutcome::Cancelled)),
            result = self.language.prepare_for(selection.model.clone(), request.clone(), origin.clone()) => result,
        };
        let prepared = match prepared_result {
            Ok(prepared) => prepared,
            Err(error)
                if error.kind() == ErrorKind::ContextLimit
                    && error.dispatch_status() != DispatchStatus::Unknown =>
            {
                return Ok(ModelAttempt::ContextLimit);
            }
            Err(error) => return Err(ai_failure(&error)),
        };
        let snapshot = prepared.snapshot();
        let capture = evidence::Capture::new(&request, profile, snapshot)?;
        drop(request);
        let (effect_id, retry_attempt) = match slot {
            AttemptSlot::Scheduled(retry) => (retry.effect_id.clone(), Some(retry.number)),
            AttemptSlot::First => (next_effect_id().map_err(fatal)?, Some(0)),
            AttemptSlot::Final => (next_effect_id().map_err(fatal)?, None),
        };
        if stop.is_cancelled() {
            return Err(DriveFailure::Stopped);
        }
        if cancellation.is_cancelled() {
            return Err(DriveFailure::Turn(TurnOutcome::Cancelled));
        }
        let mut live = self
            .turns
            .open_model_attempt(claim, effect_id.clone(), purpose.event_purpose())
            .map_err(|error| failed("model_output.admission", error.to_string()))?;
        let evidence = capture.finish(Some((claim.session_id(), &self.evidence)))?;
        let intent = self
            .publish_durable(
                claim,
                fold,
                vec![
                    SessionFactBody::ModelIntent {
                        evidence,
                        price_quote: claim
                            .header()
                            .settings()
                            .pricing()
                            .resolve(snapshot)
                            .cloned(),
                        purpose,
                        turn_id: claim.turn_id().clone(),
                        effect_id: effect_id.clone(),
                        snapshot: snapshot.clone(),
                    },
                    SessionFactBody::ModelStarted {
                        turn_id: claim.turn_id().clone(),
                        effect_id: effect_id.clone(),
                    },
                ],
            )
            .await?;

        let first = intent.facts().first().expect("model intent precedes start");
        let SessionFactBody::ModelIntent {
            snapshot, purpose, ..
        } = first.body()
        else {
            return Err(fatal("model publication omitted its prepared intent"));
        };
        self.evidence
            .lock()
            .map_err(|_| fatal("evidence cache lock poisoned"))?
            .observe(claim.session_id(), first);
        live.started().map_err(fatal)?;

        let result = self
            .consume_model_stream(
                fold,
                ModelStreamContext {
                    profile,
                    origin,
                    purpose: purpose.event_purpose(),
                    claim,
                    effect_id: &effect_id,
                    snapshot,
                    retry_attempt,
                    lowered_cap,
                    cancellation,
                    stop,
                    live,
                },
                prepared,
            )
            .await?;
        if matches!(
            purpose,
            rsi_agent_session_protocol::ModelPurpose::ContextCompaction(_)
        ) && let ModelAttempt::Output { settlement_seq, .. } = &result
        {
            if stop.is_cancelled() {
                return Err(DriveFailure::Stopped);
            }
            if cancellation.is_cancelled() {
                return Err(DriveFailure::Turn(TurnOutcome::Cancelled));
            }
            if !fold.summary_installed(&effect_id) {
                return Err(failed(
                    "context.compaction_failed",
                    "summary did not install against its exact source view",
                ));
            }
            self.publish(
                claim,
                fold,
                vec![SessionFactBody::ContextCompactionInstalled {
                    turn_id: claim.turn_id().clone(),
                    effect_id,
                    settlement_seq: *settlement_seq,
                }],
            )
            .await?;
        }
        Ok(result)
    }

    async fn consume_model_stream(
        &self,
        fold: &mut ModelContextState,
        mut attempt: ModelStreamContext<'_>,
        prepared: Box<dyn rsi_ai_protocol::PreparedLanguageCall>,
    ) -> std::result::Result<ModelAttempt, DriveFailure> {
        let codes = prepared.retryable_codes();
        let (evidence, capacity) = read_model_attempt(prepared, &mut attempt).await?;
        let ModelStreamContext {
            purpose,
            claim,
            effect_id,
            snapshot,
            retry_attempt,
            lowered_cap,
            cancellation,
            stop,
            mut live,
            ..
        } = attempt;
        let retry = match (evidence.terminal(), retry_attempt) {
            (Some(LanguageEvent::Failed { error, .. }), Some(number))
                if !(error.kind() == ErrorKind::ContextLimit
                    && error.dispatch_status() != DispatchStatus::Unknown
                    || capacity
                    || cancellation.is_cancelled()
                    || stop.is_cancelled())
                    && snapshot.retry_policy.should_retry(
                        snapshot.capability,
                        error,
                        number,
                        codes.as_deref().unwrap_or_default(),
                    ) =>
            {
                let (effect_id, sample) = next_effect_id_with_sample().map_err(fatal)?;
                Some(rsi_agent_session_protocol::ScheduledModelRetry {
                    effect_id,
                    number: number + 1,
                    delay_ms: snapshot.retry_policy.delay_ms(error, number, sample),
                })
            }
            _ => None,
        };
        let attempt = evidence
            .finish_with_retry(retry.is_none(), retry.clone())
            .map_err(fatal)?;
        let facts = self
            .publish_durable(
                claim,
                fold,
                vec![SessionFactBody::ModelAttemptSettled {
                    purpose,
                    turn_id: claim.turn_id().clone(),
                    effect_id: effect_id.clone(),
                    attempt: attempt.clone(),
                }],
            )
            .await?;

        live.committed(&facts).map_err(fatal)?;
        if capacity {
            return Err(failed(
                "model_output.capacity",
                "Model attempt evidence exceeded its finite capacity; accepted prefix is durable",
            ));
        }
        if stop.is_cancelled() {
            return Err(DriveFailure::Stopped);
        }
        if cancellation.is_cancelled() {
            return Err(DriveFailure::Turn(TurnOutcome::Cancelled));
        }
        if let LanguageEvent::Failed { error, .. } = attempt.terminal() {
            if let Some(retry) = retry {
                tokio::select! {
                    biased;
                    () = cancellation.cancelled() => return Err(DriveFailure::Turn(TurnOutcome::Cancelled)),
                    () = stop.cancelled() => return Err(DriveFailure::Stopped),
                    () = tokio::time::sleep(Duration::from_millis(retry.delay_ms)) => return Ok(ModelAttempt::Retry(retry)),
                }
            }
            if error.kind() == ErrorKind::ContextLimit
                && error.dispatch_status() != DispatchStatus::Unknown
            {
                return Ok(ModelAttempt::ContextLimit);
            }
            return Err(ai_failure(error));
        }
        match attempt.terminal() {
            LanguageEvent::Finished {
                reason: FinishReason::MaxTokens,
                ..
            } => Ok(ModelAttempt::Incomplete {
                recover: lowered_cap && !attempt.has_tool_start(),
            }),
            LanguageEvent::Finished {
                reason: FinishReason::Cancelled,
                ..
            } => Err(DriveFailure::Turn(TurnOutcome::Cancelled)),
            _ => Ok(ModelAttempt::Output {
                effect: effect_id.clone(),
                settlement_seq: facts.facts()[0].seq(),
                attempt,
            }),
        }
    }

    #[allow(clippy::too_many_arguments)] // Keep durable claim/fold, live Jobs authority, policy, and both cancellation owners explicit.
    pub(super) async fn run_tool(
        &self,
        source_model_effect_id: &EffectId,
        claim: &TurnClaim,
        composition: &AgentCompositionPin,
        job_scope: Option<&JobScopeAuthority>,
        fold: &mut ModelContextState,
        call: ToolInput<'_>,
        scheduling: ToolScheduling,
        turn_policy: ResolvedTurnPolicy,
        cancellation: &CancellationToken,
        stop: &CancellationToken,
    ) -> std::result::Result<SettledToolCall, DriveFailure> {
        let pending = self
            .prepare_tool_call(
                &rsi_agent_session_protocol::ToolOrigin::Model {
                    effect_id: source_model_effect_id.clone(),
                },
                claim,
                composition,
                call,
                scheduling,
                false,
                turn_policy,
                cancellation,
                stop,
            )
            .await?;
        let pending = match pending {
            ToolPreparation::Ready(pending) => pending,
            ToolPreparation::ShortCircuit(short) => {
                return self
                    .execute_short_circuit_tool(claim, composition, fold, short)
                    .await;
            }
            ToolPreparation::Rejected(body) => {
                return self.publish_tool_rejection(claim, fold, *body).await;
            }
        };
        let prepared = self
            .publish_tool_start(claim, composition, fold, pending)
            .await?;
        let identity = prepared.identity.clone();
        let (result, nested_results) = match self
            .start_tool(
                &prepared.effect_id,
                prepared.prepared,
                &identity,
                composition,
                claim,
                job_scope,
                scheduling,
                turn_policy,
                cancellation,
                stop,
                match prepared.intent.body() {
                    SessionFactBody::ToolIntent {
                        program_role: rsi_tools_protocol::ToolProgramRole::Coordinator,
                        arguments,
                        ..
                    } => Some((
                        &mut *fold,
                        super::program::coordinator_sandbox(turn_policy.sandbox, arguments),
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
                    self.clear_tracked_tool(claim, &identity);
                }
                return Err(failure);
            }
        };
        let fact = self
            .publish_tool_result(claim, composition, fold, prepared.intent, result)
            .await?;
        if !nested_results.is_empty() {
            self.after_tools(
                claim,
                composition,
                fold,
                None,
                &nested_results,
                cancellation,
                stop,
            )
            .await?;
        }
        Ok(fact)
    }

    #[allow(clippy::too_many_arguments)] // Preparation binds one model call to its exact policy and cancellation authorities.
    #[allow(clippy::too_many_lines)] // Admission preserves producing request proof and exact Tool policy through preparation.
    pub(super) async fn prepare_tool_call(
        &self,
        origin: &rsi_agent_session_protocol::ToolOrigin,
        claim: &TurnClaim,
        composition: &AgentCompositionPin,
        call: ToolInput<'_>,
        scheduling: ToolScheduling,
        classify: bool,
        turn_policy: ResolvedTurnPolicy,
        cancellation: &CancellationToken,
        stop: &CancellationToken,
    ) -> std::result::Result<ToolPreparation, DriveFailure> {
        if stop.is_cancelled() {
            return Err(DriveFailure::Stopped);
        }
        if cancellation.is_cancelled() {
            return Err(DriveFailure::Turn(TurnOutcome::Cancelled));
        }
        let effect_id;
        let invocation = match call {
            ToolInput::Prepared(prepared) => return Ok(*prepared),
            ToolInput::Nested(call) => {
                effect_id = next_effect_id().map_err(fatal)?;
                ToolInvocation::new(effect_id.as_str(), call)
                    .map_err(|error| tool_failure(&error))?
            }
            ToolInput::Model(call) => {
                effect_id = next_effect_id().map_err(fatal)?;
                match call.kind {
                    ToolCallKind::Function => ToolInvocation::from_json(
                        effect_id.as_str(),
                        call.id.to_owned(),
                        call.name.to_owned(),
                        &call.arguments,
                    )
                    .map_err(|error| failed("tool.invalid_arguments", error.to_string()))?,
                    ToolCallKind::Freeform => ToolInvocation::new(
                        effect_id.as_str(),
                        ToolCall {
                            id: call.id.to_owned(),
                            name: call.name.to_owned(),
                            arguments: Value::String(call.arguments.into_owned()),
                        },
                    )
                    .map_err(|error| tool_failure(&error))?,
                }
            }
        };
        let name = &invocation.call().name;
        let program_role = composition
            .tools()
            .program_role(name)
            .unwrap_or(rsi_tools_protocol::ToolProgramRole::Unavailable);
        let mut prepared = composition
            .tools()
            .prepare(invocation.clone())
            .map_err(|error| tool_failure(&error))?;
        if !invocation.matches(prepared.identity()) {
            return Err(fatal(
                "prepared Tool call diverged from the admitted invocation",
            ));
        }
        let identity = prepared.identity().clone();
        let native_mode = if program_role == rsi_tools_protocol::ToolProgramRole::Coordinator {
            super::program::coordinator_sandbox(turn_policy.sandbox, &invocation.call().arguments)
        } else {
            turn_policy.sandbox
        };
        // The application worker runs as the operator, independently of the
        // sandbox chosen for native processes in this Turn.
        let (execution_mode, middleware, direct) = match composition.request_tool_route(name) {
            rsi_agent_composition_protocol::RequestToolRoute::Application(middleware) => {
                (SandboxMode::DangerFullAccess, middleware, false)
            }
            rsi_agent_composition_protocol::RequestToolRoute::Native(middleware) => {
                (native_mode, middleware, middleware.is_none())
            }
        };
        let needs_elevation = native_mode != turn_policy.sandbox
            || (prepared.requires_full_access()
                && turn_policy.sandbox != SandboxMode::DangerFullAccess);
        let (require_approval, rejection, native_short_circuit) = self
            .tool_policy_decision(
                claim,
                composition,
                rsi_agent_composition_protocol::ToolPolicyRequest {
                    identity: &identity,
                    name,
                    arguments: &invocation.call().arguments,
                    sandbox: execution_mode,
                    require_approval: turn_policy.require_approval || needs_elevation,
                },
                origin,
                cancellation,
                stop,
            )
            .await?;
        if let Some(rejection) = rejection {
            let ToolCall {
                name, arguments, ..
            } = invocation.into_call();
            return Ok(ToolPreparation::Rejected(Box::new(
                SessionFactBody::ToolRejected {
                    additional_contexts: Vec::new(),
                    origin: origin.clone(),
                    program_role,
                    turn_id: claim.turn_id().clone(),
                    effect_id,
                    identity,
                    name,
                    arguments,
                    rejection,
                },
            )));
        }
        let classify = classify
            && direct
            && !needs_elevation
            && !prepared.requires_full_access()
            && program_role != rsi_tools_protocol::ToolProgramRole::Coordinator
            && matches!(
                claim.working_coordinates().location(),
                rsi_agent_session_protocol::ExecutionLocation::Local
            );
        let combined = combine_cancellation(cancellation, stop);
        let mut extensions = rsi_tools_protocol::ToolExecutionExtensions::default()
            .with(Arc::new(rsi_tools_protocol::ToolExecutionSession {
                classify,
                scope: rsi_spill::SpillScope::new("session", claim.session_id().as_str()),
            }))
            .map_err(fatal)?;
        if let Some(lease) = claim.execution() {
            extensions = extensions.with(Arc::new(lease.clone())).map_err(fatal)?;
        }
        let cwd = std::path::PathBuf::from(claim.working_coordinates().path());
        let execution_review = if native_short_circuit.is_none() {
            prepared
                .prepare_execution(ToolStart {
                    cancellation: combined.token(),
                    policy: ToolExecutionPolicy {
                        mode: native_mode,
                        cwd: cwd.clone(),
                        workspace: cwd,
                    },
                    sandbox: self.sandbox.clone(),
                    job_scope: None,
                    extensions,
                })
                .await
                .map_err(|error| tool_failure(&error))?
        } else {
            None
        };
        let token = combined.token();
        let plan = prepared.native_plan();
        let mut gate = if let Some(source) = middleware {
            let output = plan.as_ref().and_then(|plan| plan.output);
            Some(policy_stage(Arc::clone(source).prepare(&invocation, output, &token)).await?)
        } else {
            None
        };
        let ToolCall {
            name, arguments, ..
        } = invocation.into_call();
        let reason = match &gate {
            Some(ToolGate::Ask { reason, .. }) => Some(bounded(reason)),
            Some(ToolGate::Decided(ToolDecision::Denied { .. })) => None,
            _ if require_approval => Some("Required by the execution policy".into()),
            _ => None,
        };
        let mut approval = None;
        if let Some(reason) = reason {
            let policy = self
                .turns
                .approval_policy(claim, origin)
                .await
                .map_err(execution_support::turn_failure)?;
            let within_ceiling = execution_mode == turn_policy.sandbox && !needs_elevation;
            let limits = plan.as_ref().and_then(|plan| plan.limits);
            let adjusted = limits.map(|limits| limits.approval_key(identity.request_sha256()));
            let digest = adjusted
                .as_deref()
                .unwrap_or_else(|| identity.request_sha256());
            approval = match crate::approval::resolve(
                policy,
                &name,
                digest,
                claim.working_coordinates(),
                execution_mode,
                execution_review.as_ref(),
                within_ceiling,
            ) {
                crate::approval::Resolution::Answer(outcome) => Some(outcome),
                crate::approval::Resolution::Ask => {
                    let reason = if program_role == rsi_tools_protocol::ToolProgramRole::Coordinator
                    {
                        bounded(&format!(
                            "Includes nested tools. Background and promoted shell jobs may outlive this turn. {reason}"
                        ))
                    } else {
                        reason
                    };
                    let request = ApprovalRequest::new(
                        ApprovalSubject::new(
                            claim.session_id().as_str(),
                            claim.turn_id().as_str(),
                            effect_id.as_str(),
                        )
                        .map_err(|error| failed("approval.invalid_subject", error.to_string()))?,
                        format!("{}:{}", claim.turn_id().as_str(), effect_id.as_str()),
                        format!("run tool {name}"),
                        reason,
                        Some(tool_approval_review(
                            claim,
                            &arguments,
                            digest,
                            limits,
                            execution_mode,
                            within_ceiling
                                && composition.domains().contains(
                                    rsi_agent_session_protocol::SessionPermission::DOMAIN,
                                ),
                            execution_review,
                        )),
                    )
                    .map_err(|error| failed("approval.failed", error.to_string()))?;
                    self.request_tool_approval(claim, request, gate.as_mut(), &token, stop)
                        .await?
                }
            };
            if approval.is_none() {
                gate = Some(ToolGate::Decided(ToolDecision::Denied {
                    reason: "Application withdrew its native Tool invocation during approval"
                        .into(),
                    additional_contexts: Vec::new(),
                }));
            }
        }
        let denied = approval
            .as_ref()
            .is_some_and(|outcome| outcome.decision == ApprovalDecision::Deny);
        let decision = match gate {
            Some(ToolGate::Ask { pending, .. }) => {
                let decision = policy_stage(pending.answer(!denied, &token)).await;
                // A user's refusal remains conclusive if the application loses its answer.
                if denied {
                    decision.ok()
                } else {
                    Some(decision?)
                }
            }
            Some(ToolGate::Decided(decision)) => Some(decision),
            None => None,
        };
        let (rejection, additional_contexts) = match (approval, decision) {
            (Some(outcome), decision) if outcome.decision == ApprovalDecision::Deny => {
                let messages = match decision {
                    Some(ToolDecision::Denied {
                        additional_contexts,
                        ..
                    }) => additional_contexts,
                    _ => Vec::new(),
                };
                (
                    rsi_agent_session_protocol::ToolRejection::ApprovalDenied { outcome },
                    messages,
                )
            }
            (
                _,
                Some(ToolDecision::Denied {
                    reason,
                    additional_contexts,
                }),
            ) => (
                rsi_agent_session_protocol::ToolRejection::PolicyDenied {
                    contribution_id: rsi_agent_session_protocol::ContributionId::new(
                        "rsi.application.tool-policy",
                    )
                    .map_err(fatal)?,
                    reason: bounded(&reason),
                },
                additional_contexts,
            ),
            (
                _,
                Some(
                    ToolDecision::Proceed {
                        verified_request_sha256: Some(request_sha256),
                    }
                    | ToolDecision::ReadyWithVerifiedDigest { request_sha256, .. },
                ),
            ) if request_sha256 != identity.request_sha256() => (
                rsi_agent_session_protocol::ToolRejection::PolicyDenied {
                    contribution_id: rsi_agent_session_protocol::ContributionId::new(
                        "rsi.application.tool-policy",
                    )
                    .map_err(fatal)?,
                    reason: "Tool request digest changed after approval review".into(),
                },
                Vec::new(),
            ),
            (
                approval,
                Some(ToolDecision::ShortCircuit {
                    contribution_id,
                    result,
                    cold_receipt,
                }),
            ) => {
                if let Some((native_id, native_result)) = native_short_circuit {
                    let identity = identity
                        .with_short_circuit(native_id.as_str())
                        .map_err(|error| tool_failure(&error))?;
                    return Ok(ToolPreparation::ShortCircuit(ShortCircuitToolEffect {
                        origin: origin.clone(),
                        program_role,
                        effect_id,
                        identity,
                        name,
                        arguments,
                        approval,
                        parallel_safe: scheduling == ToolScheduling::ParallelSafe,
                        result: native_result,
                        cold_receipt: None,
                    }));
                }
                result.validate().map_err(|error| tool_failure(&error))?;
                let deciding_id = rsi_agent_session_protocol::ContributionId::new(contribution_id)
                    .map_err(|error| failed("tool.policy_invalid", bounded(&error.to_string())))?;
                let identity = identity
                    .with_short_circuit(deciding_id.as_str())
                    .map_err(|error| tool_failure(&error))?;
                return Ok(ToolPreparation::ShortCircuit(ShortCircuitToolEffect {
                    origin: origin.clone(),
                    program_role,
                    effect_id,
                    identity,
                    name,
                    arguments,
                    approval,
                    parallel_safe: scheduling == ToolScheduling::ParallelSafe,
                    result,
                    cold_receipt,
                }));
            }
            (approval, decision) => {
                if let Some((native_id, native_result)) = native_short_circuit {
                    let identity = identity
                        .with_short_circuit(native_id.as_str())
                        .map_err(|error| tool_failure(&error))?;
                    return Ok(ToolPreparation::ShortCircuit(ShortCircuitToolEffect {
                        origin: origin.clone(),
                        program_role,
                        effect_id,
                        identity,
                        name,
                        arguments,
                        approval,
                        parallel_safe: scheduling == ToolScheduling::ParallelSafe,
                        result: native_result,
                        cold_receipt: None,
                    }));
                }
                if let Some(mut plan) = plan {
                    match decision {
                        Some(
                            ToolDecision::Ready(continuation)
                            | ToolDecision::ReadyWithVerifiedDigest { continuation, .. },
                        ) => {
                            *plan.continuation = Some(continuation);
                        }
                        Some(ToolDecision::Proceed { .. }) | None => {}
                        Some(ToolDecision::Denied { .. } | ToolDecision::ShortCircuit { .. }) => {
                            unreachable!("handled in earlier arms")
                        }
                    }
                    composition.wrap_tool_execution(&mut plan);
                } else if matches!(
                    decision,
                    Some(ToolDecision::Ready(_) | ToolDecision::ReadyWithVerifiedDigest { .. })
                ) {
                    return Err(failed(
                        "tool.middleware_unsupported",
                        "application tool does not expose a native continuation for AroundTool",
                    ));
                }
                let exempt = classify
                    && match prepared.prepared_effect() {
                        rsi_tools_protocol::ToolPreparedEffect::ReadOnly => true,
                        rsi_tools_protocol::ToolPreparedEffect::LocalWorkspaceMutation {
                            targets,
                        } => !targets.is_empty(),
                        rsi_tools_protocol::ToolPreparedEffect::RequiresReview => false,
                    };
                return Ok(ToolPreparation::Ready(PendingToolEffect {
                    exempt,
                    origin: origin.clone(),
                    program_role,
                    effect_id,
                    identity,
                    name,
                    arguments,
                    approval,
                    parallel_safe: scheduling == ToolScheduling::ParallelSafe,
                    prepared,
                }));
            }
        };
        Ok(ToolPreparation::Rejected(Box::new(
            SessionFactBody::ToolRejected {
                additional_contexts: if matches!(
                    origin,
                    rsi_agent_session_protocol::ToolOrigin::Model { .. }
                ) {
                    additional_contexts
                } else {
                    Vec::new()
                },
                origin: origin.clone(),
                program_role,
                turn_id: claim.turn_id().clone(),
                effect_id,
                identity,
                name,
                arguments,
                rejection,
            },
        )))
    }

    pub(super) async fn publish_tool_start(
        &self,
        claim: &TurnClaim,
        composition: &AgentCompositionPin,
        fold: &mut ModelContextState,
        pending: PendingToolEffect,
    ) -> std::result::Result<PreparedToolEffect, DriveFailure> {
        let PendingToolEffect {
            origin,
            program_role,
            effect_id,
            identity,
            name,
            arguments,
            approval,
            parallel_safe,
            prepared,
            ..
        } = pending;
        let intent = self
            .publish_durable(
                claim,
                fold,
                vec![
                    SessionFactBody::ToolIntent {
                        origin,
                        program_role,
                        turn_id: claim.turn_id().clone(),
                        effect_id: effect_id.clone(),
                        identity: identity.clone(),
                        name,
                        arguments,
                        approval,
                        parallel_safe,
                    },
                    SessionFactBody::ToolStarted {
                        turn_id: claim.turn_id().clone(),
                        effect_id: effect_id.clone(),
                        identity: identity.clone(),
                    },
                ],
            )
            .await?;

        self.track_tools(claim, composition, [&identity]);
        Ok(PreparedToolEffect {
            intent: intent
                .into_facts()
                .into_iter()
                .next()
                .expect("one Tool intent"),
            effect_id,
            identity,
            prepared,
        })
    }

    pub(super) async fn publish_parallel_tool_starts(
        &self,
        claim: &TurnClaim,
        composition: &AgentCompositionPin,
        fold: &mut ModelContextState,
        pending: Vec<(usize, PendingToolEffect)>,
    ) -> std::result::Result<Vec<(usize, PreparedToolEffect)>, DriveFailure> {
        let mut markers = Vec::with_capacity(pending.len() * 2);
        let mut prepared = Vec::with_capacity(pending.len());
        for (index, effect) in pending {
            let PendingToolEffect {
                origin,
                program_role,
                effect_id,
                identity,
                name,
                arguments,
                approval,
                parallel_safe,
                prepared: prepared_call,
                ..
            } = effect;
            markers.push(SessionFactBody::ToolIntent {
                origin,
                program_role,
                turn_id: claim.turn_id().clone(),
                effect_id: effect_id.clone(),
                identity: identity.clone(),
                name,
                arguments,
                approval,
                parallel_safe,
            });
            prepared.push((index, effect_id, identity, prepared_call));
        }

        markers.extend(prepared.iter().map(|(_, effect_id, identity, _)| {
            SessionFactBody::ToolStarted {
                turn_id: claim.turn_id().clone(),
                effect_id: effect_id.clone(),
                identity: identity.clone(),
            }
        }));
        let markers = self.publish_durable(claim, fold, markers).await?;

        let prepared: Vec<_> = prepared
            .into_iter()
            .zip(markers.into_facts())
            .map(|((index, effect_id, identity, prepared), intent)| {
                (
                    index,
                    PreparedToolEffect {
                        intent,
                        effect_id,
                        identity,
                        prepared,
                    },
                )
            })
            .collect();
        self.track_tools(
            claim,
            composition,
            prepared.iter().map(|(_, effect)| &effect.identity),
        );
        Ok(prepared)
    }

    pub(super) async fn execute_short_circuit_tool(
        &self,
        claim: &TurnClaim,
        composition: &AgentCompositionPin,
        fold: &mut ModelContextState,
        short: ShortCircuitToolEffect,
    ) -> std::result::Result<SettledToolCall, DriveFailure> {
        let ShortCircuitToolEffect {
            origin,
            program_role,
            effect_id,
            identity,
            name,
            arguments,
            approval,
            parallel_safe,
            result,
            cold_receipt,
        } = short;
        if let Some(sink) = cold_receipt.as_ref() {
            policy_stage(sink.record(
                claim.session_id().as_str(),
                effect_id.as_str(),
                &identity,
                &result,
            ))
            .await?;
        }
        let published = self
            .publish_durable(
                claim,
                fold,
                vec![
                    SessionFactBody::ToolIntent {
                        origin,
                        program_role,
                        turn_id: claim.turn_id().clone(),
                        effect_id: effect_id.clone(),
                        identity: identity.clone(),
                        name,
                        arguments,
                        approval,
                        parallel_safe,
                    },
                    SessionFactBody::ToolStarted {
                        turn_id: claim.turn_id().clone(),
                        effect_id: effect_id.clone(),
                        identity,
                    },
                ],
            )
            .await?;
        let intent = published
            .into_facts()
            .into_iter()
            .next()
            .expect("one short-circuit Tool intent");
        let fact = self
            .publish_tool_result_with_mode(claim, composition, fold, intent, result, false)
            .await?;
        if let Some(sink) = cold_receipt {
            sink.release(claim.session_id().as_str(), effect_id.as_str())
                .await;
        }
        Ok(fact)
    }

    pub(super) async fn publish_tool_rejection(
        &self,
        claim: &TurnClaim,
        fold: &mut ModelContextState,
        body: SessionFactBody,
    ) -> std::result::Result<SettledToolCall, DriveFailure> {
        let receipt = self.publish_durable(claim, fold, vec![body]).await?;
        Ok(SettledToolCall::Rejected(
            receipt
                .into_facts()
                .into_iter()
                .next()
                .expect("one Tool rejection"),
        ))
    }

    pub(super) async fn publish_tool_result(
        &self,
        claim: &TurnClaim,
        composition: &AgentCompositionPin,
        fold: &mut ModelContextState,
        intent: Arc<SessionFact>,
        result: ToolResult,
    ) -> std::result::Result<SettledToolCall, DriveFailure> {
        self.publish_tool_result_with_mode(claim, composition, fold, intent, result, true)
            .await
    }

    #[allow(clippy::too_many_lines)] // Publication, exact receipt verification and notification must share one result owner.
    async fn publish_tool_result_with_mode(
        &self,
        claim: &TurnClaim,
        composition: &AgentCompositionPin,
        fold: &mut ModelContextState,
        intent: Arc<SessionFact>,
        result: ToolResult,
        commit_runtime: bool,
    ) -> std::result::Result<SettledToolCall, DriveFailure> {
        let SessionFactBody::ToolIntent {
            effect_id,
            identity,
            ..
        } = intent.body()
        else {
            return Err(fatal("settlement lacks a ToolIntent"));
        };
        let mut settlement = self
            .tool_settlement_proposals(claim, composition, &intent, &result)
            .await?;
        if settlement.conclusion.is_some() {
            self.close_region(claim).await;
        }
        let body = SessionFactBody::ToolResult {
            turn_id: claim.turn_id().clone(),
            effect_id: effect_id.clone(),
            identity: identity.clone(),
            result,
            conclusion: settlement.conclusion,
        };
        let mut committed_domains = None;
        let returned = if settlement.domains.is_empty() {
            let facts = self.publish_durable(claim, fold, vec![body]).await?;

            facts
                .into_facts()
                .into_iter()
                .next()
                .expect("one Tool result")
        } else {
            let request_id = effect_id.clone().into();
            let receipt = self
                .turns
                .commit_domains(
                    claim,
                    rsi_agent_turn_protocol::DomainMutation {
                        guards: vec![],
                        require_uncancelled_turn: settlement.require_uncancelled_turn,
                        request_id,
                        proposals: settlement.domains,
                        facts: vec![body],
                    },
                )
                .await;
            let publication = match receipt {
                Ok(publication) => publication,
                Err(error) => {
                    // These errors are issued before a domain candidate can be installed.
                    // Other failures require canonical reconciliation, even when the same
                    // error name can also originate before publication.
                    if matches!(
                        error,
                        TurnError::DomainRevisionConflict { .. } | TurnError::Capacity
                    ) {
                        super::tool_settlement::notify_publications(
                            &mut settlement.publications,
                            None,
                        )
                        .await?;
                    }
                    return Err(crate::execution_support::turn_failure(error));
                }
            };
            self.ingest_publication(claim, fold, &publication.facts)
                .await?;
            committed_domains = Some(publication.receipt);
            publication
                .facts
                .into_iter()
                .next()
                .expect("one Tool result")
        };
        let evidence = rsi_agent_composition_protocol::PublicationReceipt {
            session_id: claim.session_id(),
            facts: std::slice::from_ref(&returned),
            domain_commit: committed_domains
                .as_ref()
                .map(|receipt| (receipt.control_seq(), receipt.commit())),
        };
        super::tool_settlement::notify_publications(&mut settlement.publications, Some(&evidence))
            .await?;
        if commit_runtime {
            composition
                .tools()
                .commit(identity)
                .map_err(|error| tool_failure(&error))?;
            self.clear_tracked_tool(claim, identity);
        }
        if matches!(
            returned.body(),
            SessionFactBody::ToolResult {
                conclusion: Some(_),
                ..
            }
        ) {
            return Err(DriveFailure::Turn(TurnOutcome::Completed));
        }
        Ok(SettledToolCall::Returned {
            intent,
            result: returned,
        })
    }

    fn track_tools<'a>(
        &self,
        claim: &TurnClaim,
        composition: &AgentCompositionPin,
        identities: impl IntoIterator<Item = &'a ToolResultIdentity>,
    ) {
        let mut running = self
            .controlled_work
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let turn = running
            .get_mut(&(claim.session_id().clone(), claim.turn_id().clone()))
            .expect("the driver owns the running Turn until all starts have returned");
        for identity in identities {
            turn.tools
                .entry(identity.clone())
                .or_insert_with(|| TrackedTool {
                    composition: composition.clone(),
                    settlement: turn.work.guard(),
                });
        }
    }

    pub(super) fn clear_tracked_tool(&self, claim: &TurnClaim, identity: &ToolResultIdentity) {
        let tracked = self
            .controlled_work
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&(claim.session_id().clone(), claim.turn_id().clone()))
            .and_then(|turn| turn.tools.remove(identity));
        if let Some(tracked) = tracked {
            tracked.settlement.confirm();
        }
    }

    fn retire_tracked_tools(
        &self,
        claim: &TurnClaim,
        composition: &AgentCompositionPin,
        settled: Option<&ToolResultIdentity>,
        stop: &CancellationToken,
    ) {
        let mut tracked = self
            .controlled_work
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&(claim.session_id().clone(), claim.turn_id().clone()))
            .map(|turn| std::mem::take(&mut turn.tools))
            .unwrap_or_default();
        if let Some(identity) = settled {
            let tool = tracked.remove(identity);
            let owner = tool
                .as_ref()
                .map_or(composition, |entry| &entry.composition);
            let _ignored = owner.tools().commit(identity);
            if let Some(tool) = tool {
                tool.settlement.confirm();
            }
        }
        for (identity, tracked) in tracked {
            let composition = tracked.composition;
            let settlement_guard = tracked.settlement;
            let tools = composition.tools();
            let stop = stop.clone();
            let wait = self.config.retained_tool_wait();
            let task = tokio::spawn(async move {
                let _composition = composition;
                let settlement = tools.wait(&identity, stop.clone());
                tokio::pin!(settlement);
                let retained = tokio::select! {
                    biased;
                    () = stop.cancelled() => None,
                    () = tokio::time::sleep(wait) => None,
                    retained = &mut settlement => Some(retained),
                };
                if matches!(
                    retained,
                    Some(Ok(
                        RetainedToolResult::Returned(_) | RetainedToolResult::Failed(_)
                    ))
                ) {
                    let _ignored = tools.commit(&identity);
                    settlement_guard.confirm();
                }
            });
            self.retirement_tasks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(task);
        }
    }

    pub(super) fn reap_retirement_tasks(&self) {
        self.retirement_tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|task| !task.is_finished());
    }

    pub(super) async fn abort_retirement_tasks(&self) {
        let tasks = std::mem::take(
            &mut *self
                .retirement_tasks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for task in &tasks {
            task.abort();
        }
        for task in tasks {
            let _ignored = task.await;
        }
        self.observations.close().await;
    }

    #[allow(clippy::too_many_arguments)] // Start binds one prepared effect to its durable identity and exact turn-scoped authorities.
    pub(super) async fn start_tool_raw(
        &self,
        effect_id: &EffectId,
        prepared: Box<dyn PreparedToolCall>,
        identity: &ToolResultIdentity,
        composition: &AgentCompositionPin,
        claim: &TurnClaim,
        job_scope: Option<&JobScopeAuthority>,
        scheduling: ToolScheduling,
        sandbox_mode: SandboxMode,
        cancellation: &CancellationToken,
        stop: &CancellationToken,
        program: Option<tokio::sync::mpsc::UnboundedSender<super::program::Request>>,
    ) -> std::result::Result<ToolResult, DriveFailure> {
        let execution_cancel = cancellation.child_token();
        let _cancel_on_drop = execution_cancel.clone().drop_guard();
        let cwd = std::path::PathBuf::from(claim.working_coordinates().path());
        let mut extensions = crate::execution_support::tool_start_extensions(
            self.turns.as_ref(),
            claim,
            effect_id,
            self.config.optional_tool_evidence_bytes,
        )
        .map_err(fatal)?;
        if scheduling == ToolScheduling::ExclusiveFinal
            && let Ok(parking) = EXECUTOR_LANE_PARKING.try_with(Clone::clone)
        {
            extensions = extensions
                .with(Arc::new(parking))
                .map_err(|error| fatal(error.to_string()))?;
        }
        if let Some(program) = program {
            let caller = extensions
                .get::<rsi_agent_turn_protocol::AgentCallerAuthority>()
                .expect("exact Tool caller");
            let program =
                super::program::selected_dispatch(composition, caller.source_tools(), program);
            extensions = extensions.with(Arc::new(program)).map_err(fatal)?;
        }
        let started = prepared.start(ToolStart {
            cancellation: execution_cancel,
            policy: ToolExecutionPolicy {
                mode: sandbox_mode,
                cwd: cwd.clone(),
                workspace: cwd,
            },
            sandbox: Arc::clone(&self.sandbox),
            job_scope: job_scope.cloned(),
            extensions,
        });
        tokio::pin!(started);
        let result = self
            .wait_tool_settlement(started.as_mut(), cancellation, stop)
            .await?;
        if stop.is_cancelled() {
            return Err(DriveFailure::Stopped);
        }
        match result {
            Ok(result) => Ok(result),
            Err(error) => {
                let failure = tool_failure(&error);
                if matches!(
                    composition.tools().query(identity),
                    Ok(RetainedToolResult::Failed(_))
                ) {
                    let DriveFailure::Turn(outcome) = failure else {
                        return Err(failure);
                    };
                    return Err(DriveFailure::SettledTool {
                        outcome,
                        identity: identity.clone(),
                    });
                }
                Err(failure)
            }
        }
    }

    async fn request_tool_approval(
        &self,
        claim: &TurnClaim,
        request: ApprovalRequest,
        gate: Option<&mut ToolGate>,
        token: &CancellationToken,
        stop: &CancellationToken,
    ) -> std::result::Result<Option<rsi_approval_protocol::ApprovalOutcome>, DriveFailure> {
        let parking = EXECUTOR_LANE_PARKING
            .try_with(Clone::clone)
            .map_err(|error| fatal(error.to_string()))?;
        let waiting = self
            .turns
            .park_human_wait(claim, parking)
            .await
            .map_err(execution_support::turn_failure)?;
        let ask_stop = token.child_token();
        let ask = self.approval.ask(request, ask_stop.clone());
        tokio::pin!(ask);
        let outcome = tokio::select! {
            biased;
            () = async {
                match gate {
                    Some(ToolGate::Ask { pending, .. }) => pending.withdrawn().await,
                    Some(ToolGate::Decided(
                        ToolDecision::Ready(call)
                        | ToolDecision::ReadyWithVerifiedDigest {
                            continuation: call,
                            ..
                        },
                    )) => call.withdrawn().await,
                    _ => std::future::pending().await,
                }
            } => { ask_stop.cancel(); let _ = ask.await; None },
            outcome = &mut ask => Some(outcome),
        };
        let resumed = waiting.resume(token.clone()).await;
        if stop.is_cancelled() {
            return Err(DriveFailure::Stopped);
        }
        resumed.map_err(execution_support::turn_failure)?;
        match outcome.transpose() {
            Ok(outcome) => Ok(outcome),
            Err(ApprovalError::Cancelled) if token.is_cancelled() => {
                Err(DriveFailure::Turn(TurnOutcome::Cancelled))
            }
            Err(error) => Err(failed("approval.failed", error.to_string())),
        }
    }

    pub(super) async fn recover_tool(
        &self,
        claim: &TurnClaim,
        composition: &AgentCompositionPin,
        fold: &mut ModelContextState,
        intent: Arc<SessionFact>,
        stop: &CancellationToken,
    ) -> std::result::Result<bool, DriveFailure> {
        let SessionFactBody::ToolIntent {
            identity, origin, ..
        } = intent.body()
        else {
            return Err(fatal("retained settlement lacks a ToolIntent"));
        };
        observation::first_tool(stop).await;
        let model_call = matches!(origin, rsi_agent_session_protocol::ToolOrigin::Model { .. });
        let tools = composition.tools();
        self.track_tools(claim, composition, [identity]);
        let cancellation = self.turns.cancellation(claim).map_err(fatal)?;
        let retained = {
            let waiting = tools.wait(identity, stop.clone());
            tokio::pin!(waiting);
            self.wait_tool_settlement(waiting.as_mut(), &cancellation, stop)
                .await?
        };
        if stop.is_cancelled() {
            return Err(DriveFailure::Stopped);
        }
        match retained.map_err(|error| tool_failure(&error))? {
            RetainedToolResult::Returned(result) => {
                let followup_waived = model_call && result.concludes_turn;
                self.publish_tool_result(claim, composition, fold, intent, result)
                    .await?;
                Ok(followup_waived)
            }
            RetainedToolResult::Failed(failure) => {
                let outcome = match failure.kind {
                    RetainedToolFailureKind::OutcomeUnknown => TurnOutcome::Interrupted {
                        effect: Some(EffectKind::Tool),
                        reason: bounded(&failure.summary),
                    },
                    RetainedToolFailureKind::Cancelled => {
                        if self
                            .turns
                            .cancellation(claim)
                            .map_err(fatal)?
                            .is_cancelled()
                        {
                            TurnOutcome::Cancelled
                        } else {
                            TurnOutcome::Interrupted {
                                    effect: Some(EffectKind::Tool),
                                    reason: "retained Tool call was cancelled by an executor generation change".into(),
                                }
                        }
                    }
                    RetainedToolFailureKind::Timeout | RetainedToolFailureKind::Execution => {
                        TurnOutcome::Failed {
                            code: "tool.execution".into(),
                            message: bounded(&failure.summary),
                        }
                    }
                };
                Err(DriveFailure::SettledTool {
                    outcome,
                    identity: identity.clone(),
                })
            }
            RetainedToolResult::Absent => Err(DriveFailure::Turn(TurnOutcome::Interrupted {
                effect: Some(EffectKind::Tool),
                reason: "exact retained Tool result is absent from its owner generation".into(),
            })),
            RetainedToolResult::Pending => Err(fatal(
                "Tool Runtime wait returned before the retained invocation settled",
            )),
        }
    }

    pub(super) async fn finish(
        &self,
        claim: &TurnClaim,
        job_scope: Option<&JobScopeAuthority>,
        outcome: TurnOutcome,
    ) -> std::result::Result<Arc<SessionFact>, DriveFailure> {
        self.close_region(claim).await;
        let outcome = self.resolve_outcome(claim, job_scope, outcome).await;
        publish_terminal(self.turns.as_ref(), &self.config, claim, outcome).await
    }

    pub(super) async fn resolve_outcome(
        &self,
        claim: &TurnClaim,
        job_scope: Option<&JobScopeAuthority>,
        outcome: TurnOutcome,
    ) -> TurnOutcome {
        let context = TurnFinalizationContext {
            session_id: claim.session_id().clone(),
            turn_id: claim.turn_id().clone(),
            job_scope: job_scope.cloned(),
        };
        let finalized = tokio::time::timeout(
            self.config.finalization_wait(),
            self.finalization.finalize(&context),
        )
        .await;
        if let Some(running) = self
            .controlled_work
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&(claim.session_id().clone(), claim.turn_id().clone()))
        {
            running.work.finalized(matches!(&finalized, Ok(Ok(_))));
        }
        match finalized {
            Ok(Ok(report)) => match report.completion_blocker() {
                Some(blocker) => {
                    apply_finalization_failure(outcome, blocker.code(), blocker.message(), false)
                }
                None => outcome,
            },
            Ok(Err(TurnFinalizationError::OutcomeUnknown)) => TurnOutcome::Interrupted {
                effect: Some(EffectKind::Tool),
                reason: "Background effect outcome is unknown; do not replay".into(),
            },
            Ok(Err(TurnFinalizationError::Failed { code, message })) => {
                apply_finalization_failure(outcome, &bounded(&code), &bounded(&message), true)
            }
            Ok(Err(TurnFinalizationError::Invalid(message))) => {
                apply_finalization_failure(outcome, "turn.finalization", &bounded(&message), true)
            }
            Err(_) => apply_finalization_failure(
                outcome,
                "turn.finalization_timeout",
                &format!(
                    "turn finalization exceeded {} ms",
                    self.config.finalization_wait_ms
                ),
                true,
            ),
        }
    }

    pub(super) const fn context_limits(&self) -> ContextLimits {
        ContextLimits {
            max_messages: self.config.max_context_messages,
            max_bytes: self.config.max_context_bytes,
        }
    }

    pub(super) async fn finish_context_error(
        &self,
        claim: &TurnClaim,
        job_scope: Option<&JobScopeAuthority>,
        message: String,
    ) {
        let _ignored = self
            .finish(
                claim,
                job_scope,
                failure_outcome("context.invalid", message),
            )
            .await;
    }

    pub(super) fn request_checkpoint(&self, claim: &TurnClaim, composition: &AgentCompositionPin) {
        self.checkpoints.schedule(CheckpointRequest::new(
            claim.clone(),
            self.context_limits(),
            composition.clone(),
            self.context_budget.clone(),
            self.config.checkpoint_min_facts,
            self.config.checkpoint_min_bytes,
        ));
    }

    pub(super) async fn publish(
        &self,
        claim: &TurnClaim,
        fold: &mut ModelContextState,
        bodies: Vec<SessionFactBody>,
    ) -> std::result::Result<rsi_agent_turn_protocol::PublishedFacts, DriveFailure> {
        let receipt = publish_nonterminal_with_capacity_retry(
            self.turns.as_ref(),
            &self.config,
            claim,
            bodies,
        )
        .await
        .map_err(execution_support::turn_failure)?;
        self.ingest_publication(claim, fold, receipt.facts())
            .await?;
        Ok(receipt)
    }

    pub(super) async fn ingest_publication(
        &self,
        claim: &TurnClaim,
        fold: &mut ModelContextState,
        facts: &[Arc<SessionFact>],
    ) -> std::result::Result<(), DriveFailure> {
        if facts
            .first()
            .is_none_or(|fact| fact.seq() != fold.through_seq() + 1)
        {
            self.sync_fold(claim, fold).await?;
        }
        if let Some(unapplied) = facts
            .iter()
            .position(|fact| fact.seq() > fold.through_seq())
        {
            fold.ingest(ContextPage::Canonical(&facts[unapplied..]))
                .map_err(|error| context_failure("context.incremental", &error))?;
        }
        Ok(())
    }

    pub(super) async fn publish_durable(
        &self,
        claim: &TurnClaim,
        fold: &mut ModelContextState,
        bodies: Vec<SessionFactBody>,
    ) -> std::result::Result<rsi_agent_turn_protocol::PublishedFacts, DriveFailure> {
        let receipt = self.publish(claim, fold, bodies).await?;
        let seq = receipt
            .facts()
            .last()
            .ok_or_else(|| failed("executor.empty_publish", "publication returned no Facts"))?
            .seq();
        self.flush_durable(claim, seq).await?;
        if self.observer.is_some()
            && receipt.facts().iter().any(|fact| {
                matches!(
                    fact.body(),
                    SessionFactBody::ToolStarted { .. } | SessionFactBody::ToolRejected { .. }
                )
            })
        {
            observation::first_tool(&self.stopped).await;
            observation::tool_intents(receipt.facts(), &self.stopped).await;
        }
        Ok(receipt)
    }

    pub(super) async fn flush_durable(
        &self,
        claim: &TurnClaim,
        through_seq: u64,
    ) -> std::result::Result<u64, DriveFailure> {
        crate::execution_support::flush_execution_prefix(
            self.turns.as_ref(),
            &self.config,
            claim,
            through_seq,
        )
        .await
        .map_err(fatal)
    }

    pub(super) async fn sync_fold(
        &self,
        claim: &TurnClaim,
        fold: &mut ModelContextState,
    ) -> std::result::Result<(), DriveFailure> {
        loop {
            let after_seq = fold.through_seq();
            let page = self
                .turns
                .read_facts(
                    claim,
                    after_seq,
                    rsi_agent_session_protocol::MAXIMUM_FACTS_PER_READ,
                )
                .await
                .map_err(fatal)?;
            if page.through_seq == after_seq {
                return Ok(());
            }
            fold.ingest(ContextPage::ClaimVisible {
                facts: &page.facts,
                through_seq: page.through_seq,
            })
            .map_err(|error| context_failure("context.incremental", &error))?;
        }
    }

    async fn refresh_composition(
        &self,
        claim: &TurnClaim,
        composition: &mut AgentCompositionPin,
        fold: &mut ModelContextState,
        advice: &mut Vec<ToolAdvice>,
    ) -> std::result::Result<(), DriveFailure> {
        let candidate = match self.turns.prepare_composition(claim).await {
            Ok(Some(candidate)) => candidate,
            Ok(None) | Err(TurnError::Composition(_) | TurnError::Capacity) => return Ok(()),
            Err(error) => return Err(execution_support::turn_failure(error)),
        };
        let _replay = CompositionReplay::new(self.turns.as_ref(), claim);
        let next = candidate.composition();
        let mut rebuilt = match ModelContextState::open(
            next.context_builder(),
            claim.header().clone(),
            self.context_limits(),
            self.context_budget.clone(),
        ) {
            Ok(fold) => fold,
            Err(rsi_agent_context::ContextError::Capacity) => return Ok(()),
            Err(error) => {
                self.turns
                    .reject_composition(claim, &error.to_string())
                    .map_err(execution_support::turn_failure)?;
                return Ok(());
            }
        };
        let loaded = self.load_claim(claim, &mut rebuilt, None).await;
        if let Err(error) = loaded {
            return match error {
                DriveFailure::Turn(TurnOutcome::Failed { ref code, .. })
                    if code == "context.capacity" =>
                {
                    Ok(())
                }
                DriveFailure::Turn(TurnOutcome::Failed {
                    ref code,
                    ref message,
                }) if code.starts_with("context.") => {
                    self.turns
                        .reject_composition(claim, message)
                        .map_err(execution_support::turn_failure)?;
                    Ok(())
                }
                other => Err(other),
            };
        }
        *composition = match candidate.commit().await {
            Ok(composition) => composition,
            // A concurrent writer changed the captured cut during preparation.
            // Keep the current context and retry at the next settled boundary.
            Err(TurnError::Composition(_)) => return Ok(()),
            Err(error) => return Err(execution_support::turn_failure(error)),
        };
        *fold = rebuilt;
        advice.clear();
        Ok(())
    }

    pub(super) async fn load_claim(
        &self,
        claim: &TurnClaim,
        fold: &mut ModelContextState,
        through: Option<u64>,
    ) -> std::result::Result<ScannedTurn, DriveFailure> {
        let mut state = ScannedTurn::default();
        let mut cursor = 0;
        let mut restored_checkpoint = false;
        if through.is_none()
            && fold.through_seq() > 0
            && fold.through_seq() < claim.accepted_seq()
            && fold.through_seq() <= claim.live_seq()
        {
            cursor = fold.through_seq();
            restored_checkpoint = true;
        }
        // A usable checkpoint has a positive local sequence before this Turn.
        if !restored_checkpoint && claim.accepted_seq() > 1 {
            let checkpoint = match checkpoint::read_checkpoint(
                &self.turns,
                claim.session_id(),
                &self.context_budget,
            )
            .await
            {
                Err(rsi_agent_turn_protocol::TurnError::Capacity) => {
                    return Err(context_failure(
                        "context.restore",
                        &rsi_agent_context::ContextError::Capacity,
                    ));
                }
                result => result.ok().flatten(),
            };
            if let Some(checkpoint) = checkpoint
                && checkpoint.through_seq < claim.accepted_seq()
                && checkpoint.through_seq <= claim.live_seq()
                && checkpoint
                    .restore_into(fold)
                    .map_err(|error| context_failure("context.restore", &error))?
            {
                cursor = checkpoint.through_seq;
                restored_checkpoint = true;
            }
        }
        if !restored_checkpoint {
            self.load_fork_seed(claim, fold).await?;
        }
        loop {
            if through == Some(cursor) {
                return Ok(state);
            }
            let mut page = self
                .turns
                .read_facts(
                    claim,
                    cursor,
                    rsi_agent_session_protocol::MAXIMUM_FACTS_PER_READ,
                )
                .await
                .map_err(execution_support::turn_failure)?;
            if let Some(through) = through {
                page.through_seq = page.through_seq.min(through);
                page.facts
                    .truncate(page.facts.partition_point(|fact| fact.seq() <= through));
            }

            if page.through_seq == cursor {
                return Ok(state);
            }
            cursor = page.through_seq;
            fold.ingest(ContextPage::ClaimVisible {
                facts: &page.facts,
                through_seq: page.through_seq,
            })
            .map_err(|error| context_failure("context.invalid", &error))?;
            if through.is_none() {
                let mut evidence = self
                    .evidence
                    .lock()
                    .map_err(|_| fatal("evidence cache lock poisoned"))?;
                for fact in &page.facts {
                    evidence.observe(claim.session_id(), fact);
                }
                scan_turn(claim, &mut state, &page.facts)
                    .map_err(|message| failed("executor.invalid_history", message))?;
            }
        }
    }

    pub(super) async fn load_fork_seed(
        &self,
        claim: &TurnClaim,
        fold: &mut ModelContextState,
    ) -> std::result::Result<(), DriveFailure> {
        if claim.header().history_origin().is_none() {
            return Ok(());
        }
        let reader = self
            .turns
            .open_fork_history(claim)
            .await
            .map_err(execution_support::turn_failure)?;
        for source in reader.sources() {
            fold.ingest(ContextPage::ForkSource(source))
                .map_err(|error| context_failure("context.invalid_fork", &error))?;
            let origin = source
                .history_origin()
                .ok_or_else(|| failed("context.invalid_fork", "source has no fork interval"))?;
            let mut cursor = origin.resolved_after_seq;
            while cursor < origin.resolved_fact_seq {
                let page = reader
                    .read_facts(
                        source.session_id(),
                        cursor,
                        rsi_agent_session_protocol::MAXIMUM_FACTS_PER_READ,
                    )
                    .await
                    .map_err(execution_support::turn_failure)?
                    .ok_or_else(|| {
                        failed(
                            "context.fork_unsupported",
                            "forked session has no inherited-history reader",
                        )
                    })?;

                if page.through_parent_seq <= cursor {
                    return Err(failed(
                        "context.fork_stalled",
                        "fork history reader made no progress",
                    ));
                }
                fold.ingest(ContextPage::ForkSeed(&page.facts))
                    .map_err(|error| context_failure("context.invalid_fork", &error))?;
                cursor = page.through_parent_seq;
            }
        }
        fold.ingest(ContextPage::FinishSeed)
            .map_err(|error| context_failure("context.invalid_fork", &error))
    }
}

/// Only the two machine-driven policy exchanges share the contribution stage budget.
async fn policy_stage<T>(
    step: impl Future<Output = rsi_tools_protocol::Result<T>>,
) -> std::result::Result<T, DriveFailure> {
    tokio::time::timeout(contributions::STAGE_DEADLINE, step)
        .await
        .map_err(|_| {
            failed(
                "tool.policy_timeout",
                "Application Tool policy deadline elapsed before native start",
            )
        })?
        .map_err(|error| match error {
            ToolError::OutcomeUnknown => failed(
                "tool.policy_unavailable",
                "Application Tool policy disconnected before native start",
            ),
            _ => tool_failure(&error),
        })
}

fn tool_approval_review(
    claim: &TurnClaim,
    arguments: &serde_json::Value,
    digest: &str,
    limits: Option<rsi_tools_protocol::ProcessLimits>,
    execution_mode: SandboxMode,
    remember: bool,
    execution: Option<rsi_execution::ExecutionReview>,
) -> rsi_approval_protocol::ApprovalReview {
    let mut arguments = arguments.clone();
    if let Some(limits) = limits {
        arguments["foreground_wait_ms"] = limits.foreground_wait_ms.into();
        arguments["hard_execution_limit_ms"] = limits.hard_execution_limit_ms.into();
    }
    rsi_approval_protocol::ApprovalReview {
        can_remember: remember
            && (execution.is_some()
                || matches!(
                    claim.working_coordinates().location(),
                    rsi_agent_session_protocol::ExecutionLocation::Local
                )),
        execution,
        arguments,
        cwd: claim.working_coordinates().path().to_owned(),
        sandbox: execution_mode.as_str().to_owned(),
        request_sha256: digest.to_owned(),
    }
}

async fn read_model_attempt(
    prepared: Box<dyn rsi_ai_protocol::PreparedLanguageCall>,
    state: &mut ModelStreamContext<'_>,
) -> std::result::Result<(rsi_agent_session_protocol::ModelAttemptBuilder, bool), DriveFailure> {
    let live = state.live.as_mut();
    let stop = state.stop;
    let cancellation = state.cancellation;
    let provider = CancellationToken::new();
    let _cancel_on_drop = provider.clone().drop_guard();
    let mut stopped = std::pin::pin!(stop.cancelled());
    let mut cancelled = std::pin::pin!(cancellation.cancelled());
    let started = tokio::select! { biased;
        () = &mut stopped => Err(model_cancelled()),
        () = &mut cancelled => Err(model_cancelled()),
        result = prepared.start(provider) => result,
    };
    let mut evidence = rsi_agent_session_protocol::ModelAttemptBuilder::new();
    let mut stream = match started {
        Ok(stream) => stream,
        Err(error) => {
            let capacity = record_event(&mut evidence, live.elapsed_ms(), Err(error))
                .map_err(DriveFailure::Fatal)?;
            live.publish(evidence.prefix()).map_err(fatal)?;
            return Ok((evidence, capacity));
        }
    };

    loop {
        let mut deadline = std::pin::pin!(tokio::time::sleep(Duration::from_millis(50)));
        let published = evidence.assembled_bytes();
        let capacity = loop {
            let mut received = tokio::select! { biased;
                () = &mut cancelled => Err(model_cancelled()),
                () = &mut stopped => Err(model_cancelled()),
                () = &mut deadline, if evidence.assembled_bytes() != published => break false,
                next = stream.next() => next.unwrap_or_else(||
                    Err(model_stream_error("Language stream ended without a terminal event"))),
            };
            if let Ok(LanguageEvent::Finished {
                reason: FinishReason::ToolCalls,
                replay,
            }) = &mut received
            {
                state
                    .origin
                    .capture_tool_replay(state.snapshot, state.profile, replay);
            }
            let delta = matches!(received, Ok(LanguageEvent::ContentDelta { .. }));
            let capacity = record_event(&mut evidence, live.elapsed_ms(), received)
                .map_err(DriveFailure::Fatal)?;
            // An always-ready provider can keep the runtime from driving its timer.
            if !delta
                || evidence.assembled_bytes() - published >= 32 * 1024
                || evidence.terminal().is_some()
                || tokio::time::Instant::now() >= deadline.deadline()
            {
                break capacity;
            }
        };
        live.publish(evidence.prefix()).map_err(fatal)?;
        if evidence.terminal().is_some() {
            return Ok((evidence, capacity));
        }
    }
}

/// Returns true only when the accepted prefix exhausted the evidence capacity.
pub(super) fn record_event(
    evidence: &mut rsi_agent_session_protocol::ModelAttemptBuilder,
    elapsed: u64,
    received: std::result::Result<LanguageEvent, rsi_ai_protocol::AiError>,
) -> std::result::Result<bool, String> {
    let event = received.unwrap_or_else(|error| LanguageEvent::Failed {
        error,
        replay: None,
    });
    let Err(error) = evidence.push(elapsed, event) else {
        return Ok(false);
    };
    let capacity = matches!(
        error,
        rsi_agent_session_protocol::SessionError::TooLarge { .. }
    );
    let error = if capacity {
        rsi_ai_protocol::AiError::new(
            ErrorKind::OutputValidation,
            rsi_ai_protocol::ErrorPhase::Assemble,
            DispatchStatus::Dispatched,
            bounded(&error.to_string()),
        )
        .map_err(|error| bounded(&error.to_string()))?
        .with_provider_code("model_output.capacity")
        .map_err(|error| bounded(&error.to_string()))?
    } else {
        model_stream_error(&error.to_string())
    };
    evidence
        .push(
            elapsed,
            LanguageEvent::Failed {
                error,
                replay: None,
            },
        )
        .map_err(|error| bounded(&error.to_string()))?;
    Ok(capacity)
}

pub(super) fn model_cancelled() -> rsi_ai_protocol::AiError {
    rsi_ai_protocol::AiError::new(
        ErrorKind::Cancelled,
        rsi_ai_protocol::ErrorPhase::Stream,
        DispatchStatus::Dispatched,
        "Model attempt cancelled with its accepted prefix retained",
    )
    .expect("static model cancellation")
}
pub(super) fn model_stream_error(message: &str) -> rsi_ai_protocol::AiError {
    rsi_ai_protocol::AiError::new(
        ErrorKind::Protocol,
        rsi_ai_protocol::ErrorPhase::Stream,
        DispatchStatus::Dispatched,
        bounded(message),
    )
    .expect("bounded model error")
}

// Transient observation ends even when the outer cancellation select drops replay.
struct CompositionReplay<'a> {
    turns: &'a dyn rsi_agent_turn_protocol::TurnExecution,
    claim: &'a TurnClaim,
}
impl<'a> CompositionReplay<'a> {
    fn new(turns: &'a dyn rsi_agent_turn_protocol::TurnExecution, claim: &'a TurnClaim) -> Self {
        let _ = turns.set_composition_rebuilding(claim, true);
        Self { turns, claim }
    }
}
impl Drop for CompositionReplay<'_> {
    fn drop(&mut self) {
        let _ = self.turns.set_composition_rebuilding(self.claim, false);
    }
}
