use super::{
    CODEC_VERSION, DOMAIN, MODE, MUTATE, VIEW,
    board::{Board, Change, Mutation, Status},
    tools,
};
use async_trait::async_trait;
use rsi_agent_composition_protocol::{
    BeforeStepContext, BeforeStepContributor, BeforeStepOutput, ContributionError,
    ContributionKind, ContributionRegistrarContract, ContributionRegistration, ContributionResult,
    DomainDefinition, DomainForkPolicy, DomainHandle, DomainReferencePolicy,
    DomainRegistrarContract, SessionCommand, SessionCommandContext, SessionCommandOutput,
    SessionCommandRegistration, SessionProjection, SessionProjectionContext, StepToolFilter,
};
use rsi_agent_session_protocol::{
    CommandArguments, ContributionId, DomainIdentity, DomainStateView, ProjectionValue,
    SessionCommandDescriptor, SessionError, SessionHeader, SessionId,
};
use rsi_agent_turn_protocol::{TurnService, TurnServiceContract};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_tools_protocol::ToolRegistrarContract;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Registers the root board, mode command, projection and Agent Tools together.
#[derive(Clone, Copy, Debug, Default)]
pub struct TeamFactory;

#[derive(Debug)]
pub(super) struct Team {
    pub turns: Arc<dyn TurnService>,
    pub state: DomainHandle<Board>,
}

fn invalid(message: impl std::fmt::Display) -> ContributionError {
    ContributionError::Invalid(message.to_string())
}

fn activation(message: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(message.to_string())
}

fn current(domains: &[DomainStateView]) -> ContributionResult<&DomainStateView> {
    domains
        .iter()
        .find(|v| v.snapshot.identity().id() == DOMAIN)
        .ok_or_else(|| invalid("Team domain is missing"))
}

pub(super) fn root(header: &SessionHeader) -> &SessionId {
    header
        .fork_origin()
        .map_or(header.session_id(), |origin| &origin.root_session_id)
}

impl Team {
    pub async fn remote(&self, root: &SessionId) -> ContributionResult<DomainStateView> {
        self.turns
            .domain_state(root, DOMAIN)
            .await
            .map_err(invalid)?
            .map(|(_, state)| state)
            .ok_or_else(|| invalid("Root Team domain is missing"))
    }
}

#[derive(Debug)]
struct Mode(DomainHandle<Board>);

#[async_trait]
impl SessionCommand for Mode {
    async fn execute(
        &self,
        context: &SessionCommandContext,
        arguments: &CommandArguments,
        _: CancellationToken,
    ) -> ContributionResult<SessionCommandOutput> {
        if context.header.fork_origin().is_some() {
            return Err(invalid("Only the root can select Team mode"));
        }
        let enabled = arguments
            .value()
            .as_bool()
            .ok_or_else(|| invalid("Expected a Team mode boolean"))?;
        let view = current(&context.domains)?;
        let mut board = self.0.decode(&view.snapshot).map_err(invalid)?;
        board.enabled = enabled;
        Ok(vec![self.0.propose(view.revision, &board).map_err(invalid)?].into())
    }
}

#[derive(Deserialize)]
struct MemberCommand {
    actor: SessionId,
    input: Mutation,
}

#[async_trait]
impl SessionCommand for Team {
    async fn execute(
        &self,
        context: &SessionCommandContext,
        arguments: &CommandArguments,
        _: CancellationToken,
    ) -> ContributionResult<SessionCommandOutput> {
        let MemberCommand { actor, input } =
            MemberCommand::deserialize(arguments.value()).map_err(invalid)?;
        let root = context.header.session_id();
        let view = current(&context.domains)?;
        let board = self.state.decode(&view.snapshot).map_err(invalid)?;
        if let Mutation::Update {
            change: Change::Reassign { owner: Some(owner) },
            ..
        } = &input
            && &actor == root
            && owner != root
            && !self
                .turns
                .tree_sessions(root)
                .await
                .map_err(invalid)?
                .contains(owner)
        {
            return Err(invalid(
                "TEAM_UNKNOWN_MEMBER: use a Session ID from list_agents",
            ));
        }
        let next = board.apply(&actor, root, input).map_err(invalid)?;
        Ok(vec![self.state.propose(view.revision, &next).map_err(invalid)?].into())
    }
}

// Reading the flag for a Step never needs task text, graph traversal or roster discovery.
fn enabled(view: &DomainStateView) -> ContributionResult<bool> {
    if view.snapshot.identity().version() != CODEC_VERSION {
        return Err(invalid("Unsupported Team domain version"));
    }
    view.snapshot.state().value()["enabled"]
        .as_bool()
        .ok_or_else(|| invalid("Missing Team mode"))
}

