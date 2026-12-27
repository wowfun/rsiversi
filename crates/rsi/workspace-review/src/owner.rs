use crate::{
    git::{Capture, Comparison, Git, Scratch, record_omission},
    journal::Changes,
    scratch_root::Root,
    targets::Targets,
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
    time::{SystemTime, UNIX_EPOCH},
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
    finished: VecDeque<String>,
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
    targets: Targets,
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
                finished: VecDeque::new(),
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
    /// Returns finite evidence after the product adapter has authorized the exact scope.
    ///
    /// # Panics
    /// Panics if an earlier failure poisoned owner state.
    pub(super) fn current(
        &self,
        request: &Request,
        cancellation: &CancellationToken,
    ) -> Result<Reply> {
        let state = self.state.lock().expect("review read admission");
        if state.closed || cancellation.is_cancelled() {
            return Err(ApiError::ShuttingDown);
        }
        match request {
            Request::Latest { scope, turn } => Ok(state.latest(scope, turn.as_ref())),
            Request::Preview { scope, turn, path } => {
                let changes = state
                    .newest(scope, Some(turn))
                    .and_then(|entry| entry.runtime.clone());
                drop(state);
                Changes::preview(changes.as_deref(), turn.clone(), path.clone())
            }
            Request::List { scope, after } => Ok(state.summaries(scope, after.as_deref())),
            Request::Files { id, scope, .. } | Request::Diff { id, scope, .. } => {
                let Some(entry) = state.finished(scope, id)? else {
                    return Ok(Reply::Expired { id: id.clone() });
                };
                if let Some(changes) = entry.runtime.clone() {
                    drop(state);
                    return changes.reply(request.clone());
                }
                if let Request::Files { id, offset, .. } = request {
                    return changed_files_reply(&[], id.clone(), *offset);
                }
                Err(ApiError::Unavailable)
            }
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

    fn newest(
        &self,
        scope: &Scope,
        turn: Option<&rsi_agent_session_protocol::TurnId>,
    ) -> Option<&Entry> {
        self.entries
            .values()
            .filter(|entry| {
                entry.status != EntryStatus::Baseline
                    && &entry.summary.scope == scope
                    && (turn.is_none() || entry.summary.turn.as_ref() == turn)
            })
            .max_by_key(|entry| {
                let summary = &entry.summary;
                (
                    decimal_order(&summary.accepted_seq),
                    decimal_order(&summary.execution),
                    decimal_order(&summary.started_ms),
                )
            })
    }

    fn latest(&self, scope: &Scope, turn: Option<&rsi_agent_session_protocol::TurnId>) -> Reply {
        Reply::Summaries {
            items: self
                .newest(scope, turn)
                .map(|entry| entry.summary.clone())
                .into_iter()
                .collect(),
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
            if items.len() == rsi_workspace_review_api::SUMMARY_PAGE_ROWS {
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

pub(super) fn changed_files_reply(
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
pub(super) fn diff_page(id: String, path: String, offset: usize, text: &str) -> Result<Reply> {
    if offset > text.len() {
        return Err(invalid("diff cursor exceeds captured text"));
    }
    let start = text.floor_char_boundary(offset);
    let end = text.floor_char_boundary(start + 65_536);
    Ok(Reply::Diff {
        id,
        path,
        offset: start,
        next_offset: end,
        has_more: end < text.len(),
        text: text[start..end].into(),
    })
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
            )
            .await
    }
    async fn compare(
        &self,
        scratch: &mut Scratch,
        before: &Capture,
        omissions: &mut Vec<Omission>,
        stop: &CancellationToken,
    ) -> std::result::Result<Option<Comparison>, OmissionKind> {
        let _permit = self
            .capture_permit(stop)
            .await
            .map_err(|()| OmissionKind::Deadline)?;
        let after = self.capture(scratch, stop).await?;
        for row in &after.omissions {
            record_omission(omissions, row.kind, row.count);
        }
        self.owner.git.compare(scratch, before, &after, stop).await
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
        if !evidence.begin_completed || inner.before.is_none() {
            record_omission(&mut inner.omissions, OmissionKind::MissingBaseline, 1);
        }
        if evidence.controlled_work != ControlledWorkStatus::Settled {
            record_omission(&mut inner.omissions, OmissionKind::Unsettled, 1);
        }
        let mut rows = BTreeMap::new();
        if let Some((mut scratch, before)) = inner.before.take() {
            for row in &before.omissions {
                if row.kind == OmissionKind::NonGit && inner.targets.complete_baseline() {
                    continue;
                }
                record_omission(&mut inner.omissions, row.kind, row.count);
            }
            if evidence.begin_completed && before.can_compare() {
                match self
                    .compare(&mut scratch, &before, &mut inner.omissions, stop)
                    .await
                {
                    Ok(Some(comparison)) => {
                        if comparison.omitted != 0 {
                            record_omission(
                                &mut inner.omissions,
                                OmissionKind::Limit,
                                comparison.omitted,
                            );
                        }
                        for (file, patch) in comparison.files.into_iter().zip(comparison.patches) {
                            rows.insert(file.path.clone(), (file, patch));
                        }
                    }
                    Ok(None) => {}
                    Err(reason) => record_omission(&mut inner.omissions, reason, 1),
                }
            }
        }
        std::mem::take(&mut inner.targets)
            .finish(
                &self.owner.git,
                self.execution.as_ref(),
                &self.workspace,
                &mut rows,
                &mut inner.omissions,
                stop,
            )
            .await;
        let ready = Changes::pack(rows, &mut inner.omissions);
        let (summary, bundle) = {
            let mut state = self.owner.state.lock().expect("review publication");
            if state.finished.len() == 32
                && let Some(oldest) = state.finished.pop_front()
            {
                state.entries.remove(&oldest);
            }
            state.finished.push_back(self.id.clone());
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
            let Some((changes, bundle)) = ready else {
                return;
            };
            summary.changed_files =
                u32::try_from(changes.files.len()).expect("bounded changed files");
            summary.added_lines = changes.files.iter().map(|file| file.added).sum();
            summary.removed_lines = changes.files.iter().map(|file| file.removed).sum();
            entry.runtime = Some(Arc::new(changes));
            (summary.clone(), bundle)
        };
        drop(inner);
        self.persist(summary, bundle).await;
    }
    async fn persist(&self, summary: Summary, bundle: Arc<[u8]>) {
        let (ConversationIdentity::Native(session), Some(turn)) =
            (&summary.scope.conversation, &summary.turn)
        else {
            unreachable!("execution intervals belong to a native turn")
        };
        let state = rsi_agent_session_protocol::DomainStateValue::new(
            serde_json::to_value(&summary).expect("review summary is JSON"),
        )
        .expect("bounded review summary");
        if let Err(error) = self
            .owner
            .turns
            .record_workspace_changes(session, turn, crate::journal::key(&self.id), state, bundle)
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
    async fn tool_intents(
        &self,
        facts: &[Arc<rsi_agent_session_protocol::SessionFact>],
        stop: CancellationToken,
    ) {
        let mut state = self.state.lock().await;
        if state.finished {
            return;
        }
        let IntervalState {
            targets, before, ..
        } = &mut *state;
        targets
            .capture(
                &self.owner.git,
                self.execution.as_ref(),
                &self.workspace,
                before.as_ref().map(|(_, capture)| capture),
                facts,
                &stop,
            )
            .await;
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
        finished: VecDeque::new(),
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
