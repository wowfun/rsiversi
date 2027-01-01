//! Plan mode as ordinary generation-owned state, commands, context, policy and views.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use async_trait::async_trait;
use rsi_agent_composition_protocol::{
    BeforeStepContext, BeforeStepContributor, BeforeStepOutput, CommandInput, ContributionContext,
    ContributionError, ContributionKind, ContributionRegistrarContract, ContributionRegistration,
    ContributionResult, DomainDefinition, DomainHandle, DomainRegistrarContract, SessionCommand,
    SessionCommandContext, SessionCommandRegistration, SessionProjection, SessionProjectionContext,
    StepToolFilter, ToolPolicy, ToolPolicyDecision, ToolPolicyRequest, ToolPolicyScope,
    ToolSettlementScope,
};
use rsi_agent_session_protocol::{
    AgentMessageContent, CommandArguments, ContributionId, DomainIdentity, MessageDelivery,
    ProjectionValue, SessionCommandDescriptor,
};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

mod review;
use review::{REVIEW_DOMAIN, ReviewState};

/// Durable Plan-mode policy identity, shared by consumers of its generation guard.
pub const PLAN_POLICY_DOMAIN: &str = "rsi.plan-policy";

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    review_tools: bool,
    allow_tools: Vec<String>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            review_tools: true,
            allow_tools: vec![
                "ask_user".into(),
                "directory_list".into(),
                "file_read".into(),
                "glob".into(),
                "grep".into(),
                "output_read".into(),
                "plan_write".into(),
                "read".into(),
                "request_plan_execution".into(),
                "todo_write".into(),
            ],
        }
    }
}
impl Config {
    fn parse(value: &ConfigValue) -> rsi_meta::Result<Self> {
        if value.is_null() {
            return Ok(Self::default());
        }
        let mut config =
            Self::deserialize(value).map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        if config.allow_tools.len() > rsi_tools_protocol::MAXIMUM_REGISTERED_TOOLS {
            return Err(MetaError::InvalidInput(
                "plan allowlist exceeds registered Tool ceiling".into(),
            ));
        }
        for name in &config.allow_tools {
            rsi_tools_protocol::validate_model_tool_name(name)
                .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        }
        config.allow_tools.sort_unstable();
        if config.allow_tools.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(MetaError::InvalidInput(
                "duplicate plan allowlist Tool".into(),
            ));
        }
        config.allow_tools.retain(|name| {
            name != "run_code"
                && (config.review_tools || (name != review::WRITE && name != review::REQUEST))
        });
        Ok(config)
    }
}

/// Agent-only factory requiring ordinary domain and contribution registrars.
#[derive(Clone, Copy, Debug, Default)]
pub struct PlanPolicyFactory;

#[derive(Debug)]
struct PlanPolicy {
    scope: rsi_meta::Context,
    state: DomainHandle<bool>,
    review: DomainHandle<ReviewState>,
    allowed: Arc<[String]>,
    review_tools: bool,
}

impl PlanPolicy {
    fn filter(&self) -> StepToolFilter {
        StepToolFilter::intersection(self.allowed.clone())
    }
}

#[derive(Serialize)]
struct View<'a> {
    enabled: bool,
    allow_tools: &'a [String],
    review: ReviewState,
}
fn invalid(error: impl std::fmt::Display) -> ContributionError {
    ContributionError::Invalid(error.to_string())
}