#[async_trait]
impl BeforeStepContributor for Team {
    async fn prepare(
        &self,
        context: &BeforeStepContext<'_>,
        _: CancellationToken,
    ) -> ContributionResult<BeforeStepOutput> {
        if !tools::NAMES.iter().any(|name| {
            context
                .tools
                .binary_search_by(|n| n.as_str().cmp(name))
                .is_ok()
        }) {
            return Ok(BeforeStepOutput::default());
        }
        let captured = context.captured;
        let active = if let Some(origin) = captured.header.fork_origin() {
            enabled(&self.remote(&origin.root_session_id).await?)?
        } else {
            enabled(current(&captured.domains)?)?
        };
        Ok(if active {
            BeforeStepOutput {
                instructions: "Team is enabled. Check team_task_list and team_task_get, claim ready work at its current revision, then complete it. Assignment does not start an agent. The lead must wait for required teammates before answering.".into(),
                ..Default::default()
            }
        } else {
            BeforeStepOutput {
                tools: Some(StepToolFilter::except(tools::NAMES)),
                ..Default::default()
            }
        })
    }
}

#[derive(Deserialize, Serialize)]
struct Row<'a> {
    id: u32,
    revision: u32,
    #[serde(skip_deserializing, skip_serializing_if = "std::ops::Not::not")]
    blocked: bool,
    subject: &'a str,
    status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    owner: Option<&'a str>,
}

#[derive(Serialize)]
struct Summary<'a> {
    enabled: bool,
    total: usize,
    completed: usize,
    tasks: Vec<Row<'a>>,
}

#[async_trait]
impl SessionProjection for Team {
    async fn project(
        &self,
        context: &SessionProjectionContext,
        _: CancellationToken,
    ) -> ContributionResult<ProjectionValue> {
        if context.header().fork_origin().is_some() {
            return ProjectionValue::new(serde_json::Value::Null).map_err(invalid);
        }
        let view = current(context.domains())?;
        let enabled = enabled(view)?;
        summary(enabled, tasks(view)?)
    }
}

fn tasks(view: &DomainStateView) -> ContributionResult<&[serde_json::Value]> {
    view.snapshot.state().value()["tasks"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| invalid("Missing Team tasks"))
}

fn find(tasks: &[serde_json::Value], id: u64) -> Option<&serde_json::Value> {
    let index = tasks
        .binary_search_by_key(&Some(id), |task| task["id"].as_u64())
        .ok()?;
    Some(&tasks[index])
}

/// Borrows just the requested revision's description from a root Team snapshot.
///
/// # Errors
/// Reports an unsupported board codec or malformed data in the selected fields.
pub fn task_description(
    view: &DomainStateView,
    id: u32,
    revision: u32,
) -> ContributionResult<Option<&str>> {
    if !enabled(view)? {
        return Ok(None);
    }
    let Some(task) = find(tasks(view)?, id.into()).filter(|t| t["revision"] == revision) else {
        return Ok(None);
    };
    let text = task["description"]
        .as_str()
        .ok_or_else(|| invalid("Missing Team task description"))?;
    super::board::text(text, super::DESCRIPTION_LIMIT).map_err(invalid)?;
    Ok(Some(text))
}

fn summary(enabled: bool, tasks: &[serde_json::Value]) -> ContributionResult<ProjectionValue> {
    let mut summary = Summary {
        enabled,
        total: tasks.len(),
        completed: 0,
        tasks: if enabled {
            Vec::with_capacity(tasks.len())
        } else {
            vec![]
        },
    };
    for task in tasks {
        if enabled {
            let mut row = Row::deserialize(task).map_err(invalid)?;
            if row.status == Status::Pending
                && let Some(dependencies) = task["blocked_by"].as_array()
            {
                row.blocked = dependencies.iter().any(|id| {
                    id.as_u64()
                        .and_then(|id| find(tasks, id))
                        .is_none_or(|dep| dep["status"] != "completed")
                });
            }
            summary.completed += usize::from(row.status == Status::Completed);
            summary.tasks.push(row);
        } else {
            summary.completed += usize::from(task["status"] == "completed");
        }
    }
    summary.tasks.sort_unstable_by_key(|row| match row.status {
        Status::InProgress => (0, row.id),
        Status::Pending => (1, row.id),
        Status::Completed => (2, u32::MAX - row.id),
    });
    match ProjectionValue::encode(&summary) {
        Err(SessionError::TooLarge { .. }) => {
            summary.tasks.truncate(16);
            ProjectionValue::encode(&summary).map_err(invalid)
        }
        result => result.map_err(invalid),
    }
}

