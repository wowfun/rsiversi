use super::*;
use rsi_agent_session_protocol::{ToolOrigin, step_tool_index};
use rsi_tools_protocol::ToolProgramRole;

pub(super) fn apply_recovered_fact(
    turns: &mut BTreeMap<TurnId, TurnControl>,
    order: &mut Vec<TurnId>,
    header: &SessionHeader,
    fact: &SessionFact,
) -> Result<()> {
    match fact.body() {
        SessionFactBody::TurnAccepted { turn_id, .. }
        | SessionFactBody::MessageTurnAccepted { turn_id, .. }
        | SessionFactBody::ImageRequested { turn_id, .. } => {
            if rsi_counters::observe!(Budgets, turns.len() >= MAXIMUM_LIVE_TURNS) {
                return Err(KernelError::Invariant(
                    "durable session exceeds the live turn bound".into(),
                ));
            }
            let control = TurnControl::accepted(header, fact);
            if turns.insert(turn_id.clone(), control).is_some() {
                return Err(KernelError::Invariant(
                    "durable turn was accepted more than once".into(),
                ));
            }
            order.push(turn_id.clone());
        }
        SessionFactBody::CancelRequested { turn_id, .. } => {
            let turn = turns
                .get_mut(turn_id)
                .ok_or_else(|| KernelError::Invariant("cancel references unknown turn".into()))?;
            if turn.terminal_seq.is_some() || turn.cancel_requested {
                return Err(KernelError::Invariant(
                    "durable cancellation is duplicate or follows terminal".into(),
                ));
            }
            turn.cancel_requested = true;
            turn.cancellation().cancel();
        }
        SessionFactBody::TurnTerminal { turn_id, .. } => {
            let turn = turns
                .get_mut(turn_id)
                .ok_or_else(|| KernelError::Invariant("terminal references unknown turn".into()))?;
            apply_executor_body(turn, fact.body(), fact.seq())
                .map_err(|error| KernelError::Invariant(error.to_string()))?;
            turns.remove(turn_id);
            order.retain(|candidate| candidate != turn_id);
        }
        body => {
            let Some(turn_id) = body.turn_id() else {
                return Ok(());
            };
            let turn = turns.get_mut(turn_id).ok_or_else(|| {
                KernelError::Invariant("durable Fact references unknown turn".into())
            })?;
            super::execution::validate_tool_admission(header, turn, body, None)
                .map_err(|error| KernelError::Invariant(error.to_string()))?;
            super::structured::validate_conclusion(header, turn, body)
                .map_err(|error| KernelError::Invariant(error.to_string()))?;
            apply_executor_body(turn, body, fact.seq())
                .map_err(|error| KernelError::Invariant(error.to_string()))?;
            if let SessionFactBody::ToolResult {
                conclusion: Some(conclusion),
                ..
            } = body
            {
                turn.conclusion = Some((fact.seq(), conclusion.clone()));
            }
        }
    }
    Ok(())
}

