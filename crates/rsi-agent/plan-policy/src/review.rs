use super::{PlanPolicy, invalid};
use async_trait::async_trait;
use rsi_agent_composition_protocol::{
    ContributionResult, ToolSettlement, ToolSettlementContext, ToolSettlementContributor,
};
use rsi_agent_session_protocol::{
    DomainRevision, EffectId, SessionFactBody, SessionId, ToolConclusion,
};
use rsi_agent_turn_protocol::{AgentCallerAuthority, TurnExecution};
use rsi_tools_protocol::{
    ToolArguments, ToolContent, ToolError, ToolExecution, ToolExecutor, ToolLaneParkingAuthority,
    ToolResult,
};
use rsi_user_questions_protocol::{
    ClosedReview, Question, QuestionRequest, ReviewChoice, UserQuestions,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub(super) const REVIEW_DOMAIN: &str = "rsi.plan-review";
pub(super) const WRITE: &str = "plan_write";
pub(super) const REQUEST: &str = "request_plan_execution";
const MAXIMUM_PLAN_BYTES: usize = 32 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(super) struct PlanRef {
    session_id: SessionId,
    effect_id: EffectId,
    sha256: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct Document<Text = String> {
    title: Text,
    body: Text,
}
impl Document {
    fn digest(&self) -> Result<String, String> {
        let mut hash = Sha256::new();
        if self.title.trim().is_empty()
            || self.body.trim().is_empty()
            || rsi_agent_session_protocol::write_bounded_compact_json(
                &mut hash,
                self,
                MAXIMUM_PLAN_BYTES,
            )
            .is_err()
        {
            return Err("plan requires a nonempty title and body within 32 KiB encoded".into());
        }
        Ok(format!("{:x}", hash.finalize()))
    }
    fn reference(&self, session_id: SessionId, effect_id: EffectId) -> Result<PlanRef, String> {
        Ok(PlanRef {
            session_id,
            effect_id,
            sha256: self.digest()?,
        })
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct SavedPlan {
    plan_ref: PlanRef,
    document: Document,
}
impl SavedPlan {
    fn from_result(
        value: &serde_json::Value,
        session: &SessionId,
        effect: &EffectId,
        arguments: &serde_json::Value,
    ) -> ContributionResult<Self> {
        let saved = Self::deserialize(value).map_err(invalid)?;
        let intent = Document::<&str>::deserialize(arguments).map_err(invalid)?;
        if &saved.plan_ref.session_id != session
            || &saved.plan_ref.effect_id != effect
            || saved.document.title != intent.title
            || saved.document.body != intent.body
        {
            return Err(invalid("saved plan differs from its exact ToolIntent"));
        }
        Ok(saved)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(schemars::JsonSchema))]
enum Decision {
    ApproveExecute,
    RequestChanges,
    Decline,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct ReviewReceipt {
    plan_ref: PlanRef,
    mode_revision: DomainRevision,
    review_revision: DomainRevision,
    decision: Decision,
    feedback: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(super) struct ReviewState {
    plan: Option<SavedPlan>,
    last_review: Option<ReviewReceipt>,
}
impl ReviewState {
    pub(super) fn validate(
        &self,
        output: Option<&mut rsi_agent_session_protocol::ReferenceCollector>,
    ) -> Result<(), String> {
        if let Some(saved) = &self.plan
            && saved.plan_ref.sha256 != saved.document.digest()?
        {
            return Err("saved plan digest mismatch".into());
        }
        if let Some(receipt) = &self.last_review
            && (self.plan.as_ref().map(|p| &p.plan_ref) != Some(&receipt.plan_ref)
                || receipt.feedback.as_ref().is_some_and(|s| s.len() > 4096))
        {
            return Err("review does not match the saved plan or exceeds feedback limit".into());
        }
        // A matching receipt always refers to this same Session.
        if let (Some(output), Some(saved)) = (output, &self.plan) {
            output.session(&saved.plan_ref.session_id)?;
        }
        Ok(())
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestArguments {
    plan_ref: PlanRef,
}

impl ToolSettlementContributor for PlanPolicy {
    fn settle(&self, context: &ToolSettlementContext<'_>) -> ContributionResult<ToolSettlement> {
        let SessionFactBody::ToolIntent {
            name,
            arguments,
            effect_id,
            ..
        } = context.intent.body()
        else {
            return Err(invalid("plan settlement requires exact ToolIntent"));
        };
        if context.header.fork_origin().is_some() {
            return Err(invalid("plan Tools are root-only"));
        }
        let (review_revision, mut state) = self.review.current(context.domains).map_err(invalid)?;
        if name == WRITE {
            let saved = SavedPlan::from_result(
                &context.result.value,
                context.header.session_id(),
                effect_id,
                arguments,
            )?;
            state = ReviewState {
                plan: Some(saved),
                last_review: None,
            };
            return Ok(ToolSettlement {
                publications: vec![],
                require_uncancelled_turn: false,
                domains: vec![
                    self.review
                        .propose(review_revision, &state)
                        .map_err(invalid)?,
                ],
                conclusion: None,
            });
        }
        let args = arguments.decode::<RequestArguments>().map_err(invalid)?;
        let receipt = ReviewReceipt::deserialize(&context.result.value).map_err(invalid)?;
        let (mode_revision, enabled) = self.state.current(context.domains).map_err(invalid)?;
        if !enabled
            || context.header.initial_output().is_some()
            || receipt.mode_revision != mode_revision
            || receipt.review_revision != review_revision
            || receipt.plan_ref != args.plan_ref
            || state.plan.as_ref().map(|p| &p.plan_ref) != Some(&receipt.plan_ref)
        {
            return Err(invalid(
                "plan review is stale or incompatible with this Session",
            ));
        }
        let decision = receipt.decision;
        state.last_review = Some(receipt);
        let mut domains = vec![
            self.review
                .propose(review_revision, &state)
                .map_err(invalid)?,
        ];
        if decision == Decision::ApproveExecute {
            domains.push(self.state.propose(mode_revision, &false).map_err(invalid)?);
        }
        Ok(ToolSettlement {
            publications: vec![],
            require_uncancelled_turn: true,
            domains,
            conclusion: (decision == Decision::Decline)
                .then_some(ToolConclusion { structured: None }),
        })
    }
}

#[derive(Debug)]
pub(super) struct PlanTool {
    pub policy: Arc<PlanPolicy>,
    pub turns: Arc<dyn TurnExecution>,
    pub questions: Arc<dyn UserQuestions>,
    pub write: bool,
}
fn tool_error(error: impl std::fmt::Display) -> ToolError {
    ToolError::Execution(error.to_string())
}
fn result(value: impl Serialize) -> rsi_tools_protocol::Result<ToolResult> {
    let value = serde_json::to_value(value).map_err(tool_error)?;
    let text = value.to_string();
    ToolResult::new(value, vec![ToolContent::Text { text }], false)
}
#[async_trait]
impl ToolExecutor for PlanTool {
    async fn execute(
        &self,
        arguments: ToolArguments,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        if execution.cancellation.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let caller = execution
            .extension::<AgentCallerAuthority>()
            .ok_or_else(|| tool_error("plan Tool requires Agent authority"))?;
        if caller.header().fork_origin().is_some() {
            return Err(tool_error("plan Tools are root-only"));
        }
        let (effect, seq) = caller
            .tool_invocation()
            .ok_or_else(|| tool_error("plan Tool requires a started effect"))?;
        if self.write {
            let document: Document = arguments
                .decode()
                .map_err(|e| ToolError::InvalidInput(e.to_string()))?;
            return result(SavedPlan {
                plan_ref: document
                    .reference(caller.session_id().clone(), effect.clone())
                    .map_err(ToolError::InvalidInput)?,
                document,
            });
        }
        if caller.header().initial_output().is_some() {
            return Err(tool_error(
                "structured-output Sessions cannot request plan execution",
            ));
        }
        let args: RequestArguments = arguments
            .decode()
            .map_err(|e| ToolError::InvalidInput(e.to_string()))?;
        let (mode_revision, review_revision, request) = {
            let domains = self
                .turns
                .tool_settlement_domains(caller.claim(), (effect, seq))
                .await
                .map_err(tool_error)?;
            let (mode_revision, enabled) =
                self.policy.state.current(&domains).map_err(tool_error)?;
            let (review_revision, state) =
                self.policy.review.current(&domains).map_err(tool_error)?;
            let saved = state
                .plan
                .ok_or_else(|| tool_error("save a plan before requesting execution"))?;
            if !enabled || args.plan_ref != saved.plan_ref {
                return Err(tool_error("plan mode must be enabled and plan_ref current"));
            }
            let mut hash = Sha256::new();
            serde_json::to_writer(
                &mut hash,
                &(effect, &args.plan_ref, mode_revision, review_revision),
            )
            .map_err(tool_error)?;
            let binding = format!("{:x}", hash.finalize());
            (
                mode_revision,
                review_revision,
                review_question(&caller, &saved, binding)?,
            )
        };
        let parking = execution
            .extension::<ToolLaneParkingAuthority>()
            .ok_or_else(|| tool_error("plan review requires exclusive-final admission"))?;
        let waiting = self
            .turns
            .park_human_wait(caller.claim(), (*parking).clone())
            .await
            .map_err(tool_error)?;
        let answer = self
            .questions
            .ask(request, execution.cancellation.clone())
            .await;
        waiting
            .resume(execution.cancellation.clone())
            .await
            .map_err(tool_error)?;
        if execution.cancellation.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let answer = answer.map_err(tool_error)?;
        let answer = answer
            .review()
            .ok_or_else(|| tool_error("typed review answer is required"))?;
        let decision = match answer.choice_id.as_str() {
            "approve_execute" => Decision::ApproveExecute,
            "request_changes" => Decision::RequestChanges,
            "decline" => Decision::Decline,
            _ => return Err(tool_error("unknown plan review decision")),
        };
        result(ReviewReceipt {
            plan_ref: args.plan_ref,
            mode_revision,
            review_revision,
            decision,
            feedback: answer.feedback.clone(),
        })
    }
}

pub(super) fn definitions()
-> rsi_tools_protocol::Result<Vec<(rsi_tools_protocol::ToolDefinition, bool)>> {
    use rsi_tools_protocol::{ToolDefinition, ToolScheduling};
    use serde_json::json;
    Ok(vec![
        (ToolDefinition::new(WRITE, "Save a concrete plan for human review. Returns the exact plan_ref. The encoded title and body together must fit 32 KiB; saving does not authorize execution.", json!({"type":"object","properties":{"title":{"type":"string","minLength":1},"body":{"type":"string","minLength":1}},"required":["title","body"],"additionalProperties":false}))?.with_scheduling(ToolScheduling::Exclusive), true),
        (ToolDefinition::new(REQUEST, "Ask the human to approve the exact saved plan. Requires plan mode and plan_ref from plan_write. Approval atomically exits plan mode; request_changes retains it; decline ends this turn.", json!({"type":"object","properties":{"plan_ref":{"type":"object","properties":{"session_id":{"type":"string"},"effect_id":{"type":"string"},"sha256":{"type":"string"}},"required":["session_id","effect_id","sha256"],"additionalProperties":false}},"required":["plan_ref"],"additionalProperties":false}))?.with_scheduling(ToolScheduling::ExclusiveFinal), false),
    ])
}

fn review_question(
    caller: &AgentCallerAuthority,
    saved: &SavedPlan,
    binding: String,
) -> rsi_tools_protocol::Result<QuestionRequest> {
    let mut entropy = [0_u8; 16];
    getrandom::fill(&mut entropy).map_err(tool_error)?;
    QuestionRequest::new(
        format!("plan-review-{:032x}", u128::from_le_bytes(entropy)),
        caller.session_id().to_string(),
        caller.turn_id().to_string(),
        vec![Question {
            multi_select: false,
            id: "plan".into(),
            prompt: format!("{}\n\n{}", saved.document.title, saved.document.body),
            options: vec![],
        }],
        Some(ClosedReview {
            binding,
            choices: [
                ("approve_execute", "Approve and execute"),
                ("request_changes", "Request changes"),
                ("decline", "Decline and end turn"),
            ]
            .into_iter()
            .map(|(id, label)| ReviewChoice {
                id: id.into(),
                label: label.into(),
            })
            .collect(),
        }),
    )
    .map_err(tool_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_binds_the_session_effect_and_exact_arguments() {
        let session = SessionId::new("first").unwrap();
        let effect = EffectId::new("write").unwrap();
        let document = Document {
            title: "scope".into(),
            body: "steps".into(),
        };
        let value = serde_json::to_value(SavedPlan {
            plan_ref: document.reference(session.clone(), effect.clone()).unwrap(),
            document,
        })
        .unwrap();
        let intent = &value["document"];
        SavedPlan::from_result(&value, &session, &effect, intent).unwrap();
        assert!(
            SavedPlan::from_result(&value, &SessionId::new("other").unwrap(), &effect, intent)
                .is_err()
        );
        assert!(
            SavedPlan::from_result(&value, &session, &EffectId::new("later").unwrap(), intent)
                .is_err()
        );
        let mut different = intent.clone();
        different["body"] = "different".into();
        assert!(SavedPlan::from_result(&value, &session, &effect, &different).is_err());
        different["body"] = intent["body"].clone();
        different["extra"] = true.into();
        assert!(SavedPlan::from_result(&value, &session, &effect, &different).is_err());
    }
    #[test]
    fn the_encoded_limit_and_plan_identity_cover_the_same_document() {
        let mut document = Document {
            title: "计划".into(),
            body: "\n".repeat(100),
        };
        let size = serde_json::to_vec(&document).unwrap().len();
        document
            .body
            .push_str(&"x".repeat(MAXIMUM_PLAN_BYTES - size));
        let bytes = serde_json::to_vec(&document).unwrap();
        assert_eq!(bytes.len(), MAXIMUM_PLAN_BYTES);
        let reference = document
            .reference(
                SessionId::new("work").unwrap(),
                EffectId::new("save").unwrap(),
            )
            .unwrap();
        assert_eq!(reference.sha256, format!("{:x}", Sha256::digest(bytes)));
        let mut state = ReviewState {
            plan: Some(SavedPlan {
                plan_ref: reference,
                document,
            }),
            last_review: None,
        };
        state.validate(None).unwrap();
        state.plan.as_mut().unwrap().document.body.push('x');
        assert!(state.validate(None).unwrap_err().contains("32 KiB"));
        state.plan.as_mut().unwrap().document.body = "replacement".into();
        assert!(state.validate(None).unwrap_err().contains("digest"));
        state.plan.as_mut().unwrap().document.title = " ".into();
        assert!(state.validate(None).unwrap_err().contains("nonempty"));
    }
}

#[cfg(test)]
rsi_persistence_testkit::payload_contract!(
    persistence_plan_review,
    ReviewState,
    crate::REVIEW_CODEC_VERSION,
    format!(
        "tests/fixtures/persistence/plan_review-v{}.json",
        crate::REVIEW_CODEC_VERSION
    ),
    {
        let document = Document {
            title: "fixture".into(),
            body: "plan 中🦀\nquote \"".into(),
        };
        let reference = document
            .reference(
                SessionId::new("fixture").unwrap(),
                EffectId::new("effect").unwrap(),
            )
            .unwrap();
        let samples: Vec<ReviewState> = vec![
            ReviewState::default(),
            ReviewState {
                plan: Some(SavedPlan {
                    plan_ref: reference.clone(),
                    document,
                }),
                last_review: Some(ReviewReceipt {
                    plan_ref: reference,
                    mode_revision: DomainRevision::new(1),
                    review_revision: DomainRevision::new(2),
                    decision: Decision::RequestChanges,
                    feedback: Some("fixture 中🦀".into()),
                }),
            },
        ];
        for sample in &samples {
            let mut roots = rsi_agent_session_protocol::ReferenceCollector::default();
            sample.validate(Some(&mut roots)).unwrap();
            assert_eq!(roots.iter().len(), usize::from(sample.plan.is_some()));
        }
        samples
    }
);
