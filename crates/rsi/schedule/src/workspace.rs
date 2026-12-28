//! Workspace rules need no Session until their first accepted delivery.
use super::{
    ActivationPlan, AsyncMutex, DomainRequestId, MessageId, MetaError, ScheduleService, SessionId,
    display,
};
use rsi_agent_schedule::{
    DELIVERY_HISTORY_LIMIT, DeliveryHolds, Reminder, ReminderDelivery, ReminderEdit, ScheduleRule,
};
use rsi_agent_session_protocol::{AgentPresetId, ApprovalPromptPolicy};
use rsi_meta::LocalContract;
use rsi_sandbox::SandboxMode;
use rsi_storage_domain::{Domain, DomainFacilityContract, DomainSpec, Schema, Table};
use rsi_workspace_protocol::WorkspaceId;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

mod delivery;

/// Workspace schedule records in storage, independent of the Session codec.
pub const WORKSPACE_SCHEDULES_STORAGE_VERSION: u32 = 1;

/// The Host's timer owner exposed to the management API.
#[derive(Debug)]
pub struct WorkspaceScheduleContract;
impl LocalContract for WorkspaceScheduleContract {
    const KEY: &'static str = "rsi.workspace-schedules";
    type Service = ScheduleService;
}

#[derive(Debug)]
pub(super) struct WorkspaceSchedules {
    pub domain: Domain,
    pub table: Table<Task>,
    writer: AsyncMutex<()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub(super) enum Target {
    NewOnce,
    New,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub(super) enum Suspension {
    WorkspaceNotFound,
    PermissionChanged,
    TargetConflict,
    DeliveryFailed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct Ceiling {
    sandbox: SandboxMode,
    approval: ApprovalPromptPolicy,
    #[serde(skip_serializing_if = "Option::is_none")]
    preset: Option<AgentPresetId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct Attempt {
    occurrence_ms: u64,
    manual: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    follow_up: Option<MessageId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct Record {
    manual: bool,
    delivery: ReminderDelivery,
    /// None denotes the current prompt. Earlier prompts live once per task.
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct Task {
    pub revision: u64,
    pub workspace_id: WorkspaceId,
    pub target: Target,
    pub reminder: Reminder,
    reserved_session_id: SessionId,
    first_delivery_message_id: MessageId,
    ceiling: Ceiling,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending: Option<Attempt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    suspended: Option<Suspension>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    records: Vec<Record>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    prompts: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Observed {
    id: DomainRequestId,
    revision: u64,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Change {
    Create {
        workspace_id: WorkspaceId,
        target: Target,
        title: String,
        prompt: String,
        rule: ScheduleRule,
        creator_session_id: Option<SessionId>,
        new_session_interval_secs: Option<u32>,
    },
    Edit {
        id: DomainRequestId,
        revision: u64,
        patch: ReminderEdit,
        target: Option<Target>,
        workspace_id: Option<WorkspaceId>,
    },
    Delete {
        id: DomainRequestId,
        revision: u64,
    },
    Run {
        id: DomainRequestId,
        revision: u64,
    },
    ClearEnded {
        tasks: Vec<Observed>,
    },
}

#[derive(Debug, Serialize)]
pub(super) struct ChangeReceipt {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<DomainRequestId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    revision: Option<u64>,
    deleted: usize,
}

#[derive(Serialize)]
pub(super) struct Entry<'a> {
    revision: u64,
    workspace_id: &'a WorkspaceId,
    target: Target,
    reminder: &'a Reminder,
    pub(super) last_delivery: Option<&'a ReminderDelivery>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reused_session_id: Option<&'a SessionId>,
    archived: bool,
    suspended: Option<Suspension>,
    pending: bool,
    running: bool,
}

#[derive(Serialize)]
pub(super) struct History<'a> {
    records: &'a [Record],
    prompts: &'a [String],
    prompt: &'a str,
    limit: usize,
}

fn token() -> Result<String, String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(display)?;
    Ok(hex::encode(bytes))
}

fn destination() -> Result<(SessionId, MessageId), String> {
    let token = token()?;
    Ok((
        SessionId::new(format!("task-{token}")).map_err(display)?,
        MessageId::new(format!("first-{token}")).map_err(display)?,
    ))
}

impl Task {
    fn check_revision(&self, expected: u64) -> Result<(), String> {
        if self.revision != expected {
            return Err("Task changed. Review the latest version".into());
        }
        Ok(())
    }

    pub(super) fn destination(&self) -> &SessionId {
        &self.reserved_session_id
    }
    fn validate(&self, key: &str) -> Result<(), String> {
        rsi_agent_schedule::validate_reminders(std::iter::once(&self.reminder))?;
        if self.reminder.id.as_str() != key
            || self.revision == 0
            || self.reminder.title.is_none()
            || self.reminder.last_delivery.is_some()
            || (self.target == Target::New) != self.reminder.new_session_interval_secs.is_some()
            || self.records.len() > DELIVERY_HISTORY_LIMIT
            || self.prompts.len() > self.records.len()
            || self.pending.as_ref().is_some_and(|a| {
                a.occurrence_ms == 0
                    || a.follow_up.is_some() != self.reuses_session()
                    || (!a.manual && !self.reminder.active)
            })
        {
            return Err("Invalid Workspace task".into());
        }
        for record in &self.records {
            if !rsi_agent_schedule::valid_delivery(&record.delivery)
                || record.delivery.target_session_id.is_none()
                || record.prompt.is_some_and(|i| i >= self.prompts.len())
            {
                return Err("Invalid Workspace delivery".into());
            }
        }
        for text in &self.prompts {
            rsi_agent_schedule::prompt(text)?;
        }
        Ok(())
    }

    pub fn entry(
        &self,
        holds: &DeliveryHolds,
        archived: impl FnOnce(&SessionId) -> bool,
    ) -> Entry<'_> {
        let reused_session_id = self.reuses_session().then_some(&self.reserved_session_id);
        let linked = match self.target {
            Target::New => self.last_session(),
            Target::NewOnce => reused_session_id,
        };
        Entry {
            revision: self.revision,
            workspace_id: &self.workspace_id,
            target: self.target,
            reminder: &self.reminder,
            last_delivery: self.last(),
            reused_session_id,
            archived: linked.is_some_and(archived),
            suspended: self.suspended,
            pending: self.pending.is_some(),
            running: self.running(holds),
        }
    }
    pub fn history(&self) -> History<'_> {
        History {
            records: &self.records,
            prompts: &self.prompts,
            prompt: &self.reminder.prompt,
            limit: DELIVERY_HISTORY_LIMIT,
        }
    }
    fn last(&self) -> Option<&ReminderDelivery> {
        self.records.last().map(|row| &row.delivery)
    }
    fn last_session(&self) -> Option<&SessionId> {
        self.last()?.target_session_id.as_ref()
    }
    fn reuses_session(&self) -> bool {
        self.target == Target::NewOnce && self.last_session() == Some(&self.reserved_session_id)
    }
    fn running(&self, holds: &DeliveryHolds) -> bool {
        self.last_session()
            .and_then(|id| holds.get(id))
            .is_some_and(|tasks| tasks.contains(&self.reminder.id))
    }
    pub(super) fn reused_deadline(&self) -> Option<u64> {
        if self.pending.is_some() || !self.reuses_session() {
            return None;
        }
        self.due()
    }
    fn due(&self) -> Option<u64> {
        if self.suspended.is_some() {
            return None;
        }
        if self.pending.is_some() {
            return Some(0);
        }
        self.reminder.active.then(|| {
            self.reminder
                .due_ms
                .max(self.last().map_or(0, |row| row.available_ms))
        })
    }

    fn forget_prompt(&mut self, index: usize) {
        self.prompts.swap_remove(index);
        for record in &mut self.records {
            if record.prompt == Some(index) {
                record.prompt = None;
            } else if record.prompt == Some(self.prompts.len()) {
                record.prompt = Some(index);
            }
        }
    }

    fn edit(&mut self, mut patch: ReminderEdit, now: u64) -> Result<(), String> {
        if self.pending.is_some() {
            return Err("A scheduled delivery is pending".into());
        }
        if self.target == Target::NewOnce && patch.new_session_interval_secs.is_some() {
            return Err("The Session interval applies only to a new Session per delivery".into());
        }
        patch.new_session_interval_secs = patch
            .new_session_interval_secs
            .or(self.reminder.new_session_interval_secs);
        let previous = patch
            .prompt
            .as_ref()
            .filter(|next| {
                **next != self.reminder.prompt
                    && self.records.iter().any(|row| row.prompt.is_none())
            })
            .map(|_| self.reminder.prompt.clone());
        let prompt_changed = patch
            .prompt
            .as_ref()
            .is_some_and(|text| *text != self.reminder.prompt);
        self.reminder.apply(patch, now)?;
        if prompt_changed {
            if let Some(text) = previous {
                for row in &mut self.records {
                    if row.prompt.is_none() {
                        row.prompt = Some(self.prompts.len());
                    }
                }
                self.prompts.push(text);
            }
            if let Some(index) = self
                .prompts
                .iter()
                .position(|text| *text == self.reminder.prompt)
            {
                self.forget_prompt(index);
            }
        }
        self.suspended = None;
        Ok(())
    }

    fn reserve(&mut self, now: u64, manual: bool) -> Result<(), String> {
        let occurrence_ms = if manual {
            now
        } else {
            self.reminder
                .recurrence
                .latest_due(self.reminder.due_ms, now)?
        };
        let follow_up = if self.reuses_session() {
            Some(
                MessageId::new(format!("{}-{}", self.reserved_session_id, self.revision))
                    .map_err(display)?,
            )
        } else {
            None
        };
        self.pending = Some(Attempt {
            occurrence_ms,
            manual,
            follow_up,
        });
        Ok(())
    }

    fn confirm(&mut self, now: u64) -> Result<(), String> {
        let attempt = self.pending.take().expect("reserved delivery");
        if !attempt.manual {
            if let Some(next) = self.reminder.recurrence.next(attempt.occurrence_ms, now)? {
                self.reminder.due_ms = next;
            } else {
                self.reminder.active = false;
                self.reminder.consumed = true;
            }
        }
        let receipt = ReminderDelivery {
            message_id: attempt
                .follow_up
                .unwrap_or_else(|| self.first_delivery_message_id.clone()),
            target_session_id: Some(self.reserved_session_id.clone()),
            delivered_ms: now,
            occurrence_ms: attempt.occurrence_ms,
            available_ms: now.saturating_add(
                1000 * u64::from(self.reminder.new_session_interval_secs.unwrap_or(60)),
            ),
            lifetime_round: None,
        };
        if self.target == Target::New {
            (self.reserved_session_id, self.first_delivery_message_id) = destination()?;
        }
        if self.records.len() == DELIVERY_HISTORY_LIMIT
            && let Some(index) = self.records.remove(0).prompt
            && !self.records.iter().any(|row| row.prompt == Some(index))
        {
            self.forget_prompt(index);
        }
        self.records.push(Record {
            manual: attempt.manual,
            delivery: receipt,
            prompt: None,
        });
        Ok(())
    }
}

fn meta(e: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(display(e))
}

impl WorkspaceSchedules {
    pub(super) async fn open(plan: &mut ActivationPlan) -> rsi_meta::Result<Self> {
        let schema = Schema::default().table::<Task>("tasks").map_err(meta)?;
        let domain = plan
            .local::<DomainFacilityContract>()?
            .open(
                DomainSpec {
                    id: WorkspaceScheduleContract::KEY.into(),
                    backend: "base".into(),
                    version: WORKSPACE_SCHEDULES_STORAGE_VERSION,
                    maximum_records: 256,
                    ..Default::default()
                },
                schema,
            )
            .await
            .map_err(meta)?;
        let table = domain.table::<Task>("tasks").map_err(meta)?;
        for (key, task) in table.snapshot().map_err(meta)?.entries() {
            task.validate(key).map_err(meta)?;
        }
        Ok(Self {
            domain,
            table,
            writer: AsyncMutex::new(()),
        })
    }

    pub(super) fn archive_activity(
        &self,
        session: &SessionId,
    ) -> Result<Vec<(DomainRequestId, String)>, String> {
        Ok(self
            .table
            .snapshot()
            .map_err(display)?
            .entries()
            .filter(|(_, t)| {
                t.reminder.active && t.suspended.is_none() && &t.reserved_session_id == session
            })
            .map(|(_, t)| (t.reminder.id.clone(), t.reminder.label().to_owned()))
            .collect())
    }

    pub(super) fn next(
        &self,
        holds: &DeliveryHolds,
        failed: &std::collections::BTreeMap<DomainRequestId, u64>,
        archived: impl Fn(&SessionId) -> bool,
    ) -> Option<(DomainRequestId, u64)> {
        let snapshot = self.table.snapshot().ok()?;
        snapshot
            .entries()
            .filter_map(|(_, task)| {
                let at = task.due()?;
                if failed.get(&task.reminder.id) == Some(&task.revision)
                    || archived(&task.reserved_session_id)
                    || task.running(holds)
                {
                    return None;
                }
                Some((&task.reminder.id, at))
            })
            .min_by_key(|(_, at)| *at)
            .map(|(id, at)| (id.clone(), at))
    }

    pub(super) fn get(&self, id: &DomainRequestId) -> Result<Arc<Task>, String> {
        self.table
            .get(id.as_str())
            .map_err(display)?
            .ok_or_else(|| "Unknown Workspace schedule".into())
    }
    pub(super) fn observed(
        &self,
        id: &DomainRequestId,
        revision: u64,
    ) -> Result<Arc<Task>, String> {
        let task = self.get(id)?;
        task.check_revision(revision)?;
        Ok(task)
    }
    async fn save(&self, mut task: Task) -> Result<ChangeReceipt, String> {
        let id = task.reminder.id.clone();
        task.revision = task
            .revision
            .checked_add(1)
            .ok_or("Schedule revision exhausted")?;
        let revision = task.revision;
        self.table.put(id.as_str(), task).await.map_err(display)?;
        Ok(ChangeReceipt {
            id: Some(id),
            revision: Some(revision),
            deleted: 0,
        })
    }
}

impl ScheduleService {
    async fn edit_workspace_task(
        &self,
        task: &mut Task,
        target: Option<Target>,
        workspace_id: Option<WorkspaceId>,
        patch: ReminderEdit,
        now: u64,
    ) -> Result<(), String> {
        let retarget = target.is_some_and(|t| t != task.target)
            || workspace_id
                .as_ref()
                .is_some_and(|wid| wid != &task.workspace_id);
        if retarget {
            if task.pending.is_some() || task.reminder.consumed {
                return Err("Cannot retarget a pending or ended task".into());
            }
            if let Some(wid) = workspace_id {
                self.require_workspace(&wid)
                    .await
                    .map_err(Suspension::message)?;
                task.workspace_id = wid;
            }
            if let Some(t) = target {
                task.target = t;
            }
            (task.reserved_session_id, task.first_delivery_message_id) = destination()?;
            task.reminder.new_session_interval_secs = if task.target == Target::New {
                Some(task.reminder.new_session_interval_secs.unwrap_or(60))
            } else {
                None
            };
            task.suspended = None;
        }
        if !retarget
            || patch.prompt.is_some()
            || patch.title.is_some()
            || patch.rule.is_some()
            || patch.active.is_some()
            || patch
                .new_session_interval_secs
                .is_some_and(|n| Some(n) != task.reminder.new_session_interval_secs)
        {
            task.edit(patch, now)?;
        }
        Ok(())
    }
    fn request_delivery(&self, task: &mut Task, now: u64) -> Result<(), String> {
        if task.running(&self.inner.delivery_holds.borrow())
            || self.archived(&task.reserved_session_id)
        {
            return Err("Task is running or its Session is archived".into());
        }
        if task.pending.is_none() {
            if task.last().is_some_and(|row| now < row.available_ms) {
                return Err("Wait for the task's next available delivery".into());
            }
            task.reserve(now, true)?;
        } else if task.suspended.is_none() {
            return Err("A scheduled delivery is pending".into());
        }
        task.suspended = None;
        Ok(())
    }
    fn check_ended(&self, tasks: &[Observed]) -> Result<(), String> {
        let table = self.inner.workspace.table.snapshot().map_err(display)?;
        let holds = self.inner.delivery_holds.borrow();
        for row in tasks {
            let task = table
                .get(row.id.as_str())
                .ok_or("Unknown Workspace schedule")?;
            task.check_revision(row.revision)?;
            if !task.reminder.consumed || task.pending.is_some() || task.running(&holds) {
                return Err("Only ended tasks can be cleared".into());
            }
        }
        Ok(())
    }

    pub(super) async fn change(&self, change: Change) -> Result<ChangeReceipt, String> {
        let workspace = &self.inner.workspace;
        // Creation assigns a fresh identity and cannot race a revisioned write.
        let _guard = match change {
            Change::Create { .. } => None,
            _ => Some(workspace.writer.lock().await),
        };
        let now = self.inner.clock.now_ms();
        let task = match change {
            Change::Create {
                workspace_id,
                target,
                title,
                prompt,
                rule,
                creator_session_id,
                new_session_interval_secs,
            } => {
                self.require_workspace(&workspace_id)
                    .await
                    .map_err(Suspension::message)?;
                let ceiling = self.freeze(creator_session_id.as_ref()).await?;
                let id = DomainRequestId::new(format!("task-{}", token()?)).map_err(display)?;
                let interval = match target {
                    Target::New => Some(new_session_interval_secs.unwrap_or(60)),
                    Target::NewOnce if new_session_interval_secs.is_none() => None,
                    Target::NewOnce => {
                        return Err("A reused Session has no creation interval".into());
                    }
                };
                let reminder = Reminder::new(id, Some(title), prompt, rule, now, interval)?;
                let (reserved_session_id, first_delivery_message_id) = destination()?;
                Task {
                    revision: 0,
                    workspace_id,
                    target,
                    reminder,
                    reserved_session_id,
                    first_delivery_message_id,
                    ceiling,
                    pending: None,
                    suspended: None,
                    records: Vec::new(),
                    prompts: Vec::new(),
                }
            }
            Change::Edit {
                id,
                revision,
                patch,
                target,
                workspace_id,
            } => {
                let mut task = (*workspace.observed(&id, revision)?).clone();
                self.edit_workspace_task(&mut task, target, workspace_id, patch, now)
                    .await?;
                task
            }
            Change::Run { id, revision } => {
                let mut task = (*workspace.observed(&id, revision)?).clone();
                self.request_delivery(&mut task, now)?;
                task
            }
            Change::Delete { id, revision } => {
                if workspace.observed(&id, revision)?.pending.is_some() {
                    return Err("A scheduled delivery is pending".into());
                }
                workspace.table.delete(id.as_str()).await.map_err(display)?;
                self.inner.changed.notify_one();
                return Ok(ChangeReceipt {
                    id: Some(id),
                    revision: None,
                    deleted: 1,
                });
            }
            Change::ClearEnded { tasks } => {
                self.check_ended(&tasks)?;
                let deleted = workspace
                    .table
                    .delete_many(tasks.iter().map(|row| row.id.as_str()))
                    .await
                    .map_err(display)?;
                return Ok(ChangeReceipt {
                    id: None,
                    revision: None,
                    deleted,
                });
            }
        };
        let reply = workspace.save(task).await?;
        self.inner.changed.notify_one();
        Ok(reply)
    }
}

#[cfg(test)]
fn sample() -> Task {
    Task {
        revision: 1,
        workspace_id: WorkspaceId::from_bytes([42; 32]),
        target: Target::NewOnce,
        reminder: Reminder::new(
            DomainRequestId::new("check").unwrap(),
            Some("Daily check".into()),
            "Report status".into(),
            ScheduleRule::Every {
                interval_ms: 60_000,
            },
            1000,
            None,
        )
        .unwrap(),
        reserved_session_id: SessionId::new("one").unwrap(),
        first_delivery_message_id: MessageId::new("first").unwrap(),
        ceiling: Ceiling {
            sandbox: SandboxMode::ReadOnly,
            approval: ApprovalPromptPolicy::Never,
            preset: None,
        },
        pending: None,
        suspended: None,
        records: Vec::new(),
        prompts: Vec::new(),
    }
}

#[cfg(test)]
rsi_persistence_testkit::payload_contract!(
    persistence_workspace_schedules,
    Task,
    WORKSPACE_SCHEDULES_STORAGE_VERSION,
    format!(
        "tests/fixtures/persistence/workspace-schedules-v{}.json",
        WORKSPACE_SCHEDULES_STORAGE_VERSION
    ),
    {
        let mut task = sample();
        let mut states = vec![task.clone()];
        task.reserve(61_000, false).unwrap();
        states.push(task.clone());
        task.confirm(61_010).unwrap();
        task.edit(
            ReminderEdit {
                prompt: Some("Publish report".to_owned()),
                ..Default::default()
            },
            92_000,
        )
        .unwrap();
        task.reserve(130_000, true).unwrap();
        states.push(task.clone());
        task.confirm(130_010).unwrap();
        task.suspended = Some(Suspension::WorkspaceNotFound);
        states.push(task);
        for state in &states {
            state.validate("check").unwrap();
        }
        states
    }
);

#[cfg(test)]
#[test]
fn repeated_instructions_share_one_saved_prompt_and_trim_releases_unused_text() {
    let mut task = sample();
    let deliver = |task: &mut Task, at: u64| {
        task.reserve(at, false).unwrap();
        task.confirm(at).unwrap();
        task.revision += 1;
    };
    let edit = |task: &mut Task, text: &str| {
        task.edit(
            ReminderEdit {
                prompt: Some(text.into()),
                ..Default::default()
            },
            61_000,
        )
        .unwrap();
    };
    deliver(&mut task, 61_000);
    deliver(&mut task, 121_000);
    edit(&mut task, "Different");
    assert_eq!(task.prompts, ["Report status"]);
    deliver(&mut task, 181_000);
    edit(&mut task, "Report status");
    assert_eq!(task.prompts, ["Different"]);
    assert_eq!(task.records[0].prompt, None);
    assert_eq!(task.records[2].prompt, Some(0));
    for i in 4..=23 {
        deliver(&mut task, i * 60_000 + 1_000);
    }
    assert_eq!(task.records.len(), DELIVERY_HISTORY_LIMIT);
    assert!(task.prompts.is_empty());
    task.validate("check").unwrap();
    task.records[0].prompt = Some(0);
    assert!(task.validate("check").is_err());
}
