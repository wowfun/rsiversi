use super::*;
use rsi_agent_schedule::ScheduleState;
use rsi_agent_session_protocol::{
    AgentControlRecordBody, CommandArguments, ContributionId, DomainRequestId, DomainSnapshot,
    DomainStateUpdate, ProjectionCursor, SessionCommandInvocation,
};
use rsi_session_protocol::{
    ScheduleCatalogStream, ScheduleCatalogUpdate, SessionHandle, SessionObservationStream,
};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
fn response(call: Option<(&str, &str, serde_json::Value)>) -> Response {
    let (delta, reason) = match call {
        Some((id, name, args)) => (
            serde_json::json!({"role":"assistant","tool_calls":[{"index":0,"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}}]}),
            "tool_calls",
        ),
        None => (
            serde_json::json!({"role":"assistant","content":"reminder checked"}),
            "stop",
        ),
    };
    let delta = serde_json::json!({"choices":[{"delta":delta,"finish_reason":null}]});
    let finish = serde_json::json!({"choices":[{"delta":{},"finish_reason":reason}],"usage":{"prompt_tokens":8,"completion_tokens":2}});
    Response::builder()
        .status(200)
        .header("content-type", "text/event-stream")
        .body(Body::from(format!(
            "data: {delta}\n\ndata: {finish}\n\ndata: [DONE]\n\n"
        )))
        .unwrap()
}
use super::create_standard_session as create;

// Inspect the committed controls at the observed cut independently of the sidebar view.
async fn schedule_update(stream: &mut SessionObservationStream) -> Option<DomainSnapshot> {
    loop {
        let SessionObservation::Control { record, .. } = stream.next().await.unwrap().unwrap()
        else {
            continue;
        };
        return match record.body() {
            AgentControlRecordBody::DomainStateCommitted { commit } => commit
                .updates()
                .iter()
                .map(DomainStateUpdate::snapshot)
                .find(|snapshot| snapshot.identity().id() == rsi_agent_schedule::SCHEDULE_DOMAIN)
                .cloned(),
            _ => None,
        };
    }
}

async fn state(handle: &Arc<dyn SessionHandle>) -> ScheduleState {
    let snapshot = handle
        .observe_projections()
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    let snapshot = snapshot.snapshot();
    let ProjectionCursor::Durable {
        control_seq,
        fact_seq,
    } = snapshot.cursor()
    else {
        panic!("expected a published Schedule");
    };
    let mut changes = handle
        .observe(ObservationCursor {
            control_seq: 0,
            fact_seq,
        })
        .await
        .unwrap();
    let mut latest = None;
    for _ in 0..control_seq {
        latest = schedule_update(&mut changes).await.or(latest);
    }
    let state = latest
        .as_ref()
        .map(ScheduleState::from_snapshot)
        .transpose()
        .unwrap()
        .unwrap_or_default();
    let view = snapshot
        .entries()
        .iter()
        .find(|entry| entry.producer().as_str() == "rsi.schedule.next")
        .unwrap()
        .view()
        .unwrap();
    assert_eq!(view.value(), &json!(state.next_mark()));
    state
}
async fn settled(handle: &Arc<dyn SessionHandle>, round: u64) -> ScheduleState {
    let mut changes = handle.observe(ObservationCursor::default()).await.unwrap();
    next_settlement(&mut changes, round).await
}
async fn next_settlement(changes: &mut SessionObservationStream, round: u64) -> ScheduleState {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let Some(snapshot) = schedule_update(changes).await else {
                continue;
            };
            let state = ScheduleState::from_snapshot(&snapshot).unwrap();
            if state.allocated_rounds == round
                && state.reservation.as_ref().is_some_and(|r| r.settled)
            {
                return state;
            }
        }
    })
    .await
    .expect("Schedule round must settle")
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn due_reminder_uses_normal_turn_and_cannot_create_a_successor() {
    let calls = Arc::new(AtomicUsize::new(0));
    let requests = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let counter = calls.clone();
    let captured = requests.clone();
    let app = Router::new().route("/v1/chat/completions", post(move |Json(body): Json<serde_json::Value>| {
        captured.lock().unwrap().push(body);
        let index = counter.fetch_add(1, Ordering::SeqCst);
        async move { match index {
            0 => response(Some(("create", "schedule_create", serde_json::json!({"prompt":"Check the requested build", "rule":{"kind":"after","delay_ms":1}})))),
            2 => response(Some(("chain", "schedule_create", serde_json::json!({"prompt":"Unauthorized successor", "rule":{"kind":"after","delay_ms":1}})))),
            _ => response(None),
        } }
    }));
    let (fixture, provider, clock) = clock_fixture(app).await;
    let running = boot_with_clock(&fixture, clock.clone()).await;
    let handle = create(&running, &fixture, "schedule-once").await;
    run_message_to_terminal(&handle, "create-reminder").await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(state(&handle).await.allocated_rounds, 0);
    clock.advance(1);
    let state = settled(&handle, 1).await;
    assert_eq!(state.allocated_rounds, 1);
    assert_eq!(state.reminders.len(), 1);
    assert!(state.reminders[0].consumed);
    let history = handle.history_before(None, 512).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert!(history.facts.iter().any(|fact| matches!(fact.body(), SessionFactBody::TurnTerminal { outcome: rsi_agent_session_protocol::TurnOutcome::Failed { code, message }, .. }
        if code == "tool.execution" && message.contains("initial human-origin root Turn"))));
    assert!(history.facts.iter().any(|fact| matches!(fact.body(), SessionFactBody::InputMessageClaimed { source: rsi_agent_session_protocol::InputMessageSource::Continuation { source, .. }, .. } if source.domain.id() == rsi_agent_schedule::SCHEDULE_DOMAIN)));
    let request = requests.lock().unwrap()[2].clone();
    assert!(
        request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == "bash")
    );
    drop(handle);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[derive(Debug)]
struct ManualClock {
    time: tokio::sync::watch::Sender<u64>,
    waiting: tokio::sync::watch::Sender<u64>,
}
impl ManualClock {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            time: tokio::sync::watch::channel(1_000_000).0,
            waiting: tokio::sync::watch::channel(0).0,
        })
    }
    fn advance(&self, delta: u64) {
        self.time.send_modify(|now| *now += delta);
    }
}
#[async_trait::async_trait]
impl rsi_agent_schedule::ScheduleClock for ManualClock {
    fn now_ms(&self) -> u64 {
        *self.time.borrow()
    }
    async fn wait_until(&self, at: u64) {
        self.waiting.send_replace(at);
        self.time
            .subscribe()
            .wait_for(|&now| now >= at)
            .await
            .unwrap();
    }
}
fn select_clock_profile(fixture: &Fixture) {
    let mut profile = std::fs::read_to_string(&fixture.profile).unwrap();
    profile.push_str("\n[[steps]]\nkind='patch'\ntarget='rsi-schedule-controller'\nenabled=false\n\n[[steps]]\nkind='plugin'\nid='fixture-schedule'\nplugin='fixture.schedule.controller'\n");
    std::fs::write(&fixture.profile, profile).unwrap();
}
async fn boot_with_clock(fixture: &Fixture, clock: Arc<ManualClock>) -> RunningRsi {
    boot_with_clock_at(fixture.paths.clone(), &fixture.profile, clock).await
}

async fn boot_with_clock_at(
    paths: HostPaths,
    profile: &std::path::Path,
    clock: Arc<ManualClock>,
) -> RunningRsi {
    // The fixture replaces the standard controller, including its Host readiness signal.
    let (startup, ready) = tokio::sync::watch::channel(false);
    let controller =
        rsi_schedule::ScheduleControllerFactory::with_clock(clock).with_startup(Some(ready));
    let running = boot_controller_at(paths, profile, Arc::new(controller)).await;
    startup.send_replace(true);
    running
}

