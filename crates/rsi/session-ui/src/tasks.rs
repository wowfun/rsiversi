use super::{
    ActionInput, ActionTarget, BoxFuture, Context, Deserialize, FieldWindow, Result, Serialize,
    SessionController, SurfaceRenderer, UiAction, UiElement, UiError, UiView, controller,
};
use rsi_agent_goal::{GoalAction as Control, GoalPhase, GoalState};
use rsi_agent_session_protocol::{CommandRevision, DomainRequestId, ProjectionCursor};
use rsi_client::GoalOperation;
use rsi_goal::GoalControl;

#[derive(Debug)]
pub(super) struct GoalCard;
impl SurfaceRenderer for GoalCard {
    fn model(&self, target: Context) -> BoxFuture<'_, Result<rsi_ui::UiModel>> {
        Box::pin(async move {
            Ok(rsi_ui::UiModel::standard(
                goal_view(controller(&target)?.as_ref()).await?,
            ))
        })
    }
}
fn text(value: impl Into<String>) -> UiElement {
    UiElement::Text { text: value.into() }
}
fn field(label: &str, value: impl Into<String>) -> UiElement {
    UiElement::Field {
        label: label.into(),
        value: value.into(),
    }
}

fn goal_evidence(elements: &mut Vec<UiElement>, goal: &rsi_agent_goal::Goal) {
    if let Some(reason) = &goal.reason
        && goal
            .report
            .as_ref()
            .is_none_or(|report| &report.evidence != reason)
    {
        elements.push(text(reason));
    }
    if let Some(source) = &goal.completed_by {
        let source = match source {
            rsi_agent_goal::GoalCompleter::Owner => "Host owner",
            rsi_agent_goal::GoalCompleter::Participant => "Session participant",
            rsi_agent_goal::GoalCompleter::Plugin { name } => name,
        };
        elements.push(field("Completed by", source));
    }
    if let Some(report) = &goal.report {
        elements.push(field(
            "Model report",
            format!(
                "{:?} · Turn {}\n{}",
                report.kind, report.source_turn, report.evidence
            ),
        ));
    }
}

