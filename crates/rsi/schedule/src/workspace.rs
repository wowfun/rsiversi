//! Workspace rules need no Session until their first accepted delivery.
use super::{
    ActivationPlan, AsyncMutex, DomainRequestId, MessageId, MetaError, ScheduleService, SessionId,
    display,
};
use rsi_agent_schedule::{
    DELIVERY_HISTORY_LIMIT, DeliveryHolds, Reminder, ReminderChange, ReminderDelivery,
    ReminderEdit, ScheduleRule,
};
use rsi_agent_session_protocol::{AgentPresetId, ApprovalPromptPolicy};
use rsi_api_protocol::{ApiError, CallOrigin, Result as ApiResult};
use rsi_meta::LocalContract;
use rsi_sandbox::SandboxMode;
use rsi_storage_domain::{
    Domain, DomainFacilityContract, DomainSpec, Schema, Table, storage_error,
};
use rsi_workspace_protocol::{WorkspaceError, WorkspaceId, WorkspaceIngressContract};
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
    retry: std::sync::atomic::AtomicBool,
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
    prompts: Vec<Arc<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Observed {
    pub(super) id: DomainRequestId,
    revision: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NewTask {
    workspace_id: WorkspaceId,
    target: Target,
    title: String,
    prompt: String,
    rule: ScheduleRule,
    creator_session_id: Option<SessionId>,
    new_session_interval_secs: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Change {
    Create(NewTask),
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
    pub(super) archived: bool,
    suspended: Option<Suspension>,
    pending: bool,
    pub(super) running: bool,
}

#[derive(Serialize)]
pub(super) struct History<'a> {
    records: &'a [Record],
    prompts: &'a [Arc<String>],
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

impl NewTask {
    fn schedule(self, ceiling: Ceiling, now: u64) -> ApiResult<Task> {
        let id = DomainRequestId::new(format!("task-{}", token().map_err(ApiError::Backend)?))
            .map_err(|error| ApiError::Backend(display(error)))?;
        let interval = match self.target {
            Target::New => Some(self.new_session_interval_secs.unwrap_or(60)),
            Target::NewOnce if self.new_session_interval_secs.is_none() => None,
            Target::NewOnce => {
                return Err(ApiError::Invalid(
                    "A reused Session has no creation interval".into(),
                ));
            }
        };
        let reminder = Reminder::new(id, Some(self.title), self.prompt, self.rule, now, interval)
            .map_err(ApiError::Invalid)?;
        let (reserved_session_id, first_delivery_message_id) =
            destination().map_err(ApiError::Backend)?;
        Ok(Task {
            revision: 0,
            workspace_id: self.workspace_id,
            target: self.target,
            reminder,
            reserved_session_id,
            first_delivery_message_id,
            ceiling,
            pending: None,
            suspended: None,
            records: Vec::new(),
            prompts: Vec::new(),
        })
    }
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
    fn after_retirement(&self) -> Result<Option<Self>, String> {
        if self.target == Target::NewOnce {
            return Ok(None);
        }
        let mut next = self.clone();
        next.pending = None;
        (next.reserved_session_id, next.first_delivery_message_id) = destination()?;
        Ok(Some(next))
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

    // The caller must admit the resulting destination before publishing a delivery change.
    fn edit(
        &mut self,
        target: Option<Target>,
        workspace_id: Option<WorkspaceId>,
        mut patch: ReminderEdit,
        now: u64,
    ) -> Result<bool, String> {
        if self.pending.is_some() {
            return Err("A scheduled delivery is pending".into());
        }
        let retarget = target.is_some_and(|t| t != self.target)
            || workspace_id
                .as_ref()
                .is_some_and(|id| id != &self.workspace_id);
        if retarget {
            if let Some(id) = workspace_id {
                self.workspace_id = id;
            }
            if let Some(t) = target {
                self.target = t;
            }
            (self.reserved_session_id, self.first_delivery_message_id) = destination()?;
            self.reminder.new_session_interval_secs = if self.target == Target::New {
                Some(self.reminder.new_session_interval_secs.unwrap_or(60))
            } else {
                None
            };
        }
        if self.target == Target::NewOnce && patch.new_session_interval_secs.is_some() {
            return Err("The Session interval applies only to a new Session per delivery".into());
        }
        patch.new_session_interval_secs = patch
            .new_session_interval_secs
            .or(self.reminder.new_session_interval_secs);
        let change = self.reminder.apply(patch, now)?;
        if !retarget {
            match change {
                ReminderChange::Unchanged => return Err("No reminder changes".into()),
                ReminderChange::TitleOrPause => return Ok(false),
                ReminderChange::Updated | ReminderChange::ReplacedPrompt(_) => {}
            }
        }
        if let ReminderChange::ReplacedPrompt(text) = change {
            let mut referenced = false;
            for row in &mut self.records {
                if row.prompt.is_none() {
                    row.prompt = Some(self.prompts.len());
                    referenced = true;
                }
            }
            if referenced {
                self.prompts.push(text.into());
            }
            if let Some(index) = self
                .prompts
                .iter()
                .position(|text| text.as_ref() == &self.reminder.prompt)
            {
                self.forget_prompt(index);
            }
        }
        self.suspended = None;
        Ok(true)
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
            retry: std::sync::atomic::AtomicBool::new(true),
        })
    }

    async fn remove_retired(&self, sessions: &[SessionId]) -> ApiResult<()> {
        let snapshot = self.table.snapshot().map_err(storage_error)?;
        let mut remove = Vec::new();
        for (id, task) in snapshot.entries() {
            if !sessions.contains(task.destination()) {
                continue;
            }
            match task.after_retirement().map_err(ApiError::Backend)? {
                None => remove.push(id),
                Some(next) => {
                    self.save(next).await?;
                }
            }
        }
        if !remove.is_empty() {
            self.table
                .delete_many(remove)
                .await
                .map_err(storage_error)?;
        }
        Ok(())
    }

    pub(super) async fn retire(&self, sessions: &[SessionId]) {
        let _guard = self.writer.lock().await;
        if self.remove_retired(sessions).await.is_err() {
            self.retry.store(true, std::sync::atomic::Ordering::Release);
        }
    }

    pub(super) async fn reconcile(
        &self,
        store: &dyn rsi_agent_store_protocol::SessionStore,
    ) -> ApiResult<()> {
        use std::sync::atomic::Ordering;
        if !self.retry.load(Ordering::Acquire) {
            return Ok(());
        }
        let _guard = self.writer.lock().await;
        let candidates = self
            .table
            .snapshot()
            .map_err(storage_error)?
            .entries()
            .map(|(_, task)| task.destination().clone())
            .collect();
        if let Some(maintenance) = store.maintenance() {
            let retired = maintenance
                .retired_sessions(candidates)
                .await
                .map_err(|_| ApiError::Unavailable)?;
            if !retired.is_empty() {
                self.remove_retired(&retired).await?;
            }
        }
        self.retry.store(false, Ordering::Release);
        Ok(())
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
    ) -> Option<(Observed, u64)> {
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
                Some((task, at))
            })
            .min_by_key(|(_, at)| *at)
            .map(|(task, at)| {
                (
                    Observed {
                        id: task.reminder.id.clone(),
                        revision: task.revision,
                    },
                    at,
                )
            })
    }

    pub(super) fn retain_current(
        &self,
        failed: &mut std::collections::BTreeMap<DomainRequestId, u64>,
    ) {
        // Fenced storage cannot establish that a failed revision was superseded.
        if !failed.is_empty()
            && let Ok(snapshot) = self.table.snapshot()
        {
            failed.retain(|id, rev| {
                snapshot
                    .get(id.as_str())
                    .is_some_and(|t| t.revision == *rev)
            });
        }
    }

    pub(super) fn get(&self, id: &DomainRequestId) -> ApiResult<Arc<Task>> {
        self.table
            .get(id.as_str())
            .map_err(storage_error)?
            .ok_or_else(|| ApiError::Invalid("Unknown Workspace schedule".into()))
    }
    pub(super) fn observed(&self, id: &DomainRequestId, revision: u64) -> ApiResult<Arc<Task>> {
        let task = self.get(id)?;
        task.check_revision(revision).map_err(ApiError::Invalid)?;
        Ok(task)
    }
    async fn save(&self, mut task: Task) -> ApiResult<ChangeReceipt> {
        let id = task.reminder.id.clone();
        task.revision = task.revision.checked_add(1).ok_or(ApiError::Capacity)?;
        let revision = task.revision;
        self.table
            .put(id.as_str(), task)
            .await
            .map_err(storage_error)?;
        Ok(ChangeReceipt {
            id: Some(id),
            revision: Some(revision),
            deleted: 0,
        })
    }
}

