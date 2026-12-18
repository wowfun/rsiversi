use crate::{DOMAIN, TOOL, TodoList, VIEW};
use async_trait::async_trait;
use rsi_agent_composition_protocol::{
    ContextContributor, ContributionContext, ContributionError, ContributionInput,
    ContributionKind, ContributionOutput, ContributionRegistrarContract, ContributionRegistration,
    ContributionResult, DomainDefinition, DomainForkPolicy, DomainHandle, DomainRegistrarContract,
    SessionProjection, SessionProjectionContext, ToolSettlement, ToolSettlementContext,
    ToolSettlementContributor, ToolSettlementScope,
};
use rsi_agent_session_protocol::{
    ContributionId, DomainIdentity, ProjectionValue, SessionFactBody,
};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_tools_protocol::{
    ToolDefinition, ToolError, ToolExecution, ToolExecutor, ToolRegistrarContract,
    ToolRegistration, ToolResult, ToolScheduling,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Agent-only domain, Tool, context and projection registration.
#[derive(Clone, Copy, Debug, Default)]
pub struct TodoFactory;
#[derive(Debug)]
struct Todo {
    state: DomainHandle<TodoList>,
}
#[derive(Debug)]
struct WriteTool;
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    todos: TodoList,
}
impl Arguments {
    fn canonical(value: serde_json::Value) -> serde_json::Result<serde_json::Value> {
        let args = Self::deserialize(&value)?;
        // Serde also accepts positional structs and objects with status first.
        let ordered = value
            .get("todos")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|items| {
                items.iter().all(|item| {
                    item.as_object()
                        .and_then(|fields| fields.keys().next())
                        .is_some_and(|first| first == "content")
                })
            });
        if ordered {
            Ok(value)
        } else {
            serde_json::to_value(args)
        }
    }
    fn confirmed(
        intent: &serde_json::Value,
        result: &serde_json::Value,
    ) -> ContributionResult<Self> {
        let args = Self::deserialize(intent).map_err(invalid)?;
        if intent != result && args.todos != Self::deserialize(result).map_err(invalid)?.todos {
            return Err(invalid("Todo result disagrees with its exact ToolIntent"));
        }
        Ok(args)
    }
}
fn invalid(error: impl std::fmt::Display) -> ContributionError {
    ContributionError::Invalid(error.to_string())
}
fn activation(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}
#[async_trait]
impl ToolExecutor for WriteTool {
    async fn execute(
        &self,
        arguments: serde_json::Value,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        if execution.cancellation.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let args =
            Arguments::canonical(arguments).map_err(|e| ToolError::InvalidInput(e.to_string()))?;
        ToolResult::new(args, vec![], false)
    }
}
impl ToolSettlementContributor for Todo {
    fn settle(&self, context: &ToolSettlementContext<'_>) -> ContributionResult<ToolSettlement> {
        let SessionFactBody::ToolIntent { arguments, .. } = context.intent.body() else {
            return Err(invalid("Todo settlement requires a ToolIntent"));
        };
        let args = Arguments::confirmed(arguments, &context.result.value)?;
        let (revision, _) = self.state.current(context.domains).map_err(invalid)?;
        Ok(ToolSettlement {
            publications: vec![],
            require_uncancelled_turn: false,
            domains: vec![self.state.propose(revision, &args.todos).map_err(invalid)?],
            conclusion: None,
        })
    }
}
#[async_trait]
impl SessionProjection for Todo {
    async fn project(
        &self,
        context: &SessionProjectionContext,
        cancellation: CancellationToken,
    ) -> ContributionResult<ProjectionValue> {
        if cancellation.is_cancelled() {
            return Err(ContributionError::Closed);
        }
        let (_, list) = self.state.current(context.domains()).map_err(invalid)?;
        ProjectionValue::new(serde_json::to_value(list).map_err(invalid)?).map_err(invalid)
    }
}
#[async_trait]
impl ContextContributor for Todo {
    async fn contribute(
        &self,
        context: &ContributionContext,
        cancellation: CancellationToken,
    ) -> ContributionResult<ContributionOutput> {
        if cancellation.is_cancelled() {
            return Err(ContributionError::Closed);
        }
        let (_, list) = self.state.current(&context.domains).map_err(invalid)?;
        if list.items().is_empty() {
            return Ok(ContributionOutput::default());
        }
        Ok(ContributionOutput {
            inputs: vec![ContributionInput::context(format!(
                "Current tasks: {}",
                serde_json::to_string(&list).map_err(invalid)?
            ))],
            domains: vec![],
        })
    }
}
#[async_trait]
impl PluginFactory for TodoFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() {
            return Err(activation("Todo configuration must be null"));
        }
        Ok(PreparedActivation::with_state(ConfigValue::Null, (), 0)
            .requiring_local::<DomainRegistrarContract>()
            .requiring_local::<ContributionRegistrarContract>()
            .requiring_local::<ToolRegistrarContract>())
    }
    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let (): () = plan.take_state()?;
        let definition = DomainDefinition::new(
            DomainIdentity::new(DOMAIN, CODEC_VERSION).map_err(activation)?,
            &TodoList::default(),
            rsi_agent_composition_protocol::DomainValidation::NoReferences(|_| Ok(())),
        )
        .map_err(activation)?
        .with_fork_policy(DomainForkPolicy::ResetToInitial);
        let context = plan.context().registration_context()?;
        let (state, domain_lease) = definition
            .register(plan.local::<DomainRegistrarContract>()?.as_ref(), &context)
            .map_err(activation)?;
        let plugin = Arc::new(Todo { state });
        let registrar = plan.local::<ContributionRegistrarContract>()?;
        let mut leases = Vec::new();
        for (id, kind) in [
            (
                "rsi.todo.settle",
                ContributionKind::ToolSettlement(
                    ToolSettlementScope::Successful(&[TOOL]),
                    plugin.clone(),
                ),
            ),
            (
                "rsi.todo.context",
                ContributionKind::Context(plugin.clone()),
            ),
            (VIEW, ContributionKind::Projection(plugin)),
        ] {
            leases.push(
                registrar
                    .register(
                        &context,
                        ContributionRegistration::new(
                            ContributionId::new(id).map_err(activation)?,
                            20,
                            kind,
                        ),
                    )
                    .map_err(activation)?,
            );
        }
        let definition=ToolDefinition::new(TOOL,"Replace the complete current task list. Pass todos=[] to clear it. Several tasks may be in progress at once.",serde_json::json!({
            "type":"object","properties":{"todos":{"type":"array","maxItems":64,"items":{"type":"object","properties":{"content":{"type":"string","description":"One nonblank line, at most 512 UTF-8 bytes; no control characters.","pattern":"\\S","minLength":1,"maxLength":512},"status":{"type":"string","enum":["pending","in_progress","completed"]}},"required":["content","status"],"additionalProperties":false}}},"required":["todos"],"additionalProperties":false
        })).map_err(activation)?.with_scheduling(ToolScheduling::Exclusive);
        let tool_lease = plan
            .local::<ToolRegistrarContract>()?
            .register_batch(vec![ToolRegistration {
                output: None,
                definition,
                executor: Arc::new(WriteTool),
                run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                    std::time::Duration::from_secs(1),
                ),
            }])
            .map_err(activation)?;
        plan.defer(
            "withdraw Todo",
            Box::new(move || {
                Box::pin(async move {
                    tool_lease.retire().map_err(|e| e.to_string())?;
                    drop(leases);
                    drop(domain_lease);
                    Ok(())
                })
            }),
        )
    }
}

