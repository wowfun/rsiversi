use super::{
    MUTATE,
    board::{Board, Status, Task},
    plugin::Team,
};
use async_trait::async_trait;
use rsi_agent_session_protocol::ContributionId;
use rsi_agent_turn_protocol::AgentCallerAuthority;
use rsi_tools_protocol::{
    ToolContent, ToolDefinition, ToolError, ToolExecution, ToolExecutor, ToolRegistration,
    ToolResult, ToolRunPolicy, ToolScheduling,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

const CREATE: &str = "team_task_create";
const UPDATE: &str = "team_task_update";
const LEAVE: &str = "team_leave";
const GET: &str = "team_task_get";
const LIST: &str = "team_task_list";
pub(super) const NAMES: &[&str] = &[CREATE, UPDATE, LEAVE, GET, LIST];

pub(super) fn registrations(team: &Arc<Team>) -> rsi_tools_protocol::Result<Vec<ToolRegistration>> {
    let id = json!({"type":"integer","minimum":1});
    let subject = json!({"type":"string","minLength":1,"maxLength":200});
    let description = json!({"type":"string","minLength":1,"maxLength":super::DESCRIPTION_LIMIT});
    let dependencies =
        json!({"type":"array","items":id,"description":"Task IDs that must finish before claim."});
    let scopes = json!({"type":"array","items":{"type":"string"},"description":"Advisory workspace-relative file or directory prefixes."});
    [
        (CREATE, "Create a pending task with acceptance criteria on the shared board.", json!({
            "subject": subject, "description": description, "blocked_by": dependencies, "write_scopes": scopes
        }), vec!["subject", "description"]),
        (UPDATE, "Change one task at its current revision. Only the lead can reassign to a Session ID from list_agents. Omit owner when reassigning to clear ownership.", json!({
            "task_id":id,"expected_revision":id,
            "action":{"type":"string","enum":["claim","complete","release","reopen","edit","reassign","set_dependencies","delete"]},
            "subject":subject,"description":description,"blocked_by":dependencies,"write_scopes":scopes,"owner":{"type":"string"}
        }), vec!["task_id","expected_revision","action"]),
        (LEAVE, "Release all your in-progress tasks. Does not end the agent or cancel teammates.", json!({}), vec![]),
        (GET, "Read one shared task with its current revision, dependencies and write-scope overlaps.", json!({"task_id":id}), vec!["task_id"]),
        (LIST, "List shared tasks in creation order. Use next_after to continue.", json!({
            "after":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":100}
        }), vec![]),
    ].into_iter().map(|(name, description, properties, required)| {
        let schema = json!({"type":"object","properties":properties,"required":required,"additionalProperties":false});
        let scheduling = if matches!(name, GET | LIST) {
            ToolScheduling::ParallelSafe
        } else {
            ToolScheduling::Exclusive
        };
        Ok(ToolRegistration {
            definition: ToolDefinition::new(name, description, schema)?.with_scheduling(scheduling),
            output: None,
            run_policy: ToolRunPolicy::execution(Duration::from_secs(30)),
            executor: Arc::new(Executor { name, team: team.clone() }),
        })
    }).collect()
}

#[derive(Debug)]
struct Executor {
    name: &'static str,
    team: Arc<Team>,
}

fn task_view(board: &Board, task: &Task) -> Value {
    let mut value = json!(task);
    value["ready"] = Value::Bool(task.status == Status::Pending && board.ready(task));
    value["overlapping_task_ids"] = board.overlaps(task).map(Value::from).collect();
    value
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    #[serde(default)]
    after: u32,
    limit: Option<usize>,
}

fn list(board: &Board, page: Page) -> Result<Value, String> {
    let limit = page.limit.unwrap_or(20);
    if !(1..=100).contains(&limit) {
        return Err("Expected a page size of 1 to 100".into());
    }
    let start = board.tasks.partition_point(|task| task.id <= page.after);
    let end = (start + limit).min(board.tasks.len());
    let tasks = board.tasks[start..end]
        .iter()
        .map(|task| task_view(board, task))
        .collect();
    let mut result = Value::Object(serde_json::Map::new());
    result["tasks"] = Value::Array(tasks);
    if end < board.tasks.len() {
        result["next_after"] = board.tasks[end - 1].id.into();
    }
    Ok(result)
}

fn task_id(arguments: &Value) -> Result<u32, String> {
    u32::deserialize(&arguments["task_id"]).map_err(|e| e.to_string())
}

impl Executor {
    async fn run(
        &self,
        mut arguments: Value,
        caller: Arc<AgentCallerAuthority>,
    ) -> Result<Value, String> {
        if matches!(self.name, GET | LIST) {
            let view = self
                .team
                .remote(caller.header().agent_root_id())
                .await
                .map_err(|e| e.to_string())?;
            let board = self
                .team
                .state
                .decode(&view.snapshot)
                .map_err(|e| e.to_string())?;
            if !board.enabled {
                return Err(super::board::DISABLED.into());
            }
            return if self.name == GET {
                Ok(task_view(&board, board.task(task_id(&arguments)?)?))
            } else {
                list(
                    &board,
                    serde_json::from_value(arguments).map_err(|e| e.to_string())?,
                )
            };
        }
        let (operation, id) = match self.name {
            CREATE => ("create", None),
            UPDATE => ("update", Some(task_id(&arguments)?)),
            LEAVE => ("leave", None),
            _ => unreachable!("only registered Team operations"),
        };
        arguments
            .as_object_mut()
            .ok_or("Expected Team arguments")?
            .insert("op".into(), operation.into());
        let receipt = self
            .team
            .turns
            .agent_command(
                caller,
                ContributionId::new(MUTATE).expect("static command"),
                arguments,
            )
            .await
            .map_err(|e| e.to_string())?;
        if self.name == LEAVE {
            return Ok(json!({"released":true}));
        }
        let snapshot = receipt.commit().updates()[0].snapshot();
        let board = self
            .team
            .state
            .decode(snapshot)
            .map_err(|e| e.to_string())?;
        let task = match id {
            None => board.tasks.last().expect("creation appends a task"),
            Some(id) => match board.task(id) {
                Ok(task) => task,
                Err(_) => return Ok(json!({"id":id,"status":"deleted"})),
            },
        };
        Ok(task_view(&board, task))
    }
}

#[async_trait]
impl ToolExecutor for Executor {
    async fn execute(
        &self,
        arguments: Value,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        if execution.cancellation.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let caller = execution
            .extension::<AgentCallerAuthority>()
            .ok_or_else(|| ToolError::InvalidInput("Team requires an Agent caller".into()))?;
        let (value, error) = match self.run(arguments, caller).await {
            Ok(value) => (value, false),
            Err(message) => (json!({"error":message}), true),
        };
        let text = value.to_string();
        ToolResult::new(value, vec![ToolContent::Text { text }], error)
    }
}
