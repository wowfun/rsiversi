#[path = "tui/language.rs"]
mod language;
use super::*;
#[path = "tui/capture.rs"]
mod capture;
use capture::RawCapture;
#[path = "tui/browser.rs"]
mod browser;
#[path = "tui/deploy_check.rs"]
mod deploy_check;
#[path = "tui/dialogs.rs"]
mod dialogs;
#[path = "tui/export.rs"]
mod export;
#[path = "tui/external.rs"]
mod external;
#[path = "tui/history.rs"]
mod history;
#[path = "tui/live.rs"]
mod live;
#[path = "tui/navigation.rs"]
mod navigation;
#[path = "tui/profiles.rs"]
mod profiles;
#[path = "tui/queue.rs"]
mod queue;
#[path = "tui/resources.rs"]
mod resources;
#[path = "tui/setup.rs"]
mod setup;
#[path = "tui/workspace_review.rs"]
mod workspace_review;
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::time::{Duration, Instant};

struct TerminalClient {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn std::io::Write + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    output: Arc<std::sync::Mutex<RawCapture>>,
    reader: Option<std::thread::JoinHandle<()>>,
    reader_end: Arc<std::sync::Mutex<Option<String>>>,
    screen: Arc<std::sync::Mutex<vt100::Parser>>,
    capture_name: String,
    capture_count: usize,
    awaiting_first_screen: bool,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fullscreen_agent_tree_reads_child_history_without_switching_session() {
    for remote in [false, true] {
        let (endpoint, state, provider) = gated_provider("subagent").await;
        *state.arguments.lock().unwrap() = Some(serde_json::json!({
            "task_name":"inspect-child", "message":"Child inspector evidence"
        }));
        let fixture = CliFixture::new(&endpoint);
        if remote {
            fixture.assert_success(&["host", "start", "--profile", "fixture"]);
        }
        let name = if remote {
            "tui-tree-remote"
        } else {
            "tui-tree-local"
        };
        let mut terminal = TerminalClient::start(&fixture, &["--session-id", name]);
        terminal.until("Ctrl+J adds a line").await;
        terminal.send(b"Inspect a child task\r");
        tokio::time::timeout(Duration::from_secs(20), state.requested.notified())
            .await
            .unwrap();
        state.release.notify_one();
        terminal.until("hello from daemon").await;
        tokio::time::timeout(Duration::from_secs(20), async {
            while state.requests.lock().unwrap().len() < 3 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        terminal.send(b"\x10");
        terminal.select_menu("Agent tree").await;
        terminal.until("Read-only snapshots of agents").await;
        terminal.send(b"\r");
        terminal.select_menu("Inspect agent tree").await;
        terminal.until("1–1 of 1").await;
        terminal.send(b"\r");
        terminal.select_menu("Inspect inspect-child").await;
        terminal.until("Direct children: 0–0 of 0").await;
        terminal.until("Agent path: Root › inspect-child").await;
        terminal.send(b"\r");
        terminal.select_menu("Read conversation").await;
        terminal.until("Child inspector evidence").await;
        terminal.until("Read-only history").await;
        terminal.send(b"\r");
        terminal.select_menu("Root agent").await;
        terminal.until(name).await;
        terminal.send(b"\x1b");
        terminal.absent("Activity snapshot").await;
        terminal.send(b"Continue parent conversation\r");
        terminal.until("Continue parent conversation").await;
        terminal.send(b"\x04");
        terminal.finish().await;
        if remote {
            fixture.assert_success(&["host", "stop"]);
        }
        provider.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fullscreen_contributed_session_card_and_exact_source_pages() {
    let (endpoint, provider) = provider().await;
    let fixture = CliFixture::new(&endpoint);
    let mut terminal = TerminalClient::start(&fixture, &["--session-id", "tui-contributions"]);
    terminal.until("Ctrl+J adds a line").await;
    terminal.send(b"\x10");
    terminal.select_menu("Session details").await;
    terminal.until("Session: tui-contributions").await;
    terminal.send(b"\x1b");
    tokio::time::sleep(Duration::from_millis(80)).await;
    let text = format!("{}second-page-marker", "x".repeat(16 * 1024));
    terminal.send(format!("\x1b[200~{text}\x1b[201~\r").as_bytes());
    terminal.until("hello from daemon").await;
    terminal.send(b"\x10");
    terminal.select_menu("Card details").await;
    terminal.until("Block details").await;
    terminal.send(b"\r");
    terminal.until("Fact ").await;
    terminal.send(b"\r");
    terminal.until("0–16384 · more available").await;
    terminal.send(b"\r");
    terminal.until("Next page").await;
    terminal.send(b"\r");
    terminal.until("second-page-marker").await;
    terminal.until(" · end").await;
    terminal.send(b"\x1b");
    tokio::time::sleep(Duration::from_millis(80)).await;
    terminal.send(b"\x04");
    terminal.finish().await;
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fullscreen_fixed_enter_survives_session_switch_and_ctrl_s_submits() {
    for remote in [false, true] {
        verify_fixed_enter(remote).await;
    }
}

type SwitchProvider = (
    Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    tokio::sync::watch::Sender<usize>,
);

async fn switch_reply(
    State((requests, count)): State<SwitchProvider>,
    axum::Json(request): axum::Json<serde_json::Value>,
) -> Response {
    let index = {
        let mut requests = requests.lock().unwrap();
        requests.push(request);
        requests.len()
    };
    count.send_replace(index);
    let delta = serde_json::json!({"choices":[{"delta":{"role":"assistant","content":format!("switch-reply-{index}")},"finish_reason":null}]});
    Response::builder().status(StatusCode::OK).header("content-type", "text/event-stream")
        .body(Body::from(format!("data: {delta}\n\ndata: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"))).unwrap()
}

async fn verify_fixed_enter(remote: bool) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let (count, mut observed_count) = tokio::sync::watch::channel(0_usize);
    let router = Router::new()
        .route("/v1/chat/completions", post(switch_reply))
        .with_state((requests.clone(), count));
    let provider = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let fixture = CliFixture::new(&endpoint);
    if remote {
        fixture.assert_success(&["host", "start", "--profile", "fixture"]);
    }
    let name = if remote {
        "tui-enter-remote"
    } else {
        "tui-enter-local"
    };
    let mut terminal = TerminalClient::start(&fixture, &["--session-id", name]);
    terminal.until("Ctrl+J adds a line").await;
    for (index, text) in ["first\x0asecond", "after switch\x0anext line"]
        .into_iter()
        .enumerate()
    {
        if index > 0 {
            terminal.new_session("switch-reply-1").await;
            terminal.send(b"\x10");
            terminal.select_menu("Session details").await;
            terminal.until("Session: ").await;
            let details = terminal.screen.lock().unwrap().screen().contents();
            assert!(
                !details.contains(&format!("Session: {name}")),
                "session identity did not change: {details}"
            );
            terminal.send(b"\x1b");
            terminal.absent("Session: ").await;
        }
        terminal.send(text.as_bytes());
        terminal.until(text.split('\n').next_back().unwrap()).await;
        assert_eq!(requests.lock().unwrap().len(), index);
        terminal.send(b"\x13");
        tokio::time::timeout(
            Duration::from_secs(20),
            observed_count.wait_for(|count| *count == index + 1),
        )
        .await
        .unwrap()
        .unwrap();
        terminal.until(&format!("switch-reply-{}", index + 1)).await;
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), index + 1);
        assert!(
            requests[index]
                .to_string()
                .contains(&text.replace('\n', "\\n"))
        );
    }
    terminal.send(b"\x04");
    terminal.finish().await;
    if remote {
        fixture.assert_success(&["host", "stop"]);
    }
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fullscreen_output_cards_read_both_raw_streams_and_pages() {
    let (endpoint, state, provider) = gated_provider("bash").await;
    *state.arguments.lock().unwrap() = Some(
        serde_json::json!({"command":"printf 'fixture stdout\\n'; printf '%16384s' '' | tr ' ' x; printf 'OUTPUT-NEXT\\000\\377\\n'; printf 'fixture stderr\\000\\377\\n' >&2; exit 7"}),
    );
    let fixture = CliFixture::new(&endpoint);
    let mut terminal = TerminalClient::start(&fixture, &["--session-id", "tui-output"]);
    terminal.capture_name = "tool-failure-marker".into();
    terminal.until("Ctrl+J adds a line").await;
    terminal.send(b"Capture both raw streams\r");
    tokio::time::timeout(Duration::from_secs(20), state.requested.notified())
        .await
        .unwrap();
    state.release.notify_one();
    terminal.until("hello from daemon").await;
    terminal.until("Failed to run").await;
    {
        let parser = terminal.screen.lock().unwrap();
        let screen = parser.screen();
        let row = u16::try_from(
            screen
                .rows(0, 110)
                .position(|row| row.contains("Failed to run"))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(screen.cell(row, 0).unwrap().contents(), "×");
        assert_eq!(screen.cell(row, 0).unwrap().fgcolor(), vt100::Color::Idx(9));
        assert_eq!(screen.cell(row, 2).unwrap().fgcolor(), vt100::Color::Idx(7));
    }
    terminal.focus_source("Failed to run").await;
    terminal.send(b"\x10");
    terminal.select_menu("Card details").await;
    terminal.until("bash · command failed").await;
    terminal.until("Card details · Enter actions").await;
    terminal.send(b"\r");
    terminal.select_menu("Read stdout").await;
    terminal.until("Completed stdout").await;
    terminal.until("fixture stdout").await;
    terminal.send(b"\r");
    terminal.select_menu("Next page").await;
    terminal.until("OUTPUT-NEXT").await;
    // vt100 0.16 discards U+FFFD in Perform::print; verify those bytes at the PTY.
    terminal.until_ansi("��").await;
    terminal.send(b"\r");
    terminal.select_menu("View exact hex").await;
    terminal.until("00004000").await;
    terminal.until("00 ff").await;
    terminal.send(b"\x1b");
    terminal.absent("Completed stdout").await;
    terminal.send(b"\x10");
    terminal.select_menu("Card details").await;
    terminal.until("bash · command failed").await;
    terminal.until("Card details · Enter actions").await;
    terminal.send(b"\r");
    terminal.select_menu("Read stderr").await;
    terminal.until("fixture stderr").await;
    terminal.send(b"\r");
    terminal.select_menu("View exact hex").await;
    terminal
        .until("66 69 78 74 75 72 65 20 73 74 64 65 72 72 00 ff")
        .await;
    terminal.send(b"\x1b");
    terminal.absent("Completed stderr").await;
    terminal.send(b"\x04");
    terminal.finish().await;
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fullscreen_files_pages_exact_bytes_and_explicit_refresh() {
    let (endpoint, provider) = provider().await;
    let fixture = CliFixture::new(&endpoint);
    let directory = fixture.workspace.join("browse");
    std::fs::create_dir(&directory).unwrap();
    for index in 0..20 {
        std::fs::write(directory.join(format!("{index:02}.txt")), b"small").unwrap();
    }
    let mut bytes = b"FIRST-PAGE\n".to_vec();
    bytes.resize(4096, b'x');
    bytes.extend_from_slice(b"SECOND-PAGE\n\x00\x1b\xff\n");
    std::fs::write(directory.join("00.txt"), &bytes).unwrap();
    let mut terminal = TerminalClient::start(&fixture, &["--session-id", "tui-files"]);
    terminal.until("Ctrl+J adds a line").await;
    terminal.send(b"\x10");
    terminal.select_menu("Workspace files").await;
    terminal.until("Workspace-relative path").await;
    terminal.send(b"\r");
    terminal.select_menu("Edit Workspace-relative path").await;
    terminal.until("Enter save · Esc discard").await;
    terminal.send(b"browse");
    terminal.until("browse▏").await;
    terminal.send(b"\x10");
    terminal.until("┌Actions").await;
    terminal.send(b"\x1b[200~MUST_NOT_LEAK\x1b[201~");
    terminal.send(b"\x1b");
    terminal.absent("┌Actions").await;
    terminal.until("browse▏").await;
    assert!(
        !terminal
            .screen
            .lock()
            .unwrap()
            .screen()
            .contents()
            .contains("MUST_NOT_LEAK")
    );
    terminal.send(b"\r");
    terminal.send(b"\r");
    terminal.select_menu("List directory").await;
    terminal.until("Entries: 0–16 of 20").await;
    terminal.send(b"\r");
    terminal.select_menu("Next page").await;
    terminal.until("Entries: 16–20 of 20").await;
    terminal.send(b"\r");
    terminal.select_menu("Previous page").await;
    terminal.until("Entries: 0–16 of 20").await;
    terminal.send(b"\r");
    terminal.select_menu("00.txt").await;
    terminal.until("Bytes: 0–4096").await;
    terminal.until("FIRST-PAGE").await;
    terminal.send(b"\r");
    terminal.select_menu("Next page").await;
    terminal.until("SECOND-PAGE").await;
    terminal.send(b"\r");
    terminal.select_menu("View exact hex").await;
    terminal.until("00001000  53 45 43 4f 4e 44").await;
    terminal.until("00 1b ff").await;
    std::fs::write(directory.join("00.txt"), b"REFRESHED-PAGE\n").unwrap();
    terminal.send(b"\r");
    terminal.select_menu("View text").await;
    terminal.until("Refresh to open a new snapshot").await;
    terminal.send(b"\r");
    terminal.select_menu("Refresh").await;
    terminal.until("REFRESHED-PAGE").await;
    terminal.send(b"\r");
    terminal.select_menu("Release snapshot").await;
    terminal.absent("REFRESHED-PAGE").await;
    terminal.send(b"\x1b");
    terminal.absent("Workspace-relative path").await;
    terminal.send(b"\x04");
    terminal.finish().await;
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fullscreen_discovers_plan_changes_real_draft_then_durable_state() {
    plan_application(None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires explicit RSI_WORKBENCH_BINARY built from the independent addon fixture"]
async fn independent_addon_tui_and_headless_show_the_same_durable_business_state() {
    let binary =
        std::env::var_os("RSI_WORKBENCH_BINARY").expect("build workbench-addon example first");
    plan_application(Some(binary.into())).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires explicit RSI_WORKBENCH_BINARY built from the independent addon fixture"]
async fn independent_addon_tui_renders_saved_typed_result_and_literal_unicode() {
    let binary =
        std::env::var_os("RSI_WORKBENCH_BINARY").expect("build workbench-addon example first");
    let (endpoint, state, provider) = gated_provider("fixture_echo").await;
    *state.arguments.lock().unwrap() =
        Some(serde_json::json!({"message":"中文 <script>literal</script>"}));
    let mut fixture = CliFixture::new(&endpoint);
    let mut terminal = independent_terminal(&mut fixture, binary.into(), "typed-result");
    terminal.capture_name = "typed-result".into();
    terminal.until("Ctrl+J adds a line").await;
    terminal.send(b"Record a typed result\r");
    tokio::time::timeout(Duration::from_secs(20), state.requested.notified())
        .await
        .unwrap();
    state.release.notify_one();
    terminal.until("hello from daemon").await;
    terminal.open_recorded_result("fixture_echo").await;
    terminal.until("Recorded tool result").await;
    terminal.until("fixture.workbench.echo").await;
    terminal.until("Generation label").await;
    terminal.until("中文 <script>literal</script>").await;
    terminal.resize(PtySize {
        cols: 48,
        rows: 28,
        pixel_width: 0,
        pixel_height: 0,
    });
    terminal
        .until_screen("complete narrow result dialog", |screen| {
            screen.contains("Recorded tool result")
                && screen
                    .lines()
                    .any(|line| line.contains("┌Detail") && line.contains('┐'))
        })
        .await;
    terminal.send(b"\x1b");
    terminal.absent("Recorded tool result").await;
    terminal.send(b"\x04");
    terminal.finish().await;
    provider.abort();
}

async fn plan_application(binary: Option<std::path::PathBuf>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let router = Router::new()
        .route("/v1/chat/completions", post(super::commands::capture))
        .with_state(requests.clone());
    let provider = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let mut fixture = CliFixture::new(&endpoint);
    let independent = binary.is_some();
    let mut terminal = match binary {
        Some(binary) => independent_terminal(&mut fixture, binary, "pty-plan-command"),
        None => TerminalClient::start(&fixture, &["--session-id", "pty-plan-command"]),
    };
    terminal.until("Ctrl+J adds a line").await;
    inspect_plan_projection(&mut terminal, false, "Draft").await;
    terminal.send(b"\x10");
    terminal.select_menu("Session commands").await;
    terminal.until("Session commands").await;
    terminal.until("/plan").await;
    terminal.send(b"\x1b");
    let closed = Instant::now() + Duration::from_secs(5);
    while terminal
        .screen
        .lock()
        .unwrap()
        .screen()
        .contents()
        .contains("Session commands")
    {
        assert!(Instant::now() < closed, "command menu did not close");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    terminal.send(b"/pl");
    terminal.until("/plan").await;
    terminal.send(b"\t\r");
    terminal.absent("/plan").await;
    inspect_plan_projection(&mut terminal, true, "Draft").await;
    assert!(requests.lock().unwrap().is_empty());
    terminal.send(b"inspect plan\r");
    terminal.until("hello from daemon").await;
    terminal.until_idle().await;

    assert_eq!(requests.lock().unwrap().len(), 1);
    assert!(
        requests.lock().unwrap()[0]
            .to_string()
            .contains("Plan mode is enabled")
    );
    terminal.send(b"/plan off\r");
    terminal.absent("/plan").await;
    inspect_plan_projection(&mut terminal, false, "Durable").await;
    assert_eq!(requests.lock().unwrap().len(), 1);
    if independent {
        terminal.send(b"inspect addon\r");
        terminal
            .until_screen("second addon turn", |screen| {
                screen.matches("hello from daemon").count() == 2
            })
            .await;
        terminal.until_idle().await;
    }
    terminal.send(b"\x04");
    terminal.finish().await;
    if independent {
        independent_headless(&fixture);
        let requests = requests.lock().unwrap();
        let [tui_on, tui_off, headless_on, headless_off] = requests.as_slice() else {
            panic!(
                "expected two requests per client, received {}",
                requests.len()
            );
        };
        assert_addon_catalogs(tui_on, tui_off);
        assert_addon_catalogs(headless_on, headless_off);
    }
    provider.abort();
}

fn assert_addon_catalogs(planning: &serde_json::Value, executing: &serde_json::Value) {
    assert!(planning.to_string().contains("Plan mode is enabled"));
    let names: Vec<_> = planning["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["subagent_fork"]);
    assert!(executing["tools"].as_array().unwrap().iter().any(|tool| {
        let function = &tool["function"];
        function["name"] == "fixture_echo" && function["description"] == "Independent workbench A"
    }));
}

fn independent_terminal(
    fixture: &mut CliFixture,
    binary: std::path::PathBuf,
    session: &str,
) -> TerminalClient {
    fixture.binary = binary;
    let config = fixture.temporary.path().join("config/rsiversi");
    let preset = config.join("agent-presets/workbench");
    std::fs::create_dir_all(&preset).unwrap();
    let profile = fixture.assert_success(&["fixture-profile"]);
    std::fs::write(preset.join("agent.profile.toml"), profile.stdout).unwrap();
    let settings_path = config.join("settings.json");
    let mut settings: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    settings["rsi.agent-presets"] = serde_json::json!({"default":"workbench"});
    std::fs::write(settings_path, serde_json::to_vec(&settings).unwrap()).unwrap();
    TerminalClient::write_profile(fixture, false);
    TerminalClient::launch(
        fixture,
        &["--session-id", session],
        &["--profile", "test-tui"],
    )
}
fn independent_headless(fixture: &CliFixture) {
    let command = |session: &str, id: &str, arguments: &str| {
        let list = super::commands::result(&fixture.assert_success(&[
            "--profile",
            "test-headless",
            "--commands",
            session,
            "addon-headless",
            "--output",
            "jsonl",
        ]));
        let descriptor = list["commands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == "plan")
            .unwrap();
        let command = serde_json::json!({
            "command": descriptor["id"], "request_id": id,
            "expected_revision": list["revision"], "arguments": arguments
        });
        fixture.assert_success(&[
            "--profile",
            "test-headless",
            "--command",
            &command.to_string(),
            "inspect addon",
            session,
            "addon-headless",
            "--output",
            "jsonl",
        ])
    };
    let output = command("--session-id", "headless-plan-on", "");
    assert_eq!(
        super::commands::result(&output)["outcome"]["kind"],
        "draft_changed"
    );
    let off = command("--resume", "headless-plan-off", "off");
    assert_eq!(
        super::commands::result(&off)["outcome"]["kind"],
        "committed"
    );
    let events: Vec<serde_json::Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    if let Some(report) = std::env::var_os("RSI_TUI_PTY_REPORT") {
        std::fs::write(
            std::path::PathBuf::from(report).join("independent-headless.jsonl"),
            &output.stdout,
        )
        .unwrap();
    }
    assert!(events.iter().any(|event| event["type"] == "fact"
        && event.to_string().contains("Plan mode is enabled")
        && event.to_string().contains("rsi.plan-policy.context")));
}

async fn inspect_plan_projection(terminal: &mut TerminalClient, enabled: bool, cursor: &str) {
    terminal.send(b"\x10");
    terminal.select_menu("Extension state").await;
    terminal.until("rsi.plan-policy.view").await;
    terminal.select_menu("rsi.plan-policy.view").await;
    terminal.until(&format!("\"enabled\": {enabled}")).await;
    terminal.until(cursor).await;
    terminal.send(b"\x1b");
    let deadline = Instant::now() + Duration::from_secs(5);
    while terminal
        .screen
        .lock()
        .unwrap()
        .screen()
        .contents()
        .contains("rsi.plan-policy.view")
    {
        assert!(Instant::now() < deadline, "extension detail did not close");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

impl TerminalClient {
    fn write_profile(fixture: &CliFixture, native: bool) {
        let directory = fixture
            .temporary
            .path()
            .join("config/rsiversi/application-profiles/test-tui");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("application.profile.toml"),
            r#"format = 1
[[steps]]
kind = "plugin"
id = "connection"
plugin = "rsi.application.connection"
config = { host_profile = "fixture" }
[[steps]]
kind = "plugin"
id = "ui"
plugin = "rsi.ui"
[[steps]]
kind = "plugin"
id = "ui-target"
plugin = "rsi.ui.target"
config = "application"
[[steps]]
kind = "plugin"
id = "setup"
plugin = "rsi.workbench.setup"
[[steps]]
kind = "plugin"
id = "plugins"
plugin = "rsi.workbench.plugins"
[[steps]]
kind = "plugin"
id = "session-ui"
plugin = "rsi.session.ui"
[[steps]]
kind = "plugin"
id = "tree-ui"
plugin = "rsi.session.tree.ui"
[[steps]]
kind = "plugin"
id = "files-ui"
plugin = "rsi.session.files.ui"
[[steps]]
kind = "plugin"
id = "service-ui"
plugin = "rsi.service.ui.client"
[[steps]]
kind = "plugin"
id = "workspace-review-ui"
plugin = "rsi.workspace.review.ui"
[[steps]]
kind = "plugin"
id = "application"
plugin = "rsi.application.tui"
"#,
        )
        .unwrap();
        if native {
            let mut profile = std::fs::OpenOptions::new()
                .append(true)
                .open(directory.join("application.profile.toml"))
                .unwrap();
            profile.write_all(b"\n[steps.config]\npresentation = [{id='native',plugin='rsi.terminal.native'}, {id='adapter',plugin='rsi.terminal.portable'}]\n").unwrap();
        }
    }
    fn start(fixture: &CliFixture, arguments: &[&str]) -> Self {
        Self::start_presentation(fixture, arguments, false)
    }
    fn start_presentation(fixture: &CliFixture, arguments: &[&str], native: bool) -> Self {
        Self::write_profile(fixture, native);
        let entry: &[&str] = if native {
            &["--watch", "run", "test-tui"]
        } else {
            &["run", "test-tui"]
        };
        Self::launch(fixture, arguments, entry)
    }
    fn launch(fixture: &CliFixture, arguments: &[&str], entry: &[&str]) -> Self {
        Self::launch_environment(fixture, arguments, entry, &[])
    }
    fn launch_environment(
        fixture: &CliFixture,
        arguments: &[&str],
        entry: &[&str],
        environment: &[(&str, Option<&str>)],
    ) -> Self {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 30,
                cols: 110,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let launch = fixture.command();
        let mut command = CommandBuilder::new(launch.get_program());
        command.args(entry);
        command.args(arguments);
        command.cwd(&fixture.workspace);
        for (name, value) in
            launch
                .get_envs()
                .chain(environment.iter().map(|&(name, value)| {
                    (std::ffi::OsStr::new(name), value.map(std::ffi::OsStr::new))
                }))
        {
            if let Some(value) = value {
                command.env(name, value);
            } else {
                command.env_remove(name);
            }
        }
        command.env("TERM", "xterm-256color");
        command.env_remove("NO_COLOR");
        let child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        let writer = pair.master.take_writer().unwrap();
        let mut source = pair.master.try_clone_reader().unwrap();
        let output = Arc::new(std::sync::Mutex::new(RawCapture::default()));
        let captured = output.clone();
        let screen = Arc::new(std::sync::Mutex::new(vt100::Parser::new(30, 110, 0)));
        let rendered = screen.clone();
        let reader_end = Arc::new(std::sync::Mutex::new(None));
        let ended = reader_end.clone();
        let reader = std::thread::spawn(move || {
            let mut bytes = [0; 8192];
            loop {
                match source.read(&mut bytes) {
                    Ok(0) => {
                        *ended.lock().unwrap() = Some("EOF".into());
                        break;
                    }
                    Err(error) => {
                        *ended.lock().unwrap() = Some(error.to_string());
                        break;
                    }
                    Ok(count) => {
                        captured.lock().unwrap().push(&bytes[..count]);
                        rendered.lock().unwrap().process(&bytes[..count]);
                    }
                }
            }
        });
        Self {
            master: pair.master,
            writer,
            child,
            output,
            reader: Some(reader),
            reader_end,
            screen,
            capture_name: arguments.last().unwrap_or(&"tui").replace('/', "_"),
            capture_count: 0,
            awaiting_first_screen: true,
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        self.writer.write_all(bytes).unwrap();
        self.writer.flush().unwrap();
    }

    async fn focus_source(&mut self, text: &str) {
        self.until_idle().await;
        self.until(text).await;
        let row = self
            .screen
            .lock()
            .unwrap()
            .screen()
            .rows(0, 110)
            .enumerate()
            .filter_map(|(index, row)| row.contains(text).then_some(index + 1))
            .last()
            .unwrap();
        self.send(format!("\x1b[<0;3;{row}M\x1b[<0;3;{row}m").as_bytes());
    }

    async fn open_recorded_result(&mut self, tool: &str) {
        self.focus_source(&format!("Called {tool}")).await;
        self.send(b"\x10");
        self.select_menu("Card details").await;
        self.until("Card details · Enter actions").await;
        self.send(b"\r");
        self.select_menu("Recorded result").await;
    }

    async fn new_session(&mut self, source: &str) {
        self.until_idle().await;
        self.send(b"\x10");
        self.select_menu("New session").await;
        self.until_screen("new session composer", |screen| {
            screen.contains("Ctrl+J adds a line")
                && screen.contains("› ▏")
                && !screen.contains("Enter select")
                && !screen.contains(source)
        })
        .await;
    }

    async fn select_menu(&mut self, label: &str) {
        fn menu_text(line: &str) -> &str {
            line.split_once('│')
                .and_then(|(_, body)| body.rsplit_once('│'))
                .map_or(line, |(body, _)| body)
                .trim()
        }

        self.until("Enter select").await;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut previous = None;
        let matches = |text: &str| {
            text == label
                || text.starts_with(&format!("{label} ·"))
                || text.starts_with(&format!("{label} ("))
        };
        loop {
            let (screen, selected, target) = {
                let parser = self.screen.lock().unwrap();
                let screen = parser.screen();
                let (rows, cols) = screen.size();
                let selected = (0..rows).find_map(|row| {
                    let text = (0..cols)
                        .filter_map(|col| screen.cell(row, col))
                        .filter(|cell| cell.bgcolor() == vt100::Color::Idx(237))
                        .map(vt100::Cell::contents)
                        .collect::<String>();
                    text.strip_prefix("› ")
                        .map(|label| (row, label.trim().to_owned()))
                });
                let target = screen.rows(0, cols).enumerate().find_map(|(row, line)| {
                    matches(menu_text(&line).trim_start_matches('›').trim()).then_some(row)
                });
                (screen.contents(), selected, target)
            };
            if selected.as_ref().is_some_and(|(_, text)| matches(text)) {
                self.send(b"\r");
                self.until_screen(&format!("menu selected {label}"), |screen| {
                    !screen
                        .lines()
                        .filter_map(|line| menu_text(line).strip_prefix("› "))
                        .any(|selected| matches(selected.trim()))
                })
                .await;
                return;
            }
            if Instant::now() >= deadline {
                self.capture();
            }
            assert!(
                Instant::now() < deadline,
                "menu never selected {label}: {screen}"
            );
            if let Some((row, _)) = &selected {
                let up = target.is_some_and(|target| target < usize::from(*row));
                let movement = (selected, up);
                if previous.as_ref() != Some(&movement) {
                    previous = Some(movement);
                    self.send(if up { b"\x1b[A" } else { b"\x1b[B" });
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn until_ansi(&self, text: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if self.output.lock().unwrap().contains(text.as_bytes()) {
                return;
            }
            assert!(Instant::now() < deadline, "PTY never emitted {text:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn until(&mut self, text: &str) {
        self.until_screen(text, |screen| screen.contains(text))
            .await;
    }

    async fn until_idle(&mut self) {
        // Streamed text can precede the durable terminal commit; the footer
        // projects the settled activity needed by export and versioned commands.
        self.until_screen("idle after the turn", |screen| {
            screen.lines().rev().nth(1).is_some_and(|footer| {
                footer.contains("fixture-model")
                    && !footer.chars().any(|ch| "⠋⠙⠹⠸⠼⠴⠦⠧".contains(ch))
            })
        })
        .await;
    }

    async fn until_screen(&mut self, text: &str, matches: impl Fn(&str) -> bool) {
        self.until_grid(text, |screen| matches(&screen.contents()))
            .await;
    }

    async fn resize_composer(
        &mut self,
        cols: u16,
        rows: u16,
        ready: impl Fn(&vt100::Screen, &str, &str) -> bool,
    ) {
        self.resize(PtySize {
            cols,
            rows,
            pixel_width: 0,
            pixel_height: 0,
        });
        let marker = format!("size-{cols}-{rows}");
        self.send(format!("\x15{marker}").as_bytes());
        let input = format!("{marker}▏");
        self.until_grid(&input, |screen| {
            let mut bottom = screen.rows(0, cols).skip(usize::from(rows - 4));
            if !bottom.next().unwrap().contains(&input) {
                return false;
            }
            let model = bottom.nth(1).unwrap();
            let help = bottom.next().unwrap();
            ready(screen, &model, &help)
        })
        .await;
    }

    async fn until_grid(&mut self, text: &str, matches: impl Fn(&vt100::Screen) -> bool) {
        // The first view includes cold Host and application startup; subsequent
        // UI interactions retain their shorter response deadline.
        let seconds = if self.awaiting_first_screen { 210 } else { 20 };
        let deadline = Instant::now() + Duration::from_secs(seconds);
        loop {
            // Observe EOF before the screen so an ended reader's final bytes
            // are included in the snapshot checked below.
            let reader_end = self.reader_end.lock().unwrap().clone();
            if matches(self.screen.lock().unwrap().screen()) {
                self.awaiting_first_screen = false;
                self.capture();
                return;
            }
            let status = self.child.try_wait().unwrap();
            // Process exit may precede the reader's final PTY bytes.
            if Instant::now() >= deadline || reader_end.is_some() {
                self.capture();
                let output = self.screen.lock().unwrap().screen().contents();
                let capture = self.output.lock().unwrap();
                let mut tail = capture
                    .prefix
                    .iter()
                    .chain(&capture.tail)
                    .rev()
                    .take(8192)
                    .copied()
                    .collect::<Vec<_>>();
                let discarded = capture.discarded;
                drop(capture);
                tail.reverse();
                panic!(
                    "terminal never produced {text:?}: child={status:?} reader={reader_end:?} discarded={discarded} screen={output:?} raw_tail={:?}",
                    String::from_utf8_lossy(&tail)
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn until_activity(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut frames = std::collections::BTreeSet::new();
        loop {
            {
                let parser = self.screen.lock().unwrap();
                let screen = parser.screen();
                let (rows, cols) = screen.size();
                let footer = screen.rows(0, cols).nth(usize::from(rows - 2)).unwrap();
                for ch in footer.chars().filter(|ch| "⠋⠙⠹⠸⠼⠴⠦⠧".contains(*ch)) {
                    frames.insert(ch);
                }
                if frames.len() >= 2
                    && footer.split_whitespace().any(|part| {
                        part.strip_suffix('s')
                            .is_some_and(|n| n.parse::<u64>().is_ok())
                    })
                {
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "active turn must animate and show elapsed time"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.capture();
    }

    async fn until_cell(&mut self, row: u16, column: u16, text: &str) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if self
                .screen
                .lock()
                .unwrap()
                .screen()
                .cell(row, column)
                .is_some_and(|cell| cell.contents() == text)
            {
                self.capture();
                return;
            }
            assert!(
                Instant::now() < deadline,
                "PTY did not display {text:?} at {row},{column}"
            );
            assert!(
                self.child.try_wait().unwrap().is_none(),
                "terminal exited before expected cell"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn absent(&mut self, text: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if !self
                .screen
                .lock()
                .unwrap()
                .screen()
                .contents()
                .contains(text)
            {
                self.capture();
                return;
            }
            assert!(
                Instant::now() < deadline,
                "terminal still displays {text:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn resize(&self, size: PtySize) {
        let mut parser = self.screen.lock().unwrap();
        parser.screen_mut().set_size(size.rows, size.cols);
        self.master.resize(size).unwrap();
    }

    fn capture(&mut self) {
        let Ok(directory) = std::env::var("RSI_TUI_PTY_REPORT") else {
            return;
        };
        std::fs::create_dir_all(&directory).unwrap();
        self.capture_count += 1;
        let base = std::path::Path::new(&directory)
            .join(format!("{}-{:02}", self.capture_name, self.capture_count));
        let parser = self.screen.lock().unwrap();
        let screen = parser.screen();
        let (height, width) = screen.size();
        let cells: Vec<_> = (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).map(|(x, y)| {
            let cell = screen.cell(y, x).unwrap();
            serde_json::json!({"x": x, "y": y, "text": cell.contents(), "fg": format!("{:?}", cell.fgcolor()), "bg": format!("{:?}", cell.bgcolor()), "bold": cell.bold(), "dim": cell.dim()})
        }).collect();
        std::fs::write(
            base.with_extension("json"),
            serde_json::to_vec(
                &serde_json::json!({"width": width, "height": height, "cells": cells}),
            )
            .unwrap(),
        )
        .unwrap();
        std::fs::write(base.with_extension("txt"), screen.contents()).unwrap();
        drop(parser);
        let output = self.output.lock().unwrap();
        std::fs::write(base.with_extension("ansi"), &output.prefix).unwrap();
        std::fs::write(
            base.with_extension("tail.ansi"),
            output.tail.iter().copied().collect::<Vec<_>>(),
        )
        .unwrap();
        std::fs::write(base.with_extension("capture.json"), serde_json::to_vec(&serde_json::json!({
            "prefix_bytes": output.prefix.len(), "tail_bytes": output.tail.len(), "discarded_bytes": output.discarded,
        })).unwrap()).unwrap();
    }

    async fn finish(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "{status:?}");
                break;
            }
            assert!(Instant::now() < deadline, "terminal did not exit");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if let Some(reader) = self.reader.take() {
            reader.join().unwrap();
        }
        let output = self.output.lock().unwrap();
        assert!(
            output.contains(b"\x1b[?1049l"),
            "alternate screen was not restored"
        );
        let termios = self.master.get_termios().expect("PTY termios");
        assert!(
            format!("{:?}", termios.local_flags).contains("ICANON"),
            "raw mode was not restored"
        );
    }
}

impl Drop for TerminalClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fullscreen_compact_reports_protected_history_without_a_model_turn() {
    let (endpoint, provider) = provider().await;
    let fixture = CliFixture::new(&endpoint);
    let mut terminal = TerminalClient::start(&fixture, &["--session-id", "tui-manual-compaction"]);
    terminal.until("Ctrl+J adds a line").await;
    terminal.send(b"/compact\r");
    terminal.until("No eligible history to compact").await;
    terminal.send(b"return a short answer\r");
    terminal.until("hello from daemon").await;
    terminal.until_idle().await;
    terminal.send(b"/compact\r");
    terminal.until("No eligible history to compact").await;
    terminal.send(b"\x10");
    terminal.select_menu("Inspect requests").await;
    terminal.until("fixture-model · request").await;
    terminal.send(b"\r");
    terminal.until("Tool names and changes").await;
    terminal.select_menu("Tool names and changes").await;
    terminal.until("advertised functions").await;
    terminal.send(b"\x1b");
    terminal.absent("advertised functions").await;
    terminal.send(b"/quit\r");
    terminal.finish().await;
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fullscreen_retry_wait_can_be_cancelled_and_reopened() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let fixture = CliFixture::new(&endpoint);
    std::fs::write(
        fixture
            .temporary
            .path()
            .join("config/rsiversi/host-profiles/fixture/host.profile.toml"),
        format!(
            r#"format = 1
[[steps]]
kind = "plugin"
id = "fixture-provider"
plugin = "rsi.ai.provider.deepseek"
[steps.config]
deployment = "fixture"
protocol = "chat-completions"
endpoint = "{endpoint}"
credential = {{ owner = "rsi.ai.provider.deepseek", slot = "default" }}
[steps.config.language_models.fixture-model]
context_window_tokens = 128000
default_output_reserve_tokens = 4096
max_output_reserve_tokens = 16384
"#
        ),
    )
    .unwrap();
    let handler = {
        let calls = calls.clone();
        move |axum::Json(_): axum::Json<serde_json::Value>| {
            calls.fetch_add(1, Ordering::SeqCst);
            async {
                Response::builder()
                    .status(StatusCode::TOO_MANY_REQUESTS)
                    .header("content-type", "application/json")
                    .header("retry-after", "6")
                    .body(Body::from(
                        r#"{"error":{"message":"controlled rate limit"}}"#,
                    ))
                    .unwrap()
            }
        }
    };
    let provider = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route("/chat/completions", post(handler)),
        )
        .await
        .unwrap();
    });
    let session = "tui-retry-outcome";
    TerminalClient::write_profile(&fixture, false);
    let launch = |args: &[&str]| {
        TerminalClient::launch_environment(
            &fixture,
            args,
            &["run", "test-tui"],
            &[("DEEPSEEK_API_KEY", Some("isolated-loopback-fixture"))],
        )
    };
    let mut terminal = launch(&["--session-id", session]);
    terminal.until("Ctrl+J adds a line").await;
    terminal.send(b"Exercise the retry wait\r");
    terminal.until("retry 1 scheduled").await;
    terminal.send(b"\x03");
    terminal.until("retry 1 cancelled").await;
    terminal.send(b"/quit\r");
    terminal.finish().await;
    let mut reopened = launch(&["--resume", session]);
    reopened.until("retry 1 cancelled").await;
    reopened.send(b"/quit\r");
    reopened.finish().await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fullscreen_compact_refuses_busy_work_then_installs_an_eligible_prefix() {
    let waiting = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = CliFixture::new(&format!("http://{}", listener.local_addr().unwrap()));
    let handler = {
        let (waiting, release, calls) = (waiting.clone(), release.clone(), calls.clone());
        move |axum::Json(_request): axum::Json<serde_json::Value>| {
            let (waiting, release, calls) = (waiting.clone(), release.clone(), calls.clone());
            async move {
                if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    waiting.notify_one();
                    release.notified().await;
                }
                chat().await
            }
        }
    };
    let provider = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route("/v1/chat/completions", post(handler)),
        )
        .await
        .unwrap();
    });
    let id = "tui-compact-busy";
    let mut terminal = TerminalClient::start(&fixture, &["--session-id", id]);
    terminal.until("Ctrl+J adds a line").await;
    terminal.send(b"hold the first reply\r");
    tokio::time::timeout(Duration::from_secs(20), waiting.notified())
        .await
        .unwrap();
    terminal.send(b"/compact\r");
    terminal.until("Session is busy").await;
    release.notify_one();
    terminal.until("hello from daemon").await;
    terminal.until_idle().await;
    terminal.send(b"/quit\r");
    terminal.finish().await;

    for prompt in [&"a".repeat(70 * 1024), "keep recent history"] {
        fixture.assert_success(&["run", "test-headless", "--resume", id, prompt]);
    }
    let mut terminal = TerminalClient::start(&fixture, &["--resume", id]);
    terminal.until("Ctrl+J adds a line").await;
    terminal.send(b"/compact\r");
    terminal.until("Compacted conversation history").await;
    terminal.capture();
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 4);
    terminal.send(b"/quit\r");
    terminal.finish().await;
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fullscreen_paste_submit_resize_model_menu_and_terminal_restore() {
    let (endpoint, provider) = provider().await;
    let fixture = CliFixture::new(&endpoint);
    let mut terminal = TerminalClient::start(&fixture, &["--session-id", "tui-paste"]);
    terminal.until("Ctrl+J adds a line").await;
    terminal.send(b"\x1b[200~Repair UTF-8\nsecond line\x1b[201~");
    terminal.until("Repair UTF-8").await;
    terminal.send(b"\x1a");
    terminal.absent("Repair UTF-8").await;
    terminal.send(b"\x1bz");
    terminal.until("Repair UTF-8").await;
    terminal.send(b"\r");
    terminal.until("hello from daemon").await;
    terminal.until("2 in / 3 out").await;
    terminal.send(b"\x12");
    terminal.until("Submitted input history").await;
    terminal.send(b"\r");
    terminal.absent("Submitted input history").await;
    terminal.send(b"\x1a");
    terminal.send(b"\x10");
    terminal.select_menu("Model and effort").await;
    terminal.until("fixture/fixture-model").await;
    terminal.send(b"\x1b");
    tokio::time::sleep(Duration::from_millis(100)).await;
    terminal.resize(PtySize {
        rows: 12,
        cols: 42,
        pixel_width: 0,
        pixel_height: 0,
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    {
        let output = terminal.output.lock().unwrap();
        let bytes = output.complete();
        let output = String::from_utf8_lossy(&bytes);
        let frame = output.rsplit("\x1b[2J").next().unwrap();
        assert!(
            terminal
                .screen
                .lock()
                .unwrap()
                .screen()
                .contents()
                .contains("fixture-model"),
            "resized footer must retain the selected model"
        );
        assert!(
            !frame.contains("\x1b[13;1H"),
            "resized frame must not write below row 12"
        );
    }
    terminal.capture();
    terminal.send(b"\x04");
    terminal.finish().await;
    let history = fixture.assert_success(&[
        "run",
        "test-cli",
        "--history",
        "tui-paste",
        "--output",
        "jsonl",
    ]);
    let records: Vec<serde_json::Value> = String::from_utf8(history.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let accepted = records
        .iter()
        .filter(|record| record.to_string().contains("message_turn_accepted"))
        .count();
    assert_eq!(
        accepted, 1,
        "paste then Enter submitted more than once: {records:?}"
    );
    assert!(
        records
            .iter()
            .any(|record| record.to_string().contains("Repair UTF-8\\nsecond line"))
    );
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fullscreen_rejects_non_tty_before_host_boot_and_restores_after_sigterm() {
    let (endpoint, provider) = provider().await;
    let fixture = CliFixture::new(&endpoint);
    let mut terminal = TerminalClient::start(&fixture, &[]);
    terminal.until("Ctrl+J adds a line").await;
    let pid = terminal.child.process_id().unwrap();
    let process = rustix::process::Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
    rustix::process::kill_process(process, rustix::process::Signal::TERM).unwrap();
    terminal.finish().await;
    let output = fixture
        .command()
        .args(["run", "test-tui"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("terminal stdin and stdout"));
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fullscreen_answers_live_questions_through_the_real_tool_and_provider_loop() {
    let (endpoint, state, provider) = gated_provider("ask_user").await;
    let fixture = CliFixture::new(&endpoint);
    let mut terminal = TerminalClient::start(&fixture, &["--session-id", "tui-question"]);
    terminal.until("Ctrl+J adds a line").await;
    terminal.send(b"Ask me a question\r");
    tokio::time::timeout(Duration::from_secs(20), state.requested.notified())
        .await
        .unwrap();
    state.release.notify_one();
    terminal.until("1 questions").await;
    terminal.send(b"/attention\r");
    terminal.select_menu("Answer question").await;
    terminal.until("Live question").await;
    terminal.send(b"2\rbecause verified\r");
    terminal.until("hello from daemon").await;
    terminal.capture();
    terminal.send(b"\x04");
    terminal.finish().await;
    let requests = state.requests.lock().unwrap();
    assert!(requests.len() >= 2);
    assert!(requests[1].to_string().contains("because verified"));
    assert!(requests[1].to_string().contains("blue"));
    drop(requests);
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fullscreen_reviews_and_denies_a_live_prepared_approval() {
    let (endpoint, state, provider) = gated_provider("bash").await;
    let fixture = CliFixture::new(&endpoint);
    fixture.require_approval();
    let mut terminal = TerminalClient::start(&fixture, &["--session-id", "tui-approval"]);
    terminal.until("Ctrl+J adds a line").await;
    terminal.send(b"Run a command requiring approval\r");
    tokio::time::timeout(Duration::from_secs(20), state.requested.notified())
        .await
        .unwrap();
    state.release.notify_one();
    terminal.until("1 approvals").await;
    terminal.send(b"/attention\r");
    terminal.select_menu("Review permission").await;
    terminal.until("Review the prepared request").await;
    terminal.send(b"\r");
    terminal.until("Allow once").await;
    terminal.send(b"\r"); // Deny is the initial focused action.
    terminal.until("hello from daemon").await;
    terminal.absent("1 approvals").await;
    terminal.send(b"\x1b");
    tokio::time::sleep(Duration::from_millis(80)).await;
    terminal.capture();
    terminal.send(b"\x04");
    terminal.finish().await;
    assert_eq!(state.requests.lock().unwrap().len(), 2);
    let history = fixture.assert_success(&[
        "run",
        "test-cli",
        "--history",
        "tui-approval",
        "--output",
        "jsonl",
    ]);
    let history = String::from_utf8(history.stdout).unwrap();
    let records: Vec<serde_json::Value> = history
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(records.iter().any(|record| record["type"] == "fact"
        && record["fact"]["type"] == "tool_rejected"
        && record["fact"]["rejection"]["type"] == "approval_denied"));
    assert!(!history.contains("\"type\":\"tool_started\""));
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn daemon_detach_resume_reads_foreign_pending_body_and_ctrl_c_preserves_draft() {
    let (endpoint, state, provider) = gated_provider("bash").await;
    let fixture = CliFixture::new(&endpoint);
    fixture.assert_success(&["host", "start", "--profile", "fixture"]);
    let mut first = TerminalClient::start(&fixture, &["--session-id", "tui-resume"]);
    first.until("Ctrl+J adds a line").await;
    first.send(b"first task\r");
    tokio::time::timeout(Duration::from_secs(20), state.requested.notified())
        .await
        .unwrap();
    first.send(b"foreign queued body\r");
    tokio::time::sleep(Duration::from_millis(250)).await;
    first.send(b"\x10");
    first.select_menu("Pending inputs").await;
    first.until("Pending inputs").await;
    first.send(b"\r");
    first.until("foreign queued body").await;
    first.send(b"\x04");
    first.finish().await;
    let mut resumed = TerminalClient::start(&fixture, &["--resume", "tui-resume"]);
    resumed.until("fixture-model").await;
    resumed.send(b"\x10");
    resumed.select_menu("Pending inputs").await;
    resumed.until("Pending inputs").await;
    resumed.send(b"\r");
    resumed.until("foreign queued body").await;
    resumed.send(b"\x1b");
    tokio::time::sleep(Duration::from_millis(80)).await;
    resumed.send(b"preserved local draft\x03");
    resumed.until("Stop accepted").await;
    resumed.until("preserved local draft").await;
    // Stop targets the displayed Turn, preserving the queued input and draft.
    state.release.notify_one();
    resumed.until("hello from daemon").await;
    resumed.send(b"\x15\x04");
    resumed.finish().await;
    let history = fixture.assert_success(&[
        "run",
        "test-cli",
        "--history",
        "tui-resume",
        "--output",
        "jsonl",
    ]);
    let history = String::from_utf8(history.stdout).unwrap();
    assert!(history.contains("foreign queued body"));
    assert!(history.contains("cancelled"));
    assert!(state.requests.lock().unwrap().len() >= 2);
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[expect(
    clippy::too_many_lines,
    reason = "One running TUI must retain its draft and pending turn across presentation reload."
)]
async fn native_presentation_reloads_in_the_running_tui_without_losing_draft_or_pending_turn() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| root.join("target"), std::path::PathBuf::from)
        .join("terminal-native-test");
    let retained = tempfile::tempdir().unwrap();
    let mut artifacts = Vec::new();
    for revision in ["a", "b"] {
        let mut build = Command::new(env!("CARGO"));
        build
            .args(["build", "--locked", "--manifest-path"])
            .arg(root.join("crates/rsi/terminal-native/Cargo.toml"))
            .arg("--target-dir")
            .arg(&target);
        if revision == "b" {
            build.args(["--features", "revision-b"]);
        }
        let result = build.output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let library = target.join("debug").join(format!(
            "{}rsi_terminal_native{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ));
        let artifact = retained.path().join(revision);
        std::fs::copy(library, &artifact).unwrap();
        artifacts.push(artifact);
    }
    let (endpoint, state, provider) = gated_provider("bash").await;
    let fixture = CliFixture::new(&endpoint);
    let source = fixture.temporary.path().join("native-source");
    std::fs::create_dir(&source).unwrap();
    let manifest = source.join("native.toml");
    std::fs::write(&manifest,format!("format=2\nscope='application'\nid='dev.terminal'\nplugin='rsi.terminal.native'\ntarget='{}'\nartifact='artifact.bin'\n",rsi::native_addon_target())).unwrap();
    std::fs::copy(&artifacts[0], source.join("artifact.bin")).unwrap();
    let store = rsi::NativeAddonStore::open(
        fixture
            .temporary
            .path()
            .join("config/rsiversi/native-addons"),
    )
    .unwrap();
    let old = store.install(&manifest).unwrap().record.unwrap();
    store.enable_exact(&old, None).unwrap();
    let settings_path = fixture
        .temporary
        .path()
        .join("config/rsiversi/settings.json");
    let saved_settings = std::fs::read(&settings_path).unwrap();
    std::fs::remove_file(&settings_path).unwrap();
    let mut home = TerminalClient::start_presentation(&fixture, &[], true);
    home.until("No session attached").await;
    home.send(b"native unattached draft\r");
    home.until("Draft retained; nothing was sent").await;
    home.send(b"\x03");
    home.finish().await;
    fixture.assert_success(&["host", "stop"]);
    std::fs::write(settings_path, saved_settings).unwrap();
    let mut terminal =
        TerminalClient::start_presentation(&fixture, &["--session-id", "native-hot-reload"], true);
    terminal.until("Ctrl+J adds a line").await;
    terminal.send(b"/markdown off\r");
    terminal.until("Markdown rendering off").await;
    terminal.send(b"hold this turn\r");
    tokio::time::timeout(Duration::from_secs(20), state.requested.notified())
        .await
        .unwrap();
    terminal.until_activity().await;
    terminal.send(b"unsubmitted-draft-kept");
    terminal.until("unsubmitted-draft-kept").await;
    std::fs::copy(&artifacts[1], source.join("artifact.bin")).unwrap();
    let next = store.install(&manifest).unwrap().record.unwrap();
    store.enable_exact(&next, Some(&old)).unwrap();
    terminal.until_cell(0, 0, "B").await;
    terminal.until("unsubmitted-draft-kept").await;
    terminal.until_activity().await;
    assert_eq!(
        state.requests.lock().unwrap().len(),
        1,
        "reload must not replay a model request"
    );
    let output = terminal.output.lock().unwrap().complete();
    assert_eq!(
        output
            .windows(b"\x1b[?1049h".len())
            .filter(|bytes| *bytes == b"\x1b[?1049h")
            .count(),
        1,
        "terminal owner must not restart"
    );
    terminal.send(b"\x15/markdown\r");
    terminal.until("Markdown rendering on").await;
    terminal.send(b"unsubmitted-draft-kept");
    state.release.notify_one();
    terminal.until("hello from daemon").await;
    terminal.until("unsubmitted-draft-kept").await;
    terminal.send(b"\x10");
    terminal.select_menu("Exit").await;
    terminal.finish().await;
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fullscreen_closed_plan_review_uses_explicit_actions_and_typed_feedback() {
    let (endpoint, requests, task) = super::plan_review::provider().await;
    let fixture = CliFixture::new(&endpoint);
    let mut terminal = TerminalClient::start(&fixture, &["--session-id", "tui-plan-review"]);
    terminal.until("Ctrl+J adds a line").await;
    terminal.send(b"/plan\r");
    terminal.absent("/plan").await;
    inspect_plan_projection(&mut terminal, true, "Draft").await;
    terminal.send(b"Save and review a plan\r");
    terminal.until("1 questions").await;
    terminal.send(b"/attention\r");
    terminal.select_menu("Answer question").await;
    terminal.until("Review plan").await;
    terminal.until("3. Decline and end turn").await;
    terminal.capture();
    terminal.resize(PtySize {
        cols: 42,
        rows: 24,
        pixel_width: 0,
        pixel_height: 0,
    });
    terminal.until("Choice number [feedback]").await;
    terminal.until("2. Request changes").await;
    terminal.capture();
    terminal.send(b"1 checked in TUI\r");
    terminal.until("PLAN_REVIEW_DONE").await;
    terminal.capture();
    terminal.send(b"\x04");
    terminal.finish().await;
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(
        requests[2]["messages"]
            .to_string()
            .contains("checked in TUI")
    );
    assert!(
        requests[2]["messages"]
            .to_string()
            .contains("Plan mode is disabled")
    );
    task.abort();
}
