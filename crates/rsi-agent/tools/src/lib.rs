//! Thin model-facing adapters over the durable Agent control plane.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

mod definitions;
mod questions;
pub use questions::QuestionToolsFactory;

use async_trait::async_trait;
use rsi_agent_session_protocol::DelegationRole;
use rsi_agent_session_protocol::{
    ForkTurnSelection, MAXIMUM_AGENT_IDENTIFIER_BYTES, MessageId, SessionId,
};
use rsi_agent_turn_protocol::{
    AgentCallerAuthority, AgentWaitResult, MessageState, SendAgentMessage, SpawnAgentRequest,
    TurnError, TurnService, TurnServiceContract,
};
use rsi_ai_protocol::{LanguageModels, LanguageModelsContract, MAX_LANGUAGE_MODEL_PAGE};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_tools_protocol::{
    ToolArguments, ToolContent, ToolDefinition, ToolExecution, ToolExecutor,
    ToolLaneParkingAuthority, ToolRegistrarContract, ToolRegistration, ToolResult, ToolScheduling,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::time::Duration;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const DEFAULT_WAIT_MS: u64 = 30_000;
const MAXIMUM_WAIT_MS: u64 = 570_000;

/// Ordinary contribution factory for native Agent control Tools.
#[derive(Clone, Debug, Default)]
pub struct AgentToolsFactory;

#[async_trait]
impl PluginFactory for AgentToolsFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config = parse_config(desired)?;
        let retained = config.retained_bytes();
        let markdown = config.markdown_agents;
        let mut prepared = PreparedActivation::unchanged_with_state(config, retained)
            .requiring_local::<ToolRegistrarContract>()
            .requiring_local::<TurnServiceContract>()
            .requiring_local::<LanguageModelsContract>();
        if markdown {
            prepared = prepared
                .requiring_local::<rsi_agent_workspace_context::WorkspaceContextContract>()
                .requiring_local::<rsi_agent_composition_protocol::ContributionRegistrarContract>();
        }
        Ok(prepared)
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config: PreparedConfig = plan.take_state()?;
        let roles = config.roles;
        let registrar = plan.local::<ToolRegistrarContract>()?;
        let turns = plan.local::<TurnServiceContract>()?;
        let definitions = if config.markdown_agents {
            Some(definitions::Definitions::install(&plan, roles.clone())?)
        } else {
            None
        };
        let registrations = registrations(
            &turns,
            &roles,
            definitions.as_ref(),
            plan.local::<LanguageModelsContract>()?,
        )
        .map_err(|error| MetaError::Activation(error.to_string()))?;
        let lease = registrar
            .register_batch(registrations)
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        plan.defer(
            "release Agent control Tool contribution lease",
            Box::new(move || {
                Box::pin(async move { lease.retire().map_err(|error| error.to_string()) })
            }),
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RoleConfig {
    persona: Option<String>,
    allow: Option<BTreeSet<String>>,
    #[serde(default)]
    deny: BTreeSet<String>,
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    roles: BTreeMap<String, RoleConfig>,

    #[serde(default)]
    markdown_agents: bool,
}
struct PreparedConfig {
    roles: Arc<[DelegationRole]>,
    markdown_agents: bool,
}
impl PreparedConfig {
    fn retained_bytes(&self) -> usize {
        let mut bytes = size_of::<Self>() + 2 * size_of::<usize>() + size_of_val(&*self.roles);
        for role in &*self.roles {
            bytes += role.name.capacity() + role.persona.as_ref().map_or(0, String::capacity);
            for names in role
                .allow
                .iter()
                .chain([&role.deny])
                .filter(|set| !set.is_empty())
            {
                // Allow a sparse B-tree root and partially filled nodes for the set's Strings.
                bytes += 512 + 3 * size_of::<String>() * names.len();
                bytes += names.iter().map(String::capacity).sum::<usize>();
            }
        }
        bytes
    }
}

fn parse_config(desired: &Value) -> rsi_meta::Result<PreparedConfig> {
    let config: Config = if desired.is_null() {
        Config::default()
    } else {
        Config::deserialize(desired).map_err(|error| MetaError::InvalidInput(error.to_string()))?
    };
    if config.roles.len() > 32 {
        return Err(MetaError::InvalidInput(
            "at most 32 delegation roles".into(),
        ));
    }
    let roles = config
        .roles
        .into_iter()
        .map(|(name, config)| {
            let role = DelegationRole {
                name,
                persona: config.persona,
                allow: config.allow,
                deny: config.deny,
            };
            role.validate()
                .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
            Ok(role)
        })
        .collect::<rsi_meta::Result<_>>()?;
    Ok(PreparedConfig {
        roles,
        markdown_agents: config.markdown_agents,
    })
}

#[derive(Debug, Clone)]
enum SpawnRoles {
    Inline(Arc<[DelegationRole]>),
    Workspace(Arc<definitions::Definitions>),
}
#[derive(Debug)]
enum NativeTool {
    Spawn { fork: bool, roles: SpawnRoles },
    Send,
    Wait,
    Interrupt,
    List,
    Models(Arc<dyn LanguageModels>),
}

#[derive(Debug)]
struct NativeExecutor {
    kind: NativeTool,
    turns: Arc<dyn TurnService>,
}

fn role_schema(roles: &[DelegationRole], markdown: bool) -> Option<Value> {
    if markdown {
        Some(
            json!({"type":"string","minLength":1,"maxLength":64,"description":"Select an exact name from the available subagents listing or a known Markdown definition. Does not grant permissions."}),
        )
    } else if roles.is_empty() {
        None
    } else {
        Some(
            json!({"type":"string","enum":roles.iter().map(|role| &role.name).collect::<Vec<_>>(),"description":"Select a configured inline role. Does not grant permissions."}),
        )
    }
}

fn model_schema() -> Value {
    json!({"type":"object","properties":{"deployment":{"type":"string"},"model":{"type":"string"}},"required":["deployment","model"],"additionalProperties":false})
}

fn spawn_schema(role: Option<Value>) -> Value {
    let mut model = model_schema();
    model["description"] = json!(
        "Choose a route from list_subagent_models. If omitted, use the role model, then the configured default, then the parent model and effort."
    );
    let mut schema = json!({
        "type":"object",
        "properties":{
            "task_name":{"type":"string","minLength":1,"maxLength":MAXIMUM_AGENT_IDENTIFIER_BYTES},
            "message":{"type":"string","minLength":1},
            "model":model,
            "reasoning_effort":{"type":"string","minLength":1,"maxLength":32,"description":"Requires an explicit model. Omit to use that route's default."}
        },
        "required":["task_name","message"],"additionalProperties":false
    });
    if let Some(role) = role {
        schema["properties"]["role"] = role;
    }
    schema
}

fn registrations(
    turns: &Arc<dyn TurnService>,
    roles: &Arc<[DelegationRole]>,
    definitions: Option<&Arc<definitions::Definitions>>,
    models: Arc<dyn LanguageModels>,
) -> rsi_tools_protocol::Result<Vec<ToolRegistration>> {
    let schema = spawn_schema(role_schema(roles, definitions.is_some()));
    let roles = definitions.map_or_else(
        || SpawnRoles::Inline(roles.clone()),
        |resolver| SpawnRoles::Workspace(resolver.clone()),
    );
    let specs = [
        (
            NativeTool::Spawn {
                fork: false,
                roles: roles.clone(),
            },
            "subagent",
            "Start a child with fresh history. Provide a self-contained task.",
            schema.clone(),
            60_000,
        ),
        (
            NativeTool::Spawn { fork: true, roles },
            "subagent_fork",
            "Start a child with your history up to this Step, excluding this Step's calls and results.",
            schema,
            60_000,
        ),
        (
            NativeTool::Send,
            "send_message",
            "Message another Agent in this tree. Steer its next Step if running, or wake a new Turn when idle.",
            message_schema(),
            30_000,
        ),
        (
            NativeTool::Wait,
            "wait_agent",
            "Wait for new input at your next Step, including messages, child completions and user steering. Returns {timedOut}. Input remains pending until the Step runs.",
            json!({"type":"object","properties":{"timeout_ms":{"type":"integer","minimum":1,"maximum":MAXIMUM_WAIT_MS}},"additionalProperties":false}),
            600_000,
        ),
        (
            NativeTool::Interrupt,
            "interrupt_agent",
            "Cancel a strict descendant's current Turn. Its pending inputs and descendants stay intact.",
            target_schema(),
            30_000,
        ),
        (
            NativeTool::List,
            "list_agents",
            "List this tree, including its root and yourself. Use a listed Session ID as target. Shared child capacity excludes the root. Do not spawn while running is at or above limit.",
            json!({"type":"object","properties":{},"additionalProperties":false}),
            30_000,
        ),
        (
            NativeTool::Models(models),
            "list_subagent_models",
            "List authorized child model routes and your current selection. An empty list means omit model. If has_more, pass the last model as after.",
            json!({"type":"object","properties":{"after":model_schema()},"additionalProperties":false}),
            30_000,
        ),
    ];
    specs
        .into_iter()
        .map(|(kind, name, description, parameters, timeout_ms)| {
            let scheduling = if matches!(kind, NativeTool::Wait) {
                ToolScheduling::ExclusiveFinal
            } else {
                ToolScheduling::Exclusive
            };
            Ok(ToolRegistration {
                output: None,
                definition: ToolDefinition::new(name, description, parameters)?
                    .with_scheduling(scheduling)
                    .with_program_role(rsi_tools_protocol::ToolProgramRole::Callable),
                run_policy: rsi_tools_protocol::ToolRunPolicy::execution(Duration::from_millis(
                    timeout_ms,
                )),
                executor: Arc::new(NativeExecutor {
                    kind,
                    turns: turns.clone(),
                }),
            })
        })
        .collect()
}

fn message_schema() -> Value {
    json!({
        "type":"object",
        "properties":{
            "target":{"type":"string","minLength":1,"maxLength":MAXIMUM_AGENT_IDENTIFIER_BYTES},
            "message":{"type":"string","minLength":1}
        },
        "required":["target","message"],
        "additionalProperties":false
    })
}

fn target_schema() -> Value {
    json!({
        "type":"object",
        "properties":{"target":{"type":"string","minLength":1,"maxLength":MAXIMUM_AGENT_IDENTIFIER_BYTES}},
        "required":["target"],
        "additionalProperties":false
    })
}

impl NativeExecutor {
    async fn spawn(
        &self,
        arguments: &Value,
        execution: &ToolExecution,
        caller: &AgentCallerAuthority,
        fork: bool,
        roles: &SpawnRoles,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let arguments: SpawnArguments = parse(arguments)?;
        let role = arguments
            .role
            .map(|name| match roles {
                SpawnRoles::Workspace(resolver) => {
                    Ok(rsi_agent_turn_protocol::SpawnRoleSelection::Reference {
                        reference: rsi_agent_session_protocol::SpawnRoleReference {
                            provider: "rsi.agents".into(),
                            name,
                        },
                        resolver: resolver.clone(),
                    })
                }
                SpawnRoles::Inline(roles) => roles
                    .iter()
                    .find(|role| role.name == name)
                    .cloned()
                    .map(Into::into)
                    .ok_or_else(|| {
                        rsi_tools_protocol::ToolError::InvalidInput(
                            "unknown configured role".into(),
                        )
                    }),
            })
            .transpose()?;
        let id = invocation_id(caller)?;
        match self
            .turns
            .spawn_agent(SpawnAgentRequest {
                output_contract: None,
                role,
                model: arguments.model,
                reasoning_effort: arguments.reasoning_effort,
                cancellation: execution.cancellation.clone(),
                caller: caller.clone(),
                child_session_id: SessionId::new(format!("agent-{id}"))
                    .expect("bounded hexadecimal ID"),
                task_name: arguments.task_name,
                message_id: message_id(&id),
                message: arguments.message,
                fork_turns: if fork {
                    ForkTurnSelection::All
                } else {
                    ForkTurnSelection::None
                },
            })
            .await
        {
            Ok(child) => tool_ok(json!({
                "session_id":child.session_id.as_str(),
                "message_id":child.message.message_id.as_str(),
                "path":child.path.segments(),
            })),
            Err(error) => tool_error("spawn_failed", error.to_string()),
        }
    }

    async fn send(
        &self,
        arguments: &Value,
        execution: &ToolExecution,
        caller: &AgentCallerAuthority,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let arguments: MessageArguments = parse(arguments)?;
        let target = match SessionId::new(arguments.target) {
            Ok(target) => target,
            Err(error) => return tool_error("invalid_target", error.to_string()),
        };
        match self
            .turns
            .send_agent_message(SendAgentMessage {
                cancellation: execution.cancellation.clone(),
                caller: caller.clone(),
                target_session_id: target,
                message_id: message_id(&invocation_id(caller)?),
                message: arguments.message,
            })
            .await
        {
            Ok(receipt) => tool_ok(json!({
                "message_id":receipt.message_id.as_str(),
                "state":message_state_name(&receipt.state),
            })),
            Err(error) => tool_error("send_failed", error.to_string()),
        }
    }

    async fn wait(
        &self,
        arguments: &Value,
        execution: &ToolExecution,
        caller: &AgentCallerAuthority,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let arguments: WaitArguments = parse(arguments)?;
        let timeout_ms = match validate_wait_timeout(arguments.timeout_ms) {
            Ok(timeout_ms) => timeout_ms,
            Err(message) => {
                return tool_error("invalid_timeout", message);
            }
        };
        let Some(parking) = execution.extension::<ToolLaneParkingAuthority>() else {
            return tool_error(
                "missing_lane_authority",
                "wait_agent requires executor lane-parking authority",
            );
        };
        let parked = match parking.park().await {
            Ok(parked) => parked,
            Err(error) => return tool_error("park_failed", error.to_string()),
        };
        let result = self
            .turns
            .wait_agent(
                caller,
                Duration::from_millis(timeout_ms),
                execution.cancellation.clone(),
            )
            .await;
        parked.resume(execution.cancellation.clone()).await?;
        map_wait_result(result)
    }

    async fn interrupt(
        &self,
        arguments: &Value,
        execution: &ToolExecution,
        caller: &AgentCallerAuthority,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let arguments: TargetArguments = parse(arguments)?;
        let target = match SessionId::new(arguments.target) {
            Ok(target) => target,
            Err(error) => return tool_error("invalid_target", error.to_string()),
        };
        match self
            .turns
            .interrupt_agent(caller, &target, execution.cancellation.clone())
            .await
        {
            Ok(result) => tool_ok(json!({
                "accepted":result.accepted,
                "already_terminal":result.already_terminal,
            })),
            Err(error) => tool_error("interrupt_failed", error.to_string()),
        }
    }

    async fn list(
        &self,
        arguments: &Value,
        caller: &AgentCallerAuthority,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let _: ListArguments = parse(arguments)?;
        match self.turns.list_agents(caller).await {
            Ok(roster) => tool_ok(json!({
                "agents":roster.agents,
                "self":caller.session_id(),
                "running":roster.running,
                "limit":roster.limit,
            })),
            Err(error) => tool_error("list_failed", error.to_string()),
        }
    }
}

fn validate_wait_timeout(timeout_ms: Option<u64>) -> Result<u64, String> {
    let timeout_ms = timeout_ms.unwrap_or(DEFAULT_WAIT_MS);
    if timeout_ms == 0 || timeout_ms > MAXIMUM_WAIT_MS {
        return Err(format!("timeout_ms must be within 1..={MAXIMUM_WAIT_MS}"));
    }
    Ok(timeout_ms)
}

fn map_wait_result(
    result: rsi_agent_turn_protocol::Result<AgentWaitResult>,
) -> rsi_tools_protocol::Result<ToolResult> {
    match result {
        Ok(result) => tool_ok(json!({"timedOut":result==AgentWaitResult::TimedOut})),
        Err(TurnError::Cancelled) => Err(rsi_tools_protocol::ToolError::Cancelled),
        Err(error) => tool_error("wait_failed", error.to_string()),
    }
}

const fn message_state_name(state: &MessageState) -> &'static str {
    match state {
        MessageState::Pending => "pending",
        MessageState::Claimed { .. } => "claimed",
        MessageState::Discarded { .. } => "discarded",
    }
}

// The complete policy has at most 64 manual routes and two automatic
// ones. Merge it with the ordered provider pages, including fully hidden pages.
async fn configured_routes(
    models: &dyn LanguageModels,
    allowed: &[rsi_ai_protocol::ModelRef],
    mut after: Option<rsi_ai_protocol::ModelRef>,
) -> Result<Vec<rsi_ai_protocol::ModelRef>, rsi_ai_protocol::ModelsError> {
    let mut routes = Vec::new();
    let Some(last) = allowed.last() else {
        return Ok(routes);
    };
    while after.as_ref().is_none_or(|cursor| cursor < last) {
        let mut page = models
            .list_models(after.as_ref(), MAX_LANGUAGE_MODEL_PAGE)
            .await?;
        if page.has_more {
            after = page.models.last().cloned();
        }
        page.models
            .retain(|route| allowed.binary_search(route).is_ok());
        routes.extend(page.models);
        if !page.has_more {
            break;
        }
    }
    Ok(routes)
}

#[async_trait]
impl ToolExecutor for NativeExecutor {
    fn read_only(&self) -> bool {
        matches!(self.kind, NativeTool::Models(_) | NativeTool::List)
    }

    async fn execute(
        &self,
        arguments: ToolArguments,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let Some(caller) = execution.extension::<AgentCallerAuthority>() else {
            return tool_error(
                "missing_agent_caller",
                "Agent control Tool requires a live Agent caller",
            );
        };
        match &self.kind {
            NativeTool::Models(models) => {
                let args: ModelsArguments = parse(&arguments)?;
                let allowed = match self.turns.subagent_models(&caller) {
                    Ok(routes) => routes,
                    Err(error) => return tool_error("list_failed", error.to_string()),
                };
                match configured_routes(models.as_ref(), &allowed, args.after).await {
                    Ok(routes) => tool_ok(
                        json!({"selection":caller.source_selection(),"models":routes,"has_more":false}),
                    ),
                    Err(error) => tool_error("list_failed", error.to_string()),
                }
            }
            NativeTool::Spawn { fork, roles } => {
                self.spawn(&arguments, &execution, &caller, *fork, roles)
                    .await
            }
            NativeTool::Send => self.send(&arguments, &execution, &caller).await,
            NativeTool::Wait => self.wait(&arguments, &execution, caller.as_ref()).await,
            NativeTool::Interrupt => {
                self.interrupt(&arguments, &execution, caller.as_ref())
                    .await
            }
            NativeTool::List => self.list(&arguments, caller.as_ref()).await,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SpawnArguments {
    role: Option<String>,
    model: Option<rsi_ai_protocol::ModelRef>,
    reasoning_effort: Option<rsi_ai_protocol::ReasoningEffortId>,
    task_name: String,
    message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MessageArguments {
    target: String,
    message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetArguments {
    target: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WaitArguments {
    timeout_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArguments {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelsArguments {
    after: Option<rsi_ai_protocol::ModelRef>,
}

fn parse<T: DeserializeOwned>(value: &Value) -> rsi_tools_protocol::Result<T> {
    T::deserialize(value)
        .map_err(|error| rsi_tools_protocol::ToolError::InvalidInput(error.to_string()))
}

// A provider may reuse a call ID on a later Step. The started effect identifies
// this invocation, and one bounded key supplies both names for spawn retries.
fn invocation_id(caller: &AgentCallerAuthority) -> rsi_tools_protocol::Result<String> {
    let effect = caller.tool_effect_id().ok_or_else(|| {
        rsi_tools_protocol::ToolError::Execution("Agent mutation requires a started Tool".into())
    })?;
    Ok(invocation_key(
        caller.session_id().as_str(),
        caller.turn_id().as_str(),
        effect.as_str(),
    ))
}
fn invocation_key(session: &str, turn: &str, effect: &str) -> String {
    use std::fmt::Write as _;
    let mut digest = Sha256::new();
    for field in [session, turn, effect] {
        digest.update(field.as_bytes());
        digest.update([0]);
    }
    let mut key = String::with_capacity(24);
    for byte in &digest.finalize()[..12] {
        write!(key, "{byte:02x}").expect("String write");
    }
    key
}
fn message_id(key: &str) -> MessageId {
    MessageId::new(format!("message-{key}")).expect("bounded hexadecimal ID")
}

fn tool_ok(value: Value) -> rsi_tools_protocol::Result<ToolResult> {
    ToolResult::new(value, vec![], false)
}

fn tool_error(code: &str, message: impl Into<String>) -> rsi_tools_protocol::Result<ToolResult> {
    let message = message.into();
    ToolResult::new(
        json!({"error":{"code":code,"message":message}}),
        vec![ToolContent::Text {
            text: format!("Error: {message}"),
        }],
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn inline_role_admission_charges_the_retained_configuration() {
        use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
        let runtime = Runtime::default();
        let prepare = |count, bytes| {
            let roles = (0..count)
                .map(|index| {
                    (
                        format!("role-{index}"),
                        json!({"persona": "x".repeat(bytes)}),
                    )
                })
                .collect::<serde_json::Map<_, _>>();
            runtime.prepare(
                ResolvedFactory::linked(
                    "agent-tools",
                    "1",
                    UpdateMode::Replayable,
                    Arc::new(AgentToolsFactory),
                ),
                json!({"markdown_agents": true, "roles": roles}),
            )
        };
        prepare(32, 12).expect("a small full catalog fits the default prepared-state limit");
        assert!(matches!(prepare(33, 12), Err(MetaError::InvalidInput(_))));
        assert!(matches!(
            prepare(9, rsi_agent_session_protocol::MAXIMUM_DELEGATION_PERSONA_BYTES),
            Err(MetaError::PayloadTooLarge { maximum }) if maximum == runtime.limits().payloads.maximum_prepared_state_bytes
        ));
    }

    #[test]
    fn role_schema_tracks_the_configured_definition_source() {
        let empty = [];
        assert!(role_schema(&empty, false).is_none());
        let inline = parse_config(&json!({"roles":{"review":{}}})).unwrap().roles;
        assert_eq!(
            role_schema(&inline, false).unwrap()["enum"],
            json!(["review"])
        );
        let dynamic = role_schema(&empty, true).unwrap();
        assert!(dynamic.get("enum").is_none());
        assert!(
            !dynamic["description"]
                .as_str()
                .unwrap()
                .contains("Inline roles: .")
        );
    }

    #[test]
    fn model_delegation_selects_history_by_tool_name() {
        assert!(parse_config(&json!({"read_structured_results":true})).is_err());
        let schema = spawn_schema(role_schema(&[], true));
        let selection = schema["properties"]["model"]["description"]
            .as_str()
            .unwrap();
        let role = selection.find("role").unwrap();
        let default = selection.find("default").unwrap();
        let parent = selection.find("parent").unwrap();
        assert!(role < default && default < parent);
        let mut request = json!({"task_name":"test","message":"inspect logs"});
        assert!(parse::<SpawnArguments>(&request).is_ok());
        for field in ["fork_turns", "output_schema"] {
            request[field] = json!("all");
            assert!(parse::<SpawnArguments>(&request).is_err());
            request.as_object_mut().unwrap().remove(field);
        }
        assert!(parse::<ListArguments>(&json!({"scope":"children"})).is_err());
        assert_eq!(
            map_wait_result(Ok(AgentWaitResult::Input)).unwrap().value,
            json!({"timedOut":false})
        );
        assert_eq!(
            map_wait_result(Ok(AgentWaitResult::TimedOut))
                .unwrap()
                .value,
            json!({"timedOut":true})
        );
    }
    #[test]
    fn one_effect_key_binds_child_and_message_to_the_exact_invocation() {
        let first = invocation_key("session-a", "turn-a", "effect-1");
        assert_eq!(first, invocation_key("session-a", "turn-a", "effect-1"));
        assert_ne!(first, invocation_key("session-b", "turn-a", "effect-1"));
        assert_ne!(first, invocation_key("session-a", "turn-b", "effect-1"));
        assert_ne!(first, invocation_key("session-a", "turn-a", "effect-2"));
    }

    #[test]
    fn model_schemas_accept_every_protocol_valid_agent_identifier() {
        let maximum = rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES;
        assert_eq!(
            message_schema()["properties"]["target"]["maxLength"],
            maximum
        );
        assert_eq!(
            target_schema()["properties"]["target"]["maxLength"],
            maximum
        );
    }

    #[test]
    fn wait_timeout_rejects_invalid_model_values() {
        assert_eq!(validate_wait_timeout(None).unwrap(), DEFAULT_WAIT_MS);
        assert_eq!(
            validate_wait_timeout(Some(MAXIMUM_WAIT_MS)).unwrap(),
            MAXIMUM_WAIT_MS
        );
        assert!(validate_wait_timeout(Some(0)).is_err());
        assert!(validate_wait_timeout(Some(MAXIMUM_WAIT_MS + 1)).is_err());
        assert!(SessionId::new("contains whitespace").is_err());
    }

    #[test]
    fn kernel_wait_cancellation_stays_a_tool_cancellation() {
        assert_eq!(
            map_wait_result(Err(TurnError::Cancelled)).unwrap_err(),
            rsi_tools_protocol::ToolError::Cancelled
        );
    }
}

#[cfg(test)]
mod model_tests {
    use super::*;
    use rsi_ai_protocol::{LanguageModelDescription, LanguageModelPage, ModelRef, ModelsError};

    #[derive(Debug)]
    struct Catalog(Vec<ModelRef>);

    #[async_trait]
    impl LanguageModels for Catalog {
        async fn describe_model(
            &self,
            _: &ModelRef,
        ) -> Result<LanguageModelDescription, ModelsError> {
            unreachable!("discovery should enumerate pages, without a request per route")
        }
        async fn list_models(
            &self,
            after: Option<&ModelRef>,
            limit: usize,
        ) -> Result<LanguageModelPage, ModelsError> {
            let routes = &self.0[self
                .0
                .partition_point(|route| after.is_some_and(|after| route <= after))..];
            Ok(LanguageModelPage {
                models: routes.iter().take(limit).cloned().collect(),
                has_more: routes.len() > limit,
                display_names: BTreeMap::new(),
            })
        }
    }

    #[tokio::test]
    async fn hidden_pages_do_not_end_model_discovery_or_leak_routes() {
        let catalog = Catalog(
            (0..=MAX_LANGUAGE_MODEL_PAGE + 2)
                .map(|i| ModelRef::new("test", format!("model-{i:04}")).unwrap())
                .collect(),
        );
        let allowed = &catalog.0[MAX_LANGUAGE_MODEL_PAGE + 1..];
        assert_eq!(
            configured_routes(&catalog, allowed, None).await.unwrap(),
            allowed
        );
        assert_eq!(
            configured_routes(&catalog, allowed, Some(allowed[0].clone()))
                .await
                .unwrap(),
            &allowed[1..]
        );
        assert!(
            configured_routes(&catalog, &[], None)
                .await
                .unwrap()
                .is_empty()
        );
    }
}