async fn boot_controller_at(
    paths: HostPaths,
    profile: &std::path::Path,
    controller: Arc<dyn rsi_meta::PluginFactory>,
) -> RunningRsi {
    let mut addon = rsi::StandardAddonBuilder::new("fixture.schedule");
    addon
        .register_linked(
            "fixture.schedule.controller",
            "1",
            rsi_meta::UpdateMode::RestartRequired,
            controller,
        )
        .unwrap();
    let composition = composition(paths)
        .with_addons(rsi::StandardAddonSet::new([addon.build().unwrap()]).unwrap());
    RunningRsi::boot(composition, profile).await.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_delivers_an_overdue_reminder_once_without_attaching() {
    overdue_delivery_after_restart(RestartTarget::Active).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_leaves_an_archived_reminder_due_until_its_session_is_restored() {
    overdue_delivery_after_restart(RestartTarget::Archived).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_without_navigation_delivers_existing_enabled_reminders() {
    overdue_delivery_after_restart(RestartTarget::NoArchiveRegistry).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removing_navigation_waits_for_restart_then_delivers_an_archived_reminder_once() {
    overdue_delivery_after_restart(RestartTarget::PendingRestart).await;
}

enum RestartTarget {
    Active,
    Archived,
    NoArchiveRegistry,
    PendingRestart,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn operator_run_keeps_the_rule_holds_until_idle_and_recovers_its_floor() {
    let calls = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let app = operator_run_provider(&calls, &entered, &release);
    let (fixture, provider, clock) = clock_fixture(app).await;
    let running = boot_with_clock(&fixture, clock.clone()).await;
    let session = SessionId::new("schedule-restart").unwrap();
    let handle = create(&running, &fixture, session.as_str()).await;
    run_message_to_terminal(&handle, "create-rule").await;
    let before = state(&handle).await.reminders.remove(0);
    let task = || rsi_session_protocol::ScheduledTaskId {
        session_id: session.clone(),
        id: before.id.clone(),
    };
    let service = running.session_service().unwrap();
    set_archived(&running, "schedule-restart", true).await;
    assert!(
        service
            .run_scheduled_task(task())
            .await
            .unwrap_err()
            .to_string()
            .contains("archived")
    );
    set_archived(&running, "schedule-restart", false).await;
    let mut workspace = workspace_stream(&running).await;
    assert_eq!(workspace_update(&mut workspace, |_| true).await, json!([]));
    assert!(service.run_scheduled_task(task()).await.unwrap());
    tokio::time::timeout(std::time::Duration::from_secs(10), entered.notified())
        .await
        .unwrap();
    let receipt = state(&handle).await;
    assert_eq!(receipt.allocated_rounds, 0);
    assert_eq!(receipt.reminders[0].due_ms, before.due_ms);
    assert!(receipt.reminders[0].active);
    assert!(service.scheduled_tasks(None).await.unwrap().sessions[0].reminders[0].executing);
    assert!(
        futures_util::poll!(workspace.next()).is_pending(),
        "a Session-local execution must not republish an empty Workspace catalog"
    );
    let (_, id) = schedule_in_workspace(&running, &fixture, "new_once", 86_400_000).await;
    let rows = workspace_update(&mut workspace, |_| true).await;
    assert_eq!(rows[0]["reminder"]["id"], id);
    assert!(service.run_scheduled_task(task()).await.is_err());
    clock.advance(60000);
    assert!(
        service
            .run_scheduled_task(task())
            .await
            .unwrap_err()
            .to_string()
            .contains("active")
    );
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    release.notify_one();
    handle.wait_idle().await.unwrap();
    let mut changes = service.observe_scheduled_tasks().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(update) = changes.next().await {
            if matches!(update.unwrap(), rsi_session_protocol::ScheduleCatalogUpdate::Page { sessions, .. }
                if !sessions[0].reminders[0].executing) { return; }
        }
        panic!("Schedule observation ended before execution settled");
    }).await.unwrap();
    drop(changes);
    assert!(
        futures_util::poll!(workspace.next()).is_pending(),
        "releasing an unrelated Session must not republish an undelivered task"
    );
    drop(workspace);
    assert!(service.run_scheduled_task(task()).await.unwrap());
    handle.wait_idle().await.unwrap();
    let before_restart = state(&handle).await;
    drop(handle);
    drop(service);
    let shutdown = running.shutdown().await;
    assert!(shutdown.is_clean(), "{shutdown:?}");
    let restarted = boot_with_clock(&fixture, clock.clone()).await;
    let service = restarted.session_service().unwrap();
    assert!(
        service
            .run_scheduled_task(task())
            .await
            .unwrap_err()
            .to_string()
            .contains("interval")
    );
    let handle = service.attach(&session).await.unwrap();
    assert_eq!(state(&handle).await, before_restart);
    clock.advance(840_000);
    let after = settled(&handle, 1).await;
    assert!(after.reminders[0].consumed);
    assert_eq!(after.reservation.unwrap().occurrence_ms, before.due_ms);
    assert_eq!(calls.load(Ordering::SeqCst), 5);
    drop(handle);
    let shutdown = restarted.shutdown().await;
    assert!(shutdown.is_clean(), "{shutdown:?}");
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn operator_run_calls_the_model_after_the_automatic_allowance_is_spent() {
    let calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route("/v1/chat/completions", post({
        let calls = calls.clone();
        move |Json(body): Json<serde_json::Value>| {
            let index = calls.fetch_add(1, Ordering::SeqCst);
            async move {
                if index == 0 {
                    return response(Some(("task", "schedule_create", serde_json::json!({
                        "prompt":"Report the time", "rule":{"kind":"every","interval_ms":60000}
                    }))));
                }
                if index == 102 {
                    assert!(body["messages"].to_string().contains("[SCHEDULE REMINDER]"));
                }
                response(None)
            }
        }
    }));
    let (fixture, provider, clock) = clock_fixture(app).await;
    let running = boot_with_clock(&fixture, clock.clone()).await;
    let session = SessionId::new("schedule-allowance").unwrap();
    let handle = create(&running, &fixture, session.as_str()).await;
    run_message_to_terminal(&handle, "create-recurring").await;
    {
        let mut changes = handle.observe(ObservationCursor::default()).await.unwrap();
        for round in 1..=100 {
            clock.advance(60_000);
            next_settlement(&mut changes, round).await;
        }
    }
    let before = state(&handle).await;
    assert!(before.exhausted());
    let task = &before.reminders[0];
    clock.advance(60_000);
    let service = running.session_service().unwrap();
    assert!(
        service
            .run_scheduled_task(rsi_session_protocol::ScheduledTaskId {
                session_id: session,
                id: task.id.clone(),
            })
            .await
            .unwrap()
    );
    handle.wait_idle().await.unwrap();
    let after = state(&handle).await;
    assert_eq!(after.allocated_rounds, 100);
    assert_eq!(after.reminders[0].due_ms, task.due_ms);
    assert_eq!(after.next_due(), None);
    assert_eq!(calls.load(Ordering::SeqCst), 103);
    drop(handle);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn observing_schedule_pages_preserves_every_public_continuation() {
    use rsi_session_protocol::{SCHEDULE_CATALOG_PAGE_SIZE, ScheduleCatalogUpdate};
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|Json(body): Json<serde_json::Value>| async move {
            if body["messages"].as_array().unwrap().last().unwrap()["role"] == "user" {
                response(Some((
                    "task",
                    "schedule_create",
                    serde_json::json!({
                        "prompt":"Check schedule", "rule":{"kind":"after","delay_ms":60000}
                    }),
                )))
            } else {
                response(None)
            }
        }),
    );
    let (fixture, provider, clock) = clock_fixture(app).await;
    let running = boot_with_clock(&fixture, clock).await;
    let service = running.session_service().unwrap();
    let mut changes = service.observe_scheduled_tasks().await.unwrap();
    assert!(matches!(
        changes.next().await.unwrap().unwrap(),
        ScheduleCatalogUpdate::Complete { pages: 0 }
    ));
    for i in 0..=SCHEDULE_CATALOG_PAGE_SIZE {
        let handle = create(&running, &fixture, &format!("schedule-page-{i}")).await;
        run_message_to_terminal(&handle, "create-task").await;
    }
    let first = service.scheduled_tasks(None).await.unwrap();
    let task = rsi_session_protocol::ScheduledTaskDeletion {
        session_id: first.sessions[0].position.session_id.clone(),
        expected: first.sessions[0].reminders[0].rule.clone(),
    };
    let tail = service.scheduled_tasks(first.next.as_ref()).await.unwrap();
    assert_eq!(tail.sessions.len(), 1);
    let last_id = &tail.sessions[0].position.session_id;
    let mut cursors = Vec::new();
    for _ in 0..8 {
        cursors.push(service.scheduled_tasks(None).await.unwrap().next.unwrap());
    }
    for (index, size) in [(0, SCHEDULE_CATALOG_PAGE_SIZE), (1, 1)] {
        let ScheduleCatalogUpdate::Page {
            index: actual,
            sessions,
        } = changes.next().await.unwrap().unwrap()
        else {
            panic!("expected schedule page {index}");
        };
        assert_eq!(actual, index);
        assert_eq!(sessions.len(), size);
        if index == 0 {
            // Changing page two mid-scan must only affect the next pass.
            set_archived(&running, last_id.as_str(), true).await;
        } else {
            assert_eq!(&sessions[0].position.session_id, last_id);
            assert!(!sessions[0].archived);
        }
    }
    assert!(matches!(
        changes.next().await.unwrap().unwrap(),
        ScheduleCatalogUpdate::Complete { pages: 2 }
    ));
    let page = tokio::time::timeout(std::time::Duration::from_secs(5), changes.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ScheduleCatalogUpdate::Page { index: 1, sessions } = page else {
        panic!("only the archived group should be republished");
    };
    assert_eq!(&sessions[0].position.session_id, last_id);
    assert!(sessions[0].archived);
    assert!(matches!(
        changes.next().await.unwrap().unwrap(),
        ScheduleCatalogUpdate::Complete { pages: 2 }
    ));
    for cursor in cursors {
        let last = service.scheduled_tasks(Some(&cursor)).await.unwrap();
        assert_eq!(last.sessions.len(), 1);
        assert!(last.next.is_none());
    }
    // An empty domain on the first Store page must pull in the last group.
    assert!(service.delete_scheduled_task(task).await.unwrap());
    let page = tokio::time::timeout(std::time::Duration::from_secs(5), changes.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ScheduleCatalogUpdate::Page { index: 0, sessions } = page else {
        panic!("expected the joined page");
    };
    assert_eq!(sessions.len(), SCHEDULE_CATALOG_PAGE_SIZE);
    assert!(sessions.last().unwrap().archived);
    assert!(matches!(
        changes.next().await.unwrap().unwrap(),
        ScheduleCatalogUpdate::Complete { pages: 1 }
    ));
    drop(changes);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn operator_schedules_without_a_turn_and_resumes_one_overdue_occurrence_after_restart() {
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<serde_json::Value>| {
            observed.fetch_add(1, Ordering::SeqCst);
            async move {
                assert!(body["messages"].to_string().contains("Revised work"));
                response(None)
            }
        }),
    );
    let (fixture, provider, clock) = clock_fixture(app).await;
    let running = boot_with_clock(&fixture, clock.clone()).await;
    let session = SessionId::new("owner-reminders").unwrap();
    let handle = create(&running, &fixture, session.as_str()).await;
    let args = json!({"action":"create","prompt":"Original work","rule":{"kind":"every","interval_ms":60000}});
    let revision = handle.commands().await.unwrap().revision();
    assert!(
        handle
            .execute_command(command("unpublished", revision, args.clone()))
            .await
            .is_err()
    );
    let durable = handle.prepare_application_commands(Some(0)).await.unwrap();
    let create = command("new-task", durable, args);
    let first = handle.execute_command(create.clone()).await.unwrap();
    assert_eq!(first, handle.execute_command(create).await.unwrap());
    let initial = state(&handle).await;
    assert_eq!(initial.reminders.len(), 1);
    let rule = &initial.reminders[0];
    assert_eq!(rule.id.as_str(), "new-task");
    assert_eq!(rule.due_ms, 1_060_000);
    let edit = command(
        "edit",
        first.revision(),
        json!({
            "action":"edit","expected":rule,"prompt":"Revised work","active":false
        }),
    );
    let receipt = handle.execute_command(edit.clone()).await.unwrap();
    let stale = command(
        "stale",
        receipt.revision(),
        json!({
            "action":"edit","expected":rule,"prompt":"Stale work"
        }),
    );
    assert!(
        handle
            .execute_command(stale)
            .await
            .unwrap_err()
            .to_string()
            .contains("reminder changed")
    );
    let paused = state(&handle).await;
    assert_eq!(paused.reminders[0].prompt, "Revised work");
    assert!(!paused.reminders[0].active);
    assert_eq!(paused.reminders[0].due_ms, rule.due_ms);
    assert_eq!(paused.allocated_rounds, 0);
    drop(handle);
    assert!(running.shutdown().await.is_clean());

    clock.advance(180_000);
    let restarted = boot_with_clock(&fixture, clock.clone()).await;
    let handle = restarted
        .session_service()
        .unwrap()
        .attach(&session)
        .await
        .unwrap();
    assert_eq!(receipt, handle.execute_command(edit).await.unwrap());
    assert_eq!(state(&handle).await, paused);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let resume = command(
        "enable",
        receipt.revision(),
        json!({
            "action":"edit","expected":paused.reminders[0],"active":true
        }),
    );
    handle.execute_command(resume).await.unwrap();
    let after = settled(&handle, 1).await;
    assert_eq!(after.reservation.as_ref().unwrap().occurrence_ms, 1_180_000);
    assert_eq!(after.reminders[0].due_ms, 1_240_000);

    assert_plan_allows_only_pause(&handle, &after).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    drop(handle);
    assert!(restarted.shutdown().await.is_clean());
    provider.abort();
}

fn disable_navigation(profile: &std::path::Path) {
    use std::io::Write as _;
    std::fs::OpenOptions::new()
        .append(true)
        .open(profile)
        .unwrap()
        .write_all(b"\n[[steps]]\nkind='patch'\ntarget='rsi.navigation'\nenabled=false\n")
        .unwrap();
}

async fn set_archived(running: &RunningRsi, session: &str, archived: bool) {
    if archived {
        let error = super::navigation::wire(
            running,
            rsi_api_protocol::CallOrigin::Local,
            rsi_navigation_api::NavigationOperation::Archive,
            json!({"session":session,"action":"archive"}),
        )
        .await
        .unwrap_err();
        let rsi_api_protocol::ApiError::Domain(body) = error else {
            panic!("expected schedule activity, got {error}")
        };
        let items: Vec<rsi_navigation_api::ArchiveActivity> =
            serde_json::from_slice(body.as_bytes()).unwrap();
        assert!(items.iter().any(|entry|matches!(entry,rsi_navigation_api::ArchiveActivity::Schedule{items} if !items.is_empty())));
    }
    let receipt = super::navigation::wire(
        running,
        rsi_api_protocol::CallOrigin::Local,
        rsi_navigation_api::NavigationOperation::Archive,
        serde_json::json!({"session":session,"action":if archived { "stop_and_archive" } else { "restore" }}),
    )
    .await
    .unwrap();
    assert_eq!(receipt["session"], session);
    assert_eq!(receipt["metadata"]["archived"], archived);
}

async fn overdue_delivery_after_restart(target: RestartTarget) {
    let calls = Arc::new(AtomicUsize::new(0));
    let delivered = Arc::new(tokio::sync::Notify::new());
    let counter = calls.clone();
    let observed = delivered.clone();
    let app = Router::new().route("/v1/chat/completions", post(move |Json(body): Json<serde_json::Value>| {
        let index = counter.fetch_add(1, Ordering::SeqCst);
        let observed = observed.clone();
        async move { match index {
            0 => response(Some(("create", "schedule_create", serde_json::json!({"prompt":"Check retained intent", "rule":{"kind":"after","delay_ms":1000}})))),
            2 => {
                assert!(body["messages"].as_array().unwrap().iter().any(|message|
                    message["role"] == "user" && message["content"].to_string().contains("Check retained intent")));
                observed.notify_one();
                response(None)
            }
            _ => response(None),
        } }
    }));
    let (fixture, provider, clock) = clock_fixture(app).await;
    let running = boot_with_clock(&fixture, clock.clone()).await;
    let (before, changes) = create_restart_reminder(&running, &fixture, &calls, &target).await;
    if matches!(target, RestartTarget::PendingRestart) {
        disable_navigation(&fixture.profile);
        assert!(matches!(
            running.reload().await.unwrap(),
            rsi_host::ReloadOutcome::RestartRequired(_)
        ));
        assert!(
            running
                .session_service()
                .unwrap()
                .scheduled_tasks(None)
                .await
                .unwrap()
                .sessions[0]
                .archived
        );
        clock.advance(5000);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(500), delivered.notified())
                .await
                .is_err()
        );
    }
    drop(changes);
    assert!(running.shutdown().await.is_clean());
    if matches!(target, RestartTarget::NoArchiveRegistry) {
        disable_navigation(&fixture.profile);
    }
    if !matches!(target, RestartTarget::PendingRestart) {
        clock.advance(5000);
    }
    let restarted = boot_with_clock(&fixture, clock.clone()).await;
    if matches!(target, RestartTarget::Archived) {
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(500), delivered.notified())
                .await
                .is_err(),
            "archived Session received its due model request"
        );
        set_archived(&restarted, "schedule-restart", false).await;
    }
    tokio::time::timeout(std::time::Duration::from_secs(10), delivered.notified())
        .await
        .expect("enabled reminder must reach the provider before a user attaches");
    let restored = restarted
        .session_service()
        .unwrap()
        .scheduled_tasks(None)
        .await
        .unwrap();
    assert!(!restored.sessions[0].archived);
    let handle = restarted
        .session_service()
        .unwrap()
        .attach(&SessionId::new("schedule-restart").unwrap())
        .await
        .unwrap();
    let after = settled(&handle, 1).await;
    assert_eq!(after.reminders[0].id, before.reminders[0].id);
    assert_eq!(after.allocated_rounds, 1);
    assert!(after.reminders[0].consumed);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    drop(handle);
    assert!(restarted.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_coalesces_only_enabled_recurrences_at_the_original_anchor() {
    verify_restarted_recurrence(serde_json::json!({"kind":"every","interval_ms":60000})).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_coalesces_calendar_occurrences_and_keeps_paused_reminders_disarmed() {
    verify_restarted_recurrence(serde_json::json!({
        "kind":"cron","expression":"* * * * *","time_zone":"Pacific/Kiritimati"
    }))
    .await;
}

async fn verify_restarted_recurrence(rule: serde_json::Value) {
    let calls = Arc::new(AtomicUsize::new(0));
    let recurring = Arc::new(Mutex::new(None::<String>));
    let app = Router::new().route("/v1/chat/completions", post({
        let calls = calls.clone();
        let recurring = recurring.clone();
        move |_: Bytes| {
            let idx = calls.fetch_add(1, Ordering::SeqCst);
            let selected = recurring.lock().unwrap().clone();
            let rule = rule.clone();
            async move {
                match idx {
                    0 => response(Some(("repeat", "schedule_create", serde_json::json!({
                        "prompt":"Check daily report", "rule":rule
                    })))),
                    2 => response(Some(("single", "schedule_create", serde_json::json!({
                        "prompt":"Leave this reminder disabled", "rule":{"kind":"after","delay_ms":1000}
                    })))),
                    4 => response(Some(("select", "schedule_resume", serde_json::json!({"ids":[selected.unwrap()]})))),
                    _ => response(None),
                }
            }
        }
    }));
    let (fixture, provider, clock) = clock_fixture(app).await;
    let running = boot_with_clock(&fixture, clock.clone()).await;
    let handle = create(&running, &fixture, "schedule-recurrence").await;
    run_message_to_terminal(&handle, "create-recurring").await;
    let original = state(&handle).await.reminders.remove(0);
    *recurring.lock().unwrap() = Some(original.id.to_string());
    run_message_to_terminal(&handle, "create-one-shot").await;
    run_message_to_terminal(&handle, "enable-only-recurring").await;
    assert_eq!(
        state(&handle)
            .await
            .reminders
            .iter()
            .filter(|r| r.active)
            .count(),
        1
    );
    assert_eq!(calls.load(Ordering::SeqCst), 6);
    drop(handle);
    assert!(running.shutdown().await.is_clean());
    clock.advance(5 * 60_000 + 37);
    let restarted = boot_with_clock(&fixture, clock.clone()).await;
    let handle = restarted
        .session_service()
        .unwrap()
        .attach(&SessionId::new("schedule-recurrence").unwrap())
        .await
        .unwrap();
    let final_state = settled(&handle, 1).await;
    assert_eq!(final_state.allocated_rounds, 1);
    let receipt = final_state.reservation.unwrap();
    assert_eq!(receipt.reminder_id, original.id);
    assert_eq!(receipt.occurrence_ms, original.anchor_ms + 4 * 60_000);
    let repeat = final_state
        .reminders
        .iter()
        .find(|r| r.id == original.id)
        .unwrap();
    assert_eq!(repeat.due_ms, receipt.occurrence_ms + 60_000);
    let disabled = final_state
        .reminders
        .iter()
        .find(|r| r.id != original.id)
        .unwrap();
    assert!(!disabled.active && !disabled.consumed);
    assert_eq!(calls.load(Ordering::SeqCst), 7);
    clock.advance(60_000);
    let next = settled(&handle, 2).await;
    let second = next.reservation.unwrap();
    assert_eq!(second.reminder_id, original.id);
    assert_eq!(second.occurrence_ms, repeat.due_ms);
    assert_ne!(second.input.message_id, receipt.input.message_id);
    assert_eq!(calls.load(Ordering::SeqCst), 8);
    drop(handle);
    assert!(restarted.shutdown().await.is_clean());
    provider.abort();
}

#[derive(Debug, Default)]
struct ArmGate {
    epoch: std::sync::OnceLock<rsi_agent_schedule::ScheduleEpoch>,
    block_disarm: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    turn: Mutex<Option<TurnId>>,
    armed: Mutex<Option<bool>>,
}
#[derive(Debug)]
struct GatedController {
    service: Arc<rsi_schedule::ScheduleService>,
    gate: Arc<ArmGate>,
}
#[async_trait::async_trait]
impl rsi_agent_schedule::ScheduleController for GatedController {
    fn delivery_holds(&self) -> tokio::sync::watch::Receiver<rsi_agent_schedule::DeliveryHolds> {
        self.service.delivery_holds()
    }
    async fn archive_activity(
        &self,
        session: &SessionId,
    ) -> Result<Vec<(rsi_agent_session_protocol::DomainRequestId, String)>, String> {
        self.service.archive_activity(session).await
    }
    async fn check_operator_run(
        &self,
        session: &SessionId,
        task: &rsi_agent_session_protocol::DomainRequestId,
        previous: Option<&rsi_agent_session_protocol::MessageId>,
    ) -> Result<(), String> {
        self.service
            .check_operator_run(session, task, previous)
            .await
    }
    fn hold_delivery(
        &self,
        session: &SessionId,
        task: &rsi_agent_session_protocol::DomainRequestId,
    ) {
        self.service.hold_delivery(session, task);
    }
    async fn refresh_pending(
        &self,
        session: &SessionId,
        activate: Option<rsi_agent_session_protocol::DomainRevision>,
    ) {
        self.service.refresh_pending(session, activate).await;
    }

    fn epoch(&self) -> rsi_agent_schedule::ScheduleEpoch {
        self.service.epoch()
    }
    fn clock(&self) -> Arc<dyn rsi_agent_schedule::ScheduleClock> {
        self.service.clock()
    }
    fn armed(&self, session: &SessionId) -> bool {
        self.service.armed(session)
    }
    fn failure(&self, session: &SessionId) -> Option<String> {
        self.service.failure(session)
    }
    async fn disarm_for_mutation(
        &self,
        epoch: &rsi_agent_schedule::ScheduleEpoch,
        session: &SessionId,
    ) -> Result<bool, String> {
        if self.gate.block_disarm.load(Ordering::SeqCst) {
            self.gate.entered.notify_one();
            self.gate.release.notified().await;
        }
        self.service.disarm_for_mutation(epoch, session).await
    }
    async fn arm_after_commit(
        &self,
        epoch: &rsi_agent_schedule::ScheduleEpoch,
        caller: &rsi_agent_turn_protocol::AgentCallerAuthority,
        receipt: &rsi_agent_turn_protocol::DomainMutationReceipt,
        cancellation: CancellationToken,
    ) -> Result<bool, String> {
        *self.gate.turn.lock().unwrap() = Some(caller.turn_id().clone());
        self.gate.entered.notify_one();
        self.gate.release.notified().await;
        let armed = self
            .service
            .arm_after_commit(epoch, caller, receipt, cancellation)
            .await?;
        *self.gate.armed.lock().unwrap() = Some(armed);
        Ok(armed)
    }
}
#[derive(Debug)]
struct GatedFactory {
    clock: Arc<dyn rsi_agent_schedule::ScheduleClock>,
    gate: Arc<ArmGate>,
}
#[async_trait::async_trait]
impl rsi_meta::PluginFactory for GatedFactory {
    fn prepare(
        &self,
        desired: &rsi_meta::ConfigValue,
    ) -> rsi_meta::Result<rsi_meta::PreparedActivation> {
        use rsi_agent_store_protocol::SessionStoreContract;
        use rsi_agent_turn_protocol::{
            SessionContinuationsContract, SessionProjectionsContract, TurnExecutionContract,
            TurnServiceContract,
        };
        assert!(desired.is_null());
        Ok(
            rsi_meta::PreparedActivation::new(rsi_meta::ConfigValue::Null)
                .requiring_local::<TurnServiceContract>()
                .requiring_local::<TurnExecutionContract>()
                .requiring_local::<SessionStoreContract>()
                .requiring_local::<SessionContinuationsContract>()
                .requiring_local::<rsi_storage_domain::DomainFacilityContract>()
                .requiring_local::<SessionProjectionsContract>(),
        )
    }
    async fn activate(&self, mut plan: rsi_meta::ActivationPlan) -> rsi_meta::Result<()> {
        let service = rsi_schedule::ScheduleService::new(&mut plan, self.clock.clone()).await?;
        self.gate
            .epoch
            .get_or_init(|| rsi_agent_schedule::ScheduleController::epoch(&service));
        plan.provide_local::<rsi_schedule::WorkspaceScheduleContract>(Arc::new(service.clone()))?;
        let cleanup = service.clone();
        plan.provide_local::<rsi_agent_schedule::ScheduleControllerContract>(Arc::new(
            GatedController {
                service: Arc::new(service.clone()),
                gate: self.gate.clone(),
            },
        ))?;
        plan.defer(
            "stop fixture Schedule",
            Box::new(move || Box::pin(async move { cleanup.stop().await })),
        )?;
        service.start(None);
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopping_during_a_timer_poll_does_not_rearm_a_future_workspace_task() {
    use std::time::{Duration, Instant};

    #[derive(Debug, Default)]
    struct ClosingClock {
        gate: Arc<ArmGate>,
        entered: tokio::sync::Notify,
        waits: AtomicUsize,
    }
    #[async_trait::async_trait]
    impl rsi_agent_schedule::ScheduleClock for ClosingClock {
        fn now_ms(&self) -> u64 {
            1_000_000
        }
        async fn wait_until(&self, _: u64) {
            if self.waits.load(Ordering::SeqCst) == 0 {
                // Stop must arrive inside this poll, after the outer cancellation
                // check. Yielding the future here would exercise a different race.
                tokio::task::block_in_place(|| {
                    let epoch = self.gate.epoch.get().unwrap();
                    self.entered.notify_one();
                    let start = Instant::now();
                    while epoch.is_open() {
                        assert!(start.elapsed() < Duration::from_secs(5));
                        std::thread::yield_now();
                    }
                });
            }
            if self.waits.fetch_add(1, Ordering::SeqCst) != 0 {
                // A repeated wait would otherwise keep the old poll busy forever.
                std::future::pending::<()>().await;
            }
        }
    }

    let (fixture, provider, _) = clock_fixture(Router::new()).await;
    let clock = Arc::new(ClosingClock::default());
    let running = boot_controller_at(
        fixture.paths.clone(),
        &fixture.profile,
        Arc::new(GatedFactory {
            clock: clock.clone(),
            gate: clock.gate.clone(),
        }),
    )
    .await;
    schedule_in_workspace(&running, &fixture, "new_once", 60_000).await;
    tokio::time::timeout(Duration::from_secs(5), clock.entered.notified())
        .await
        .unwrap();
    let shutdown = running.shutdown().await;
    assert!(shutdown.is_clean(), "{shutdown:?}");
    assert_eq!(clock.waits.load(Ordering::SeqCst), 1);
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancellation_after_durable_create_before_arm_retains_disarmed_intent() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let app = Router::new().route("/v1/chat/completions", post(move |_: Bytes| {
        let index = counter.fetch_add(1, Ordering::SeqCst);
        async move { if index == 0 { response(Some(("create", "schedule_create", serde_json::json!({"prompt":"Must remain disarmed", "rule":{"kind":"after","delay_ms":1}})))) } else { response(None) } }
    }));
    let (fixture, provider, clock) = clock_fixture(app).await;
    let (running, gate) = boot_blocking_disarm(&fixture, &clock).await;
    let handle = create(&running, &fixture, "schedule-cancel-before-arm").await;
    let task = tokio::spawn({
        let handle = handle.clone();
        async move { run_message_to_terminal(&handle, "cancel-before-arm").await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), gate.entered.notified())
        .await
        .unwrap();
    clock.advance(1_000);
    gate.release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(10), gate.entered.notified())
        .await
        .unwrap();
    let before = state(&handle).await;
    assert_eq!(before.reminders.len(), 1);
    assert_eq!(before.reminders[0].due_ms, 1_000_001);
    assert_eq!(before.allocated_rounds, 0);
    let turn = gate.turn.lock().unwrap().clone().unwrap();
    handle
        .cancel(rsi_agent_turn_protocol::CancelTarget::Turn(turn), None)
        .await
        .unwrap();
    clock.advance(10);
    gate.release.notify_one();
    task.await.unwrap();
    assert_eq!(*gate.armed.lock().unwrap(), Some(false));
    assert_eq!(state(&handle).await, before);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn operator_delete_stops_future_runs_and_preserves_a_claimed_sibling() {
    let calls = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let app = deletion_provider(&calls, &entered, &release);
    let (fixture, provider, clock) = clock_fixture(app).await;
    let running = boot_with_clock(&fixture, clock.clone()).await;
    let session_id = SessionId::new("schedule-delete").unwrap();
    let handle = create(&running, &fixture, session_id.as_str()).await;
    run_message_to_terminal(&handle, "create-first").await;
    run_message_to_terminal(&handle, "create-recurring").await;
    let service = running.session_service().unwrap();
    let reminders = state(&handle).await.reminders;
    let task = |prompt| rsi_session_protocol::ScheduledTaskDeletion {
        session_id: session_id.clone(),
        expected: reminders
            .iter()
            .find(|row| row.prompt == prompt)
            .unwrap()
            .clone(),
    };
    let mut stale = task("Skip this one");
    stale.expected.prompt = "An earlier instruction".into();
    assert!(matches!(
        service.delete_scheduled_task(stale).await,
        Err(rsi_session_protocol::SessionError::Invalid(reason)) if reason.contains("changed")
    ));
    assert_eq!(state(&handle).await.reminders, reminders);
    for removed in [true, false] {
        let request = task("Skip this one");
        assert_eq!(
            service.delete_scheduled_task(request).await.unwrap(),
            removed
        );
    }
    clock.advance(60_000);
    tokio::time::timeout(std::time::Duration::from_secs(10), entered.notified())
        .await
        .unwrap();
    let mut current = state(&handle).await;
    let accepted = current.reservation.unwrap();
    assert_eq!(
        accepted.input.text,
        format!(
            "Scheduled reminder {} at UTC Unix ms {}. Automatic parent round 1/100.\nKeep this delivery\nThis finite round cannot create or replenish reminders.",
            accepted.reminder_id, accepted.occurrence_ms
        )
    );
    assert!(matches!(
        service
            .delete_scheduled_task(task("Keep this delivery"))
            .await,
        Err(rsi_session_protocol::SessionError::Invalid(_))
    ));
    assert!(
        service
            .delete_scheduled_task(rsi_session_protocol::ScheduledTaskDeletion {
                session_id: session_id.clone(),
                expected: current.reminders.pop().unwrap(),
            })
            .await
            .unwrap()
    );
    let after = state(&handle).await;
    assert!(after.reminders.is_empty());
    assert_eq!(after.reservation.unwrap(), accepted);
    release.notify_one();
    assert_eq!(
        settled(&handle, 1).await.reservation.unwrap().input,
        accepted.input
    );
    let history = handle.history_before(None, 512).await.unwrap();
    assert_eq!(
        history
            .facts
            .iter()
            .filter(|fact| matches!(fact.body(), SessionFactBody::MessageTurnAccepted { .. }))
            .count(),
        3
    );
    assert!(history.facts.iter().all(|fact| !matches!(fact.body(),
        SessionFactBody::TurnTerminal {outcome, ..} if !matches!(outcome,rsi_agent_session_protocol::TurnOutcome::Completed))));
    drop((handle, service));
    assert!(running.shutdown().await.is_clean());
    clock.advance(60_000);
    let restarted = boot_with_clock(&fixture, clock).await;
    let handle = restarted
        .session_service()
        .unwrap()
        .attach(&session_id)
        .await
        .unwrap();
    let after = state(&handle).await;
    assert!(after.reminders.is_empty());
    assert_eq!(after.allocated_rounds, 1);
    assert_eq!(calls.load(Ordering::SeqCst), 6);
    drop(handle);
    assert!(restarted.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deleting_a_cold_reminder_or_one_with_a_full_inbox_does_not_enqueue_context() {
    use rsi_agent_session_protocol::{MAXIMUM_PENDING_AGENT_MESSAGES, MessageDelivery};
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let app = Router::new().route("/v1/chat/completions", post(move |_: Bytes| {
        let index = counter.fetch_add(1, Ordering::SeqCst);
        async move {
            match index {
                0 | 2 => response(Some((if index == 0 { "first" } else { "second" }, "schedule_create", serde_json::json!({
                    "prompt":format!("Later {index}"),"rule":{"kind":"after","delay_ms":60000}
                })))),
                _ => response(None),
            }
        }
    }));
    let (fixture, provider, clock) = clock_fixture(app).await;
    let run = boot_with_clock(&fixture, clock.clone()).await;
    let session_id = SessionId::new("cold-delete").unwrap();
    let handle = create(&run, &fixture, session_id.as_str()).await;
    run_message_to_terminal(&handle, "create-first-reminder").await;
    run_message_to_terminal(&handle, "create-second-reminder").await;
    let reminders = state(&handle).await.reminders;
    assert_eq!(reminders.len(), 2);
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    drop(handle);
    assert!(run.shutdown().await.is_clean());

    let restarted = boot_with_clock(&fixture, clock).await;
    let service = restarted.session_service().unwrap();
    let task = |index: usize| rsi_session_protocol::ScheduledTaskDeletion {
        session_id: session_id.clone(),
        expected: reminders[index].clone(),
    };
    assert!(service.delete_scheduled_task(task(0)).await.unwrap());
    let handle = service.attach(&session_id).await.unwrap();
    assert!(handle.inspect().await.unwrap().pending.is_empty());
    for index in 0..MAXIMUM_PENDING_AGENT_MESSAGES {
        handle
            .submit(SubmitInput {
                origin: rsi_session_protocol::SubmissionOrigin::User,
                attribution: None,
                message_id: MessageId::new(format!("held-{index}")).unwrap(),
                delivery: MessageDelivery::NextStep,
                content: vec![SessionInput::Text {
                    text: "Retain this context".into(),
                }]
                .try_into()
                .unwrap(),
                model: None,
                reasoning_effort: None,
                sandbox: None,
            })
            .await
            .unwrap();
    }
    assert!(service.delete_scheduled_task(task(1)).await.unwrap());
    assert!(state(&handle).await.reminders.is_empty());
    assert_eq!(
        handle.inspect().await.unwrap().pending.len(),
        MAXIMUM_PENDING_AGENT_MESSAGES
    );
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    drop((handle, service));
    assert!(restarted.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_settles_a_claimed_one_shot_without_rearming_it_on_restart() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let entered = Arc::new(tokio::sync::Notify::new());
    let observed = entered.clone();
    let app = Router::new().route("/v1/chat/completions", post(move |_: Bytes| {
        let index = counter.fetch_add(1, Ordering::SeqCst);
        let entered = observed.clone();
        async move {
            match index {
                0 => response(Some(("create", "schedule_create", serde_json::json!({"prompt":"Check once", "rule":{"kind":"after","delay_ms":1}})))),
                2 => { entered.notify_one(); std::future::pending::<Response>().await },
                _ => response(None),
            }
        }
    }));
    let (fixture, provider, clock) = clock_fixture(app).await;
    let running = boot_with_clock(&fixture, clock.clone()).await;
    let handle = create(&running, &fixture, "schedule-shutdown-round").await;
    run_message_to_terminal(&handle, "create-reminder").await;
    clock.advance(1);
    tokio::time::timeout(std::time::Duration::from_secs(10), entered.notified())
        .await
        .unwrap();
    assert!(!state(&handle).await.reservation.unwrap().settled);
    drop(handle);
    let shutdown = tokio::time::timeout(std::time::Duration::from_secs(25), running.shutdown())
        .await
        .unwrap();
    assert!(shutdown.is_clean(), "{shutdown:?}");
    let restarted = boot_with_clock(&fixture, clock.clone()).await;
    let handle = restarted
        .session_service()
        .unwrap()
        .attach(&SessionId::new("schedule-shutdown-round").unwrap())
        .await
        .unwrap();
    let after = state(&handle).await;
    assert_eq!(after.allocated_rounds, 1);
    assert!(after.reminders[0].consumed && !after.reminders[0].active);
    assert!(after.reservation.unwrap().settled);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    drop(handle);
    assert!(restarted.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plan_enablement_while_schedule_disarm_is_blocked_rejects_the_mutation() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let app = Router::new().route("/v1/chat/completions", post(move |_: Bytes| {
        let index = counter.fetch_add(1, Ordering::SeqCst);
        async move { if index == 0 { response(Some(("create", "schedule_create", serde_json::json!({"prompt":"Must remain disarmed", "rule":{"kind":"after","delay_ms":1}})))) } else { response(None) } }
    }));
    let (fixture, provider, clock) = clock_fixture(app).await;
    let (running, gate) = boot_blocking_disarm(&fixture, &clock).await;
    let handle = create(&running, &fixture, "schedule-plan-race").await;
    let task = tokio::spawn({
        let handle = handle.clone();
        async move { run_message_to_terminal(&handle, "enable-plan-while-blocked").await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), gate.entered.notified())
        .await
        .unwrap();
    let before = state(&handle).await;
    assert!(before.reminders.is_empty());
    let commands = handle.commands().await.unwrap();
    handle
        .execute_command(rsi_agent_session_protocol::SessionCommandInvocation {
            command: commands
                .commands()
                .iter()
                .find(|entry| entry.name() == "plan")
                .unwrap()
                .id()
                .clone(),
            request_id: rsi_agent_session_protocol::DomainRequestId::new("enable-plan").unwrap(),
            expected_revision: commands.revision(),
            arguments: rsi_agent_session_protocol::CommandArguments::new("".into()).unwrap(),
        })
        .await
        .unwrap();
    let projections = handle
        .observe_projections()
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    let policy = projections
        .snapshot()
        .entries()
        .iter()
        .find(|entry| entry.producer().as_str() == "rsi.plan-policy.view")
        .unwrap()
        .view()
        .unwrap();
    assert_eq!(
        policy.value()["enabled"],
        true,
        "plan on must commit before the blocked Schedule mutation resumes"
    );
    gate.release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(state(&handle).await, before);
    assert_eq!(
        *gate.armed.lock().unwrap(),
        None,
        "rejected mutation must never arm"
    );
    let history = handle.history_before(None, 512).await.unwrap();
    assert!(
        history
            .facts
            .iter()
            .any(|fact| matches!(fact.body(), SessionFactBody::TurnTerminal {
        outcome: rsi_agent_session_protocol::TurnOutcome::Failed { message, .. }, ..
    } if message.contains("plan mode")))
    );
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

fn command(
    name: &str,
    expected_revision: rsi_agent_session_protocol::CommandRevision,
    value: serde_json::Value,
) -> SessionCommandInvocation {
    SessionCommandInvocation {
        command: ContributionId::new(rsi_agent_schedule::SCHEDULE_CHANGE).unwrap(),
        request_id: DomainRequestId::new(name).unwrap(),
        expected_revision,
        arguments: CommandArguments::new(value).unwrap(),
    }
}

async fn assert_plan_allows_only_pause(handle: &Arc<dyn SessionHandle>, after: &ScheduleState) {
    let plan = handle
        .execute_command(SessionCommandInvocation {
            command: ContributionId::new("rsi.plan-policy.command").unwrap(),
            request_id: DomainRequestId::new("plan").unwrap(),
            expected_revision: handle.commands().await.unwrap().revision(),
            arguments: CommandArguments::new("".into()).unwrap(),
        })
        .await
        .unwrap();
    let pause = handle
        .execute_command(command(
            "pause-in-plan",
            plan.revision(),
            json!({"action":"edit","expected":after.reminders[0],"active":false}),
        ))
        .await
        .unwrap();
    let paused = state(handle).await;
    assert!(!paused.reminders[0].active);
    let denied = command(
        "resume-in-plan",
        pause.revision(),
        json!({"action":"edit","expected":paused.reminders[0],"active":true}),
    );
    assert!(
        handle
            .execute_command(denied)
            .await
            .unwrap_err()
            .to_string()
            .contains("plan mode")
    );
    assert_eq!(state(handle).await, paused);
}

async fn create_restart_reminder(
    running: &RunningRsi,
    fixture: &Fixture,
    calls: &AtomicUsize,
    target: &RestartTarget,
) -> (ScheduleState, ScheduleCatalogStream) {
    let handle = create(running, fixture, "schedule-restart").await;
    let mut changes = running
        .session_service()
        .unwrap()
        .observe_scheduled_tasks()
        .await
        .unwrap();
    assert!(matches!(
        changes.next().await.unwrap().unwrap(),
        ScheduleCatalogUpdate::Complete { pages: 0 }
    ));
    run_message_to_terminal(&handle, "create-reminder").await;
    let before = state(&handle).await;
    assert_eq!(before.allocated_rounds, 0);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    drop(handle);
    let catalog = running
        .session_service()
        .unwrap()
        .scheduled_tasks(None)
        .await
        .unwrap();
    assert_eq!(catalog.sessions.len(), 1);
    assert_eq!(
        catalog.sessions[0].position.session_id.as_str(),
        "schedule-restart"
    );
    assert_eq!(
        catalog.sessions[0].reminders[0].rule.id,
        before.reminders[0].id
    );
    let update = tokio::time::timeout(std::time::Duration::from_secs(3), changes.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ScheduleCatalogUpdate::Page { index: 0, sessions } = update else {
        panic!("expected new task page")
    };
    assert_eq!(sessions[0].reminders, catalog.sessions[0].reminders);
    assert!(matches!(
        changes.next().await.unwrap().unwrap(),
        ScheduleCatalogUpdate::Complete { pages: 1 }
    ));
    assert!(!catalog.sessions[0].archived);
    assert!(!catalog.sessions[0].exhausted);
    assert!(catalog.next.is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    if !matches!(target, RestartTarget::Active) {
        set_archived(running, "schedule-restart", true).await;
        let update = tokio::time::timeout(std::time::Duration::from_secs(3), changes.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(
            matches!(update, ScheduleCatalogUpdate::Page { index: 0, sessions }
            if sessions.len() == 1 && sessions[0].archived && sessions[0].reminders[0].rule.id == before.reminders[0].id)
        );
    }
    (before, changes)
}

async fn clock_fixture(app: Router) -> (Fixture, tokio::task::JoinHandle<()>, Arc<ManualClock>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = fixture(&format!("http://{}", listener.local_addr().unwrap()));
    let provider = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let clock = ManualClock::new();
    select_clock_profile(&fixture);
    (fixture, provider, clock)
}

async fn boot_blocking_disarm(
    fixture: &Fixture,
    clock: &Arc<ManualClock>,
) -> (RunningRsi, Arc<ArmGate>) {
    let gate = Arc::new(ArmGate::default());
    gate.block_disarm.store(true, Ordering::SeqCst);
    let running = boot_controller_at(
        fixture.paths.clone(),
        &fixture.profile,
        Arc::new(GatedFactory {
            clock: clock.clone(),
            gate: gate.clone(),
        }),
    )
    .await;
    (running, gate)
}

fn deletion_provider(
    calls: &Arc<AtomicUsize>,
    entered: &Arc<tokio::sync::Notify>,
    release: &Arc<tokio::sync::Notify>,
) -> Router {
    Router::new().route("/v1/chat/completions", post({
        let (calls, entered, release) = (calls.clone(), entered.clone(), release.clone());
        move |axum::Json(body): axum::Json<serde_json::Value>| {
            let index = calls.fetch_add(1, Ordering::SeqCst);
            let (entered, release) = (entered.clone(), release.clone());
            async move {
                match index {
                    0 => response(Some(("first","schedule_create",serde_json::json!({"prompt":"Skip this one","rule":{"kind":"after","delay_ms":1}})))),
                    2 => response(Some(("second","schedule_create",serde_json::json!({"prompt":"Keep this delivery","rule":{"kind":"every","interval_ms":60000}})))),
                    4 => {
                        let messages = body["messages"].to_string();
                        assert!(messages.contains("[SCHEDULE CHANGE]"));
                        assert!(messages.contains("change: deleted") && messages.contains("Skip this one"));
                        entered.notify_one();
                        release.notified().await;
                        response(None)
                    }
                    5 => {
                        let messages = body["messages"].to_string();
                        assert!(messages.matches("[SCHEDULE CHANGE]").count() >= 2);
                        response(None)
                    }
                    _ => response(None),
                }
            }
        }
    }))
}

fn operator_run_provider(
    calls: &Arc<AtomicUsize>,
    entered: &Arc<tokio::sync::Notify>,
    release: &Arc<tokio::sync::Notify>,
) -> Router {
    Router::new().route("/v1/chat/completions", post({
        let (calls, entered, release) = (calls.clone(), entered.clone(), release.clone());
        move |Json(body): Json<serde_json::Value>| {
            let index = calls.fetch_add(1, Ordering::SeqCst);
            let (entered, release) = (entered.clone(), release.clone());
            async move {
                if index == 0 {
                    return response(Some(("task","schedule_create",serde_json::json!({
                        "prompt":"Check this release", "rule":{"kind":"after","delay_ms":900_000}
                    }))));
                }
                if index == 2 {
                    assert!(body["messages"].to_string().contains("[SCHEDULE REMINDER]"));
                    entered.notify_one();
                    release.notified().await;
                }
                response(None)
            }
        }
    }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn new_session_delivery_recovers_one_attempt_across_three_process_exits() {
    const TEST: &str =
        "schedule::new_session_delivery_recovers_one_attempt_across_three_process_exits";
    delivery_child().await;
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|_: Bytes| async { response(None) }),
    );
    let (fixture, provider, clock) = clock_fixture(app).await;
    let running = boot_with_clock(&fixture, clock.clone()).await;
    let source = create(&running, &fixture, "source").await;
    let revision = source.prepare_application_commands(Some(0)).await.unwrap();
    source
        .execute_command(command(
            "fresh",
            revision,
            json!({
                "action":"create", "prompt":"Check once", "rule":{"kind":"after","delay_ms":1},
                "new_session_interval_secs":60
            }),
        ))
        .await
        .unwrap();
    drop(source);
    assert!(running.shutdown().await.is_clean());

    let reserved = Some(interrupt_delivery(
        &fixture,
        TEST,
        &["before-create", "before-submit", "before-confirm"],
    ));
    clock.advance(2);
    let running = boot_with_clock(&fixture, clock).await;
    let service = running.session_service().unwrap();
    let source = service
        .attach(&SessionId::new("source").unwrap())
        .await
        .unwrap();
    let snapshot = settled(&source, 1).await;
    let delivery = snapshot.reminders[0].last_delivery.as_ref().unwrap();
    assert!(snapshot.pending_delivery.is_none());
    assert_eq!(delivery.target_session_id, reserved);
    assert!(source.message_status(&delivery.message_id).await.is_err());
    assert!(
        source
            .history_before(None, 32)
            .await
            .unwrap()
            .facts
            .is_empty()
    );
    let target = service.attach(reserved.as_ref().unwrap()).await.unwrap();
    let receipt = target.message_status(&delivery.message_id).await.unwrap();
    let actual = target
        .read_message(&delivery.message_id, receipt.accepted_control_seq)
        .await
        .unwrap();
    assert!(matches!(
        actual.source,
        rsi_agent_session_protocol::AgentMessageSource::Application { attribution: Some(origin) }
            if origin.id == delivery.message_id.as_str() && origin.source == json!({"kind":"schedule"})
    ));
    assert_eq!(
        actual.content,
        [rsi_agent_session_protocol::AgentMessageContent::Text {
            text: snapshot.reservation.unwrap().input.text,
        }]
    );
    assert_eq!(
        service.list_recent(None, 8).await.unwrap().sessions.len(),
        2
    );
    drop((target, source, service));
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

async fn select_read_only(
    handle: &Arc<dyn SessionHandle>,
) -> rsi_agent_session_protocol::CommandRevision {
    use rsi_agent_session_protocol::SessionPermission;
    let revision = handle.prepare_application_commands(Some(0)).await.unwrap();
    handle
        .execute_command(SessionCommandInvocation {
            command: ContributionId::new(SessionPermission::COMMAND).unwrap(),
            request_id: DomainRequestId::new("restrict-source").unwrap(),
            expected_revision: revision,
            arguments: CommandArguments::new(json!("read-only")).unwrap(),
        })
        .await
        .unwrap()
        .revision()
}

async fn configure_read_only_fresh_task(handle: &Arc<dyn SessionHandle>) -> DomainRequestId {
    let selected = select_read_only(handle).await;
    let created = handle
        .execute_command(command(
            "fresh-task",
            selected,
            json!({
                "action":"create","prompt":"Check deployment","rule":{"kind":"after","delay_ms":1},
            }),
        ))
        .await
        .unwrap();
    let rule = state(handle).await.reminders.remove(0);
    let edit = handle
        .execute_command(command(
            "new-destination",
            created.revision(),
            json!({
                "action":"edit", "expected":rule, "new_session_interval_secs":75
            }),
        ))
        .await
        .unwrap();
    let independent = state(handle).await.reminders.remove(0);
    assert_eq!(independent.due_ms, rule.due_ms);
    let restored = handle
        .execute_command(command(
            "linked-again",
            edit.revision(),
            json!({
                "action":"edit","expected":independent,"new_session_interval_secs":null
            }),
        ))
        .await
        .unwrap();
    assert_eq!(state(handle).await.reminders[0], rule);
    handle
        .execute_command(command(
            "fresh-again",
            restored.revision(),
            json!({
                "action":"edit","expected":rule,"new_session_interval_secs":75
            }),
        ))
        .await
        .unwrap();
    rule.id
}

async fn assert_read_only_delivery(
    service: &dyn SessionService,
    target: &rsi_agent_schedule::ReminderDelivery,
) {
    let handle = service
        .attach(target.target_session_id.as_ref().unwrap())
        .await
        .unwrap();
    let receipt = handle.message_status(&target.message_id).await.unwrap();
    let message = handle
        .read_message(&target.message_id, receipt.accepted_control_seq)
        .await
        .unwrap();
    assert_eq!(
        message.options.sandbox,
        Some(rsi_sandbox::SandboxMode::ReadOnly)
    );
    wait_message_terminal(&handle, &receipt).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_fresh_delivery_keeps_permissions_and_history_until_confirmed_cleanup() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|Json(body): Json<serde_json::Value>| async move {
            assert!(body["messages"].to_string().contains("Check deployment"));
            response(None)
        }),
    );
    let (fixture, provider, clock) = clock_fixture(app).await;
    let running = boot_with_clock(&fixture, clock.clone()).await;
    let service = running.session_service().unwrap();
    let session = SessionId::new("independent").unwrap();
    let handle = create(&running, &fixture, session.as_str()).await;
    let task = rsi_session_protocol::ScheduledTaskId {
        session_id: session,
        id: configure_read_only_fresh_task(&handle).await,
    };
    let clear = || {
        vec![rsi_session_protocol::InactiveSchedules {
            session_id: task.session_id.clone(),
            ids: vec![task.id.clone()],
        }]
    };
    assert!(service.delete_inactive_schedules(clear()).await.is_err());
    let mut changes = handle.observe(ObservationCursor::default()).await.unwrap();
    clock.advance(1);
    let automatic = next_settlement(&mut changes, 1).await;
    assert!(automatic.reminders[0].consumed);
    let target = automatic.reminders[0].last_delivery.as_ref().unwrap();
    assert_read_only_delivery(service.as_ref(), target).await;
    assert!(service.run_scheduled_task(task.clone()).await.is_err());
    clock.advance(75_000);
    assert!(service.run_scheduled_task(task.clone()).await.unwrap());
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let Some(snapshot) = schedule_update(&mut changes).await else {
                continue;
            };
            let state = ScheduleState::from_snapshot(&snapshot).unwrap();
            assert_eq!(state.allocated_rounds, 1);
            if state.reminders[0]
                .last_delivery
                .as_ref()
                .is_some_and(|last| last.lifetime_round.is_none())
            {
                break;
            }
        }
    })
    .await
    .expect("manual delivery");
    drop(changes);
    let history = service.scheduled_task_history(task.clone()).await.unwrap();
    assert_eq!(history.deliveries.len(), 2);
    assert_eq!(history.deliveries[1], *target);
    let manual = &history.deliveries[0];
    assert!(manual.lifetime_round.is_none());
    assert_ne!(manual.target_session_id, target.target_session_id);
    let second = service
        .attach(manual.target_session_id.as_ref().unwrap())
        .await
        .unwrap();
    wait_message_terminal(
        &second,
        &second.message_status(&manual.message_id).await.unwrap(),
    )
    .await;
    assert_eq!(service.delete_inactive_schedules(clear()).await.unwrap(), 1);
    assert!(service.scheduled_task_history(task).await.is_err());
    assert!(state(&handle).await.reminders.is_empty());
    assert_eq!(
        service.list_recent(None, 4).await.unwrap().sessions.len(),
        3
    );
    drop((handle, second, service));
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

const PHASE: &str = "RSI_TEST_SCHEDULE_PHASE";
const PATHS: &str = "RSI_TEST_SCHEDULE_PATHS";

async fn delivery_child() {
    let child = std::env::var_os(PATHS);
    if let Some(encoded) = child {
        let dirs = std::env::split_paths(&encoded).collect::<Vec<_>>();
        let paths = HostPaths::new(&dirs[0], &dirs[1], &dirs[2], &dirs[3], &dirs[4]).unwrap();
        rsi_schedule::DELIVERY_PHASE
            .set(|phase, target| {
                if std::env::var(PHASE).unwrap() == phase {
                    std::fs::write(
                        std::env::var_os("RSI_TEST_TARGET").unwrap(),
                        target.as_str(),
                    )
                    .unwrap();
                    std::process::exit(71);
                }
            })
            .unwrap();
        let clock = ManualClock::new();
        clock.advance(1);
        let running = boot_with_clock_at(paths, &dirs[5], clock).await;
        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        let _ = running.shutdown().await;
        panic!("delivery phase did not interrupt the process");
    }
}

fn interrupt_delivery(fixture: &Fixture, test: &str, phases: &[&str]) -> SessionId {
    let paths = &fixture.paths;
    let encoded = std::env::join_paths([
        paths.config(),
        paths.data(),
        paths.state(),
        paths.cache(),
        paths.tmp(),
        &fixture.profile,
    ])
    .unwrap();
    let mut reserved = None;
    for &phase in phases {
        let marker = fixture.temporary.path().join(phase);
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(PATHS, &encoded)
            .env(PHASE, phase)
            .env("RSI_TEST_TARGET", &marker)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(71), "{phase} failed: {output:?}");
        let target = SessionId::new(std::fs::read_to_string(marker).unwrap()).unwrap();
        assert_eq!(reserved.get_or_insert(target.clone()), &target);
    }

    reserved.unwrap()
}

use rsi_api_protocol::{ApiOutput, ApiStream, ByteBudget, CallOrigin};
use rsi_schedule::WorkspaceScheduleOperation;
use serde_json::Value;

async fn try_workspace_change(
    running: &RunningRsi,
    request: Value,
) -> rsi_api_protocol::Result<Value> {
    wire_at(
        running,
        CallOrigin::Local,
        WorkspaceScheduleOperation::Change.spec(),
        request,
    )
    .await
}

async fn workspace_change(running: &RunningRsi, request: Value) -> Value {
    try_workspace_change(running, request).await.unwrap()
}
async fn workspace_stream(running: &RunningRsi) -> ApiStream {
    let spec = WorkspaceScheduleOperation::Observe.spec();
    let input = ByteBudget::default()
        .encode(&json!({}), spec.maximum_request_bytes)
        .unwrap();
    let ApiOutput::Stream(stream) = running
        .api_dispatch()
        .unwrap()
        .admit(&spec.call(), CallOrigin::Local)
        .unwrap()
        .invoke(input)
        .await
        .unwrap()
    else {
        panic!("expected task stream")
    };
    stream
}

async fn workspace_update(stream: &mut ApiStream, ready: impl Fn(&Value) -> bool) -> Value {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let reply = stream.next().await.unwrap().unwrap();
            let tasks: Value = serde_json::from_slice(reply.json.as_bytes()).unwrap();
            if ready(&tasks) {
                return tasks;
            }
        }
    })
    .await
    .expect("Workspace calendar must publish the task")
}

fn workspace_idle(rows: &Value) -> bool {
    let task = &rows[0];
    task["last_delivery"].is_object() && task["pending"] == false && task["running"] == false
}

async fn schedule_in_workspace(
    running: &RunningRsi,
    fixture: &Fixture,
    target: &str,
    delay_ms: u64,
) -> (rsi_workspace_protocol::WorkspaceId, Value) {
    let workspace = running
        .workspace_registry()
        .unwrap()
        .get_or_create(&fixture.workspace)
        .await
        .unwrap();
    let reply = workspace_change(
        running,
        json!({
            "action":"create",
            "title":"Test release",
            "prompt":"Check deployment",
            "target":target,
            "workspace_id":workspace.id,
            "rule":{"kind":"after","delay_ms":delay_ms}
        }),
    )
    .await;
    assert_eq!(reply["revision"], 1);
    (workspace.id, reply["id"].clone())
}

async fn create_workspace_task(
    running: &RunningRsi,
    fixture: &Fixture,
    target: &str,
) -> (rsi_workspace_protocol::WorkspaceId, Value) {
    let task = schedule_in_workspace(running, fixture, target, 1).await;
    assert!(
        running
            .session_service()
            .unwrap()
            .list_recent(None, 8)
            .await
            .unwrap()
            .sessions
            .is_empty()
    );
    task
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_workspace_task_can_freeze_only_an_available_creator_session() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|_: Bytes| async { response(None) }),
    );
    let (fixture, provider, clock) = clock_fixture(app).await;
    let running = boot_with_clock(&fixture, clock.clone()).await;
    let workspace = running
        .workspace_registry()
        .unwrap()
        .get_or_create(&fixture.workspace)
        .await
        .unwrap();
    let request = json!({
        "action":"create", "title":"Review", "prompt":"Read the changes",
        "target":"new_once", "workspace_id":workspace.id,
        "rule":{"kind":"after","delay_ms":60_000}, "creator_session_id":"author"
    });
    assert!(matches!(
        try_workspace_change(&running, request.clone()).await,
        Err(rsi_api_protocol::ApiError::Invalid(_))
    ));
    let creator = create(&running, &fixture, "author").await;
    select_read_only(&creator).await;
    let mut forged = request.clone();
    forged["ceiling"] = json!({"sandbox":"full_access"});
    assert!(try_workspace_change(&running, forged).await.is_err());
    assert_eq!(workspace_change(&running, request).await["revision"], 1);
    let mut stream = workspace_stream(&running).await;
    assert_eq!(
        workspace_update(&mut stream, |_| true)
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    drop(creator);
    clock.advance(60_000);
    let mut rows = workspace_update(&mut stream, workspace_idle).await;
    let target = serde_json::from_value(rows[0]["last_delivery"].take()).unwrap();
    assert_read_only_delivery(running.session_service().unwrap().as_ref(), &target).await;
    drop(stream);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_destination_change_can_restate_the_reminder_without_rewriting_unchanged_tasks() {
    let (fixture, provider, clock) = clock_fixture(Router::new()).await;
    let running = boot_with_clock(&fixture, clock).await;
    let (_, id) = create_workspace_task(&running, &fixture, "new_once").await;
    let mut stream = workspace_stream(&running).await;
    let initial = workspace_update(&mut stream, |rows| rows[0]["revision"] == 1).await;
    let due = &initial[0]["reminder"]["due_ms"];
    assert!(due.is_u64());
    let patch = json!({"title":" Test release ", "prompt":"Check deployment", "active":true});
    let edit = json!({"action":"edit","id":id,"revision":1,"target":"new","patch":patch});
    assert_eq!(workspace_change(&running, edit).await["revision"], 2);
    let updated = workspace_update(&mut stream, |rows| rows[0]["revision"] == 2).await;
    assert_eq!(updated[0]["target"], "new");
    assert_eq!(updated[0]["reminder"]["due_ms"], *due);
    let same = json!({"action":"edit","id":id,"revision":2,"patch":{
        "rule":{"kind":"at","at_ms":due}
    }});
    assert!(try_workspace_change(&running, same).await.is_err());
    assert_eq!(
        workspace_change(&running, json!({"action":"delete","id":id,"revision":2})).await["deleted"],
        1
    );
    drop(stream);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workspace_schedule_bulk_delete_publishes_once_and_observes_the_next_creation() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|_: Bytes| async { response(None) }),
    );
    let (fixture, provider, clock) = clock_fixture(app).await;
    let running = boot_with_clock(&fixture, clock.clone()).await;
    let (workspace, _) = create_workspace_task(&running, &fixture, "new_once").await;
    create_workspace_task(&running, &fixture, "new_once").await;
    let mut progress = workspace_stream(&running).await;
    clock.advance(1);
    workspace_update(&mut progress, |rows| {
        rows.as_array()
            .unwrap()
            .iter()
            .all(|row| row["reminder"]["consumed"] == true && row["running"] == false)
    })
    .await;
    drop(progress);

    let mut stream = workspace_stream(&running).await;
    let next = |_: &Value| true;
    let current = workspace_update(&mut stream, next).await;
    let clear = |selection: Value| {
        try_workspace_change(&running, json!({"action":"clear_ended","tasks":selection}))
    };
    let tasks: Vec<_> = current
        .as_array()
        .unwrap()
        .iter()
        .map(|row| json!({"id": row["reminder"]["id"], "revision": row["revision"]}))
        .collect();
    for invalid in [
        json!({"id":tasks[1]["id"],"revision":tasks[1]["revision"].as_u64().unwrap() + 1}),
        json!({"id":"removed-task","revision":1}),
    ] {
        assert!(matches!(
            clear(json!([tasks[0], invalid])).await,
            Err(rsi_api_protocol::ApiError::Invalid(_))
        ));
        assert!(futures_util::poll!(stream.next()).is_pending());
    }
    let cleared = clear(Value::Array(tasks)).await.unwrap();
    assert_eq!(cleared["deleted"], 2);
    assert_eq!(workspace_update(&mut stream, next).await, json!([]));

    let created = workspace_change(
        &running,
        json!({
            "action":"create", "title":"Next task", "prompt":"Check deployment",
            "target":"new_once", "workspace_id":workspace, "rule":{"kind":"after","delay_ms":1}
        }),
    )
    .await;
    let latest = workspace_update(&mut stream, next).await;
    assert_eq!(
        latest[0]["reminder"]["id"], created["id"],
        "duplicate catalog or missed creation"
    );
    assert!(matches!(
        clear(json!([{"id":created["id"],"revision":created["revision"]}])).await,
        Err(rsi_api_protocol::ApiError::Invalid(_))
    ));
    assert!(futures_util::poll!(stream.next()).is_pending());
    drop(stream);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workspace_holds_a_queued_follow_up_through_restart() {
    let calls = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let app = Router::new().route(
        "/v1/chat/completions",
        post({
            let (calls, entered, release) = (calls.clone(), entered.clone(), release.clone());
            move |_: Bytes| {
                let index = calls.fetch_add(1, Ordering::SeqCst);
                let (entered, release) = (entered.clone(), release.clone());
                async move {
                    if index == 1 {
                        entered.notify_one();
                        return std::future::pending().await;
                    }
                    if index == 2 {
                        entered.notify_one();
                        release.notified().await;
                    }
                    response(None)
                }
            }
        }),
    );
    let wait = || tokio::time::timeout(std::time::Duration::from_secs(10), entered.notified());
    let (fixture, provider, clock) = clock_fixture(app).await;
    let running = boot_with_clock(&fixture, clock.clone()).await;
    let (_, id) = schedule_in_workspace(&running, &fixture, "new_once", 60_000).await;
    let mut stream = workspace_stream(&running).await;
    workspace_change(&running, json!({"action":"run","id":id,"revision":1})).await;
    let first = workspace_update(&mut stream, workspace_idle).await;
    let session = SessionId::new(first[0]["reused_session_id"].as_str().unwrap()).unwrap();
    let target = running
        .session_service()
        .unwrap()
        .attach(&session)
        .await
        .unwrap();
    target.execute_command(command(
        id.as_str().unwrap(),
        target.commands().await.unwrap().revision(),
        json!({"action":"create","prompt":"Different reminder","rule":{"kind":"after","delay_ms":3_600_000}}),
    )).await.unwrap();
    tokio::select! {
        () = run_message_to_terminal(&target, "blocker") => panic!("the blocker must remain active"),
        result = wait() => result.unwrap(),
    }
    clock.advance(60_000);
    let queued =
        workspace_update(&mut stream, |rows| rows[0]["reminder"]["consumed"] == true).await;
    assert_eq!(queued[0]["running"], true);
    assert_eq!(target.inspect().await.unwrap().pending.len(), 1);
    assert_independent_reminder(&running, &id).await;
    drop((stream, target));
    assert!(running.shutdown().await.is_clean());

    let restarted = boot_with_clock(&fixture, clock.clone()).await;
    wait()
        .await
        .expect("the queued follow-up reaches the provider");
    let mut stream = workspace_stream(&restarted).await;
    let current = workspace_update(&mut stream, |_| true).await;
    assert_independent_reminder(&restarted, &id).await;
    assert_eq!(current, queued);
    let revision = &current[0]["revision"];
    let clear = json!({"action":"clear_ended","tasks":[{"id":id,"revision":revision}]});
    clock.advance(60_000);
    for change in [
        clear.clone(),
        json!({"action":"run","id":id,"revision":revision}),
    ] {
        assert!(matches!(
            try_workspace_change(&restarted, change).await,
            Err(rsi_api_protocol::ApiError::Invalid(_))
        ));
    }
    release.notify_one();
    workspace_update(&mut stream, workspace_idle).await;
    workspace_change(&restarted, clear).await;
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    drop(stream);
    assert!(restarted.shutdown().await.is_clean());
    provider.abort();
}

async fn assert_independent_reminder(running: &RunningRsi, id: &Value) {
    let catalog = running
        .session_service()
        .unwrap()
        .scheduled_tasks(None)
        .await
        .unwrap();
    let local = &catalog.sessions[0].reminders[0];
    assert_eq!(local.rule.id.as_str(), id.as_str().unwrap());
    assert!(
        !local.executing,
        "a Workspace task cannot hold the Session reminder with the same ID"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workspace_publication_failure_blocks_only_its_current_revision() {
    for recover in [false, true] {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|_: Bytes| async { response(None) }),
        );
        let (fixture, provider, clock) = clock_fixture(app).await;
        let running = boot_with_clock(&fixture, clock.clone()).await;
        let (_, id) = create_workspace_task(&running, &fixture, "new_once").await;
        schedule_in_workspace(&running, &fixture, "new_once", 60_000).await;

        // A directory at the destination prevents replacement before publication.
        let store = fixture.paths.state().join("base/store.json");
        let saved = store.with_extension("saved");
        std::fs::rename(&store, &saved).unwrap();
        std::fs::create_dir(&store).unwrap();
        clock.advance(1);
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            clock.waiting.subscribe().wait_for(|at| *at == 1_060_000),
        )
        .await
        .expect("the failed revision must yield to the later task")
        .unwrap();
        std::fs::remove_dir(&store).unwrap();
        std::fs::rename(&saved, &store).unwrap();
        if recover {
            let mut stream = workspace_stream(&running).await;
            workspace_change(
                &running,
                json!({"action":"edit","id":id,"revision":1,"patch":{"title":"Recovered"}}),
            )
            .await;
            workspace_update(&mut stream, |rows| {
                rows.as_array().unwrap().iter().any(|task| {
                    task["reminder"]["id"] == id
                        && task["reminder"]["consumed"] == true
                        && task["running"] == false
                })
            })
            .await;
        }
        let report = running.shutdown().await;
        assert_eq!(report.is_clean(), recover, "{report:?}");
        provider.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workspace_retry_after_approval_refusal_resolves_restored_defaults() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|_: Bytes| async { response(None) }),
    );
    let (fixture, provider, clock) = clock_fixture(app).await;
    let running = boot_with_clock(&fixture, clock).await;
    let settings = running.settings_access().unwrap();
    let set_approval = async |approval: &str| {
        let before = settings.read("rsi.agent").await.unwrap();
        let permission = json!({"preset":"restricted","sandbox":"read-only","approval":approval});
        settings
            .set_fields(
                "rsi.agent",
                &before.version(),
                None,
                [("permission_default".into(), permission)]
                    .into_iter()
                    .collect(),
            )
            .await
            .unwrap();
    };
    set_approval("never").await;
    let (_, id) = create_workspace_task(&running, &fixture, "new_once").await;
    let mut stream = workspace_stream(&running).await;
    let run = async |revision: &Value| {
        workspace_change(
            &running,
            json!({"action":"run","id":id,"revision":revision}),
        )
        .await;
    };
    set_approval("ask").await;
    run(&json!(1)).await;
    let rows = workspace_update(&mut stream, |rows| !rows[0]["suspended"].is_null()).await;
    assert_eq!(rows[0]["suspended"], "permission_changed");
    assert_eq!(rows[0]["pending"], false);
    assert!(rows[0]["last_delivery"].is_null());
    set_approval("never").await;
    run(&rows[0]["revision"]).await;
    let rows = workspace_update(&mut stream, |rows| {
        workspace_idle(rows) || !rows[0]["suspended"].is_null()
    })
    .await;
    assert!(rows[0]["suspended"].is_null());
    assert!(rows[0]["reused_session_id"].is_string());
    drop((stream, settings));
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workspace_delivery_reconciles_the_accepted_message_after_process_exit() {
    delivery_child().await;
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|_: Bytes| async { response(None) }),
    );
    let (fixture, provider, clock) = clock_fixture(app).await;
    let running = boot_with_clock(&fixture, clock.clone()).await;
    let (_, id) = create_workspace_task(&running, &fixture, "new_once").await;
    assert!(running.shutdown().await.is_clean());
    let reserved = interrupt_delivery(
        &fixture,
        "schedule::workspace_delivery_reconciles_the_accepted_message_after_process_exit",
        &["before-confirm"],
    );
    clock.advance(2);
    let running = boot_with_clock(&fixture, clock).await;
    let mut stream = workspace_stream(&running).await;
    let tasks = workspace_update(&mut stream, |rows| rows[0]["reminder"]["consumed"] == true).await;
    assert_eq!(tasks[0]["reminder"]["id"], id);
    assert_eq!(
        tasks[0]["last_delivery"]["target_session_id"],
        json!(reserved)
    );
    assert_eq!(tasks[0]["pending"], false);
    let history = wire_at(
        &running,
        CallOrigin::Local,
        WorkspaceScheduleOperation::History.spec(),
        json!({"id":id}),
    )
    .await
    .unwrap();
    assert_eq!(history["records"].as_array().unwrap().len(), 1);
    assert_eq!(history["prompt"], "Check deployment");
    let service = running.session_service().unwrap();
    assert_eq!(
        service.list_recent(None, 8).await.unwrap().sessions.len(),
        1
    );
    let target = service.attach(&reserved).await.unwrap();
    target.wait_idle().await.unwrap();
    let facts = target.history_before(None, 256).await.unwrap();
    assert_eq!(
        facts
            .facts
            .iter()
            .filter(|fact| matches!(fact.body(), SessionFactBody::MessageTurnAccepted { .. }))
            .count(),
        1
    );
    drop((target, service, stream));
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deleted_workspace_suspends_its_schedule_without_creating_a_destination() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|_: Bytes| async { response(None) }),
    );
    let (fixture, provider, clock) = clock_fixture(app).await;
    let running = boot_with_clock(&fixture, clock.clone()).await;
    let (workspace, id) = create_workspace_task(&running, &fixture, "new").await;
    let mut stream = workspace_stream(&running).await;
    let tasks = workspace_update(&mut stream, |rows| rows[0]["revision"] == 1).await;
    assert_eq!(tasks[0]["reminder"]["title"], "Test release");
    assert!(
        running
            .workspace_registry()
            .unwrap()
            .delete_registration(&workspace)
            .await
            .unwrap()
    );
    clock.advance(1);
    let rows = workspace_update(&mut stream, |rows| !rows[0]["suspended"].is_null()).await;
    assert_eq!(rows[0]["suspended"], "workspace_not_found");
    assert_eq!(rows[0]["pending"], false);
    assert!(
        running
            .session_service()
            .unwrap()
            .list_recent(None, 8)
            .await
            .unwrap()
            .sessions
            .is_empty()
    );
    let paused = workspace_change(
        &running,
        json!({
            "action":"edit","id":id,"revision":rows[0]["revision"],
            "patch":{"title":"Retired destination", "active":false}
        }),
    )
    .await;
    let revision = &paused["revision"];
    let rows = workspace_update(&mut stream, |rows| rows[0]["revision"] == *revision).await;
    assert_eq!(rows[0]["suspended"], "workspace_not_found");
    assert_eq!(rows[0]["reminder"]["active"], false);
    for change in [
        json!({"action":"edit","id":id,"revision":revision,"patch":{"active":true}}),
        json!({"action":"edit","id":id,"revision":revision,"patch":{"prompt":"New work"}}),
        json!({"action":"run","id":id,"revision":revision}),
    ] {
        assert!(matches!(
            try_workspace_change(&running, change).await,
            Err(rsi_api_protocol::ApiError::Invalid(_))
        ));
    }
    workspace_change(
        &running,
        json!({"action":"delete","id":id,"revision":revision}),
    )
    .await;
    workspace_update(&mut stream, |rows| rows == &json!([])).await;
    drop(stream);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

async fn assert_workspace_schedule_visibility(running: &RunningRsi, id: &Value, session: &str) {
    let summary = |origin| {
        wire_at(
            running,
            origin,
            rsi_navigation_api::NavigationOperation::Summaries.spec(),
            json!({"sessions":[session]}),
        )
    };
    let local = summary(CallOrigin::Local).await.unwrap();
    assert_eq!(local["entries"][0]["schedule"]["id"], *id);
    assert_eq!(local["entries"][0]["schedule"]["workspace"], true);
    let device = running
        .device_administration()
        .unwrap()
        .register("schedule-viewer")
        .await
        .unwrap();
    let origin = CallOrigin::Device(
        running
            .device_authentication()
            .unwrap()
            .authenticate(&device.token)
            .unwrap(),
    );
    assert!(summary(origin.clone()).await.unwrap()["entries"][0]["schedule"].is_null());
    for (operation, request) in [
        (WorkspaceScheduleOperation::Observe, json!({})),
        (WorkspaceScheduleOperation::History, json!({"id":id})),
    ] {
        assert!(matches!(
            wire_at(running, origin.clone(), operation.spec(), request).await,
            Err(rsi_api_protocol::ApiError::Unauthorized)
        ));
    }
}

async fn assert_manual_history(running: &RunningRsi, id: &Value) {
    let history = wire_at(
        running,
        CallOrigin::Local,
        WorkspaceScheduleOperation::History.spec(),
        json!({"id":id}),
    )
    .await
    .unwrap();
    assert_eq!(history["prompts"], json!(["Check deployment"]));
    let records = history["records"].as_array().unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(records[0]["prompt"], 0);
    assert_eq!(records[1]["prompt"], 0);
    assert_eq!(records[1]["manual"], false);
    assert_eq!(records[2]["manual"], true);
    assert!(records[2]["prompt"].is_null());
    assert_eq!(
        running
            .session_service()
            .unwrap()
            .list_recent(None, 8)
            .await
            .unwrap()
            .sessions
            .len(),
        2
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workspace_reuses_only_its_own_destination_and_records_manual_runs() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|_: Bytes| async { response(None) }),
    );
    let (fixture, provider, clock) = clock_fixture(app).await;
    let running = boot_with_clock(&fixture, clock.clone()).await;
    let (_, id) = create_workspace_task(&running, &fixture, "new_once").await;
    let mut stream = workspace_stream(&running).await;
    let edit = json!({"action":"edit","id":id,"revision":1,"patch":{
        "rule":{"kind":"every","interval_ms":60_000}
    }});
    workspace_change(&running, edit.clone()).await;
    assert!(try_workspace_change(&running, edit).await.is_err());
    clock.advance(60_000);
    let first = workspace_update(&mut stream, workspace_idle).await;
    let session = first[0]["reused_session_id"].as_str().unwrap();
    assert_eq!(first[0]["last_delivery"]["target_session_id"], session);
    assert_workspace_schedule_visibility(&running, &id, session).await;
    let premature = json!({"action":"run","id":id,"revision":first[0]["revision"]});
    assert_eq!(first[0]["archived"], false);
    assert!(
        try_workspace_change(&running, premature.clone())
            .await
            .is_err()
    );
    set_archived(&running, session, true).await;
    let held = workspace_update(&mut stream, |row| row[0]["archived"] == true).await;
    assert_eq!(held[0]["revision"], first[0]["revision"]);
    clock.advance(180_000);
    assert!(try_workspace_change(&running, premature).await.is_err());
    set_archived(&running, session, false).await;
    let second = workspace_update(&mut stream, |row| {
        workspace_idle(row) && row[0]["revision"] != first[0]["revision"]
    })
    .await;
    assert_eq!(second[0]["reused_session_id"], session);
    assert_eq!(second[0]["archived"], false);
    assert_ne!(
        first[0]["last_delivery"]["message_id"],
        second[0]["last_delivery"]["message_id"]
    );
    let paused = workspace_change(
        &running,
        json!({"action":"edit","id":id,"revision":second[0]["revision"],"target":"new","patch":{
            "active":false,"prompt":"Check again"
        }}),
    )
    .await;
    clock.advance(60_000);
    workspace_change(
        &running,
        json!({"action":"run","id":id,"revision":paused["revision"]}),
    )
    .await;
    let manual = workspace_update(&mut stream, |row| {
        workspace_idle(row) && row[0]["last_delivery"]["target_session_id"] != session
    })
    .await;
    assert!(manual[0]["reused_session_id"].is_null());
    assert_eq!(manual[0]["archived"], false);
    assert_eq!(manual[0]["reminder"]["title"], "Test release");
    assert_eq!(manual[0]["reminder"]["active"], false);
    assert_manual_history(&running, &id).await;
    let latest = &manual[0]["last_delivery"]["target_session_id"];
    super::navigation::wire(
        &running,
        CallOrigin::Local,
        rsi_navigation_api::NavigationOperation::Archive,
        json!({"session":latest,"action":"archive"}),
    )
    .await
    .unwrap();
    let archived = workspace_update(&mut stream, |row| row[0]["archived"] == true).await;
    assert_eq!(archived[0]["revision"], manual[0]["revision"]);
    clock.advance(60_000);
    workspace_change(
        &running,
        json!({"action":"run","id":id,"revision":manual[0]["revision"]}),
    )
    .await;
    let fresh = workspace_update(&mut stream, |row| {
        workspace_idle(row) && row[0]["last_delivery"]["target_session_id"] != *latest
    })
    .await;
    assert_eq!(fresh[0]["archived"], false);
    set_archived(&running, latest.as_str().unwrap(), false).await;
    workspace_change(
        &running,
        json!({"action":"delete","id":id,"revision":fresh[0]["revision"]}),
    )
    .await;
    assert_eq!(
        workspace_update(&mut stream, |_| true).await,
        json!([]),
        "restoring an earlier destination must not publish the current catalog"
    );
    drop(stream);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn permanent_deletion_reconciles_active_and_paused_reusable_workspace_tasks() {
    use super::navigation::wire;
    use rsi_navigation_api::NavigationOperation::{DeleteSession, DeleteSessionStatus};
    for active in [true, false] {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|_: Bytes| async { response(None) }),
        );
        let (fixture, provider, clock) = clock_fixture(app).await;
        let running = boot_with_clock(&fixture, clock.clone()).await;
        let (_, id) = create_workspace_task(&running, &fixture, "new_once").await;
        let mut stream = workspace_stream(&running).await;
        workspace_change(
            &running,
            json!({"action":"edit","id":id,"revision":1,"patch":{
                "rule":{"kind":"every","interval_ms":60000}
            }}),
        )
        .await;
        clock.advance(60000);
        let first = workspace_update(&mut stream, workspace_idle).await;
        let session = first[0]["reused_session_id"].as_str().unwrap();
        if !active {
            workspace_change(&running,json!({"action":"edit","id":id,"revision":first[0]["revision"],"patch":{"active":false}})).await;
            workspace_update(&mut stream, |row| row[0]["reminder"]["active"] == false).await;
        }
        let request = json!({"operation_id":"delete-reservation","session":session});
        let before = wire(
            &running,
            CallOrigin::Local,
            DeleteSessionStatus,
            request.clone(),
        )
        .await
        .unwrap();
        assert_eq!(before, json!({"kind":"not_admitted"}));
        let status = wire(&running, CallOrigin::Local, DeleteSession, request.clone())
            .await
            .unwrap();
        assert_eq!(status, json!({"kind":"completed"}));
        workspace_update(&mut stream, |rows| rows == &json!([])).await;
        let after = wire(&running, CallOrigin::Local, DeleteSessionStatus, request)
            .await
            .unwrap();
        assert_eq!(after, status);
        drop(stream);
        assert!(running.shutdown().await.is_clean());
        provider.abort();
    }
}
