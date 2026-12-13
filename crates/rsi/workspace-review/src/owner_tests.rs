use super::*;
use rsi_agent_session_protocol::{
    AgentPresetId, FrozenAgentSettings, SessionHeader, SessionId, TurnId,
};
use rsi_agent_session_protocol::{CancelReason, TurnOutcome};
use rsi_agent_turn_protocol::{
    CancelResult, PreparedResumeSession, Result as TurnResult, SubmitImage, SubmitTurn,
    SubmittedTurn, TurnObservation,
};
use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
use std::sync::atomic::Ordering;

#[derive(Default, Debug)]
struct Markers(Mutex<Vec<(SessionId, TurnId)>>);
#[async_trait]
impl TurnService for Markers {
    async fn record_workspace_changes(&self, session: &SessionId, turn: &TurnId) -> TurnResult<()> {
        self.0.lock().unwrap().push((session.clone(), turn.clone()));
        Ok(())
    }
    async fn prepare_resume(&self, _: &SessionId) -> TurnResult<PreparedResumeSession> {
        unreachable!()
    }
    async fn submit(&self, _: SubmitTurn) -> TurnResult<SubmittedTurn> {
        unreachable!()
    }
    async fn submit_image(&self, _: SubmitImage) -> TurnResult<SubmittedTurn> {
        unreachable!()
    }
    async fn cancel(
        &self,
        _: &SessionId,
        _: &TurnId,
        _: Option<CancelReason>,
    ) -> TurnResult<CancelResult> {
        unreachable!()
    }
    async fn observe(&self, _: &SessionId, _: u64) -> TurnResult<TurnObservation> {
        unreachable!()
    }
    async fn outcome(&self, _: &SessionId, _: &TurnId) -> TurnResult<Option<TurnOutcome>> {
        unreachable!()
    }
    async fn session_header(&self, _: &SessionId) -> TurnResult<SessionHeader> {
        unreachable!()
    }
}
async fn install_process(runtime: &Runtime) -> rsi_meta::FiberHandle {
    runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "process",
                "test",
                UpdateMode::Replayable,
                Arc::new(rsi_process_local::ProcessLocalFactory),
            ),
            serde_json::json!({}),
        )
        .await
        .unwrap()
}
async fn owner(runtime: &Runtime, path: PathBuf, markers: Arc<Markers>) -> Arc<WorkspaceReview> {
    let git = Git {
        process: runtime
            .root()
            .lookup_local::<rsi_process::ProcessContract>()
            .unwrap(),
        sandbox: Arc::new(crate::tests::TestSandbox),
        files: Arc::new(rsi_files::LocalFiles::new().unwrap()),
        program: "/usr/bin/git".into(),
        quota: Arc::new(Semaphore::new(1024 * 1024 * 1024)),
        tasks: TaskTracker::new(),
    };
    WorkspaceReview::open(
        markers,
        Root::open(path).await.unwrap(),
        git,
        runtime.execution().clone(),
    )
}
fn start(path: &std::path::Path, recovered: bool) -> ExecutionObservationStart {
    session_start(path, recovered, "review-source")
}
fn session_start(
    path: &std::path::Path,
    recovered: bool,
    session: &str,
) -> ExecutionObservationStart {
    ExecutionObservationStart {
        header: SessionHeader::new_local(
            SessionId::new(session).unwrap(),
            1,
            path.to_str().unwrap(),
            AgentPresetId::new("test").unwrap(),
            FrozenAgentSettings::new(
                "test",
                "test",
                rsi_ai_protocol::ModelRef::new("test", "model").unwrap(),
                rsi_sandbox::SandboxMode::WorkspaceWrite,
                false,
            )
            .unwrap(),
        )
        .unwrap(),
        execution: None,
        turn: TurnId::new("turn").unwrap(),
        claim: 1,
        accepted_seq: 1,
        live_seq: 2,
        recovered,
    }
}
#[tokio::test]
async fn independent_sessions_retain_their_diffs_until_scratch_is_needed() {
    let temporary = tempfile::tempdir().unwrap();
    let runtime = Runtime::default();
    let process = install_process(&runtime).await;
    let owner = owner(&runtime, temporary.path().join("scratch"), Arc::default()).await;
    let mut intervals = Vec::new();
    let stop = CancellationToken::new();
    for i in 0..9 {
        let session = format!("review-{i}");
        let workspace = temporary.path().join(&session);
        assert!(
            std::process::Command::new("/usr/bin/git")
                .args(["init", "--quiet"])
                .arg(&workspace)
                .status()
                .unwrap()
                .success()
        );
        std::fs::write(workspace.join("note.txt"), "before\n").unwrap();
        let interval = owner
            .admit(session_start(&workspace, false, &session))
            .unwrap();
        interval.begin(stop.clone()).await;
        intervals.push(interval);
    }
    let end = ExecutionObservationEnd {
        begin_completed: true,
        controlled_work: ControlledWorkStatus::Settled,
    };
    for (i, interval) in intervals.iter().enumerate() {
        interval.first_tool(stop.clone()).await;
        std::fs::write(interval.workspace.join("note.txt"), format!("after{i}\n")).unwrap();
        interval.end(end, stop.clone()).await;
    }
    for (i, interval) in intervals.iter().enumerate() {
        let summary = owner.state.lock().unwrap().entries[&interval.id]
            .summary
            .clone();
        assert_eq!((summary.phase, summary.changed_files), (Phase::Complete, 1));
        let reply = owner
            .read(
                Request::Diff {
                    scope: summary.scope,
                    id: interval.id.clone(),
                    path: "note.txt".into(),
                    offset: 0,
                },
                ExecutionOperation::new(()),
                stop.clone(),
            )
            .await
            .unwrap();
        assert!(
            matches!(reply, Reply::Diff { text, .. } if text.contains("-before\n") && text.contains(&format!("+after{i}\n")))
        );
    }
    // A live reader of the oldest comparison keeps its files even under pressure.
    let reader = owner.state.lock().unwrap().entries[&intervals[0].id]
        .runtime
        .clone()
        .unwrap();
    let quota = &owner.git.quota;
    let held = quota
        .clone()
        .try_acquire_many_owned(u32::try_from(quota.available_permits()).unwrap())
        .unwrap();
    let next = owner
        .admit(session_start(&intervals[0].workspace, false, "next"))
        .unwrap();
    next.begin(stop.clone()).await;
    assert!(
        next.state
            .lock()
            .await
            .before
            .as_ref()
            .unwrap()
            .0
            .directory
            .is_some()
    );
    {
        let state = owner.state.lock().unwrap();
        assert!(state.entries[&intervals[0].id].runtime.is_some());
        assert!(!state.entries.contains_key(&intervals[1].id));
        assert!(
            intervals[2..]
                .iter()
                .all(|interval| state.entries[&interval.id].runtime.is_some())
        );
    }
    next.end(end, stop).await;
    drop(held);
    let summary = owner.state.lock().unwrap().entries[&intervals[0].id]
        .summary
        .clone();
    check_concurrent_diff_shutdown(&owner, reader, &summary).await;
    assert!(process.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn failed_inventory_finishes_without_waiting_for_another_capture_worker() {
    let temporary = tempfile::tempdir().unwrap();
    std::fs::write(temporary.path().join(".git"), b"invalid gitfile\n").unwrap();
    let runtime = Runtime::default();
    let process = install_process(&runtime).await;
    let markers = Arc::new(Markers::default());
    let owner = owner(&runtime, temporary.path().join("scratch"), markers.clone()).await;
    let interval = owner.admit(start(temporary.path(), false)).unwrap();
    let stop = CancellationToken::new();
    interval.begin(stop.clone()).await;
    interval.first_tool(stop.clone()).await;

    let _held = owner.workers.clone().acquire_many_owned(2).await.unwrap();
    let end = ExecutionObservationEnd {
        begin_completed: true,
        controlled_work: ControlledWorkStatus::Settled,
    };
    let ending = std::pin::pin!(interval.end_work(end, &stop));
    assert!(futures_util::poll!(ending).is_ready());
    {
        let state = owner.state.lock().unwrap();
        let entry = &state.entries[&interval.id];
        assert!(entry.runtime.is_none());
        assert_eq!(entry.summary.phase, Phase::Partial);
        assert_eq!(entry.summary.changed_files, 0);
        assert!(!entry.summary.omissions.is_empty());
    }
    assert!(markers.0.lock().unwrap().is_empty());
    owner.close().await;
    assert!(process.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn non_git_summary_expires_after_one_page_of_newer_summary_only_outcomes() {
    let temporary = tempfile::tempdir().unwrap();
    let runtime = Runtime::default();
    let process = install_process(&runtime).await;
    let markers = Arc::new(Markers::default());
    let owner = owner(&runtime, temporary.path().join("scratch"), markers.clone()).await;
    let first = owner.admit(start(temporary.path(), false)).unwrap();
    let stop = CancellationToken::new();
    first.begin_work(&stop).await;
    first.first_tool(stop.clone()).await;
    let settled = ExecutionObservationEnd {
        begin_completed: true,
        controlled_work: ControlledWorkStatus::Settled,
    };
    first.end_work(settled, &stop).await;
    let scope = {
        let state = owner.state.lock().unwrap();
        let summary = &state.entries[&first.id].summary;
        assert_eq!(summary.phase, Phase::Partial);
        assert!(
            summary
                .omissions
                .iter()
                .any(|omission| omission.kind == OmissionKind::NonGit)
        );
        summary.scope.clone()
    };
    for _ in 0..32 {
        let next = owner.admit(start(temporary.path(), false)).unwrap();
        next.first_tool(stop.clone()).await;
        next.end_work(
            ExecutionObservationEnd {
                begin_completed: false,
                ..settled
            },
            &stop,
        )
        .await;
    }
    {
        let state = owner.state.lock().unwrap();
        assert_eq!(state.entries.len(), 32);
        for entry in state.entries.values() {
            let [omission] = entry.summary.omissions.as_slice() else {
                panic!("expected only the missing baseline")
            };
            assert_eq!(omission.kind, OmissionKind::MissingBaseline);
            assert_eq!(omission.count, 1);
        }
    }
    let files = Request::Files {
        scope,
        id: first.id.clone(),
        offset: 0,
    };
    assert!(matches!(
        owner.read(files, ExecutionOperation::new(()), stop).await.unwrap(),
        Reply::Expired {id} if id == first.id
    ));
    assert!(markers.0.lock().unwrap().is_empty());
    owner.close().await;
    assert!(process.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn three_devices_can_list_live_summaries_together() {
    let temporary = tempfile::tempdir().unwrap();
    let runtime = Runtime::default();
    let process = install_process(&runtime).await;
    let owner = owner(
        &runtime,
        temporary.path().join("scratch"),
        Arc::new(Markers::default()),
    )
    .await;
    let interval = owner.admit(start(temporary.path(), false)).unwrap();
    interval.first_tool(CancellationToken::new()).await;
    let scope = owner.state.lock().unwrap().entries[&interval.id]
        .summary
        .scope
        .clone();
    let list = || {
        owner.read(
            Request::List {
                scope: scope.clone(),
                after: None,
            },
            ExecutionOperation::new(()),
            CancellationToken::new(),
        )
    };
    let (a, b, c) = tokio::join!(list(), list(), list());
    for result in [a, b, c] {
        let Reply::Summaries { items, .. } = result.expect("read live summaries") else {
            panic!("expected summaries")
        };
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, interval.id);
    }
    owner.close().await;
    assert!(process.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[test]
fn diff_pages_round_both_cursors_down_to_scalar_boundaries() {
    let body = format!("{}🪻尾", "a".repeat(65_535));
    let page = |offset| diff_page("capture".into(), "file".into(), offset, &body);
    let Reply::Diff {
        next_offset,
        has_more,
        ..
    } = page(0).unwrap()
    else {
        panic!("first page")
    };
    assert_eq!(next_offset, 65_535);
    assert!(has_more);
    for at in next_offset..next_offset + 4 {
        let Reply::Diff {
            offset,
            text,
            has_more,
            ..
        } = page(at).unwrap()
        else {
            panic!("last page")
        };
        assert_eq!(offset, next_offset);
        assert_eq!(text, "🪻尾");
        assert!(!has_more);
    }
    assert!(page(body.len() + 1).is_err());
}

async fn check_concurrent_diff_shutdown(
    owner: &Arc<WorkspaceReview>,
    changes: Arc<Changes>,
    summary: &Summary,
) {
    let request = Request::Diff {
        id: summary.id.clone(),
        scope: summary.scope.clone(),
        path: changes.comparison.files[0].path.clone(),
        offset: 0,
    };
    let held = changes.patch.lock().await;
    let diff = || {
        owner.read(
            request.clone(),
            ExecutionOperation::new(()),
            CancellationToken::new(),
        )
    };
    let mut diffs = [Box::pin(diff()), Box::pin(diff()), Box::pin(diff())];
    for read in &mut diffs {
        assert!(futures_util::poll!(read.as_mut()).is_pending());
    }
    let files = owner
        .read(
            Request::Files {
                id: summary.id.clone(),
                scope: summary.scope.clone(),
                offset: 0,
            },
            ExecutionOperation::new(()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(matches!(files, Reply::Files { files, .. } if files == changes.comparison.files));
    let mut closing = Box::pin(owner.close());
    assert!(futures_util::poll!(closing.as_mut()).is_pending());
    drop(held);
    drop(changes);
    closing.await;
    assert!(owner.tasks.is_empty());
    for read in diffs {
        assert!(matches!(read.await, Err(ApiError::ShuttingDown)));
    }
    assert!(matches!(diff().await, Err(ApiError::ShuttingDown)));
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one causal capture contention and immutable pagination scenario"
)]
async fn admitted_baseline_waits_for_workers_and_diff_pages_reuse_captured_patch() {
    let temporary = tempfile::tempdir().unwrap();
    let workspace = temporary.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    assert!(
        std::process::Command::new("/usr/bin/git")
            .args(["init", "--quiet"])
            .current_dir(&workspace)
            .status()
            .unwrap()
            .success()
    );
    let runtime = Runtime::default();
    let process = install_process(&runtime).await;
    let markers = Arc::new(Markers::default());
    let owner = owner(&runtime, temporary.path().join("scratch"), markers.clone()).await;
    let interval = owner.admit(start(&workspace, false)).unwrap();
    let held = owner.workers.clone().acquire_many_owned(2).await.unwrap();
    let baseline = tokio::spawn({
        let interval = interval.clone();
        async move { interval.begin(CancellationToken::new()).await }
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while interval.state.try_lock().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(
        !baseline.is_finished(),
        "worker contention must wait instead of permanently losing the baseline"
    );
    drop(held);
    baseline.await.unwrap();
    assert!(markers.0.lock().unwrap().is_empty());
    let scope = owner.state.lock().unwrap().entries[&interval.id]
        .summary
        .scope
        .clone();
    let request = Request::List { scope, after: None };
    assert!(matches!(
        owner.read(request.clone(), ExecutionOperation::new(()), CancellationToken::new()).await.unwrap(),
        Reply::Summaries { items, .. } if items.is_empty()
    ));
    interval.first_tool(CancellationToken::new()).await;
    assert!(markers.0.lock().unwrap().is_empty());
    assert!(matches!(
        owner.read(request.clone(), ExecutionOperation::new(()), CancellationToken::new()).await.unwrap(),
        Reply::Summaries { items, .. } if items.len() == 1 && items[0].phase == Phase::Pending
    ));
    assert_eq!(std::fs::read_dir(&owner.root.path).unwrap().count(), 1);
    std::fs::write(
        workspace.join("file.txt"),
        "after long change line\n".repeat(5000),
    )
    .unwrap();
    interval
        .end(
            ExecutionObservationEnd {
                begin_completed: true,
                controlled_work: ControlledWorkStatus::Settled,
            },
            CancellationToken::new(),
        )
        .await;
    let (summary, ready) = {
        let state = owner.state.lock().unwrap();
        let entry = &state.entries[&interval.id];
        (entry.summary.clone(), entry.runtime.clone().unwrap())
    };
    assert_eq!(summary.phase, Phase::Complete);
    assert_eq!(
        (
            summary.changed_files,
            summary.added_lines,
            summary.removed_lines
        ),
        (1, 5000, 0)
    );
    let request = |offset| Request::Diff {
        scope: summary.scope.clone(),
        id: interval.id.clone(),
        path: "file.txt".into(),
        offset,
    };
    let Reply::Diff {
        next_offset,
        has_more,
        ..
    } = owner
        .read(
            request(0),
            ExecutionOperation::new(()),
            CancellationToken::new(),
        )
        .await
        .unwrap()
    else {
        panic!("diff")
    };
    assert!(has_more);
    let private = ready.scratch.path().join("repository");
    let hidden = ready.scratch.path().join("repository-hidden");
    std::fs::rename(&private, &hidden).unwrap();
    let mut cached = Box::pin(owner.read(
        request(next_offset),
        ExecutionOperation::new(()),
        CancellationToken::new(),
    ));
    let std::task::Poll::Ready(next) = futures_util::poll!(cached.as_mut()) else {
        panic!("a cached page must not need a worker task")
    };
    drop(cached);
    std::fs::rename(hidden, private).unwrap();
    let Reply::Diff { offset, text, .. } = next.unwrap() else {
        panic!("cached diff")
    };
    assert_eq!(offset, next_offset);
    assert!(!text.is_empty());
    drop(ready);
    drop(interval);
    let unchanged = owner
        .admit(session_start(&workspace, false, "read-only"))
        .unwrap();
    let stop = CancellationToken::new();
    unchanged.begin(stop.clone()).await;
    unchanged.first_tool(stop.clone()).await;
    assert!(
        std::fs::read_to_string(workspace.join("file.txt"))
            .unwrap()
            .starts_with("after")
    );
    unchanged
        .end(
            ExecutionObservationEnd {
                begin_completed: true,
                controlled_work: ControlledWorkStatus::Settled,
            },
            stop,
        )
        .await;
    let scope = {
        let state = owner.state.lock().unwrap();
        let entry = &state.entries[&unchanged.id];
        assert!(entry.runtime.is_none());
        assert_eq!(
            (entry.summary.phase, entry.summary.changed_files),
            (Phase::Complete, 0)
        );
        assert!(entry.summary.omissions.is_empty());
        entry.summary.scope.clone()
    };
    let files = Request::Files {
        scope,
        id: unchanged.id.clone(),
        offset: 0,
    };
    assert!(matches!(
        owner.read(files, ExecutionOperation::new(()), CancellationToken::new()).await.unwrap(),
        Reply::Files {files, has_more:false, ..} if files.is_empty()
    ));
    assert_eq!(
        *markers.0.lock().unwrap(),
        vec![(
            SessionId::new("review-source").unwrap(),
            TurnId::new("turn").unwrap()
        )]
    );
    drop(unchanged);
    owner.close().await;
    drop(owner);
    assert!(process.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn late_begin_cannot_resurrect_a_finished_interval() {
    let temporary = tempfile::tempdir().unwrap();
    let runtime = Runtime::default();
    let process = install_process(&runtime).await;
    let markers = Arc::new(Markers::default());
    let owner = owner(&runtime, temporary.path().join("scratch"), markers.clone()).await;
    let interval = owner.admit(start(temporary.path(), false)).unwrap();
    interval
        .end(
            ExecutionObservationEnd {
                begin_completed: false,
                controlled_work: ControlledWorkStatus::Settled,
            },
            CancellationToken::new(),
        )
        .await;
    assert!(markers.0.lock().unwrap().is_empty());
    interval.begin(CancellationToken::new()).await;
    interval.first_tool(CancellationToken::new()).await;
    assert!(
        !owner
            .state
            .lock()
            .unwrap()
            .entries
            .contains_key(&interval.id),
        "late begin must not consume a resident slot again"
    );
    assert!(markers.0.lock().unwrap().is_empty());
    assert!(interval.state.lock().await.before.is_none());
    owner.close().await;
    drop(interval);
    drop(owner);
    assert!(process.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[path = "../../../../fixtures/rsi/execution/metadata.rs"]
#[allow(dead_code)]
mod metadata;

#[tokio::test]
async fn observation_rejects_missing_wrong_or_revoked_execution_before_state_or_io() {
    let temporary = tempfile::tempdir().unwrap();
    let runtime = Runtime::default();
    let process = install_process(&runtime).await;
    let markers = Arc::new(Markers::default());
    let owner = owner(&runtime, temporary.path().join("scratch"), markers.clone()).await;
    let location = ExecutionLocation::Ssh {
        target: rsi_execution::ExecutionTargetId::parse("b".repeat(32)).unwrap(),
    };
    let mut remote = start(temporary.path(), false);
    remote.header = SessionHeader::new(
        remote.header.session_id().clone(),
        1,
        rsi_execution::ExecutionCoordinates::new(
            location.clone(),
            temporary.path().to_str().unwrap(),
        )
        .unwrap(),
        remote.header.agent_preset_id().clone(),
        remote.header.settings().clone(),
    )
    .unwrap();
    assert!(matches!(
        owner.admit(remote.clone()),
        Err(ApiError::Unauthorized)
    ));
    remote.execution = Some(metadata::lease(ExecutionLocation::Local, Arc::default(), 1));
    assert!(matches!(
        owner.admit(remote.clone()),
        Err(ApiError::Unauthorized)
    ));
    let gate = Arc::new(metadata::Gate::default());
    remote.execution = Some(metadata::lease(location, gate.clone(), 1));
    gate.revoked.store(true, Ordering::SeqCst);
    assert!(matches!(
        owner.admit(remote.clone()),
        Err(ApiError::Unauthorized)
    ));
    assert!(markers.0.lock().unwrap().is_empty());
    assert!(owner.state.lock().unwrap().entries.is_empty());
    assert_eq!(std::fs::read_dir(&owner.root.path).unwrap().count(), 1);
    gate.revoked.store(false, Ordering::SeqCst);
    let interval = owner
        .admit(remote)
        .expect("admission performs no source I/O");
    assert_eq!(gate.active.load(Ordering::SeqCst), 1);
    let retained = interval.clone();
    drop(interval);
    assert_eq!(gate.active.load(Ordering::SeqCst), 1);
    drop(retained);
    assert_eq!(gate.active.load(Ordering::SeqCst), 0);
    owner.close().await;
    drop(owner);
    assert!(process.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}
