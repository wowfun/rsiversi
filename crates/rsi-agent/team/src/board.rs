use rsi_agent_session_protocol::{ReferenceCollector, SessionId};
use serde::{Deserialize, Serialize};

#[cfg(test)]
mod tests;

const LIMIT: usize = 256;
pub(super) const DISABLED: &str = "TEAM_DISABLED: enable Team on the root session";
const STALE: &str = "TEAM_TASK_STALE_REVISION: reread the task before updating it";
const BLOCKED: &str = "TEAM_TASK_BLOCKED: claim requires pending work with completed dependencies";
const HAS_DEPENDENTS: &str = "TEAM_TASK_HAS_DEPENDENTS: remove incoming dependencies first";
const LEAD_REQUIRED: &str = "TEAM_LEAD_REQUIRED: only the lead can assign work";
const UNAUTHORIZED: &str = "TEAM_TASK_UNAUTHORIZED: requires the owner or lead";
const INVALID: &str = "TEAM_TASK_INVALID_TRANSITION: action does not match the task status";
const NOT_FOUND: &str = "TEAM_TASK_NOT_FOUND: unknown task";
const EXHAUSTED: &str = "TEAM_TASK_LIMIT: no more task IDs or revisions";

type Result<T> = std::result::Result<T, &'static str>;

#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Board {
    pub enabled: bool,
    last_id: u32,
    pub tasks: Vec<Task>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted: Vec<Deleted>,
}

#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Deleted {
    pub id: u32,
    pub revision: u32,
}

#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Task {
    pub id: u32,
    pub revision: u32,
    pub subject: String,
    pub description: String,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_by: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write_scopes: Vec<String>,
}