fn command(
    id: &str,
    name: &str,
    description: &str,
    draft: bool,
    callback: Arc<dyn SessionCommand>,
) -> rsi_meta::Result<SessionCommandRegistration> {
    let descriptor = SessionCommandDescriptor::new(
        ContributionId::new(id).map_err(activation)?,
        name,
        description,
        draft,
        None,
    )
    .map_err(activation)?;
    Ok(SessionCommandRegistration::new(descriptor, callback))
}

#[async_trait]
impl PluginFactory for TeamFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() {
            return Err(MetaError::InvalidInput(
                "Team takes no configuration".into(),
            ));
        }
        Ok(PreparedActivation::new(ConfigValue::Null)
            .requiring_local::<DomainRegistrarContract>()
            .requiring_local::<ContributionRegistrarContract>()
            .requiring_local::<ToolRegistrarContract>()
            .requiring_local::<TurnServiceContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let definition = DomainDefinition::new(
            DomainIdentity::new(DOMAIN, CODEC_VERSION).map_err(activation)?,
            &Board::default(),
            |b| b.validate().map_err(str::to_owned),
            DomainReferencePolicy::Visit(Board::references),
        )
        .map_err(activation)?
        .with_fork_policy(DomainForkPolicy::ResetToInitial);
        let context = plan.context().registration_context()?;
        let (state, domain_lease) = definition
            .register(plan.local::<DomainRegistrarContract>()?.as_ref(), &context)
            .map_err(activation)?;
        let mode = command(
            MODE,
            "team",
            "Select Team mode for this Session",
            true,
            Arc::new(Mode(state.clone())),
        )?;
        let team = Arc::new(Team {
            turns: plan.local::<TurnServiceContract>()?,
            state,
        });
        let mutate = command(
            MUTATE,
            "team-task",
            "Update a shared task",
            false,
            team.clone(),
        )?
        .agent_only();
        let registrar = plan.local::<ContributionRegistrarContract>()?;
        let mut leases = vec![];
        for (id, kind) in [
            (MODE, ContributionKind::Command(mode)),
            (MUTATE, ContributionKind::Command(mutate)),
            (VIEW, ContributionKind::Projection(team.clone())),
            (
                "rsi.team.policy",
                ContributionKind::BeforeStep(team.clone()),
            ),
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
        let tool_lease = plan
            .local::<ToolRegistrarContract>()?
            .register_batch(tools::registrations(&team).map_err(activation)?)
            .map_err(activation)?;
        plan.defer(
            "withdraw Team",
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn projection_tracks_readiness_without_copying_task_contents() {
        let mut tasks = [
            json!({"id":2,"revision":1,"subject":"Prepare","status":"in_progress","owner":"lead"}),
            json!({"id":4,"revision":3,"subject":"Publish","status":"pending","blocked_by":[2],
                   "description":"Private instructions", "write_scopes":["dist/"]}),
        ];
        let first = summary(true, &tasks).unwrap();
        let mut row =
            json!({"id":4,"revision":3,"subject":"Publish","status":"pending","blocked":true});
        assert_eq!(first.value()["tasks"][1], row);
        tasks[0]["status"] = "completed".into();
        tasks[0]["revision"] = 2.into();
        row.as_object_mut().unwrap().remove("blocked");
        assert_eq!(summary(true, &tasks).unwrap().value()["tasks"][0], row);
    }

    #[test]
    fn board_projection_prioritizes_active_work_and_retains_counts_on_overflow() {
        let mut tasks: Vec<_> = (1..=100).map(|id| json!({
            "id":id, "revision":1, "subject":"Check the build", "status":if id==98 {"in_progress"} else if id<4 {"completed"} else {"pending"}
        })).collect();
        let first = summary(true, &tasks).unwrap();
        let rows = first.value()["tasks"].as_array().unwrap();
        assert_eq!(rows.len(), 100);
        assert_eq!(rows[0]["id"], 98);
        assert_eq!(rows[1]["id"], 4);
        assert_eq!(rows[97]["id"], 3);
        assert_eq!(rows[99]["id"], 1);
        let hidden = summary(false, &tasks).unwrap();
        assert_eq!(
            hidden.value(),
            &json!({"enabled":false,"total":100,"completed":3,"tasks":[]})
        );
        for task in &mut tasks {
            task["subject"] = "🌲".repeat(200).into();
        }
        let partial = summary(true, &tasks).unwrap();
        assert_eq!(partial.value()["tasks"].as_array().unwrap().len(), 16);
        assert_eq!(partial.value()["total"], 100);
        assert_eq!(partial.value()["completed"], 3);
        assert_eq!(partial.value()["tasks"][0]["id"], 98);
    }
}
