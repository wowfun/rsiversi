use crate::{
    git::{Capture, Comparison, Git, Scratch, record_omission},
    scratch_root::Root,
};
use async_trait::async_trait;
use rsi_agent_turn_protocol::{
    ControlledWorkStatus, ExecutionInterval, ExecutionObservationEnd, ExecutionObservationStart,
    ExecutionObserver, TurnService,
};
use rsi_api_protocol::{ApiError, Result};
use rsi_execution::{ExecutionLease, ExecutionLocation, ExecutionOperation};
use rsi_meta::Execution;
use rsi_workspace_review_api::{
    ConversationIdentity, Omission, OmissionKind, Phase, Reply, Request, Scope, Summary,
};
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Semaphore;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

fn invalid(e: impl std::fmt::Display) -> ApiError {
    ApiError::Invalid(e.to_string())
}
fn id() -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(invalid)?;
    Ok(hex::encode(bytes))
}
fn now() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX))
        .to_string()
}
fn decimal_order(value: &str) -> (usize, &str) {
    (value.len(), value)
}
#[derive(Debug)]
struct Changes {
    scratch: Scratch,
    comparison: Comparison,
    patch: tokio::sync::Mutex<Option<(String, Arc<str>)>>,
}
#[derive(Debug)]
struct Entry {
    summary: Summary,
    status: EntryStatus,
    runtime: Option<Arc<Changes>>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryStatus {
    Baseline,
    Recording,
    Finished,
}
#[derive(Debug)]
struct State {
    closed: bool,
    entries: BTreeMap<String, Entry>,
    summary_only: VecDeque<String>,
}
/// Ordinary product owner for non-authoritative interval evidence.
#[derive(Debug)]
pub struct WorkspaceReview {
    turns: Arc<dyn TurnService>,
    root: Root,
    git: Git,
    execution: Execution,
    state: Mutex<State>,
    workers: Arc<Semaphore>,
    stop: CancellationToken,
    tasks: TaskTracker,
}
#[derive(Debug, Default)]
struct IntervalState {
    admission: Option<ExecutionOperation>,
    finished: bool,
    before: Option<(Scratch, Capture)>,
    omissions: Vec<Omission>,
}
#[derive(Clone, Debug)]
struct Interval {
    owner: Arc<WorkspaceReview>,
    id: String,
    workspace: PathBuf,
    execution: Option<ExecutionLease>,
    recovered: bool,
    state: Arc<tokio::sync::Mutex<IntervalState>>,
}
enum Stage {
    Begin,
    End(ExecutionObservationEnd),
}
#[derive(Debug)]
pub(super) struct Observer(pub Arc<WorkspaceReview>);
#[async_trait]
impl ExecutionObserver for Observer {
    async fn observe(
        &self,
        start: ExecutionObservationStart,
        cancellation: CancellationToken,
    ) -> std::result::Result<Arc<dyn ExecutionInterval>, String> {
        if cancellation.is_cancelled() {
            return Err("workspace observation admission cancelled".into());
        }
        let interval = self.0.admit(start).map_err(|error| error.to_string())?;
        Ok(Arc::new(interval))
    }
}
impl WorkspaceReview {
    pub(super) fn open(
        turns: Arc<dyn TurnService>,
        root: Root,
        git: Git,
        execution: Execution,
    ) -> Arc<Self> {
        let tasks = git.tasks.clone();
        Arc::new(Self {
            turns,
            root,
            git,
            execution,
            state: Mutex::new(State {
                closed: false,
                entries: BTreeMap::new(),
                summary_only: VecDeque::new(),
            }),
            workers: Arc::new(Semaphore::new(2)),
            stop: CancellationToken::new(),
            tasks,
        })
    }
    fn admit(self: &Arc<Self>, start: ExecutionObservationStart) -> Result<Interval> {
        let admission = match &start.execution {
            Some(execution)
                if execution.binding().location() == start.header.coordinates().location() =>
            {
                Some(execution.admit().map_err(|error| match error {
                    rsi_process::ProcessError::Api(error) => error,
                    rsi_process::ProcessError::Capacity => ApiError::Capacity,
                    _ => ApiError::Unauthorized,
                })?)
            }
            None if *start.header.coordinates().location() == ExecutionLocation::Local => None,
            _ => return Err(ApiError::Unauthorized),
        };
        let mut state = self.state.lock().expect("review admission");
        if state.closed {
            return Err(ApiError::ShuttingDown);
        }
        let id = id()?;
        if state.entries.contains_key(&id) {
            return Err(ApiError::Capacity);
        }
        let workspace = PathBuf::from(start.header.canonical_cwd());
        let scope = Scope {
            workspace: rsi_workspace_protocol::WorkspaceKey::from_coordinates(
                start.header.coordinates(),
            ),
            conversation: ConversationIdentity::Native(start.header.session_id().clone()),
        };
        let summary = Summary {
            id: id.clone(),
            scope,
            turn: Some(start.turn),
            execution: start.claim.to_string(),
            accepted_seq: start.accepted_seq.to_string(),
            live_seq: start.live_seq.to_string(),
            started_ms: now(),
            finished_ms: None,
            phase: Phase::Pending,
            changed_files: 0,
            added_lines: 0,
            removed_lines: 0,
            omissions: vec![],
        };
        state.entries.insert(
            id.clone(),
            Entry {
                summary,
                status: EntryStatus::Baseline,
                runtime: None,
            },
        );
        Ok(Interval {
            owner: self.clone(),
            id,
            workspace,
            execution: start.execution,
            recovered: start.recovered,
            state: Arc::new(tokio::sync::Mutex::new(IntervalState {
                admission,
                ..IntervalState::default()
            })),
        })
    }
    fn take_oldest_scratch(&self) -> Option<Scratch> {
        let mut state = self.state.lock().expect("review scratch eviction");
        let id = state
            .entries
            .iter()
            .filter(|(_, entry)| {
                entry
                    .runtime
                    .as_ref()
                    .is_some_and(|changes| Arc::strong_count(changes) == 1)
            })
            .min_by_key(|(_, entry)| decimal_order(&entry.summary.started_ms))
            .map(|(id, _)| id.clone())?;
        let entry = state.entries.remove(&id)?;
        Arc::into_inner(entry.runtime?).map(|changes| changes.scratch)
    }
    /// Returns finite evidence after the product adapter has authorized the exact scope.
    ///
    /// # Panics
    /// Panics if an earlier failure poisoned owner state.
    pub async fn read(
        self: &Arc<Self>,
        request: Request,
        admission: ExecutionOperation,
        cancellation: CancellationToken,
    ) -> Result<Reply> {
        request.validate()?;
        let (task, stop) = {
            let state = self.state.lock().expect("review read admission");
            if state.closed || cancellation.is_cancelled() {
                return Err(ApiError::ShuttingDown);
            }
            match request {
                Request::Latest { scope, turn } => return Ok(state.latest(&scope, turn.as_ref())),
                Request::List { scope, after } => {
                    return Ok(state.summaries(&scope, after.as_deref()));
                }
                Request::Files { id, scope, offset } => {
                    let Some(entry) = state.finished(&scope, &id)? else {
                        return Ok(Reply::Expired { id });
                    };
                    let files = entry
                        .runtime
                        .as_ref()
                        .map_or(&[][..], |changes| changes.comparison.files.as_slice());
                    return changed_files_reply(files, id, offset);
                }
                Request::Diff {
                    id,
                    scope,
                    path,
                    offset,
                } => {
                    let Some(entry) = state.finished(&scope, &id)? else {
                        return Ok(Reply::Expired { id });
                    };
                    let changes = entry.runtime.clone().ok_or(ApiError::Unavailable)?;
                    let owner = self.clone();
                    let stop = self.stop.child_token();
                    let token = stop.clone();
                    let task = self.execution.spawn(self.tasks.track_future(async move {
                        let _admission = admission;
                        changes.diff(&owner.git, id, path, offset, &token).await
                    }));
                    (task, stop)
                }
            }
        };
        let _guard = stop.drop_guard();
        tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(ApiError::ShuttingDown),
            () = self.stop.cancelled() => Err(ApiError::ShuttingDown),
            result = tokio::time::timeout(Duration::from_secs(30), task) =>
                result.map_err(|_| ApiError::Unavailable)?.map_err(|_| ApiError::Unavailable)?,
        }
    }
    /// Cancels and drains actual work before releasing scratch and its quota.
    ///
    /// # Panics
    /// Panics if an earlier failure poisoned owner state.
    pub async fn close(&self) {
        {
            let mut state = self.state.lock().expect("review close");
            state.closed = true;
            self.stop.cancel();
            self.workers.close();
            self.tasks.close();
        }
        self.tasks.wait().await;
        self.state.lock().expect("review cleanup").entries.clear();
        self.tasks.wait().await;
    }
}
impl State {
    fn finished(&self, scope: &Scope, id: &str) -> Result<Option<&Entry>> {
        match self.entries.get(id) {
            Some(entry) if &entry.summary.scope != scope => Err(invalid("review source mismatch")),
            Some(entry) if entry.status != EntryStatus::Finished => Err(ApiError::Unavailable),
            entry => Ok(entry),
        }
    }