#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(super) enum Mutation {
    Create {
        subject: String,
        description: String,
        #[serde(default)]
        blocked_by: Vec<u32>,
        #[serde(default)]
        write_scopes: Vec<String>,
    },
    Update {
        task_id: u32,
        expected_revision: u32,
        #[serde(flatten)]
        change: Change,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Change {
    Claim,
    Complete,
    Release,
    Reopen,
    Reassign {
        owner: Option<SessionId>,
    },
    Delete,
    SetDependencies {
        blocked_by: Vec<u32>,
    },
    Edit {
        subject: Option<String>,
        description: Option<String>,
        write_scopes: Option<Vec<String>>,
    },
}

impl Board {
    fn position(&self, id: u32) -> Result<usize> {
        self.tasks
            .binary_search_by_key(&id, |t| t.id)
            .map_err(|_| NOT_FOUND)
    }

    pub fn task(&self, id: u32) -> Result<&Task> {
        Ok(&self.tasks[self.position(id)?])
    }

    pub fn deleted(&self, id: u32) -> Option<&Deleted> {
        self.deleted
            .binary_search_by_key(&id, |t| t.id)
            .ok()
            .map(|i| &self.deleted[i])
    }

    pub fn validate(
        &self,
        mut output: Option<&mut ReferenceCollector>,
    ) -> std::result::Result<(), String> {
        if self.tasks.len() + self.deleted.len() > LIMIT {
            return Err("TEAM_TASK_LIMIT: at most 256 tasks".into());
        }
        let mut last = 0;
        for marker in &self.deleted {
            if marker.id <= last
                || marker.id > self.last_id
                || marker.revision < 2
                || self.position(marker.id).is_ok()
            {
                return Err("invalid deleted task".into());
            }
            last = marker.id;
        }
        last = 0;
        for t in &self.tasks {
            if t.id <= last
                || t.id > self.last_id
                || t.revision == 0
                || (t.status == Status::Pending) != t.owner.is_none()
            {
                return Err("invalid task identity, revision or owner".into());
            }
            if let (Some(output), Some(owner)) = (output.as_deref_mut(), &t.owner) {
                output.session(owner)?;
            }
            last = t.id;
            text(&t.subject, 200)?;
            text(&t.description, super::DESCRIPTION_LIMIT)?;
            for scope in &t.write_scopes {
                check_scope(scope)?;
            }
            if t.write_scopes
                .windows(2)
                .any(|w| !scope_order(&w[0], &w[1]).is_lt())
            {
                return Err("write scopes must be unique and ordered".into());
            }
            if t.blocked_by.windows(2).any(|w| w[0] >= w[1]) {
                return Err("dependencies must be unique and ordered".into());
            }
        }
        let mut visits = [0; LIMIT];
        for i in 0..self.tasks.len() {
            self.visit(i, &mut visits)?;
        }
        Ok(())
    }

    // At most LIMIT frames. Finished subgraphs are shared between roots.
    fn visit(&self, i: usize, visits: &mut [u8; LIMIT]) -> Result<()> {
        match visits[i] {
            2 => return Ok(()),
            1 => return Err("TEAM_TASK_CYCLE: dependencies form a cycle"),
            _ => visits[i] = 1,
        }
        for id in &self.tasks[i].blocked_by {
            self.visit(self.position(*id)?, visits)?;
        }
        visits[i] = 2;
        Ok(())
    }

    pub fn ready(&self, task: &Task) -> bool {
        task.blocked_by
            .iter()
            .all(|id| self.task(*id).is_ok_and(|t| t.status == Status::Completed))
    }

    pub fn overlaps<'a>(&'a self, task: &'a Task) -> impl Iterator<Item = u32> + 'a {
        self.tasks
            .iter()
            .filter(move |t| {
                task.status != Status::Completed
                    && t.status == Status::InProgress
                    && t.id != task.id
                    && intersects(&t.write_scopes, &task.write_scopes)
            })
            .map(|t| t.id)
    }

    pub fn apply(mut self, actor: &SessionId, root: &SessionId, change: Mutation) -> Result<Self> {
        if !self.enabled {
            return Err(DISABLED);
        }
        match change {
            Mutation::Create {
                subject,
                description,
                blocked_by,
                write_scopes,
            } => {
                if self.tasks.len() + self.deleted.len() == LIMIT {
                    if self.deleted.is_empty() {
                        return Err(EXHAUSTED);
                    }
                    self.deleted.remove(0);
                }
                self.last_id = self.last_id.checked_add(1).ok_or(EXHAUSTED)?;
                self.tasks.push(Task {
                    id: self.last_id,
                    revision: 1,
                    subject: trimmed(subject),
                    description: trimmed(description),
                    status: Status::Pending,
                    owner: None,
                    blocked_by: dependencies(blocked_by),
                    write_scopes: scopes(write_scopes),
                });
            }
            Mutation::Update {
                task_id,
                expected_revision,
                change,
            } => self.update(actor, root, task_id, expected_revision, change)?,
        }
        Ok(self)
    }

    fn update(
        &mut self,
        actor: &SessionId,
        root: &SessionId,
        id: u32,
        expected: u32,
        change: Change,
    ) -> Result<()> {
        let index = self.position(id)?;
        let task = &self.tasks[index];
        if task.revision != expected {
            return Err(STALE);
        }
        let lead = actor == root;
        match &change {
            Change::Claim => {
                if task.owner.as_ref().is_some_and(|id| id != actor) {
                    return Err("TEAM_TASK_ALREADY_CLAIMED: owned by another member");
                }
                if task.status != Status::Pending || !self.ready(task) {
                    return Err(BLOCKED);
                }
            }
            Change::Reassign { owner } => {
                if !lead {
                    return Err(LEAD_REQUIRED);
                }
                if task.status == Status::Completed {
                    return Err(INVALID);
                }
                if owner.is_some() && !self.ready(task) {
                    return Err(BLOCKED);
                }
            }
            _ if !lead && task.owner.as_ref() != Some(actor) => return Err(UNAUTHORIZED),
            _ => {}
        }
        let task = &mut self.tasks[index];
        match change {
            Change::Claim => task.assign(Some(actor.clone())),
            Change::Reassign { owner } => task.assign(owner),
            Change::Complete if task.status == Status::InProgress => {
                task.status = Status::Completed;
            }
            Change::Release if task.status == Status::InProgress => task.assign(None),
            Change::Reopen if task.status == Status::Completed => task.assign(None),
            Change::Edit {
                subject,
                description,
                write_scopes,
            } => {
                if subject.is_none() && description.is_none() && write_scopes.is_none() {
                    return Err("TEAM_INVALID_ARGUMENT: edit requires a changed field");
                }
                if let Some(value) = subject {
                    task.subject = trimmed(value);
                }
                if let Some(value) = description {
                    task.description = trimmed(value);
                }
                if let Some(value) = write_scopes {
                    task.write_scopes = scopes(value);
                }
            }
            Change::SetDependencies { blocked_by } => task.blocked_by = dependencies(blocked_by),
            Change::Delete => {
                if self.tasks.iter().any(|t| t.blocked_by.contains(&id)) {
                    return Err(HAS_DEPENDENTS);
                }
                let mut removed = self.tasks.remove(index);
                removed.advance()?;
                let slot = self.deleted.partition_point(|t| t.id < id);
                self.deleted.insert(
                    slot,
                    Deleted {
                        id,
                        revision: removed.revision,
                    },
                );
                return Ok(());
            }
            _ => return Err(INVALID),
        }
        task.advance()
    }
}

impl Task {
    fn advance(&mut self) -> Result<()> {
        self.revision = self.revision.checked_add(1).ok_or(EXHAUSTED)?;
        Ok(())
    }
    fn assign(&mut self, owner: Option<SessionId>) {
        self.status = if owner.is_some() {
            Status::InProgress
        } else {
            Status::Pending
        };
        self.owner = owner;
    }
}

fn trimmed(mut value: String) -> String {
    value.truncate(value.trim_end().len());
    value.drain(..value.len() - value.trim_start().len());
    value
}

fn text(value: &str, limit: usize) -> Result<()> {
    if value.is_empty() || value.trim() != value || value.chars().nth(limit).is_some() {
        Err("TEAM_INVALID_ARGUMENT: invalid subject or description length")
    } else {
        Ok(())
    }
}

fn dependencies(mut ids: Vec<u32>) -> Vec<u32> {
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn scopes(mut values: Vec<String>) -> Vec<String> {
    for path in &mut values {
        if path.contains('\\') {
            *path = path.replace('\\', "/");
        }
        if path.starts_with("./") {
            path.drain(..2);
        }
        path.truncate(path.trim_end_matches('/').len());
    }
    values.sort_unstable_by(|a, b| scope_order(a, b));
    values.dedup();
    values
}

fn check_scope(scope: &str) -> Result<()> {
    if scope.contains(['\\', '\0'])
        || matches!(scope.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic())
        || scope.split('/').any(|p| matches!(p, "" | "." | ".."))
    {
        return Err("TEAM_INVALID_WRITE_SCOPE: expected a workspace-relative prefix");
    }
    Ok(())
}

fn scope_order(a: &str, b: &str) -> std::cmp::Ordering {
    a.split('/').cmp(b.split('/'))
}

// Component order keeps each directory immediately before its descendants.
fn intersects(mut left: &[String], mut right: &[String]) -> bool {
    while let ([a, rest_a @ ..], [b, rest_b @ ..]) = (left, right) {
        if a == b || below(a, b) || below(b, a) {
            return true;
        }
        if scope_order(a, b).is_lt() {
            left = rest_a;
        } else {
            right = rest_b;
        }
    }
    false
}

fn below(child: &str, parent: &str) -> bool {
    child
        .strip_prefix(parent)
        .is_some_and(|p| p.starts_with('/'))
}