#[async_trait]
impl SessionCommand for PlanPolicy {
    async fn execute(
        &self,
        context: &SessionCommandContext,
        arguments: &CommandArguments,
        cancellation: CancellationToken,
    ) -> ContributionResult<rsi_agent_composition_protocol::SessionCommandOutput> {
        if cancellation.is_cancelled() {
            return Err(ContributionError::Closed);
        }
        let (revision, enabled) = self.state.current(&context.domains).map_err(invalid)?;
        let value = arguments.value();
        let (task, attachments) = if let Some(text) = value.as_str() {
            (text.trim(), Vec::new())
        } else {
            let args = rsi_agent_session_protocol::AttachedCommandArguments::deserialize(value)
                .map_err(invalid)?;
            (args.text.trim(), args.attachments)
        };
        let enter = task != "off";
        if !enter && !attachments.is_empty() {
            return Err(ContributionError::Invalid(
                "Attachments cannot accompany /plan off.".into(),
            ));
        }
        let mut output = rsi_agent_composition_protocol::SessionCommandOutput::default();
        if enter && (!task.is_empty() || !attachments.is_empty()) {
            let mut blocks = Vec::with_capacity(attachments.len() + usize::from(!task.is_empty()));
            blocks.extend(attachments.into_iter().map(AgentMessageContent::from));
            if !task.is_empty() {
                blocks.push(AgentMessageContent::Text {
                    text: task.to_owned(),
                });
            }
            output.start_draft = true;
            let input = CommandInput {
                delivery: MessageDelivery::Steer,
                content: blocks,
                attribution: None,
            };
            input.verify_attachments(&self.scope, &cancellation).await?;
            output.inputs.push(input);
        }
        if enabled != enter || output.inputs.is_empty() {
            output
                .domains
                .push(self.state.propose(revision, &enter).map_err(invalid)?);
        }
        Ok(output)
    }
}
#[async_trait]
impl BeforeStepContributor for PlanPolicy {
    async fn prepare(
        &self,
        context: &BeforeStepContext<'_>,
        cancellation: CancellationToken,
    ) -> ContributionResult<BeforeStepOutput> {
        if cancellation.is_cancelled() {
            return Err(ContributionError::Closed);
        }
        let (revision, enabled) = self
            .state
            .current(&context.captured.domains)
            .map_err(invalid)?;
        if !enabled {
            return Ok(if revision.get() <= 1 {
                BeforeStepOutput::default()
            } else {
                BeforeStepOutput {
                    instructions: "Plan mode is disabled. Its instructions no longer apply.".into(),
                    ..BeforeStepOutput::default()
                }
            });
        }

        let filter = self.filter();
        let handoff = self.review_tools
            && [review::WRITE, review::REQUEST].iter().all(|name| {
                filter.admits(name)
                    && rsi_agent_session_protocol::step_tool_index(context.tools, name).is_some()
            });
        let task = if handoff {
            "Explore and prepare a concrete plan. If available, save it with plan_write and use request_plan_execution for human review before execution."
        } else {
            "Explore and present a concrete plan to the user before execution."
        };
        Ok(BeforeStepOutput {
            instructions: format!(
                "Plan mode is enabled. {task} Existing sandbox and approval requirements still apply. The user can disable plan mode with /plan off."
            ),
            tools: Some(filter),
            ..BeforeStepOutput::default()
        })
    }
}
#[async_trait]
impl ToolPolicy for PlanPolicy {
    async fn decide(
        &self,
        context: &ContributionContext,
        request: &ToolPolicyRequest<'_>,
        cancellation: CancellationToken,
    ) -> ContributionResult<ToolPolicyDecision> {
        if cancellation.is_cancelled() {
            return Err(ContributionError::Closed);
        }
        let (_, enabled) = self.state.current(&context.domains).map_err(invalid)?;
        Ok(if enabled {
            ToolPolicyDecision::Deny {
                reason: format!(
                    "Plan mode does not allow Tool {}. The user can disable it with /plan off.",
                    request.name
                ),
            }
        } else {
            ToolPolicyDecision::Abstain
        })
    }
}
#[async_trait]
impl SessionProjection for PlanPolicy {
    async fn project(
        &self,
        context: &SessionProjectionContext,
        cancellation: CancellationToken,
    ) -> ContributionResult<ProjectionValue> {
        if cancellation.is_cancelled() {
            return Err(ContributionError::Closed);
        }
        let (_, enabled) = self.state.current(context.domains()).map_err(invalid)?;
        ProjectionValue::encode(&View {
            enabled,
            allow_tools: &self.allowed,
            review: self.review.current(context.domains()).map_err(invalid)?.1,
        })
        .map_err(invalid)
    }
}