#[test]
fn settlement_compares_normalized_lists_and_refuses_invalid_identical_values() {
    use serde_json::json;
    let canonical = json!({"todos":[{"content":"first","status":"in_progress"}]});
    let positional = json!({"todos":[["first","in_progress"]]});
    let reversed = json!({"todos":[{"status":"in_progress","content":"first"}]});
    for value in [canonical.clone(), reversed, positional.clone()] {
        assert_eq!(
            Arguments::canonical(value).unwrap().to_string(),
            canonical.to_string()
        );
    }
    Arguments::confirmed(&positional, &canonical).unwrap();
    Arguments::confirmed(&canonical, &canonical).unwrap();
    let empty = json!({"todos":[]});
    assert!(Arguments::confirmed(&canonical, &empty).is_err());
    let invalid = json!({"todos":[{"content":"  ","status":"pending"}]});
    assert!(Arguments::confirmed(&invalid, &invalid).is_err());
    assert!(Arguments::confirmed(&canonical, &invalid).is_err());
}

const CODEC_VERSION: u32 = 1;

#[cfg(test)]
rsi_persistence_testkit::payload_contract!(
    persistence_todo,
    TodoList,
    CODEC_VERSION,
    format!("tests/fixtures/persistence/todo-v{}.json", CODEC_VERSION),
    {
        let samples: Vec<TodoList> = vec![
            TodoList::default(),
            TodoList::new(
                [
                    crate::TodoStatus::Pending,
                    crate::TodoStatus::InProgress,
                    crate::TodoStatus::Completed,
                ]
                .into_iter()
                .map(|status| crate::TodoItem::new("fixture 中🦀 \" \\".into(), status).unwrap())
                .collect(),
            )
            .unwrap(),
        ];

        samples
    }
);