pub(super) fn apply_executor_body(
    turn: &mut TurnControl,
    body: &SessionFactBody,
    seq: u64,
) -> TurnResult<()> {
    if turn.terminal_seq.is_some() {
        return Err(TurnError::Invalid("Fact follows a terminal turn".into()));
    }
    if turn.conclusion.is_some()
        && !matches!(
            body,
            SessionFactBody::StepEnded { .. } | SessionFactBody::TurnTerminal { .. }
        )
    {
        return Err(TurnError::Invalid(
            "business Fact follows an accepted Tool conclusion".into(),
        ));
    }
    match body {
        SessionFactBody::InputMessageClaimed {
            step_id, source, ..
        } => {
            let human = matches!(
                source,
                rsi_agent_session_protocol::InputMessageSource::Human { .. }
            );
            apply_claimed_input(turn, step_id, seq, human)?;
        }
        SessionFactBody::ImportedExchange { .. } | SessionFactBody::ManualCompaction { .. } => {
            return Err(TurnError::Invalid(
                "standalone history cannot be published by a turn".into(),
            ));
        }
        SessionFactBody::ModelIntent { .. } => {
            apply_model_body(turn, body, seq)?;
            turn.first_model_intent_seq.get_or_insert(seq);
        }
        SessionFactBody::ModelStarted { .. }
        | SessionFactBody::ModelAttemptSettled { .. }
        | SessionFactBody::ContextCompactionInstalled { .. } => apply_model_body(turn, body, seq)?,
        SessionFactBody::ImageIntent { .. }
        | SessionFactBody::ImageStarted { .. }
        | SessionFactBody::ImageOutput { .. } => apply_image_body(turn, body)?,
        SessionFactBody::ToolIntent { .. }
        | SessionFactBody::ToolRejected { .. }
        | SessionFactBody::ToolCallsSuperseded { .. }
        | SessionFactBody::ToolStarted { .. }
        | SessionFactBody::ToolResult { .. } => apply_tool_body(turn, body)?,
        SessionFactBody::PluginContextCompacted { .. } => {
            if turn
                .region
                .as_ref()
                .is_some_and(|region| !matches!(region.stage, RegionStage::Settled(_)))
                || has_summary_model(turn)
            {
                return Err(TurnError::Invalid("a compaction is already active".into()));
            }
        }
        SessionFactBody::StepStarted { .. }
        | SessionFactBody::ToolContextsClaimed { .. }
        | SessionFactBody::StepInputsPrepared { .. }
        | SessionFactBody::StepPrepared { .. }
        | SessionFactBody::WorkspaceTouched { .. }
        | SessionFactBody::StepEnded { .. } => apply_step_body(turn, body, seq)?,
        SessionFactBody::TurnTerminal { outcome, .. } => {
            if turn.current_step.is_some() {
                return Err(TurnError::Invalid(
                    "Turn terminal requires its current Step to end first".into(),
                ));
            }
            outcome
                .validate()
                .map_err(|error| TurnError::Invalid(error.to_string()))?;

            turn.terminal_seq = Some(seq);
            turn.effects.clear();
            turn.region = None;
        }
        SessionFactBody::TurnAccepted { .. }
        | SessionFactBody::MessageTurnAccepted { .. }
        | SessionFactBody::ImageRequested { .. }
        | SessionFactBody::CancelRequested { .. } => {
            return Err(TurnError::Invalid(
                "executor cannot publish acceptance or cancellation Facts".into(),
            ));
        }
    }
    Ok(())
}

pub(super) fn apply_claimed_input(
    turn: &mut TurnControl,
    step_id: &rsi_agent_session_protocol::StepId,
    seq: u64,
    human: bool,
) -> TurnResult<()> {
    if turn.terminal_seq.is_some()
        || turn.conclusion.is_some()
        || turn.current_step.as_ref() != Some(step_id)
    {
        return Err(TurnError::Invalid(
            "input claim requires its live open Step".into(),
        ));
    }
    ensure_no_active_effect(turn)?;
    turn.pending_inputs.insert(seq, 1);
    if human {
        turn.latest_human_seq = seq;
    }
    Ok(())
}

fn apply_step_body(turn: &mut TurnControl, body: &SessionFactBody, seq: u64) -> TurnResult<()> {
    match body {
        SessionFactBody::StepStarted { step_id, .. } => {
            turn.selected_tools = None;
            turn.application = None;
            turn.tool_source = None;
            if turn.current_step.replace(step_id.clone()).is_some() {
                return Err(TurnError::Invalid(
                    "Step start follows another open Step".into(),
                ));
            }
        }
        SessionFactBody::ToolContextsClaimed { step_id, .. }
        | SessionFactBody::StepInputsPrepared { step_id, .. }
        | SessionFactBody::StepPrepared { step_id, .. }
        | SessionFactBody::WorkspaceTouched { step_id, .. } => {
            if turn.current_step.as_ref() != Some(step_id) {
                return Err(TurnError::Invalid(
                    "Step-scoped Fact does not match the open Step".into(),
                ));
            }
            if matches!(
                body,
                SessionFactBody::ToolContextsClaimed { .. }
                    | SessionFactBody::StepInputsPrepared { .. }
                    | SessionFactBody::StepPrepared { .. }
            ) {
                ensure_no_active_effect(turn)?;
            }
            match body {
                SessionFactBody::ToolContextsClaimed { messages, .. } => {
                    turn.pending_inputs.insert(
                        seq,
                        u32::try_from(messages.len()).map_err(|_| TurnError::Capacity)?,
                    );
                }
                SessionFactBody::StepInputsPrepared { decision, .. } => {
                    prepare_inputs(turn, decision, seq)?;
                }
                _ => {}
            }
            if let SessionFactBody::StepPrepared {
                names, application, ..
            } = body
            {
                if turn
                    .tool_source
                    .as_ref()
                    .is_some_and(|source| source.pending_source().is_some())
                {
                    return Err(TurnError::Invalid(
                        "Step preparation precedes outstanding Tool call settlement".into(),
                    ));
                }
                turn.selected_tools = Some(Arc::clone(names));
                turn.application = match application {
                    Some(rsi_agent_session_protocol::ApplicationToolView::Ready {
                        tools, ..
                    }) if !tools.is_empty() => Some(Arc::clone(tools)),
                    _ => None,
                };
            }
        }
        SessionFactBody::StepEnded { step_id, .. } => {
            if turn.current_step.as_ref() != Some(step_id) {
                return Err(TurnError::Invalid(
                    "Step end does not match the open Step".into(),
                ));
            }
            turn.current_step = None;
        }
        _ => unreachable!("caller selected a Step Fact"),
    }
    Ok(())
}

