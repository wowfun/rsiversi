use crate::{
    Goal, GoalReport, GoalReportKind,
    plugin::{GoalPlugin, invalid},
    state::safe_text,
};
use async_trait::async_trait;
use rsi_agent_composition_protocol::{
    ContributionContext, ContributionError, ContributionOutput, ContributionResult,
    PostToolContributor, SettledToolCall, ToolPolicy, ToolPolicyDecision, ToolPolicyRequest,
};
use rsi_agent_session_protocol::{DomainRequestId, SessionFactBody};
use rsi_tools_protocol::{ToolContent, ToolError, ToolExecution, ToolExecutor, ToolResult};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub(crate) struct ReportTool;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ReportArguments {
    goal_id: DomainRequestId,
    kind: GoalReportKind,
    evidence: String,
}

impl ReportArguments {
    fn parse<'de>(value: impl serde::Deserializer<'de>) -> Result<Self, String> {
        let args = Self::deserialize(value).map_err(|error| error.to_string())?;
        safe_text(&args.evidence, 4096, false)?;
        Ok(args)
    }
}

#[async_trait]
impl ToolExecutor for ReportTool {
    async fn execute(
        &self,
        arguments: serde_json::Value,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        if execution.cancellation.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let args = ReportArguments::parse(arguments).map_err(ToolError::InvalidInput)?;
        ToolResult::new(
            serde_json::json!({"goal_report": {"version": 1, "report": args}}),
            vec![ToolContent::Text { text: "Goal report received as a claim. Canonical Turn settlement determines its disposition.".into() }],
            false,
        )
    }
}

async fn owns_round(context: &ContributionContext, goal: &Goal) -> ContributionResult<bool> {
    let Some(reservation) = goal
        .reservation
        .as_ref()
        .filter(|reservation| reservation.settlement.is_none() && !reservation.edited)
    else {
        return Ok(false);
    };
    let page = context
        .facts
        .read(context.accepted_fact_seq.saturating_sub(1), 1)
        .await?;
    Ok(page.facts.iter().any(|fact| fact.seq() == context.accepted_fact_seq
        && matches!(fact.body(), SessionFactBody::MessageTurnAccepted { turn_id, message_ids, .. }
            if turn_id == &context.turn_id && message_ids.as_slice() == std::slice::from_ref(&reservation.message_id))))
}

#[async_trait]
impl ToolPolicy for GoalPlugin {
    async fn decide(
        &self,
        context: &ContributionContext,
        request: &ToolPolicyRequest<'_>,
        cancellation: CancellationToken,
    ) -> ContributionResult<ToolPolicyDecision> {
        if cancellation.is_cancelled() {
            return Err(ContributionError::Closed);
        }
        if request.name != "report_goal" {
            return Ok(ToolPolicyDecision::Abstain);
        }
        let (_, state) = self.state.current(&context.domains).map_err(invalid)?;
        if let (Some(goal), Ok(args)) = (&state.goal, ReportArguments::parse(request.arguments))
            && goal.id == args.goal_id
            && owns_round(context, goal).await?
        {
            return Ok(ToolPolicyDecision::Abstain);
        }
        Ok(ToolPolicyDecision::Deny { reason: "report_goal requires the exact current automatic Goal round and bounded report arguments".into() })
    }
}

#[async_trait]
impl PostToolContributor for GoalPlugin {
    async fn contribute(
        &self,
        context: &ContributionContext,
        settled: &[SettledToolCall],
        cancellation: CancellationToken,
    ) -> ContributionResult<ContributionOutput> {
        if cancellation.is_cancelled() {
            return Err(ContributionError::Closed);
        }
        let (revision, mut state) = self.state.current(&context.domains).map_err(invalid)?;
        let Some(goal) = &mut state.goal else {
            return Ok(ContributionOutput::default());
        };
        let report = settled.iter().rev().find_map(|call| {
            let SettledToolCall::Returned { intent, result } = call else {
                return None;
            };
            let SessionFactBody::ToolIntent {
                turn_id,
                effect_id,
                identity,
                name,
                arguments,
                ..
            } = intent.body()
            else {
                return None;
            };
            let SessionFactBody::ToolResult {
                turn_id: settled_turn,
                effect_id: settled_effect,
                identity: settled_identity,
                result: output,
                ..
            } = result.body()
            else {
                return None;
            };
            if name != "report_goal"
                || output.is_error
                || turn_id != &context.turn_id
                || settled_turn != turn_id
                || settled_effect != effect_id
                || settled_identity != identity
                || intent.seq() >= result.seq()
            {
                return None;
            }
            let envelope = output.value.get("goal_report")?;
            if envelope.get("version")?.as_u64() != Some(1) || envelope.get("report")? != arguments
            {
                return None;
            }
            let args = ReportArguments::parse(arguments).ok()?;
            (args.goal_id == goal.id).then_some(args)
        });
        let Some(args) = report else {
            return Ok(ContributionOutput::default());
        };
        if !owns_round(context, goal).await? {
            return Ok(ContributionOutput::default());
        }
        goal.record_report(GoalReport {
            kind: args.kind,
            evidence: args.evidence,
            source_turn: context.turn_id.clone(),
        })
        .map_err(invalid)?;
        Ok(ContributionOutput {
            inputs: Vec::new(),
            domains: vec![self.state.propose(revision, &state).map_err(invalid)?],
        })
    }
}

pub(crate) fn definition() -> rsi_tools_protocol::Result<rsi_tools_protocol::ToolDefinition> {
    use rsi_tools_protocol::{ToolDefinition, ToolScheduling};
    Ok(ToolDefinition::new("report_goal",
            "Report a Goal completion claim with concrete evidence, a blocker, or a pause request. Call this Tool alone as the final Tool call, after all work and checks; never batch it with another Tool. Only the current automatic Goal round may report. This does not arm execution, increase rounds, or override Turn failure.",
            serde_json::json!({"type":"object","properties":{
                "goal_id":{"type":"string","minLength":1,"maxLength":256},
                "kind":{"type":"string","enum":["complete","blocked","pause"]},
                "evidence":{"type":"string","minLength":1,"maxLength":4096}
            },"required":["goal_id","kind","evidence"],"additionalProperties":false}),
        )?.with_scheduling(ToolScheduling::ExclusiveFinal))
}