    fn latest(&self, scope: &Scope, turn: Option<&rsi_agent_session_protocol::TurnId>) -> Reply {
        let latest = self
            .entries
            .values()
            .filter(|entry| entry.status != EntryStatus::Baseline && &entry.summary.scope == scope)
            .map(|entry| &entry.summary)
            .filter(|summary| turn.is_none() || summary.turn.as_ref() == turn)
            .max_by_key(|summary| {
                // The owner constructs these exact decimal coordinates from integers.
                (
                    decimal_order(&summary.accepted_seq),
                    decimal_order(&summary.execution),
                    decimal_order(&summary.started_ms),
                )
            });
        Reply::Summaries {
            items: latest.cloned().into_iter().collect(),
            next: None,
        }
    }

    fn summaries(&self, scope: &Scope, after: Option<&str>) -> Reply {
        let mut items = Vec::new();
        let mut more = false;
        for (id, entry) in &self.entries {
            if entry.status == EntryStatus::Baseline
                || &entry.summary.scope != scope
                || after.is_some_and(|after| id.as_str() <= after)
            {
                continue;
            }
            if items.len() == 32 {
                more = true;
                break;
            }
            items.push(entry.summary.clone());
        }
        let next = if more {
            items.last().map(|s| s.id.clone())
        } else {
            None
        };
        Reply::Summaries { items, next }
    }
}