fn prepare_inputs(
    turn: &mut TurnControl,
    decision: &rsi_agent_session_protocol::StepInputDecision,
    seq: u64,
) -> TurnResult<()> {
    if turn.input_rejected {
        return Err(TurnError::Invalid(
            "input preparation follows rejection".into(),
        ));
    }
    for claim in decision.claims() {
        if turn
            .pending_inputs
            .get(&claim.fact_seq(seq))
            .is_none_or(|count| claim.ordinal() >= *count)
        {
            return Err(TurnError::Invalid(
                "prepared input is outside the Turn's current claim set".into(),
            ));
        }
    }
    turn.prepared_human_seq = turn.latest_human_seq;
    turn.pending_inputs.clear();
    turn.input_rejected = decision.messages().is_none();
    Ok(())
}

fn has_summary_model(turn: &TurnControl) -> bool {
    turn.effects.values().any(|effect| {
        matches!(
            effect,
            ActiveEffect::Model {
                purpose: rsi_agent_session_protocol::ModelEventPurpose::ContextCompaction,
                ..
            }
        )
    })
}

#[allow(clippy::too_many_lines)]
pub(super) fn apply_model_body(
    turn: &mut TurnControl,
    body: &SessionFactBody,
    seq: u64,
) -> TurnResult<()> {
    match body {
        SessionFactBody::ModelIntent {
            effect_id,
            purpose,
            snapshot,
            ..
        } => {
            if matches!(
                purpose,
                rsi_agent_session_protocol::ModelPurpose::ContextCompaction(_)
            ) && turn
                .region
                .as_ref()
                .is_some_and(|r| !matches!(r.stage, RegionStage::Settled(_)))
            {
                return Err(TurnError::Invalid("a compaction is already active".into()));
            }
            if purpose.is_region() {
                if turn.effects.contains_key(effect_id) || has_summary_model(turn) {
                    return Err(TurnError::Invalid(
                        "region overlaps another summary or reuses an active effect".into(),
                    ));
                }
                turn.region = Some(Arc::new(RegionEffect {
                    id: effect_id.clone(),
                    stage: RegionStage::Prepared,
                }));
                return Ok(());
            }
            ensure_no_active_effect(turn)?;
            turn.unconfirmed_summary = None;
            if matches!(
                purpose,
                rsi_agent_session_protocol::ModelPurpose::Conversation
            ) && (!turn.pending_inputs.is_empty() || turn.input_rejected)
            {
                return Err(TurnError::Invalid(
                    "Conversation requires an entered input preparation".into(),
                ));
            }
            turn.tool_source = if matches!(
                purpose,
                rsi_agent_session_protocol::ModelPurpose::Conversation
            ) {
                Some(Arc::new(tool_origin::ToolSource::new(
                    seq,
                    effect_id.clone(),
                    snapshot,
                    turn.selected_tools.clone(),
                )?))
            } else {
                None
            };
            turn.effects.insert(
                effect_id.clone(),
                ActiveEffect::Model {
                    purpose: purpose.event_purpose(),
                    started: false,
                    started_fence: None,
                },
            );
        }
        SessionFactBody::ModelStarted { effect_id, .. }
            if turn.region.as_ref().is_some_and(|r| r.id == *effect_id) =>
        {
            let region = turn.region.as_mut().expect("matched the region effect");
            if region.stage != RegionStage::Prepared {
                return Err(TurnError::Invalid(
                    "region start requires its prepared effect".into(),
                ));
            }
            Arc::make_mut(region).stage = RegionStage::Started;
        }
        SessionFactBody::ModelStarted { effect_id, .. } => match turn.effects.get_mut(effect_id) {
            Some(ActiveEffect::Model {
                started,
                started_fence,
                ..
            }) if !*started => {
                *started = true;
                *started_fence = Some(Arc::new(AtomicBool::new(true)));
            }
            _ => return Err(TurnError::Invalid("model start has no exact intent".into())),
        },
        SessionFactBody::ModelAttemptSettled {
            effect_id,
            purpose,
            attempt,
            ..
        } => {
            if let Some(region) = &mut turn.region
                && region.id == *effect_id
            {
                if region.stage != RegionStage::Started
                    || *purpose != rsi_agent_session_protocol::ModelEventPurpose::ContextCompaction
                {
                    return Err(TurnError::Invalid(
                        "region settlement requires its started summary effect".into(),
                    ));
                }
                if matches!(
                    attempt.terminal(),
                    rsi_ai_protocol::LanguageEvent::Finished {
                        reason: rsi_ai_protocol::FinishReason::Stop,
                        ..
                    }
                ) {
                    Arc::make_mut(region).stage = RegionStage::Settled(seq);
                } else {
                    turn.region = None;
                }
                return Ok(());
            }
            match turn.effects.get(effect_id) {
                Some(ActiveEffect::Model {
                    started: true,
                    purpose: expected,
                    ..
                }) if expected == purpose => {}
                _ => {
                    return Err(TurnError::Invalid(
                        "model settlement has no exact started attempt".into(),
                    ));
                }
            }
            if matches!(
                attempt.terminal(),
                rsi_ai_protocol::LanguageEvent::Finished {
                    reason: rsi_ai_protocol::FinishReason::ToolCalls,
                    ..
                }
            ) {
                if let Some(source) = &mut turn.tool_source {
                    Arc::make_mut(source).settle(attempt, seq)?;
                }
            } else {
                turn.tool_source = None;
            }
            if *purpose == rsi_agent_session_protocol::ModelEventPurpose::ContextCompaction
                && matches!(
                    attempt.terminal(),
                    rsi_ai_protocol::LanguageEvent::Finished {
                        reason: rsi_ai_protocol::FinishReason::Stop,
                        ..
                    }
                )
            {
                turn.unconfirmed_summary = Some((effect_id.clone(), seq));
            }
            turn.effects.remove(effect_id);
        }
        SessionFactBody::ContextCompactionInstalled {
            effect_id,
            settlement_seq,
            ..
        } => {
            if turn.region.as_ref().is_some_and(|r| {
                r.id == *effect_id && r.stage == RegionStage::Settled(*settlement_seq)
            }) {
                turn.region = None;
                return Ok(());
            }
            if !turn
                .unconfirmed_summary
                .as_ref()
                .is_some_and(|(id, at)| id == effect_id && at == settlement_seq)
            {
                return Err(TurnError::Invalid(
                    "summary installation has no matching settled attempt".into(),
                ));
            }
            turn.unconfirmed_summary = None;
        }
        _ => unreachable!("caller selected a Model Fact"),
    }
    Ok(())
}