#[async_trait]
impl PluginFactory for PlanPolicyFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config = Config::parse(desired)?;
        let bytes = size_of::<Config>()
            + config.allow_tools.capacity() * size_of::<String>()
            + config
                .allow_tools
                .iter()
                .map(String::capacity)
                .sum::<usize>();
        let review_tools = config.review_tools;
        let prepared = PreparedActivation::unchanged_with_state(config, bytes)
            .requiring_local::<DomainRegistrarContract>()
            .requiring_local::<ContributionRegistrarContract>()
            .requiring_local::<rsi_tools_protocol::ToolRegistrarContract>();
        Ok(if review_tools {
            prepared
                .requiring_local::<rsi_agent_turn_protocol::TurnExecutionContract>()
                .requiring_local::<rsi_user_questions_protocol::UserQuestionsContract>()
        } else {
            prepared
        })
    }
    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config: Config = plan.take_state()?;
        let definition = DomainDefinition::<bool>::from_default(
            DomainIdentity::new(PLAN_POLICY_DOMAIN, PLAN_CODEC_VERSION).expect("static domain"),
            rsi_agent_composition_protocol::DomainValidation::NoReferences(|_| Ok(())),
        )
        .map_err(|error| MetaError::Activation(error.to_string()))?;
        let context = plan.context().registration_context()?;
        let (state, domain_lease) = definition
            .register(plan.local::<DomainRegistrarContract>()?.as_ref(), &context)
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        let (review, review_lease) = DomainDefinition::from_default(
            DomainIdentity::new(REVIEW_DOMAIN, REVIEW_CODEC_VERSION).expect("static domain"),
            rsi_agent_composition_protocol::DomainValidation::WithReferences(ReviewState::validate),
        )
        .map_err(|e| MetaError::Activation(e.to_string()))?
        .with_fork_policy(rsi_agent_composition_protocol::DomainForkPolicy::ResetToInitial)
        .register(plan.local::<DomainRegistrarContract>()?.as_ref(), &context)
        .map_err(|e| MetaError::Activation(e.to_string()))?;
        let callback = Arc::new(PlanPolicy {
            scope: plan.context().clone(),
            state,
            review,
            allowed: config.allow_tools.into(),
            review_tools: config.review_tools,
        });
        let command_id =
            ContributionId::new("rsi.plan-policy.command").expect("static contribution");
        let descriptor = SessionCommandDescriptor::new(
            command_id.clone(),
            "plan",
            "Enter or leave plan mode",
            true,
            Some(rsi_agent_session_protocol::ComposerCommandInput::Text {
                attachments: true,
                hint: "[off|message]".into(),
            }),
        )
        .map_err(|error| MetaError::Activation(error.to_string()))?;
        let registrations = [
            (
                ContributionId::new("rsi.plan-policy.settle").expect("static contribution"),
                ContributionKind::ToolSettlement(
                    ToolSettlementScope::Successful(&[review::WRITE, review::REQUEST]),
                    callback.clone(),
                ),
            ),
            (
                command_id,
                ContributionKind::Command(SessionCommandRegistration::new(
                    descriptor,
                    callback.clone(),
                )),
            ),
            (
                ContributionId::new("rsi.plan-policy.context").expect("static contribution"),
                ContributionKind::BeforeStep(callback.clone()),
            ),
            (
                ContributionId::new("rsi.plan-policy.tools").expect("static contribution"),
                ContributionKind::ToolPolicy(
                    ToolPolicyScope::Outside(callback.filter()),
                    callback.clone(),
                ),
            ),
            (
                ContributionId::new("rsi.plan-policy.view").expect("static contribution"),
                ContributionKind::Projection(callback.clone()),
            ),
        ];
        let registrar = plan.local::<ContributionRegistrarContract>()?;
        let mut leases = Vec::new();
        for (id, kind) in registrations {
            leases.push(
                registrar
                    .register(&context, ContributionRegistration::new(id, 20, kind))
                    .map_err(|error| MetaError::Activation(error.to_string()))?,
            );
        }
        let tool_lease = if config.review_tools {
            let tool_lease = register_review_tools(&plan, &callback)?;
            Some(tool_lease)
        } else {
            None
        };
        plan.defer(
            "withdraw plan policy",
            Box::new(move || {
                Box::pin(async move {
                    if let Some(lease) = tool_lease {
                        lease.retire().map_err(|e| e.to_string())?;
                    }
                    drop(leases);
                    drop(review_lease);
                    drop(domain_lease);
                    Ok(())
                })
            }),
        )
    }
}

fn register_review_tools(
    plan: &ActivationPlan,
    callback: &Arc<PlanPolicy>,
) -> rsi_meta::Result<rsi_tools_protocol::ToolBatchLease> {
    let turns = plan.local::<rsi_agent_turn_protocol::TurnExecutionContract>()?;
    let questions = plan.local::<rsi_user_questions_protocol::UserQuestionsContract>()?;
    let tools = review::definitions()
        .map_err(|e| MetaError::Activation(e.to_string()))?
        .into_iter()
        .map(|(definition, write)| rsi_tools_protocol::ToolRegistration {
            definition,
            output: None,
            run_policy: if write {
                rsi_tools_protocol::ToolRunPolicy::execution(std::time::Duration::from_secs(1))
            } else {
                rsi_tools_protocol::ToolRunPolicy::human_interaction()
            },
            executor: Arc::new(review::PlanTool {
                policy: callback.clone(),
                turns: turns.clone(),
                questions: questions.clone(),
                write,
            }),
        })
        .collect();
    let tool_lease = plan
        .local::<rsi_tools_protocol::ToolRegistrarContract>()?
        .register_batch(tools)
        .map_err(|e| MetaError::Activation(e.to_string()))?;
    Ok(tool_lease)
}

const PLAN_CODEC_VERSION: u32 = 1;

const REVIEW_CODEC_VERSION: u32 = 1;

#[cfg(test)]
mod default_allowlist_tests {
    use super::Config;

    #[test]
    fn prepare_sorts_and_filters_a_borrowed_allowlist() {
        let desired = serde_json::json!({
            "allow_tools": ["read", "plan_write", "run_code", "request_plan_execution", "glob"],
            "review_tools": false
        });
        let cfg = Config::parse(&desired).unwrap();
        assert_eq!(cfg.allow_tools, ["glob", "read"]);
        assert!(!cfg.review_tools);
        assert_eq!(desired["allow_tools"][0], "read");
    }

    #[test]
    fn default_plan_mode_allowlist_excludes_session_surface_mutations() {
        let cfg = Config::parse(&serde_json::Value::Null).unwrap();
        assert_eq!(
            cfg.allow_tools,
            Config::parse(&serde_json::json!({})).unwrap().allow_tools
        );
        assert!(cfg.review_tools);
        assert!(!cfg.allow_tools.iter().any(|t| t == "ui_mount"));
        assert!(!cfg.allow_tools.iter().any(|t| t == "ui_unmount"));
    }
}

#[cfg(test)]
rsi_persistence_testkit::payload_contract!(
    persistence_plan_policy,
    bool,
    PLAN_CODEC_VERSION,
    format!(
        "tests/fixtures/persistence/plan_policy-v{}.json",
        PLAN_CODEC_VERSION
    ),
    {
        let samples: Vec<bool> = vec![false, true];

        samples
    }
);