fn view(title: &str, elements: Vec<UiElement>) -> UiView {
    UiView {
        title: title.into(),
        elements,
    }
}
fn invalid(error: impl std::fmt::Display) -> UiError {
    UiError::Invalid(error.to_string())
}
fn identity() -> Result<DomainRequestId> {
    DomainRequestId::new(rsi_ui::fresh_identity("goal").map_err(invalid)?).map_err(invalid)
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum GoalInput {
    Create {
        revision: CommandRevision,
    },
    Control {
        revision: CommandRevision,
        action: Control,
    },
    Reconcile {
        request_id: DomainRequestId,
    },
}

fn goal_button(label: &str, input: GoalInput) -> UiElement {
    UiElement::Button {
        action: "goal".into(),
        label: label.into(),
        value: serde_json::to_value(input).expect("closed Goal input"),
    }
}
fn goal_driving(elements: &mut Vec<UiElement>, live: &rsi_goal::GoalLiveState) -> Option<bool> {
    if live.available {
        elements.push(field(
            "Current driving",
            if live.armed { "Armed" } else { "Disarmed" },
        ));
        if live.stage != rsi_goal::GoalDriverStage::Disarmed {
            elements.push(field("Driver", format!("{:?}", live.stage)));
        }
    } else {
        elements.push(field("Current driving", "Unavailable"));
    }
    if let Some(detail) = &live.detail {
        elements.push(text(detail));
    }
    live.available.then_some(live.armed)
}

async fn goal_view(controller: &SessionController) -> Result<UiView> {
    let mut elements = Vec::new();
    let pending = match &*controller.goal_control_state() {
        rsi_client::GoalControlState::Pending(request) => {
            let request_id = request.request_id.clone();
            elements.push(text(format!(
                "Control outcome is unresolved. Request {request_id}."
            )));
            elements.push(goal_button(
                "Check control result",
                GoalInput::Reconcile { request_id },
            ));
            true
        }
        rsi_client::GoalControlState::Rejected {
            request_id,
            diagnostic,
        } => {
            elements.push(text(format!(
                "Goal control rejected. Request {request_id}: {diagnostic}"
            )));
            false
        }
        rsi_client::GoalControlState::Idle => false,
    };
    let armed = match &*controller.goal_state() {
        Some(Ok(live)) => goal_driving(&mut elements, live),
        Some(Err(error)) => {
            elements.push(text(format!("Live Goal state unavailable: {error}")));
            None
        }
        None => {
            elements.push(text("Loading live Goal state…"));
            None
        }
    };
    let Some(cache) = controller.projection_snapshot() else {
        elements.push(text("Loading durable Goal state…"));
        return Ok(view("Goal", elements));
    };
    let snapshot = cache.snapshot();
    let Some(entry) = snapshot
        .entries()
        .iter()
        .find(|entry| entry.producer().as_str() == rsi_agent_goal::GOAL_PROJECTION)
    else {
        elements.push(text("This preset has no Goal contribution."));
        return Ok(view("Goal", elements));
    };
    let Some(value) = entry.view() else {
        elements.push(text(
            entry.failure().unwrap_or("Goal projection unavailable"),
        ));
        return Ok(view("Goal", elements));
    };
    let state = GoalState::deserialize(value.value()).map_err(invalid)?;
    state.validate().map_err(invalid)?;
    let revision = match snapshot.cursor() {
        ProjectionCursor::Draft { revision } => CommandRevision::Draft { revision },
        ProjectionCursor::Durable { control_seq, .. } => CommandRevision::Durable { control_seq },
    };
    if let Some(goal) = &state.goal {
        elements.extend([
            field("Goal", &goal.objective),
            field("Durable phase", format!("{:?}", goal.phase)),
            field(
                "Allocated rounds",
                format!("{} / {}", goal.allocated_rounds, goal.max_rounds),
            ),
        ]);
        if !goal.constraints.is_empty() {
            elements.push(field("Constraints", &goal.constraints));
        }
        if goal.phase == GoalPhase::Paused && goal.unsettled() {
            elements.push(text("The allocated round is still settling."));
        }
        goal_evidence(&mut elements, goal);
    }
    if !pending && let Some(armed) = armed {
        let goal = state.goal.as_ref();
        let owner = goal.is_some_and(|goal| goal.phase != GoalPhase::Completed)
            && controller.is_host_owner().await.unwrap_or(false);
        goal_actions(&mut elements, goal, revision, armed, owner);
    }
    Ok(view("Goal", elements))
}

fn goal_actions(
    elements: &mut Vec<UiElement>,
    goal: Option<&rsi_agent_goal::Goal>,
    revision: CommandRevision,
    armed: bool,
    owner: bool,
) {
    if let Some(goal) = goal {
        let mut control = |label: &str, action| {
            elements.push(goal_button(label, GoalInput::Control { revision, action }));
        };
        if goal.phase != GoalPhase::Completed {
            if goal.phase == GoalPhase::Active && armed {
                control(
                    "Pause after current round",
                    Control::Pause {
                        id: goal.id.clone(),
                    },
                );
            } else if goal.has_round_capacity() {
                control(
                    "Resume Goal",
                    Control::Resume {
                        id: goal.id.clone(),
                    },
                );
            }
            control(
                "Mark complete",
                Control::Complete {
                    id: goal.id.clone(),
                    source: if owner {
                        rsi_agent_goal::GoalCompleter::Owner
                    } else {
                        rsi_agent_goal::GoalCompleter::Participant
                    },
                },
            );
            if owner {
                control(
                    "Cancel automatic round",
                    Control::Cancel {
                        id: goal.id.clone(),
                    },
                );
            }
        }
        control(
            "Clear Goal",
            Control::Clear {
                id: goal.id.clone(),
            },
        );
    }
    if goal.is_none_or(|goal| goal.phase == GoalPhase::Completed) {
        for (name, label, multiline) in [
            ("objective", "Goal objective", true),
            ("constraints", "Constraints", true),
            ("rounds", "Maximum automatic rounds", false),
        ] {
            elements.push(UiElement::Input {
                name: name.into(),
                label: label.into(),
                value: String::new(),
                multiline,
            });
        }
        elements.push(text("Enter a positive round cap. Allocations are charged before execution and are not refunded. This allowance covers automatic parent Turns."));
        elements.push(goal_button(
            "Create and start Goal",
            GoalInput::Create { revision },
        ));
    }
}

// Receipt checks reuse the controller's pending request.
fn goal_request(mut input: ActionInput) -> Result<GoalOperation> {
    let choice: GoalInput = serde_json::from_value(input.value).map_err(invalid)?;
    if input
        .fields
        .keys()
        .any(|key| !matches!(key.as_str(), "objective" | "constraints" | "rounds"))
    {
        return Err(invalid("Unexpected Goal form field"));
    }
    let (expected_revision, action) = match choice {
        GoalInput::Reconcile { request_id } => {
            if !input.fields.is_empty() {
                return Err(invalid("Receipt checking accepts no fields"));
            }
            return Ok(GoalOperation::Check(request_id));
        }
        GoalInput::Control { revision, action } => (revision, action),
        GoalInput::Create { revision } => {
            let mut field = |name: &str| {
                input.fields.remove(name).ok_or_else(|| {
                    invalid("Goal creation requires objective, constraints and rounds")
                })
            };
            let objective = field("objective")?;
            let constraints = field("constraints")?;
            let rounds = field("rounds")?
                .trim()
                .parse::<std::num::NonZeroU64>()
                .map_err(|_| invalid("Maximum automatic rounds must be a positive integer"))?;
            (
                revision,
                Control::Create {
                    id: identity()?,
                    objective,
                    constraints,
                    max_rounds: Some(rounds.get()),
                },
            )
        }
    };
    Ok(GoalOperation::Submit(GoalControl {
        published_at_ms: None,
        request_id: identity()?,
        expected_revision,
        action,
    }))
}

#[derive(Debug)]
pub(super) struct GoalAction;
impl UiAction for GoalAction {
    fn invoke(
        &self,
        target: ActionTarget,
        input: ActionInput,
    ) -> BoxFuture<'static, Result<UiView>> {
        Box::pin(async move {
            let controller = controller(target.context())?;
            let request = goal_request(input);
            let control_requested = request.is_ok();
            let result = match request {
                Ok(operation) => controller.goal_operation(operation).await.map_err(invalid),
                Err(error) => Err(error),
            };
            let mut result_view = goal_view(&controller).await?;
            if let Err(error) = result
                && (!control_requested
                    || matches!(
                        *controller.goal_control_state(),
                        rsi_client::GoalControlState::Idle
                    ))
            {
                result_view
                    .elements
                    .insert(0, text(format!("Goal control: {error}")));
            }
            Ok(result_view)
        })
    }
}

