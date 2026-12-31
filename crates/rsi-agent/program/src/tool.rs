use crate::{ProgramError, ProgramRpc, ProgramRuntime, ProgramRuntimeContract};
use async_trait::async_trait;
use rsi_agent_composition_protocol::{ContributionResult, PromptInput};
use rsi_agent_prompt_assembly::{
    PromptRegistryContract, PromptSection, PromptText, TextDeclaration, TextProvider,
};
use rsi_agent_session_protocol::ContributionId;
use rsi_agent_turn_protocol::ProgramToolCalls;
use rsi_jobs::{Jobs, JobsContract};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_tools_protocol::{
    ToolDefinition, ToolError, ToolExecution, ToolExecutor, ToolProgramRole, ToolRegistrarContract,
    ToolRegistration, ToolResult, ToolRunPolicy,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

/// Adds the foreground program coordinator to an Agent catalog.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProgramToolsFactory;
#[async_trait]
impl PluginFactory for ProgramToolsFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() {
            return Err(MetaError::InvalidInput(
                "program Tool configuration must be null".into(),
            ));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<ProgramRuntimeContract>()
            .requiring_local::<JobsContract>()
            .requiring_local::<ToolRegistrarContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let definition = ToolDefinition::new(
            "run_code",
            "Execute TypeScript REPL statements with shell-equivalent permissions. Never use top-level return. Display a value with a bare final expression (JSON up to 256 KiB). Console output goes to stderr. Use await import() for modules. Top-level JSON bindings are local to this Agent while resident. The timeout includes nested calls and approvals. Background and promoted shell jobs can outlive this program and Turn.",
            json!({
                "type": "object",
                "properties": {
                    "code": {
                        "type": "string",
                        "maxLength": rsi_agent_session_protocol::MAXIMUM_PROGRAM_SCRIPT_BYTES,
                        "description": "Use top-level await and erasable TypeScript syntax. Example program: const value = await tools.name(args); value"
                    },
                    "description": {"type": "string", "description": "Briefly describe what the program does."},
                    "timeout_ms": {"type": "integer", "minimum": 1, "maximum": MAXIMUM_TIMEOUT_MS, "default": DEFAULT_TIMEOUT_MS},
                    "sandbox_permissions": {"type": "string", "enum": ["workspace-write", "danger-full-access"], "description": "One approval and justification cover this invocation and its nested shell and workspace writes up to that access level."},
                    "justification": {"type": "string", "description": "Reason for requesting wider access, shown to the user."}
                },
                "required": ["code", "description"],
                "additionalProperties": false,
            }),
        ).map_err(meta)?.with_program_role(ToolProgramRole::Coordinator);
        let lease = plan
            .local::<ToolRegistrarContract>()?
            .register(ToolRegistration {
                definition,
                output: None,
                run_policy: ToolRunPolicy::execution(std::time::Duration::from_mins(10)),
                executor: Arc::new(Tool {
                    runtime: plan.local::<ProgramRuntimeContract>()?,
                    jobs: plan.local::<JobsContract>()?,
                }),
            })
            .map_err(meta)?;
        let guidance = if let Some(registry) =
            plan.context().lookup_local::<PromptRegistryContract>()
        {
            Some(
                registry
                    .section(
                        plan.context(),
                        PromptSection {
                            declaration: TextDeclaration {
                                name: ContributionId::new("rsi.program").expect("static section"),
                                order: 100.0,
                                text: PromptText::Provider(Arc::new(Instructions)),
                                interpolate: false,
                            },
                            complete: false,
                        },
                    )
                    .await
                    .map_err(meta)?,
            )
        } else {
            None
        };
        plan.defer(
            "withdraw program Tools",
            Box::new(move || {
                Box::pin(async move {
                    drop((lease, guidance));
                    Ok(())
                })
            }),
        )
    }
}

#[derive(Debug)]
struct Instructions;

impl TextProvider for Instructions {
    fn resolve(&self, input: &PromptInput<'_>) -> ContributionResult<Option<String>> {
        let offered = |name: &str, role| {
            input.tools.iter().any(|tool| tool == name)
                && (input.known_tool_role)(name) == Some(role)
        };
        if !offered("run_code", ToolProgramRole::Coordinator) {
            return Ok(Some(String::new()));
        }
        let example = if offered("read", ToolProgramRole::Callable) {
            r#" For example, `const r = await tools.read({file_path: "README.md"}); r.content[0].text` shows numbered text. The line count is in `r.value.total_lines`."#
        } else {
            ""
        };
        Ok(Some(format!(
            "For run_code, write TypeScript REPL statements. SDK calls resolve to objects with value, content and is_error. To display a result, put the expression alone at the end.{example} Do not use a top-level return or console.log."
        )))
    }
}

