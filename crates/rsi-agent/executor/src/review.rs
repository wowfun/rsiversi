//! Bind all prepared calls in the response to one decision before dispatch.
use super::*;
use rsi_agent_auto_review::{Judgment, Reviewer, Transcript};
use rsi_agent_session_protocol::{
    ApprovalPromptPolicy, ModelSelection, ToolOrigin, ToolRejection,
    auto_review::{EXHAUSTED, Failure, UNAVAILABLE},
};
use rsi_agent_turn_protocol::{
    ModelSupportContract, ResponseFallbackContract, ResponseFallbackPrompt, ResponsePolicy,
};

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

impl ToolPreparation {
    fn fallback_call(&self) -> (&str, &serde_json::Value) {
        match self {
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
            rejection: ToolRejection::AutoReview { code, reason },
        }))
    }
}

impl ToolBatch<'_> {
    pub(super) async fn gate_response<'a>(
        &mut self,
        calls: Vec<(RequestedToolCall<'a>, ToolScheduling)>,
        primary: &ModelSelection,
        tools: &[rsi_ai_protocol::ToolDefinition],
        transcript: &mut Transcript,
    ) -> DriveResult<(ResponseCalls<'a>, bool)> {
        let Some(policy) = self
            .driver
            .turns
            .response_policy(self.claim)
            .map_err(failure)?
        else {
            return Ok((ResponseCalls::Model(calls.into_iter()), false));
        };
        self.driver
            .turns
            .refresh_working_directory(self.claim)
            .await
            .map_err(fatal)?;
        let origin = ToolOrigin::Model {
            effect_id: self.source.clone(),
        };
        let mut batch = Vec::with_capacity(calls.len());
        let mut exempt = policy.safe_calls;
        let single = calls.len() == 1;
        for (call, registered) in calls {
            let scheduling = if single {
                registered
            } else {
                self.composition
                    .call_scheduling(&call, registered, self.cancellation)
                    .await
            };
            let pending = tokio::select! {
                biased;
                () = policy.withdrawn.cancelled() => return Err(withdrawn()),
                result = self.driver.prepare_tool_call(
                    &origin, self.claim, self.composition, ToolInput::Model(call),
                    scheduling, exempt, self.policy, self.cancellation, self.stop
                ) => result?,
            };
            exempt &= matches!(&pending, ToolPreparation::Ready(call) if call.exempt);
            batch.push((pending, scheduling));
        }
        if batch
            .iter()
            .all(|(call, _)| matches!(call, ToolPreparation::Rejected(_)))
        {
            return Ok((ResponseCalls::Reviewed(batch.into_iter()), false));
        }
        let denial = match self
            .resolve_batch(primary, &mut batch, tools, &policy, transcript, exempt)
            .await
        {
            Ok(None) => return Ok((ResponseCalls::Reviewed(batch.into_iter()), false)),
            Ok(denial) => denial,
            Err(TurnError::Invalid(code)) if code == EXHAUSTED => None,
            Err(error) => return Err(failure(error)),
        };
        let reviewed: Vec<_> = batch
            .into_iter()
            .enumerate()
            .map(|(index, (pending, scheduling))| {
                let rejection = match &denial {
                    Some(decision) => decision.rejection(index),
                    None => Some((
                        Failure::StorageExhausted,
                        "Automatic review storage is full.".into(),
                    )),
                };
                let call = match rejection {
                    Some((code, reason)) => pending.reject(self.claim, code, reason),
                    None => pending,
                };
                (call, scheduling)
            })
            .collect();
        Ok((
            ResponseCalls::Reviewed(reviewed.into_iter()),
            denial.is_none(),
        ))
    }

    // Native preparations are Send only. Keep exclusive ownership while reviewing.
    async fn resolve_batch(
        &self,
        primary: &ModelSelection,
        batch: &mut [(ToolPreparation, ToolScheduling)],
        tools: &[rsi_ai_protocol::ToolDefinition],
        policy: &ResponsePolicy,
        transcript: &mut Transcript,
        exempt: bool,
    ) -> rsi_agent_turn_protocol::Result<Option<Judgment>> {
        let source = self.source;
        let claim = &*self.claim;
        let mut judgment = if exempt {
            Judgment::exempt(source)
        } else {
            let route = self
                .driver
                .scope
                .lookup_local::<ModelSupportContract>()
                .and_then(|support| support.reviewer(claim.header(), primary.model.clone()));
            let checkpoint = self
                .driver
                .turns
                .begin_review(claim, source, route.as_ref().map(|r| r.selection.clone()))
                .await?;
            let result = if let Some(route) = &route {
                let reviewer = Reviewer {
                    language: self.driver.language.as_ref(),
                    claim,
                    route,
                };
                tokio::select! {
                    biased;
                    () = policy.withdrawn.cancelled() => return Err(TurnError::Invalid(UNAVAILABLE.into())),
                    () = self.cancellation.cancelled() => return Err(TurnError::Cancelled),
                    () = self.stop.cancelled() => return Err(TurnError::ShuttingDown),
                    answer = reviewer.review(self.driver.turns.as_ref(),transcript,&checkpoint,tools) => answer,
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
                    self.fallback(batch, policy).await?
                } else {
                    None
                };
                Judgment::fallback(source, answer)
            }
        };
        let resolution = judgment.resolve()?;
        let denied = resolution.decision.failure().is_some();
        self.driver
            .turns
            .finish_review(claim, source, resolution)
            .await?;
        Ok(denied.then_some(judgment))
    }

    async fn fallback(
        &self,
        batch: &mut [(ToolPreparation, ToolScheduling)],
        policy: &ResponsePolicy,
    ) -> rsi_agent_turn_protocol::Result<Option<bool>> {
        let claim = &*self.claim;
        let Some(service) = self.driver.scope.lookup_local::<ResponseFallbackContract>() else {
            return Ok(None);
        };
        let Some(prompt) = ResponseFallbackPrompt::admit(
            claim.claim_id(),
            claim.session_id().clone(),
            claim.turn_id().clone(),
            self.source.clone(),
            batch.iter().map(|(call, _)| call.fallback_call()),
        ) else {
            return Ok(None);
        };
        let parking = EXECUTOR_LANE_PARKING
            .try_with(Clone::clone)
            .map_err(|_| TurnError::StaleClaim)?;
        let waiting = self.driver.turns.park_human_wait(claim, parking).await?;
        let answer = tokio::select! {
            biased;
            () = policy.withdrawn.cancelled() => Err(TurnError::Invalid(UNAVAILABLE.into())),
            () = self.cancellation.cancelled() => Err(TurnError::Cancelled),
            () = self.stop.cancelled() => Err(TurnError::ShuttingDown),
            answer = service.request(prompt) => Ok(answer),
        };
        waiting.resume(self.cancellation.clone()).await?;
        answer
    }
}