pub(super) fn apply_image_body(turn: &mut TurnControl, body: &SessionFactBody) -> TurnResult<()> {
    match body {
        SessionFactBody::ImageIntent { effect_id, .. } => {
            ensure_no_active_effect(turn)?;
            turn.effects.insert(
                effect_id.clone(),
                ActiveEffect::Image {
                    started: false,
                    next_index: 0,
                },
            );
        }
        SessionFactBody::ImageStarted { effect_id, .. } => match turn.effects.get_mut(effect_id) {
            Some(ActiveEffect::Image { started, .. }) if !*started => *started = true,
            _ => return Err(TurnError::Invalid("Image start has no exact intent".into())),
        },
        SessionFactBody::ImageOutput {
            effect_id, index, ..
        } => match turn.effects.get_mut(effect_id) {
            Some(ActiveEffect::Image {
                started: true,
                next_index,
            }) if *index == *next_index => {
                *next_index = next_index
                    .checked_add(1)
                    .ok_or_else(|| TurnError::Invalid("Image output index exhausted".into()))?;
            }
            _ => {
                return Err(TurnError::Invalid(
                    "Image output has no exact start or contiguous index".into(),
                ));
            }
        },
        _ => unreachable!("caller selected an Image Fact"),
    }
    Ok(())
}