fn meta(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}
#[derive(Debug)]
struct Tool {
    runtime: Arc<ProgramRuntime>,
    jobs: Arc<dyn Jobs>,
}
const DEFAULT_TIMEOUT_MS: u64 = 120_000;
pub(crate) const MAXIMUM_TIMEOUT_MS: u64 = 600_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments<T> {
    code: T,
    description: T,
    timeout_ms: Option<u64>,
    sandbox_permissions: Option<rsi_sandbox::SandboxMode>,
    justification: Option<T>,
}
#[derive(Debug)]
struct ToolRpc(Arc<ProgramToolCalls>);
#[async_trait]
impl ProgramRpc for ToolRpc {
    fn definitions(&self) -> Value {
        Value::Array(
            self.0
                .0
                .definitions()
                .iter()
                .map(|definition| Value::from(definition.name()))
                .collect(),
        )
    }
    async fn call(
        &self,
        method: String,
        arguments: Value,
        cancellation: CancellationToken,
    ) -> Result<Value, ProgramError> {
        let result = self
            .0
            .0
            .call(method, arguments, cancellation)
            .await
            .map_err(ProgramError::from)?;
        serde_json::to_value(result).map_err(|error| ProgramError::Failed(error.to_string()))
    }
}
#[async_trait]
impl ToolExecutor for Tool {
    async fn prepare(
        &self,
        arguments: &Value,
        execution: &ToolExecution,
    ) -> rsi_tools_protocol::Result<rsi_tools_protocol::ToolPlan> {
        let input = Arguments::<&str>::deserialize(arguments)
            .map_err(|error| ToolError::InvalidInput(error.to_string()))?;
        if input.code.is_empty()
            || input.code.len() > rsi_agent_session_protocol::MAXIMUM_PROGRAM_SCRIPT_BYTES
        {
            return Err(ToolError::InvalidInput(
                "code must contain 1 to 65536 UTF-8 bytes".into(),
            ));
        }
        if input.description.trim().is_empty() {
            return Err(ToolError::InvalidInput(
                "description must be nonempty".into(),
            ));
        }
        if input
            .timeout_ms
            .is_some_and(|ms| !(1..=MAXIMUM_TIMEOUT_MS).contains(&ms))
        {
            return Err(ToolError::InvalidInput(
                "timeout_ms must be within 1..=600000".into(),
            ));
        }
        match (input.sandbox_permissions, input.justification) {
            (None, None) => {},
            (Some(rsi_sandbox::SandboxMode::WorkspaceWrite | rsi_sandbox::SandboxMode::DangerFullAccess), Some(reason)) if !reason.trim().is_empty() => {},
            _ => return Err(ToolError::InvalidInput("request workspace-write or danger-full-access together with a nonempty justification".into())),
        }
        self.runtime
            .prepare_process(execution)
            .await
            .map(|p| rsi_tools_protocol::ToolPlan::default().with_process(p))
            .map_err(ToolError::from)
    }
    async fn execute(
        &self,
        arguments: Value,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let arguments: Arguments<String> = serde_json::from_value(arguments)
            .map_err(|error| ToolError::InvalidInput(error.to_string()))?;
        let calls = execution.extension::<ProgramToolCalls>().ok_or_else(|| {
            ToolError::Execution("program coordinator authority is absent".into())
        })?;
        let scope = execution
            .job_scope()
            .ok_or_else(|| ToolError::Execution("program Jobs authority is absent".into()))?;
        let timeout_ms = arguments.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS);
        let mut program = self
            .runtime
            .admit(
                arguments.code,
                timeout_ms,
                &execution,
                scope,
                Arc::new(ToolRpc(calls)),
                execution.take_prepared_process()?,
            )
            .await
            .map_err(ToolError::from)?;
        program.start().map_err(ToolError::Execution)?;
        let result = tokio::select! {
            biased;
            () = execution.cancellation.cancelled() => program.cancel_with("program cancelled").await,
            () = tokio::time::sleep(Duration::from_millis(timeout_ms)) => program.cancel_with("program deadline exceeded").await,
            result = program.result() => result,
        };
        let reported = self.jobs.wait(scope, program.job_id(), 0, 0).await;
        if result == Err(ProgramError::OutcomeUnknown)
            || matches!(&reported, Ok(read) if read.job.status == rsi_jobs::JobStatus::OutcomeUnknown)
            || matches!(&reported, Err(rsi_jobs::JobsError::OutcomeUnknown))
        {
            return Err(ToolError::OutcomeUnknown);
        }
        reported.map_err(|error| ToolError::Execution(error.to_string()))?;
        match result {
            Ok(value) => ToolResult::new(value, vec![], false),
            Err(error) => ToolResult::new(json!({"error": error.to_string()}), vec![], true),
        }
    }
}