#[derive(Debug)]
pub(super) struct JobsCard;
impl SurfaceRenderer for JobsCard {
    fn model(&self, target: Context) -> BoxFuture<'_, Result<rsi_ui::UiModel>> {
        Box::pin(async move {
            Ok(rsi_ui::UiModel::standard(
                jobs_view(controller(&target)?.as_ref(), None).await?,
            ))
        })
    }
}
fn jobs_button(label: &str, page: Option<rsi_agent_turn_protocol::TurnJobsRequest>) -> UiElement {
    UiElement::Button {
        action: "jobs".into(),
        label: label.into(),
        value: serde_json::to_value(page).expect("closed Jobs input"),
    }
}
async fn jobs_view(
    controller: &SessionController,
    request: Option<rsi_agent_turn_protocol::TurnJobsRequest>,
) -> Result<UiView> {
    let mut elements = vec![text(
        "Current active Turn only. Status is process-local; reading it does not report, wait for or control a job.",
    )];
    match controller.jobs(request).await {
        Ok(Some(snapshot)) => {
            let page = snapshot.page();
            elements.push(field("Turn", page.turn_id.to_string()));
            elements.push(field("Scope generation", page.generation.to_string()));
            if page.jobs.is_empty() {
                elements.push(text("No jobs in this active Turn."));
            }
            for job in &page.jobs {
                let mut row = format!(
                    "{} · {:?}\n{} · {}\nReported: {} · Output retained: {}",
                    job.name, job.status, job.id, job.producer, job.reported, job.output_retained
                );
                if let Some(terminal) = &job.terminal {
                    let value = serde_json::to_string(terminal).map_err(invalid)?;
                    let preview = FieldWindow::text(&value, 0, 512).map_err(invalid)?;
                    row.push('\n');
                    row.push_str(&preview.text);
                    if preview.more {
                        row.push_str(" … (diagnostic shortened)");
                    }
                }
                elements.push(UiElement::Code { text: row });
            }
            if page.has_more {
                elements.push(jobs_button(
                    "Next Jobs page",
                    Some(rsi_agent_turn_protocol::TurnJobsRequest {
                        turn_id: page.turn_id.clone(),
                        generation: Some(page.generation),
                        after: page.jobs.last().map(|job| job.id.clone()),
                        limit: 16,
                    }),
                ));
            }
        }
        Ok(None) => elements.push(text(
            "No active Turn. Jobs are unavailable after their Turn finishes.",
        )),
        Err(error) => elements.push(text(format!("Current-Turn Jobs unavailable: {error}"))),
    }
    elements.push(jobs_button("Refresh current Turn", None));
    Ok(view("Current-Turn Jobs", elements))
}
#[derive(Debug)]
pub(super) struct JobsAction;
impl UiAction for JobsAction {
    fn invoke(
        &self,
        target: ActionTarget,
        input: ActionInput,
    ) -> BoxFuture<'static, Result<UiView>> {
        Box::pin(async move {
            if !input.fields.is_empty() {
                return Err(invalid("Jobs status accepts no form fields"));
            }
            let request = serde_json::from_value(input.value).map_err(invalid)?;
            tokio::select! { biased;
                () = target.cancelled() => Err(UiError::Retired),
                () = target.view_closed() => Err(UiError::Retired),
                result = async { jobs_view(controller(target.context())?.as_ref(), request).await } => result,
            }
        })
    }
}