fn changed_files_reply(
    changed: &[rsi_workspace_review_api::FileChange],
    id: String,
    offset: usize,
) -> Result<Reply> {
    if offset > changed.len() {
        return Err(invalid("file cursor exceeds comparison"));
    }
    let files = rsi_workspace_review_api::changed_file_page(&changed[offset..])?;
    Ok(Reply::Files {
        id,
        offset,
        has_more: offset + files.len() < changed.len(),
        files: files.to_vec(),
    })
}
impl Changes {
    async fn diff(
        &self,
        git: &Git,
        id: String,
        path: String,
        offset: usize,
        stop: &CancellationToken,
    ) -> Result<Reply> {
        let index = self
            .comparison
            .files
            .binary_search_by(|file| file.path.cmp(&path))
            .map_err(|_| ApiError::Unavailable)?;
        let file = &self.comparison.files[index];
        let text = {
            let mut patch = self.patch.lock().await;
            if let Some((cached_path, text)) = &*patch
                && cached_path == &path
            {
                text.clone()
            } else {
                let text: Arc<str> = git
                    .diff(&self.scratch, &self.comparison, file, stop)
                    .await
                    .map_err(|_| ApiError::Unavailable)?
                    .into();
                *patch = Some((path.clone(), text.clone()));
                text
            }
        };
        if offset > text.len() {
            return Err(invalid("diff cursor exceeds captured text"));
        }
        let mut start = offset;
        while !text.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = (start + 65536).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        Ok(Reply::Diff {
            id,
            path,
            offset: start,
            next_offset: end,
            has_more: end < text.len(),
            text: text[start..end].into(),
        })
    }
}

