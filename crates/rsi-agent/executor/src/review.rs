//! Bound the whole response to one decision before either scheduler can start.
use super::*;
use rsi_agent_auto_review::{Judgment, Reviewer, Transcript};
use rsi_agent_session_protocol::{
    ApprovalPromptPolicy, ModelSelection, ToolOrigin, ToolRejection,
    auto_review::{EXHAUSTED, Failure, UNAVAILABLE},
};
use rsi_agent_turn_protocol::{
    FallbackCall, MAXIMUM_RESPONSE_PROMPT_BYTES, ModelSupportContract, ResponseFallbackContract,
    ResponseFallbackPrompt, ResponsePolicy,
};

type Scheduled = VecDeque<(ToolInput, ToolScheduling)>;
type DriveResult<T> = std::result::Result<T, DriveFailure>;

pub(super) fn failure(error: TurnError) -> DriveFailure {
    match error {
        TurnError::Invalid(message) if message == UNAVAILABLE => withdrawn(),
        TurnError::Invalid(message) if message == EXHAUSTED => {
            failed(EXHAUSTED, "Automatic review storage is full.")
        }
        error => execution_support::turn_failure(error),
    }
}

fn withdrawn() -> DriveFailure {
    failed(
        UNAVAILABLE,
        "Automatic review is unavailable. Choose a permission mode before continuing.",
    )
}

impl ToolInput {
    pub(super) async fn scheduling(
        &mut self,
        composition: &AgentCompositionPin,
        registered: ToolScheduling,
        stop: &CancellationToken,
    ) -> ToolScheduling {
        match self {
            Self::Model(call) => composition.call_scheduling(call, registered, stop).await,
            _ => registered,
        }
    }
}

impl ToolPreparation {
    fn fallback_call(&self) -> FallbackCall {
        let (name, arguments) = match self {
            Self::Ready(call) => (&call.name, &call.arguments),
            Self::ShortCircuit(call) => (&call.name, &call.arguments),
            Self::Rejected(body) => {
                let SessionFactBody::ToolRejected {
                    name, arguments, ..
                } = &**body
                else {
                    unreachable!()
                };
                (name, arguments)
            }
        };
        FallbackCall {
            name: name.clone(),
            arguments: arguments.clone(),
        }
    }

    fn reject(self, claim: &TurnClaim, code: Failure, reason: String) -> Self {
        let (origin, program_role, effect_id, identity, name, arguments) = match self {
            Self::Ready(call) => (
                call.origin,
                call.program_role,
                call.effect_id,
                call.identity,
                call.name,
                call.arguments,
            ),
            Self::ShortCircuit(call) => (
                call.origin,
                call.program_role,
                call.effect_id,
                call.identity,
                call.name,
                call.arguments,
            ),
            // Native denials are final and keep their exact attribution.
            Self::Rejected(_) => return self,
        };
        Self::Rejected(Box::new(SessionFactBody::ToolRejected {
            origin,
            program_role,
            turn_id: claim.turn_id().clone(),
            effect_id,
            identity,
            name,
            arguments,
            additional_contexts: vec![],
            rejection: ToolRejection::AutoReview {
                code,
                reason: bounded(&reason),
            },
        }))
    }
}

impl Driver {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn gate_response(
        &self,
        claim: &TurnClaim,
        composition: &AgentCompositionPin,
        source: &EffectId,
        primary: &ModelSelection,
        scheduled: &mut Scheduled,
        tools: &[rsi_ai_protocol::ToolDefinition],
        turn_policy: ResolvedTurnPolicy,
        policy: &ResponsePolicy,
        transcript: &mut Transcript,
        cancellation: &CancellationToken,
        stop: &CancellationToken,
    ) -> DriveResult<bool> {
        let origin = ToolOrigin::Model {
            effect_id: source.clone(),
        };
        let mut batch = Vec::with_capacity(scheduled.len());
        let mut exempt = policy.safe_calls;
        let total = scheduled.len();
        while let Some((mut call, registered)) = scheduled.pop_front() {
            let scheduling = if total == 1 {
                registered
            } else {
                call.scheduling(composition, registered, cancellation).await
            };
            let pending = tokio::select! {
                biased;
                () = policy.withdrawn.cancelled() => return Err(withdrawn()),
                result = self.prepare_tool_call(&origin,claim,composition,call,scheduling,exempt,turn_policy,cancellation,stop) => result?,
            };
            exempt &= matches!(&pending, ToolPreparation::Ready(call) if call.exempt);
            batch.push((pending, scheduling));
        }
        let result = if batch
            .iter()
            .all(|(call, _)| matches!(call, ToolPreparation::Rejected(_)))
        {
            // Business policy already closed every proposed call.
            Ok(None)
        } else {
            self.resolve_batch(
                claim,
                source,
                primary,
                &mut batch,
                tools,
                policy,
                transcript,
                exempt,
                cancellation,
                stop,
            )
            .await
        };
        let (judgment, exhausted) = match result {
            Ok(value) => (value, false),
            Err(TurnError::Invalid(code)) if code == EXHAUSTED => (None, true),
            Err(error) => return Err(failure(error)),
        };
        for (index, (pending, scheduling)) in batch.into_iter().enumerate() {
            let pending = if exhausted {
                pending.reject(
                    claim,
                    Failure::StorageExhausted,
                    "Automatic review storage is full.".into(),
                )
            } else if let Some((code, reason)) = judgment.as_ref().and_then(|j| j.rejection(index))
            {
                pending.reject(claim, code, reason)
            } else {
                pending
            };
            scheduled.push_back((ToolInput::Prepared(Box::new(pending)), scheduling));
        }
        Ok(exhausted)
    }