#[allow(clippy::too_many_lines)] // Intent admission, rejection, supersession, start and settlement share one source-proof state machine.
pub(super) fn apply_tool_body(turn: &mut TurnControl, body: &SessionFactBody) -> TurnResult<()> {
    match body {
        SessionFactBody::ToolRejected {
            identity,
            name,
            arguments,
            origin,
            program_role,
            ..
        } => match origin {
            ToolOrigin::Model { effect_id } => {
                turn.tool_source
                    .as_mut()
                    .ok_or_else(|| {
                        TurnError::Invalid("ToolRejected has no Conversation source".into())
                    })
                    .map(Arc::make_mut)?
                    .reject(effect_id, identity.call_id(), name, arguments)?;
            }
            ToolOrigin::Program {
                parent_effect_id,
                ordinal,
            } => {
                // A refusal advances the ordinal without opening a Tool effect.
                admit_program_origin(turn, parent_effect_id, *ordinal, *program_role, true)?;
            }
        },
        SessionFactBody::ToolCallsSuperseded {
            source_model_effect_id,
            ..
        } => {
            ensure_no_active_effect(turn)?;
            turn.tool_source
                .as_mut()
                .ok_or_else(|| {
                    TurnError::Invalid("Tool supersession has no Conversation source".into())
                })
                .map(Arc::make_mut)?
                .supersede(source_model_effect_id)?;
        }
        SessionFactBody::ToolIntent {
            effect_id,
            origin,
            program_role,
            identity,
            name,
            arguments,
            parallel_safe,
            ..
        } => {
            let source_tools = match origin {
                ToolOrigin::Model { .. } => turn
                    .tool_source
                    .as_ref()
                    .and_then(|source| source.tools().cloned()),
                ToolOrigin::Program {
                    parent_effect_id, ..
                } => match turn.effects.get(parent_effect_id) {
                    Some(ActiveEffect::Tool { source_tools, .. }) => source_tools.clone(),
                    _ => None,
                },
            };
            if source_tools
                .as_ref()
                .is_some_and(|names| step_tool_index(names, name).is_none())
            {
                return Err(TurnError::Invalid(
                    "Tool is outside its producing Step selection".into(),
                ));
            }
            let source_selection = match origin {
                ToolOrigin::Model { effect_id: source } => {
                    if !turn.effects.is_empty()
                        && (!parallel_safe || !only_parallel_model_tools(turn, source))
                    {
                        return Err(TurnError::Invalid(
                            "overlapping Tool intents require parallel-safe definitions".into(),
                        ));
                    }
                    turn.tool_source
                        .as_mut()
                        .ok_or_else(|| {
                            TurnError::Invalid("ToolIntent has no Conversation source".into())
                        })
                        .map(Arc::make_mut)?
                        .consume(source, identity.call_id(), name, arguments)?
                }
                ToolOrigin::Program {
                    parent_effect_id,
                    ordinal,
                } => admit_program_origin(
                    turn,
                    parent_effect_id,
                    *ordinal,
                    *program_role,
                    *parallel_safe,
                )?,
            };
            if turn
                .effects
                .insert(
                    effect_id.clone(),
                    ActiveEffect::Tool {
                        name: name.clone(),
                        source_selection,
                        source_tools,
                        identity: identity.clone(),
                        started: false,
                        parallel_safe: *parallel_safe,
                        origin: origin.clone(),
                        program_role: *program_role,
                        next_program_ordinal: 1,
                    },
                )
                .is_some()
            {
                return Err(TurnError::Invalid("Tool effect identity was reused".into()));
            }
        }
        SessionFactBody::ToolStarted {
            effect_id,
            identity,
            ..
        } => match turn.effects.get_mut(effect_id) {
            Some(ActiveEffect::Tool {
                identity: current_identity,
                started,
                ..
            }) if current_identity == identity && !*started => {
                *started = true;
            }
            _ => return Err(TurnError::Invalid("Tool start has no exact intent".into())),
        },
        SessionFactBody::ToolResult {
            effect_id,
            identity,
            ..
        } => match turn.effects.get(effect_id) {
            Some(ActiveEffect::Tool {
                identity: current_identity,
                started: true,
                ..
            }) if current_identity == identity => {
                if turn.effects.values().any(|effect| matches!(effect, ActiveEffect::Tool { origin: ToolOrigin::Program { parent_effect_id, .. }, .. } if parent_effect_id == effect_id)) {
                    return Err(TurnError::Invalid("coordinator result precedes nested Tool settlement".into()));
                }
                turn.effects.remove(effect_id);
            }
            _ => return Err(TurnError::Invalid("Tool result has no exact start".into())),
        },
        _ => unreachable!("caller selected a Tool Fact"),
    }
    Ok(())
}