impl Interval {
    async fn capture_permit(
        &self,
        stop: &CancellationToken,
    ) -> std::result::Result<tokio::sync::OwnedSemaphorePermit, ()> {
        tokio::select! { biased;
            () = stop.cancelled() => Err(()),
            permit = self.owner.workers.clone().acquire_owned() => permit.map_err(|_| ()),
        }
    }
    async fn begin_work(&self, stop: &CancellationToken) {
        let mut inner = self.state.lock().await;
        if inner.finished {
            return;
        }
        if self.recovered {
            record_omission(
                &mut inner.omissions,
                OmissionKind::RecoveredWithoutBaseline,
                1,
            );
        }
        let Ok(_permit) = self.capture_permit(stop).await else {
            record_omission(&mut inner.omissions, OmissionKind::Deadline, 1);
            return;
        };
        let mut scratch = self.owner.git.scratch();
        match self.capture(&mut scratch, stop).await {
            Ok(before) => inner.before = Some((scratch, before)),
            Err(reason) => record_omission(&mut inner.omissions, reason, 1),
        }
    }
    async fn capture(
        &self,
        scratch: &mut Scratch,
        stop: &CancellationToken,
    ) -> crate::git::Result<Capture> {
        self.owner
            .git
            .capture(
                &self.workspace,
                &self.owner.root.path,
                scratch,
                stop,
                self.execution.as_ref(),
                &|| self.owner.take_oldest_scratch(),
            )
            .await
    }
    async fn end_work(&self, evidence: ExecutionObservationEnd, stop: &CancellationToken) {
        let mut inner = self.state.lock().await;
        if inner.finished {
            return;
        }
        inner.finished = true;
        let _admission = inner.admission.take();
        {
            let mut state = self.owner.state.lock().expect("review end");
            if state.entries[&self.id].status == EntryStatus::Baseline {
                state.entries.remove(&self.id);
                inner.before.take();
                return;
            }
        }
        if !evidence.begin_completed {
            record_omission(&mut inner.omissions, OmissionKind::MissingBaseline, 1);
        }
        if evidence.controlled_work != ControlledWorkStatus::Settled {
            record_omission(&mut inner.omissions, OmissionKind::Unsettled, 1);
        }
        let mut ready = None;
        if let Some((mut scratch, before)) = inner.before.take() {
            for row in &before.omissions {
                record_omission(&mut inner.omissions, row.kind, row.count);
            }
            if evidence.begin_completed && before.can_compare() {
                if let Ok(_permit) = self.capture_permit(stop).await {
                    let comparison = async {
                        let after = self.capture(&mut scratch, stop).await?;
                        for row in &after.omissions {
                            record_omission(&mut inner.omissions, row.kind, row.count);
                        }
                        self.owner
                            .git
                            .compare(&scratch, &before, &after, stop)
                            .await
                    }
                    .await;
                    match comparison {
                        Ok(Some(comparison)) if !comparison.files.is_empty() => {
                            ready = Some(Arc::new(Changes {
                                scratch,
                                comparison,
                                patch: tokio::sync::Mutex::new(None),
                            }));
                        }
                        Ok(_) => {}
                        Err(reason) => record_omission(&mut inner.omissions, reason, 1),
                    }
                } else {
                    record_omission(&mut inner.omissions, OmissionKind::Deadline, 1);
                }
            }
        } else {
            record_omission(&mut inner.omissions, OmissionKind::MissingBaseline, 1);
        }
        let (session, turn) = {
            let mut state = self.owner.state.lock().expect("review publication");
            let entry = state.entries.get_mut(&self.id).expect("admitted review");
            let summary = &mut entry.summary;
            summary.finished_ms = Some(now());
            summary.omissions = std::mem::take(&mut inner.omissions);
            summary.phase = if summary.omissions.is_empty() {
                Phase::Complete
            } else {
                Phase::Partial
            };
            entry.status = EntryStatus::Finished;
            let Some(changes) = ready else {
                if state.summary_only.len() == 32
                    && let Some(oldest) = state.summary_only.pop_front()
                {
                    state.entries.remove(&oldest);
                }
                state.summary_only.push_back(self.id.clone());
                return;
            };
            summary.changed_files =
                u32::try_from(changes.comparison.files.len()).expect("bounded changed files");
            for file in &changes.comparison.files {
                summary.added_lines = summary.added_lines.saturating_add(file.added);
                summary.removed_lines = summary.removed_lines.saturating_add(file.removed);
            }
            entry.runtime = Some(changes);
            let (ConversationIdentity::Native(session), Some(turn)) =
                (&summary.scope.conversation, &summary.turn)
            else {
                unreachable!("execution intervals belong to a native turn")
            };
            (session.clone(), turn.clone())
        };
        if let Err(error) = self
            .owner
            .turns
            .record_workspace_changes(&session, &turn)
            .await
        {
            eprintln!("Could not record workspace changes for {session}/{turn}: {error}");
        }
    }
    async fn retained(&self, operation: Stage, cancellation: CancellationToken) {
        let stop = self.owner.stop.child_token();
        let _guard = stop.clone().drop_guard();
        let worker_stop = stop.clone();
        let interval = self.clone();
        let task = {
            let state = self.owner.state.lock().expect("review stage admission");
            if state.closed {
                return;
            }
            self.owner
                .execution
                .spawn(self.owner.tasks.track_future(async move {
                    match operation {
                        Stage::Begin => interval.begin_work(&worker_stop).await,
                        Stage::End(evidence) => interval.end_work(evidence, &worker_stop).await,
                    }
                }))
        };
        tokio::select! {biased;()=cancellation.cancelled()=>{},()=self.owner.stop.cancelled()=>{},_=task=>{}}
    }
}
#[async_trait]
impl ExecutionInterval for Interval {
    async fn begin(&self, cancellation: CancellationToken) {
        self.retained(Stage::Begin, cancellation).await;
    }
    async fn first_tool(&self, _: CancellationToken) {
        let mut state = self.owner.state.lock().expect("review tool");
        if !state.closed
            && let Some(entry) = state.entries.get_mut(&self.id)
            && entry.status == EntryStatus::Baseline
        {
            entry.status = EntryStatus::Recording;
        }
    }
    async fn end(&self, evidence: ExecutionObservationEnd, cancellation: CancellationToken) {
        self.retained(Stage::End(evidence), cancellation).await;
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "owner_tests.rs"]
mod tests;

#[cfg(test)]
#[test]
fn latest_uses_source_order_within_the_visible_scope() {
    use rsi_agent_session_protocol::{SessionId, TurnId};
    use rsi_workspace_protocol::WorkspaceKey;
    let scope = Scope {
        workspace: WorkspaceKey::parse("a".repeat(64)).unwrap(),
        conversation: ConversationIdentity::Native(SessionId::new("review").unwrap()),
    };
    let mut entries = BTreeMap::new();
    for (id, accepted, execution, status) in [
        ("f", "9", "12", EntryStatus::Finished),
        ("c", "10", "2", EntryStatus::Finished),
        ("a", "10", "10", EntryStatus::Recording),
        ("d", "11", "1", EntryStatus::Baseline),
        ("e", "12", "1", EntryStatus::Finished),
    ] {
        let mut source = scope.clone();
        if id == "e" {
            source.conversation = ConversationIdentity::Native(SessionId::new("other").unwrap());
        }
        let summary = Summary {
            id: id.repeat(32),
            scope: source,
            turn: Some(TurnId::new("turn").unwrap()),
            execution: execution.into(),
            accepted_seq: accepted.into(),
            live_seq: accepted.into(),
            started_ms: "10".into(),
            finished_ms: (status == EntryStatus::Finished).then(|| "11".into()),
            phase: if status == EntryStatus::Finished {
                Phase::Complete
            } else {
                Phase::Pending
            },
            changed_files: 0,
            added_lines: 0,
            removed_lines: 0,
            omissions: vec![],
        };
        entries.insert(
            summary.id.clone(),
            Entry {
                summary,
                status,
                runtime: None,
            },
        );
    }
    let reply = State {
        closed: false,
        entries,
        summary_only: VecDeque::new(),
    }
    .latest(&scope, None);
    rsi_workspace_review_api::validate_reply(&Request::Latest { scope, turn: None }, &reply)
        .unwrap();
    let Reply::Summaries { items, next } = reply else {
        panic!("expected latest summary")
    };
    assert!(next.is_none());
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, "a".repeat(32));
    assert_eq!(items[0].phase, Phase::Pending);
}
