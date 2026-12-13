use super::*;

fn hover_result(request: &serde_json::Value) -> Option<&str> {
    request["messages"]
        .as_array()?
        .iter()
        .rev()
        .find(|row| row["role"] == "tool")?["content"]
        .as_str()
}

fn indexing(text: &str) -> bool {
    text == "language server rejected request (code -32801)"
        || serde_json::from_str::<serde_json::Value>(text)
            .is_ok_and(|value| value["result"]["kind"] == "hover" && value["result"]["text"] == "")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires the explicitly selected pinned rust-analyzer executable"]
async fn language_tui_opens_real_definition_and_closes_service_observation() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = CliFixture::new(&format!("http://{}", listener.local_addr().unwrap()));
    let position = configure_language(&fixture);
    let arguments = serde_json::json!({
        "operation":"hover","path":"src/main.rs","line":position["line"],"column":position["column"]
    });
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let received = requests.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(request): axum::Json<serde_json::Value>| {
            let arguments = arguments.clone();
            let ready = hover_result(&request).is_some_and(|result| !indexing(result));
            let number = {
                let mut requests = received.lock().unwrap();
                requests.push(request);
                requests.len()
            };
            async move {
                if ready || number > 8 {
                    return chat().await;
                }
                if number > 1 {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
                tool_response("lsp_query", &arguments, &format!("hover-{number}"))
            }
        }),
    );
    let provider = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
    let mut terminal = TerminalClient::start(&fixture, &["--session-id", "tui-language"]);
    terminal.capture_name = "language".into();
    terminal.until("Ctrl+J adds a line").await;
    find_definition(&mut terminal, &position).await;
    terminal.send(b"\r");
    terminal.select_menu("Open src/main.rs:2").await;
    terminal.until("Location: src/main.rs:2:12").await;
    terminal.until("pub struct Bird;").await;
    terminal.resize(PtySize {
        rows: 24,
        cols: 48,
        pixel_width: 0,
        pixel_height: 0,
    });
    terminal
        .until_screen("language narrow repaint", |screen| {
            screen.contains("pub struct Bird;")
                && screen.contains('┘')
                && !screen.contains("       ┌Detail")
        })
        .await;
    terminal.send(b"\r");
    terminal.select_menu("Close service view").await;
    terminal.until("Inspect standard service views").await;
    terminal.send(b"\x1b\x1b");
    terminal
        .until_screen("composer after service view", |screen| {
            !screen.contains("Enter select") && !screen.contains("Enter actions")
        })
        .await;
    assert!(
        requests.lock().unwrap().is_empty(),
        "inspection performs no model work"
    );
    terminal.resize(PtySize {
        rows: 30,
        cols: 110,
        pixel_width: 0,
        pixel_height: 0,
    });
    terminal.send(b"Use the language tool now\r");
    terminal.until("hello from daemon").await;
    terminal.open_recorded_result("lsp_query").await;
    terminal.until("rsi.lsp.query").await;
    terminal.until("Bird").await;
    terminal.send(b"\x1b");
    terminal
        .until_screen("composer after typed language result", |screen| {
            !screen.contains("┌Detail") && !screen.contains("Enter select")
        })
        .await;
    terminal.send(b"\x04");
    terminal.finish().await;
    let requests = requests.lock().unwrap();
    assert!(requests.len() >= 2);
    for read in &requests[1..requests.len() - 1] {
        assert!(indexing(hover_result(read).unwrap()));
    }
    assert!(
        hover_result(requests.last().unwrap())
            .unwrap()
            .contains("Bird")
    );
    provider.abort();
}

fn configure_language(fixture: &CliFixture) -> serde_json::Value {
    let analyzer = std::env::var_os("RSI_RUST_ANALYZER").expect("explicit pinned analyzer");
    let output = std::process::Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/rsi/lsp/prepare.py"
        ))
        .arg(&fixture.workspace)
        .arg(
            fixture
                .temporary
                .path()
                .join("config/rsiversi/host-profiles/fixture/host.profile.toml"),
        )
        .arg(analyzer)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let position: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    fixture.configure_agent_preset_root();
    let preset = fixture
        .temporary
        .path()
        .join("configured-agent-presets/language");
    std::fs::create_dir_all(&preset).unwrap();
    std::fs::write(
        preset.join("agent.profile.toml"),
        format!(
            "{}\n[[steps]]\nkind=\"plugin\"\nid=\"language\"\nplugin=\"rsi.lsp.tools\"\n",
            include_str!("../../../../../crates/rsi/core/presets/standard/agent.profile.toml")
        ),
    )
    .unwrap();
    let settings = fixture
        .temporary
        .path()
        .join("config/rsiversi/settings.json");
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    value["rsi.agent-presets"]["default"] = "language".into();
    std::fs::write(settings, serde_json::to_vec(&value).unwrap()).unwrap();
    position
}

async fn find_definition(terminal: &mut TerminalClient, position: &serde_json::Value) {
    terminal.send(b"\x10");
    terminal.select_menu("Service extensions").await;
    terminal.until("Inspect standard service views").await;
    terminal.send(b"\r");
    terminal.select_menu("List service extensions").await;
    terminal.send(b"\r");
    terminal.select_menu("Code intelligence").await;
    terminal.until("Workspace file").await;
    for (label, value) in [
        ("Line", position["line"].to_string()),
        ("Column", position["column"].to_string()),
    ] {
        terminal.send(b"\r");
        terminal.select_menu(&format!("Edit {label}")).await;
        terminal.until("Enter save · Esc discard").await;
        terminal.send(format!("\x05\x15{value}\r").as_bytes());
        terminal
            .until_screen("saved language field", |screen| {
                !screen.contains("Enter save") && screen.contains(&format!("{label}: {value}"))
            })
            .await;
    }
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut action = "Find definition";
    loop {
        terminal.send(b"\r");
        terminal.select_menu(action).await;
        terminal
            .until_screen("completed definition query", |screen| {
                !screen.contains("Working…")
                    && (screen.contains("Query: Definition")
                        || screen.contains("Language read failed:"))
            })
            .await;
        let screen = terminal.screen.lock().unwrap().screen().contents();
        if !screen.contains("No locations reported.") && !screen.contains("code -32801") {
            assert!(screen.contains("Query: Definition"), "language read failed");
            return;
        }
        assert!(
            Instant::now() < deadline,
            "language server never returned definition"
        );
        action = "Repeat query";
    }
}