fn admit_program_origin(
    turn: &mut TurnControl,
    parent: &EffectId,
    ordinal: u32,
    role: ToolProgramRole,
    parallel_safe: bool,
) -> TurnResult<Arc<rsi_agent_session_protocol::ModelSelection>> {
    if role != ToolProgramRole::Callable
        || turn.effects.len() > rsi_agent_session_protocol::MAXIMUM_PROGRAM_OUTSTANDING_CALLS
    {
        return Err(TurnError::Invalid(
            "program Tool eligibility or active-call capacity violated".into(),
        ));
    }
    if turn.effects.len() > 1 && (!parallel_safe || !only_parallel_program_tools(turn, parent)) {
        return Err(TurnError::Invalid(
            "program Tool overlap violates its scheduling declaration".into(),
        ));
    }
    let Some(ActiveEffect::Tool {
        started: true,
        program_role: ToolProgramRole::Coordinator,
        origin: ToolOrigin::Model { .. },
        next_program_ordinal,
        source_selection,
        ..
    }) = turn.effects.get_mut(parent)
    else {
        return Err(TurnError::Invalid(
            "program call lacks its exact started coordinator".into(),
        ));
    };
    if ordinal != *next_program_ordinal {
        return Err(TurnError::Invalid(
            "program call ordinal was reused or skipped".into(),
        ));
    }
    *next_program_ordinal = ordinal.checked_add(1).ok_or(TurnError::Capacity)?;
    Ok(Arc::clone(source_selection))
}

pub(super) fn only_parallel_program_tools(turn: &TurnControl, parent: &EffectId) -> bool {
    turn.effects.iter().all(|(id, effect)| {
        id == parent
            || matches!(effect, ActiveEffect::Tool {
            parallel_safe: true,
            origin: ToolOrigin::Program { parent_effect_id, .. },
            ..
        } if parent_effect_id == parent)
    })
}

pub(super) fn only_parallel_model_tools(turn: &TurnControl, source: &EffectId) -> bool {
    turn.effects.values().all(|effect| {
        matches!(
            effect,
            ActiveEffect::Tool {
                parallel_safe: true,
                origin: ToolOrigin::Model { effect_id },
                ..
            } if effect_id == source
        )
    })
}

pub(super) fn ensure_no_active_effect(turn: &TurnControl) -> TurnResult<()> {
    if !turn.effects.is_empty() {
        return Err(TurnError::Invalid("external effect already active".into()));
    }
    Ok(())
}

pub(super) fn clone_turn_control(turn: &TurnControl) -> TurnControl {
    TurnControl {
        pending_inputs: turn.pending_inputs.clone(),
        latest_human_seq: turn.latest_human_seq,
        prepared_human_seq: turn.prepared_human_seq,
        input_rejected: turn.input_rejected,
        execution: None,
        output_contract: turn.output_contract.clone(),
        claim_composition: turn.claim_composition.clone(),
        conclusion: turn.conclusion.clone(),
        review: turn.review.clone(),
        tool_source: turn.tool_source.clone(),
        first_model_intent_seq: turn.first_model_intent_seq,
        unconfirmed_summary: turn.unconfirmed_summary.clone(),
        region: turn.region.clone(),

        accepted_at_ms: turn.accepted_at_ms,
        accepted_seq: turn.accepted_seq,
        activation_id: turn.activation_id.clone(),
        current_step: turn.current_step.clone(),
        selected_tools: turn.selected_tools.clone(),
        application: turn.application.clone(),
        terminal_seq: turn.terminal_seq,
        cancel_requested: turn.cancel_requested,
        resident_cancellation: None,
        claim: None,
        prepared_lane: None,
        effects: turn.effects.clone(),
    }
}

pub(super) fn install_staged_turn(turn: &mut TurnControl, mut staged: TurnControl) {
    for (id, effect) in &turn.effects {
        if let ActiveEffect::Model {
            started_fence: Some(fence),
            ..
        } = effect
        {
            let kept = matches!(
                staged.effects.get(id),
                Some(ActiveEffect::Model {
                    started_fence: Some(next),
                    ..
                }) if Arc::ptr_eq(fence, next)
            );
            if !kept {
                fence.store(false, Ordering::Release);
            }
        }
    }
    // Fact transitions never replace resident owners. The claim can acquire
    // a private reporter or Jobs handles while this batch is being staged.
    staged.review = turn.review.take();
    staged.claim = turn.claim.take();
    staged.claim_composition = turn.claim_composition.take();
    staged.execution = turn.execution.take();
    staged.prepared_lane = turn.prepared_lane.take();
    staged.resident_cancellation = turn.resident_cancellation.take();
    *turn = staged;
}

pub(super) fn canonicalize_terminal(body: SessionFactBody, cancelled: bool) -> SessionFactBody {
    match body {
        SessionFactBody::TurnTerminal { turn_id, .. } if cancelled => {
            SessionFactBody::TurnTerminal {
                turn_id,
                outcome: TurnOutcome::Cancelled,
                result: None,
            }
        }
        SessionFactBody::TurnTerminal {
            turn_id,
            outcome: TurnOutcome::Cancelled,
            ..
        } => SessionFactBody::TurnTerminal {
            turn_id,
            outcome: TurnOutcome::Failed {
                code: "executor.unrequested_cancellation".into(),
                message: "executor proposed cancellation without a durable request".into(),
            },
            result: None,
        },
        other => other,
    }
}

