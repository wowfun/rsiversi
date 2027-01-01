use super::{
    AgentAdapter, Arc, AtomicU8, CancellationToken, ContributionError, ContributionResult,
    Deserialize, DomainStateValue, EffectId, Expected, Pending, Publication, Unobserved,
    async_trait, invalid, json,
};
use rsi_agent_composition_protocol::{
    BeforeStepContext, BeforeStepContributor, BeforeStepOutput, ContributionOutput,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StagedStep {
    operation_id: String,
    expected_revision: u64,
    token: String,
    events: super::bodies::Events,
    checkpoint: DomainStateValue,
    instructions: String,
    decision: DecisionReply,
    tools: Vec<String>,
}
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum DecisionReply {
    Inline(rsi_agent_session_protocol::StepInputDecision),
    Paged { bytes: usize },
}

impl DecisionReply {
    async fn resolve(
        self,
        reads: &super::bodies::Reads<'_>,
        session: &str,
        operation: &str,
        token: &str,
    ) -> ContributionResult<rsi_agent_session_protocol::StepInputDecision> {
        match self {
            Self::Inline(decision) => Ok(decision),
            Self::Paged { bytes } => {
                if bytes == 0
                    || bytes > rsi_agent_session_protocol::MAXIMUM_PREPARED_INPUT_BYTES + 64
                {
                    return Err(invalid("invalid Step decision size"));
                }
                let mut data = String::with_capacity(bytes);
                while data.len() < bytes {
                    let value = reads.request(super::bodies::ReadMethod::StepDecision, json!({
                        "session_id":session,"operation_id":operation,"token":token,"offset":data.len()
                    })).await.map_err(invalid)?;
                    let part = value
                        .as_str()
                        .filter(|s| {
                            !s.is_empty() && s.len() <= (128 * 1024).min(bytes - data.len())
                        })
                        .ok_or_else(|| invalid("invalid Step decision fragment"))?;
                    data.push_str(part);
                }
                serde_json::from_str(&data).map_err(invalid)
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum StepReply {
    Staged(Box<StagedStep>),
    Rejected { diagnostic: String },
}

#[async_trait]
impl BeforeStepContributor for AgentAdapter {
    #[allow(clippy::too_many_lines)] // Retain exact external operation through validation, CAS staging and publication ownership transfer.
    async fn prepare(
        &self,
        context: &BeforeStepContext<'_>,
        cancellation: CancellationToken,
    ) -> ContributionResult<BeforeStepOutput> {
        let header = &context.captured.header;
        let session = header.session_id();
        let effect = EffectId::from(context.request_id.clone());
        let lane = self.staging_lane(session).map_err(invalid)?;
        let _staging = tokio::select! {
            () = cancellation.cancelled() => return Err(ContributionError::Closed),
            guard = lane.lock() => guard,
        };
        let captured = context
            .captured
            .domains
            .iter()
            .find(|view| {
                view.snapshot.identity().id()
                    == rsi_agent_session_protocol::EXTENSION_JOURNAL_DOMAIN
            })
            .ok_or_else(|| invalid("missing captured journal"))?;
        let (revision, journal) = self
            .load_current(
                header,
                context.captured.working_coordinates(),
                Some(captured.revision),
                cancellation.clone(),
            )
            .await
            .map_err(invalid)?;
        let (previous, paged) = match context.previous {
            Some(decision) if decision.encoded_len() > 256 * 1024 => {
                let encoded = serde_json::to_string(decision).map_err(invalid)?;
                (json!({"bytes":encoded.len()}), Some(encoded))
            }
            other => (serde_json::to_value(other).map_err(invalid)?, None),
        };
        let _history = self
            .history
            .enter(
                session.as_str(),
                effect.as_str(),
                context.captured.facts.clone(),
                context.captured.horizon.fact_seq,
                &cancellation,
                crate::history::HistoryPurpose::Step(paged),
            )
            .map_err(invalid)?;
        let ownership =
            super::Ownership::reserve(&self.operations).ok_or(ContributionError::Capacity)?;
        self.unobserved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                session.clone(),
                Unobserved {
                    _ownership: ownership.clone(),
                    turn: context.captured.turn_id.clone(),
                    effect: effect.clone(),
                },
            );
        let response = self.connection.request("agent.before-step", json!({
            "session_id": session, "operation_id": effect, "turn_id": context.captured.turn_id,
            "previous": previous, "model_selection": context.selection, "step_id": context.captured.step_id, "tools": context.tools, "fact_horizon": context.captured.horizon.fact_seq,
        }), cancellation.clone()).await.map_err(|failure| {
            if let rsi_extension::RequestFailure::NotDispatched(cause) = failure {
                super::withdraw_unobserved(&self.unobserved, session, &effect, &context.captured.turn_id);
                return super::read_error(cause);
            }
            invalid(failure)
        })?;
        let staged = match serde_json::from_value::<StepReply>(response).map_err(invalid)? {
            StepReply::Staged(staged) => staged,
            StepReply::Rejected { diagnostic } => {
                if diagnostic.is_empty() || diagnostic.len() > 4096 {
                    return Err(invalid("invalid Step rejection"));
                }
                self.unobserved
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(session);
                return Err(invalid(diagnostic));
            }
        };
        let tools =
            rsi_agent_composition_protocol::StepToolFilter::only(context.tools, staged.tools)?;
        if staged.operation_id != effect.as_str()
            || staged.expected_revision != revision.get()
            || !super::valid_operation_token(&staged.token)
            || staged.instructions.len()
                > rsi_agent_session_protocol::MAXIMUM_STEP_INSTRUCTION_BYTES
        {
            return Err(invalid("staged Step identity or instructions mismatch"));
        }
        let reads = super::bodies::Reads::new(self, &cancellation);
        let events = staged
            .events
            .resolve(&reads, session.as_str(), effect.as_str(), &staged.token)
            .await
            .map_err(invalid)?;
        let decision = staged
            .decision
            .resolve(&reads, session.as_str(), effect.as_str(), &staged.token)
            .await?;
        let prepared = match crate::prepare_encoded(
            self.store.as_ref(),
            &self.handle,
            revision,
            &journal,
            events,
            staged.checkpoint,
            self.read_budget.clone().into(),
        )
        .await
        {
            Ok(prepared) => prepared,
            Err(error) => {
                super::acknowledge_operation(
                    &self.connection,
                    session,
                    effect.as_str(),
                    &staged.token,
                    "rejected",
                    revision.get(),
                )
                .await?;
                self.unobserved
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(session);
                return Err(invalid(error));
            }
        };
        let operation = Arc::new(Pending {
            ownership,
            connection: self.connection.clone(),
            session: session.clone(),
            effect,
            turn: context.captured.turn_id.clone(),
            token: staged.token,
            prepared,
            expected: Expected::Step {
                reject_input: decision.messages().is_none(),
                producer: context.producer.clone(),
                step: context.captured.step_id.clone(),
                instructions: staged.instructions.clone(),
                tools: tools.clone(),
            },
            state: AtomicU8::new(0),
        });
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session.clone(), operation.clone());
        self.unobserved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session);
        Ok(BeforeStepOutput {
            decision: Some(decision),
            instructions: staged.instructions,
            tools: Some(tools),
            contribution: ContributionOutput {
                inputs: vec![],
                domains: vec![operation.prepared.proposal().clone()],
            },
            publications: vec![Publication::new(operation)],
        })
    }
}

pub(super) fn verify_facts(
    producer: &rsi_agent_session_protocol::ContributionId,
    step: &rsi_agent_session_protocol::StepId,
    instructions: &str,
    tools: &rsi_agent_composition_protocol::StepToolFilter,
    facts: &[Arc<rsi_agent_session_protocol::SessionFact>],
) -> ContributionResult<()> {
    use rsi_agent_session_protocol::SessionFactBody;
    let mut prepared = 0;
    for fact in facts {
        if let SessionFactBody::StepPrepared {
            step_id,
            names,
            prompt,
            ..
        } = fact.body()
        {
            if step_id != step || names.iter().any(|name| !tools.admits(name.as_str())) {
                return Err(invalid("Step selection differs from staged authority"));
            }
            if let Some(prompt) = prompt {
                let rsi_agent_session_protocol::StepPrompt::AppendToHeader { sections } = prompt
                else {
                    return Err(invalid(
                        "native prompt cannot acknowledge extension guidance",
                    ));
                };
                let texts = sections
                    .iter()
                    .filter(|section| &section.producer == producer)
                    .map(|section| section.text.as_str());
                if !texts.eq((!instructions.is_empty()).then_some(instructions)) {
                    return Err(invalid("Step instructions differ from staged text"));
                }
            }
            prepared += 1;
        }
    }
    if prepared != 1 {
        return Err(invalid(
            "publication does not contain the complete staged Step",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_agent_session_protocol::{
        ContributionId, SessionFact, SessionFactBody, StepId, StepInstruction, StepToolName, TurnId,
    };

    #[test]
    fn unchanged_instructions_confirm_without_relaxing_step_or_tool_binding() {
        let producer = ContributionId::new("fixture.instructions").unwrap();
        let step = StepId::new("step").unwrap();
        let tools: Arc<[StepToolName]> = [StepToolName::new("echo").unwrap()].into();
        let filter =
            rsi_agent_composition_protocol::StepToolFilter::only(&tools, vec!["echo".into()])
                .unwrap();
        let make = |step_id, names, instructions: Option<Vec<StepInstruction>>| {
            vec![Arc::new(
                SessionFact::new(
                    3,
                    42,
                    SessionFactBody::StepPrepared {
                        turn_id: TurnId::new("turn").unwrap(),
                        step_id,
                        names,
                        application: None,
                        prompt: instructions.map(|sections| {
                            rsi_agent_session_protocol::StepPrompt::AppendToHeader { sections }
                        }),
                    },
                )
                .unwrap(),
            )]
        };
        let facts = make(step.clone(), tools.clone(), None);
        assert!(verify_facts(&producer, &step, "current guidance", &filter, &facts).is_ok());
        let facts = make(StepId::new("other-step").unwrap(), tools.clone(), None);
        assert!(verify_facts(&producer, &step, "current guidance", &filter, &facts).is_err());
        let facts = make(
            step.clone(),
            [StepToolName::new("other-tool").unwrap()].into(),
            None,
        );
        assert!(verify_facts(&producer, &step, "current guidance", &filter, &facts).is_err());
        let facts = make(
            step.clone(),
            tools.clone(),
            Some(vec![StepInstruction {
                producer: producer.clone(),
                text: "changed guidance".into(),
            }]),
        );
        assert!(verify_facts(&producer, &step, "current guidance", &filter, &facts).is_err());
        assert!(verify_facts(&producer, &step, "changed guidance", &filter, &facts).is_ok());
        let assembled = [Arc::new(
            SessionFact::new(
                3,
                42,
                SessionFactBody::StepPrepared {
                    turn_id: TurnId::new("turn").unwrap(),
                    step_id: step.clone(),
                    names: tools.clone(),
                    application: None,
                    prompt: Some(rsi_agent_session_protocol::StepPrompt::assembled(vec![
                        StepInstruction {
                            producer: producer.clone(),
                            text: "changed guidance".into(),
                        },
                    ])),
                },
            )
            .unwrap(),
        )];
        assert!(
            verify_facts(&producer, &step, "changed guidance", &filter, &assembled).is_err(),
            "an extension receipt cannot certify native complete-prompt ownership"
        );
        let facts = make(step.clone(), tools, Some(vec![]));
        assert!(verify_facts(&producer, &step, "", &filter, &facts).is_ok());
        assert!(verify_facts(&producer, &step, "current guidance", &filter, &facts).is_err());
    }
}