#[cfg(test)]
mod goal_card_tests {
    use super::*;
    use rsi_agent_goal::{GoalReport, GoalReportKind, RoundOutcome, RoundSettlement};
    use rsi_agent_session_protocol::TurnId;

    #[test]
    fn unavailable_driving_cannot_offer_resume_or_show_an_inherited_stage() {
        let mut elements = Vec::new();
        let mut live = rsi_goal::GoalLiveState::default();
        assert_eq!(goal_driving(&mut elements, &live), Some(false));
        assert!(
            matches!(elements.as_slice(), [UiElement::Field { value, .. }] if value == "Disarmed")
        );

        elements.clear();
        live.available = false;
        live.detail = Some("Driver stopped".into());
        assert_eq!(goal_driving(&mut elements, &live), None);
        assert!(matches!(elements.as_slice(),
            [UiElement::Field { value, .. }, UiElement::Text { text }]
            if value == "Unavailable" && text == "Driver stopped"));

        elements.clear();
        live.available = true;
        live.stage = rsi_goal::GoalDriverStage::Stopping;
        assert_eq!(goal_driving(&mut elements, &live), Some(false));
        assert!(matches!(&elements[1], UiElement::Field { value, .. } if value == "Stopping"));
    }

    #[test]
    fn goal_forms_allocate_identities_only_on_submission_and_preserve_the_revision() {
        let revision = CommandRevision::Draft { revision: 7 };
        let render = || {
            let mut elements = Vec::new();
            goal_actions(&mut elements, None, revision, false, false);
            let UiElement::Button { value, .. } = elements.pop().unwrap() else {
                panic!()
            };
            value
        };
        let value = render();
        assert_eq!(value, render());
        assert_eq!(
            value,
            serde_json::json!({"kind":"create","revision":revision})
        );
        let form = |rounds: &str| ActionInput {
            value: value.clone(),
            fields: [
                ("objective".into(), "Investigate".into()),
                ("constraints".into(), String::new()),
                ("rounds".into(), rounds.into()),
            ]
            .into(),
        };
        let submit = |rounds| {
            let GoalOperation::Submit(request) = goal_request(form(rounds)).unwrap() else {
                panic!()
            };
            request
        };
        let first = submit("02");
        let second = submit("2");
        assert_eq!(first.expected_revision, revision);
        assert_ne!(first.request_id, second.request_id);
        assert!(
            matches!(first.action, Control::Create { max_rounds:Some(2), objective, .. } if objective == "Investigate")
        );
        for bad in ["0", "-1", "", "3.5", "18446744073709551616"] {
            assert!(goal_request(form(bad)).is_err());
        }
        let mut missing = form("2");
        missing.fields.remove("constraints");
        assert!(goal_request(missing).is_err());
        let reconcile = ActionInput {
            value: serde_json::json!({"kind":"reconcile","request_id":first.request_id}),
            fields: std::collections::BTreeMap::new(),
        };
        assert!(
            matches!(goal_request(reconcile), Ok(GoalOperation::Check(id)) if id == first.request_id)
        );
    }

    #[test]
    fn the_card_displays_each_reason_once_and_keeps_the_model_report_source() {
        for outcome in [RoundOutcome::Completed, RoundOutcome::Failed] {
            let mut state = GoalState::default();
            state
                .apply(
                    Control::Create {
                        id: DomainRequestId::new("goal").unwrap(),
                        objective: "Review the draft".into(),
                        constraints: String::new(),
                        max_rounds: Some(2),
                    },
                    2,
                    false,
                )
                .unwrap();
            let goal = state.goal.as_mut().unwrap();
            goal.reserve().unwrap();
            let message = goal.reservation.as_ref().unwrap().message_id.clone();
            let turn = TurnId::new("review-turn").unwrap();
            goal.record_report(GoalReport {
                kind: GoalReportKind::Blocked,
                evidence: "Awaiting the editor".into(),
                source_turn: turn.clone(),
            })
            .unwrap();
            goal.settle(
                &message,
                RoundSettlement::Turn {
                    turn_id: turn,
                    outcome,
                },
            )
            .unwrap();
            let mut elements = Vec::new();
            goal_evidence(&mut elements, goal);
            let visible = serde_json::to_string(&elements).unwrap();
            assert_eq!(visible.matches("Awaiting the editor").count(), 1);
            assert!(visible.contains("Blocked · Turn review-turn"));
            assert_eq!(
                visible.contains("its model report is unverified"),
                outcome == RoundOutcome::Failed
            );
        }
    }
}