pub(super) fn next_fact(
    inner: &KernelInner,
    session: &SessionRuntime,
    body: SessionFactBody,
) -> Result<Arc<SessionFact>> {
    let seq = session
        .live_seq()?
        .checked_add(1)
        .ok_or_else(|| KernelError::Invariant("Fact sequence exhausted".into()))?;
    SessionFact::new(seq, inner.clock.now_ms().max(1), body)
        .map(Arc::new)
        .map_err(KernelError::Session)
}

pub(super) fn push_pending(
    inner: &KernelInner,
    session: &mut SessionRuntime,
    fact: Arc<SessionFact>,
) -> Result<()> {
    let bytes = fact.encoded_len();
    let projected = session
        .pending_bytes
        .checked_add(bytes)
        .ok_or_else(|| KernelError::Invariant("pending Fact bytes overflowed".into()))?;
    rsi_counters::observe!(Budgets);
    if projected > MAXIMUM_PENDING_FACT_BYTES {
        return Err(KernelError::Capacity(
            "speculative Fact buffer capacity is exhausted".into(),
        ));
    }
    if !reserve_pending(inner, bytes) {
        return Err(KernelError::Capacity(
            "process speculative Fact capacity is exhausted".into(),
        ));
    }
    session.pending_bytes = projected;
    session.pending.push_back(fact);
    Ok(())
}

pub(super) fn publish_live_watermarks(session: &SessionRuntime) {
    let live_seq = session
        .live_seq()
        .expect("validated pending suffix has a representable live sequence");
    session.updates.send_replace(LiveWatermarks {
        live_seq,
        durable_seq: session.durable_seq,
    });
}

pub(super) fn reserve_pending(inner: &KernelInner, amount: usize) -> bool {
    rsi_counters::observe!(Budgets);
    let limit = inner.limits.maximum_process_pending_fact_bytes;
    let previous =
        inner
            .process_pending_bytes
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(amount).filter(|total| *total <= limit)
            });
    if previous == Ok(0) {
        inner.process_pending_changed.notify_waiters();
    }
    previous.is_ok()
}

pub(super) fn enqueue(state: &mut KernelState, session_id: SessionId, turn_id: TurnId) {
    let candidate = (session_id, turn_id);
    if state.queued.insert(candidate.clone()) {
        state.claim_queue.push_back(candidate);
    }
}

impl KernelState {
    pub(super) fn validate_claim(&self, claim: &TurnClaim) -> TurnResult<&TurnControl> {
        self.validate_claim_with_session(claim)
            .map(|(_, turn)| turn)
    }

    pub(super) fn validate_claim_with_session(
        &self,
        claim: &TurnClaim,
    ) -> TurnResult<(&SessionRuntime, &TurnControl)> {
        let registration_id = self
            .executors
            .get(claim.executor_id())
            .copied()
            .ok_or(TurnError::StaleClaim)?;
        let session = self
            .sessions
            .get(claim.session_id())
            .ok_or(TurnError::StaleClaim)?;
        let turn = session
            .turns
            .get(claim.turn_id())
            .ok_or(TurnError::StaleClaim)?;
        match &turn.claim {
            Some(owner)
                if !owner.mutations.is_retiring()
                    && rsi_counters::observe!(
                        Verification,
                        &owner.identity == claim.identity()
                            && owner.registration == registration_id
                            && turn.accepted_at_ms == claim.accepted_at_ms()
                            && turn.accepted_seq == claim.accepted_seq()
                    )
                    && rsi_counters::observe!(
                        Verification,
                        claim.shares_header(&session.header)
                    ) =>
            {
                Ok((session, turn))
            }
            _ => Err(TurnError::StaleClaim),
        }
    }

    pub(super) fn validated_agent_turn(
        &self,
        caller: &AgentCallerAuthority,
    ) -> TurnResult<&TurnControl> {
        let (session, turn) = self.validate_claim_with_session(caller.claim())?;
        tool_origin::validate_caller(turn, caller)?;
        if let Some(error) = &session.permanent_flush_error {
            return Err(TurnError::Flush(error.clone()));
        }
        Ok(turn)
    }
}