impl ScheduleService {
    fn request_delivery(&self, task: &mut Task, now: u64) -> Result<(), String> {
        if task.running(&self.inner.holds.workspace.borrow())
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
        let holds = self.inner.holds.workspace.borrow();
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

    async fn admit_workspace_use(
        &self,
        origin: &CallOrigin,
        destination: &WorkspaceId,
    ) -> ApiResult<Box<dyn Send + Sync>> {
        self.inner
            .context
            .lookup_local::<WorkspaceIngressContract>()
            .ok_or(ApiError::Unavailable)?
            .admit_use(origin, destination)
            .await
            .map_err(|error| match error {
                WorkspaceError::Api(error) => error,
                WorkspaceError::Unknown(_) => {
                    ApiError::Invalid(Suspension::WorkspaceNotFound.message().into())
                }
                _ => ApiError::Unavailable,
            })
    }

    pub(super) async fn change(
        &self,
        origin: &CallOrigin,
        change: Change,
    ) -> ApiResult<ChangeReceipt> {
        let workspace = &self.inner.workspace;
        workspace.reconcile(self.inner.store.as_ref()).await?;
        // Creation assigns a fresh identity and cannot race a revisioned write.
        let _guard = match change {
            Change::Create(_) => None,
            _ => Some(workspace.writer.lock().await),
        };
        let now = self.inner.clock.now_ms();
        let (task, changes_delivery) = match change {
            Change::Create(request) => {
                let ceiling = self
                    .freeze(origin, request.creator_session_id.as_ref())
                    .await?;
                (request.schedule(ceiling, now)?, true)
            }
            Change::Edit {
                id,
                revision,
                patch,
                target,
                workspace_id,
            } => {
                let mut task = (*workspace.observed(&id, revision)?).clone();
                let changes_delivery = task
                    .edit(target, workspace_id, patch, now)
                    .map_err(ApiError::Invalid)?;
                (task, changes_delivery)
            }
            Change::Run { id, revision } => {
                let mut task = (*workspace.observed(&id, revision)?).clone();
                self.request_delivery(&mut task, now)
                    .map_err(ApiError::Invalid)?;
                (task, true)
            }
            Change::Delete { id, revision } => {
                if workspace.observed(&id, revision)?.pending.is_some() {
                    return Err(ApiError::Invalid("A scheduled delivery is pending".into()));
                }
                workspace
                    .table
                    .delete(id.as_str())
                    .await
                    .map_err(storage_error)?;
                self.inner.changed.notify_one();
                return Ok(ChangeReceipt {
                    id: Some(id),
                    revision: None,
                    deleted: 1,
                });
            }
            Change::ClearEnded { tasks } => {
                self.check_ended(&tasks).map_err(ApiError::Invalid)?;
                let deleted = workspace
                    .table
                    .delete_many(tasks.iter().map(|row| row.id.as_str()))
                    .await
                    .map_err(storage_error)?;
                return Ok(ChangeReceipt {
                    id: None,
                    revision: None,
                    deleted,
                });
            }
        };
        let _permission = if changes_delivery {
            Some(self.admit_workspace_use(origin, &task.workspace_id).await?)
        } else {
            None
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
#[test]
fn only_effective_delivery_changes_need_fresh_admission() {
    let mut task = sample();
    let suspended = Some(Suspension::PermissionChanged);
    task.suspended = suspended;
    let ceiling = task.ceiling.clone();
    let previous = task.reserved_session_id.clone();
    let title_only = ReminderEdit {
        prompt: Some(task.reminder.prompt.clone()),
        title: Some("New title".into()),
        rule: Some(ScheduleRule::Every {
            interval_ms: 60_000,
        }),
        active: Some(true),
        ..Default::default()
    };
    assert!(
        !task
            .edit(
                Some(task.target),
                Some(task.workspace_id.clone()),
                title_only,
                2_000
            )
            .unwrap()
    );
    let active = |value| ReminderEdit {
        active: Some(value),
        ..Default::default()
    };
    assert!(!task.edit(None, None, active(false), 2_000).unwrap());
    assert_eq!(task.suspended, suspended);
    assert!(task.edit(None, None, active(true), 2_000).unwrap());
    assert_eq!(task.suspended, None);
    for patch in [
        ReminderEdit {
            prompt: Some("New task".into()),
            ..active(false)
        },
        ReminderEdit {
            rule: Some(ScheduleRule::Every {
                interval_ms: 90_000,
            }),
            ..Default::default()
        },
    ] {
        assert!(task.edit(None, None, patch, 2_000).unwrap());
    }
    assert_eq!(task.reserved_session_id, previous);
    assert!(
        task.edit(Some(Target::New), None, ReminderEdit::default(), 2_000)
            .unwrap()
    );
    assert!(
        task.edit(
            None,
            None,
            ReminderEdit {
                new_session_interval_secs: Some(120),
                ..Default::default()
            },
            2_000
        )
        .unwrap()
    );
    assert!(
        task.edit(
            None,
            Some(WorkspaceId::from_bytes([4; 32])),
            ReminderEdit::default(),
            2_000
        )
        .unwrap()
    );
    assert_ne!(task.reserved_session_id, previous);
    assert_eq!(task.ceiling, ceiling);
    task.validate("check").unwrap();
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
            None,
            None,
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
            None,
            None,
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
    let buffer = task.reminder.prompt.as_ptr();
    edit(&mut task, "Different");
    assert_eq!(task.prompts.len(), 1);
    assert_eq!(task.prompts[0].as_ptr(), buffer);
    let saved = task.clone();
    assert_eq!(&*saved.prompts[0], "Report status");
    assert!(Arc::ptr_eq(&saved.prompts[0], &task.prompts[0]));
    deliver(&mut task, 181_000);
    edit(&mut task, "Report status");
    assert_eq!(task.prompts.len(), 1);
    assert_eq!(&*task.prompts[0], "Different");
    assert_eq!(&*saved.prompts[0], "Report status");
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

#[cfg(test)]
#[test]
fn retirement_removes_reused_destinations_and_rotates_pending_new_deliveries() {
    for active in [true, false] {
        let mut task = sample();
        task.reminder.active = active;
        assert!(task.after_retirement().unwrap().is_none());
    }
    let mut task = sample();
    task.edit(Some(Target::New), None, ReminderEdit::default(), 2_000)
        .unwrap();
    task.reserve(61_000, false).unwrap();
    task.confirm(61_100).unwrap();
    task.reserve(121_100, false).unwrap();
    assert!(task.pending.is_some());
    task.validate("check").unwrap();
    let mut next = task.after_retirement().unwrap().unwrap();
    assert!(next.pending.is_none());
    assert_ne!(next.destination(), task.destination());
    assert_ne!(
        next.first_delivery_message_id,
        task.first_delivery_message_id
    );
    assert_eq!(next.last_session(), task.last_session());
    assert_eq!(next.reminder.due_ms, task.reminder.due_ms);
    next.validate("check").unwrap();
    next.reserve(121_200, false).unwrap();
    next.confirm(121_300).unwrap();
    assert_ne!(next.last_session(), Some(task.destination()));
}