    #[allow(clippy::too_many_arguments)]
    async fn resolve_batch(
        &self,
        claim: &TurnClaim,
        source: &EffectId,
        primary: &ModelSelection,
        batch: &mut [(ToolPreparation, ToolScheduling)],
        tools: &[rsi_ai_protocol::ToolDefinition],
        policy: &ResponsePolicy,
        transcript: &mut Transcript,
        exempt: bool,
        cancellation: &CancellationToken,
        stop: &CancellationToken,
    ) -> rsi_agent_turn_protocol::Result<Option<Judgment>> {
        let mut judgment = if exempt {
            Judgment::exempt(source)
        } else {
            let route = self
                .scope
                .lookup_local::<ModelSupportContract>()
                .and_then(|support| support.reviewer(claim.header(), primary.model.clone()));
            let checkpoint = self
                .turns
                .begin_review(claim, source, route.as_ref().map(|r| r.selection.clone()))
                .await?;
            let result = if let Some(route) = &route {
                let reviewer = Reviewer {
                    language: self.language.as_ref(),
                    claim,
                    route,
                };
                tokio::select! {
                    biased;
                    () = policy.withdrawn.cancelled() => return Err(TurnError::Invalid(UNAVAILABLE.into())),
                    () = cancellation.cancelled() => return Err(TurnError::Cancelled),
                    () = stop.cancelled() => return Err(TurnError::ShuttingDown),
                    answer = reviewer.review(self.turns.as_ref(),transcript,&checkpoint,tools) => answer,
                }
            } else {
                None
            };
            if let Some(judgment) = result {
                judgment
            } else {
                *transcript = Transcript::default();
                let answer = if policy.prompt == ApprovalPromptPolicy::Ask
                    && !policy.withdrawn.is_cancelled()
                {
                    self.fallback(claim, source, batch, policy, cancellation, stop)
                        .await?
                } else {
                    None
                };
                Judgment::fallback(source, answer)
            }
        };
        let resolution = judgment
            .resolve()
            .map_err(|e| TurnError::Invalid(e.to_string()))?;
        self.turns.finish_review(claim, source, resolution).await?;
        Ok(Some(judgment))
    }

    async fn fallback(
        &self,
        claim: &TurnClaim,
        source: &EffectId,
        batch: &mut [(ToolPreparation, ToolScheduling)],
        policy: &ResponsePolicy,
        cancellation: &CancellationToken,
        stop: &CancellationToken,
    ) -> rsi_agent_turn_protocol::Result<Option<bool>> {
        let Some(service) = self.scope.lookup_local::<ResponseFallbackContract>() else {
            return Ok(None);
        };
        let prompt = ResponseFallbackPrompt {
            claim_id: claim.claim_id(),
            session_id: claim.session_id().clone(),
            turn_id: claim.turn_id().clone(),
            source_model_effect_id: source.clone(),
            calls: batch.iter().map(|(call, _)| call.fallback_call()).collect(),
        };
        if rsi_api_protocol::measure_json(&prompt, MAXIMUM_RESPONSE_PROMPT_BYTES).is_err() {
            return Ok(None);
        }
        let parking = EXECUTOR_LANE_PARKING
            .try_with(Clone::clone)
            .map_err(|_| TurnError::StaleClaim)?;
        let waiting = self.turns.park_human_wait(claim, parking).await?;
        let answer = tokio::select! {
            biased;
            () = policy.withdrawn.cancelled() => Err(TurnError::Invalid(UNAVAILABLE.into())),
            () = cancellation.cancelled() => Err(TurnError::Cancelled),
            () = stop.cancelled() => Err(TurnError::ShuttingDown),
            answer = service.request(prompt) => Ok(answer),
        };
        waiting.resume(cancellation.clone()).await?;
        answer
    }
}