pub(super) fn deregister_executor(
    inner: &Weak<KernelInner>,
    executor_id: &str,
    registration_id: u64,
) {
    let Some(inner) = inner.upgrade() else {
        return;
    };
    let mut state = lock_state(&inner);
    if state.executors.get(executor_id) != Some(&registration_id) {
        return;
    }
    state.executors.remove(executor_id);
    state.executor_lanes.remove(executor_id);
    let mut released = Vec::new();
    for (session_id, session) in &mut state.sessions {
        for (turn_id, turn) in &mut session.turns {
            if turn.claim.as_ref().is_some_and(|owner| {
                owner.identity.executor_id() == executor_id && owner.registration == registration_id
            }) && retire_claim(turn)
            {
                released.push((session_id.clone(), turn_id.clone()));
            }
        }
    }
    for (session_id, turn_id) in released {
        enqueue(&mut state, session_id, turn_id);
    }
    drop(state);
    inner.claim_changed.notify_waiters();
}

/// Closes one current claim; returns whether nonterminal work can be requeued now.
pub(super) fn retire_claim(turn: &mut TurnControl) -> bool {
    let owner = turn.claim.as_ref().expect("current claim owner");
    if !owner.mutations.retire() {
        return false;
    }
    turn.claim = None;
    turn.terminal_seq.is_none()
}

pub(super) fn lock_state(inner: &KernelInner) -> std::sync::MutexGuard<'_, KernelState> {
    inner
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(super) fn turn_store_error(error: StoreError) -> TurnError {
    match error {
        StoreError::ValidationBusy | StoreError::ReadCapacity | StoreError::MailboxFull => {
            TurnError::Capacity
        }
        StoreError::Invalid(message) => TurnError::Invalid(bounded_diagnostic(&message)),
        error @ (StoreError::SchemaMismatch { .. } | StoreError::Corrupt(_)) => {
            TurnError::Invariant(bounded_diagnostic(&error.to_string()))
        }
        StoreError::NotFound(session) => TurnError::SessionNotFound(session),
        StoreError::TurnNotFound { session, turn } => TurnError::TurnNotFound { session, turn },
        StoreError::DomainRevisionConflict {
            domain,
            expected,
            actual,
        } => TurnError::DomainRevisionConflict {
            domain,
            expected: rsi_agent_session_protocol::DomainRevision::new(expected),
            actual: rsi_agent_session_protocol::DomainRevision::new(actual),
        },
        StoreError::DomainRequestConflict { request_id } => {
            TurnError::DomainRequestConflict { request_id }
        }
        other => TurnError::Store(bounded_diagnostic(&other.to_string())),
    }
}

pub(super) fn turn_composition_error(error: AgentCompositionError) -> TurnError {
    match error {
        AgentCompositionError::InvalidInput(message) => {
            TurnError::Invalid(bounded_diagnostic(&message))
        }
        AgentCompositionError::Unavailable { .. }
        | AgentCompositionError::UnsupportedSeedCodec { .. }
        | AgentCompositionError::Domain(_)
        | AgentCompositionError::DefaultUnavailable { .. }
        | AgentCompositionError::Capacity => {
            TurnError::Composition(bounded_diagnostic(&error.to_string()))
        }
        AgentCompositionError::ShuttingDown => TurnError::ShuttingDown,
    }
}

pub(super) fn bounded_diagnostic(value: &str) -> String {
    rsi_agent_session_protocol::diagnostic_text(value).into_owned()
}

pub(super) fn turn_not_found(session_id: &SessionId, turn_id: &TurnId) -> TurnError {
    TurnError::TurnNotFound {
        session: session_id.to_string(),
        turn: turn_id.to_string(),
    }
}

pub(super) fn submission_conflict(session_id: &SessionId, turn_id: &TurnId) -> TurnError {
    TurnError::SubmissionConflict {
        session: session_id.to_string(),
        turn: turn_id.to_string(),
    }
}

pub(super) fn turn_kernel_error(error: KernelError) -> TurnError {
    match error {
        KernelError::Flush(message) | KernelError::Shutdown(message) => TurnError::Flush(message),
        KernelError::Session(error) => TurnError::Invalid(error.to_string()),
        KernelError::Composition(message) => TurnError::Composition(message),
        KernelError::Capacity(_) => TurnError::Capacity,
        KernelError::Invariant(message) => TurnError::Invariant(message),
        KernelError::Store(error) => turn_store_error(error),
    }
}

#[allow(clippy::needless_pass_by_value)] // This is a direct `map_err` adapter over an owned error.
pub(super) fn kernel_turn_error(error: TurnError) -> KernelError {
    KernelError::Invariant(bounded_diagnostic(&error.to_string()))
}
