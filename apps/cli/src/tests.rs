#[cfg(any(target_os = "linux", windows))]
use super::host_cli::write_service_host_anomalies;
#[cfg(target_os = "linux")]
use super::host_cli::{DaemonControlEvent, next_daemon_control_event, stop_reload_task};
use super::*;

#[test]
fn runtime_worker_budget_preserves_explicit_override() {
    for workers in [None, Some("1"), Some("4")] {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args([
            "--exact",
            "tests::runtime_worker_budget_child",
            "--nocapture",
        ]);
        child.env("RSI_TEST_RUNTIME_WORKERS", workers.unwrap_or("default"));
        child.env_remove("TOKIO_WORKER_THREADS");
        if let Some(workers) = workers {
            child.env("TOKIO_WORKER_THREADS", workers);
        }
        let output = child.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("test result: ok. 1 passed;"),
            "workers={workers:?}: {stdout}\n{}",
            String::from_utf8_lossy(&output.stderr),
        );
    }
}

#[test]
fn runtime_worker_budget_child() {
    let Ok(expected) = std::env::var("RSI_TEST_RUNTIME_WORKERS") else {
        return;
    };
    let runtime = build_runtime().unwrap();
    let actual = runtime.metrics().num_workers();
    if expected == "default" {
        assert!((1..=2).contains(&actual), "default async workers: {actual}");
        if std::thread::available_parallelism().is_ok_and(|cpus| cpus.get() == 1) {
            assert_eq!(actual, 1);
        }
    } else {
        assert_eq!(actual, expected.parse::<usize>().unwrap());
    }
}

#[test]
fn maintenance_help_is_resolved_before_home_initialization() {
    for command in ["config", "core", "import", "plugin"] {
        assert!(matches!(
            cli::parse_cli([OsString::from(command), OsString::from("--help")]).unwrap(),
            Parse::Help(_)
        ));
    }
}

#[test]
fn maintenance_syntax_is_decided_before_dispatch() {
    for command in [
        &["config", "paths", "--legacy", "--legacy"][..],
        &["config", "init", "--legacy"],
        &["config", "show", "--", "--help"],
        &["import", "recover", "extra"],
        &["import", "--dry-run", "--dry-run"],
        &["import", "--data-home", "source"],
        &["plugin", "install", "--local"],
        &["plugin", "install", "--importer"],
        &["plugin", "uninstall", "--local"],
        &["plugin", "gc", "extra"],
        &["core", "recover", "extra"],
        &["core", "upgrade", "--local", "--allow-capability-drop"],
        &["core", "upgrade", "--local", ""],
    ] {
        assert!(parse(command).is_err(), "{command:?}");
    }
    for command in [
        &["config", "paths", "--legacy"][..],
        &["config", "show"],
        &["import", "recover"],
        &["plugin", "install", "--local", "source"],
        &["plugin", "install", "one", "two"],
        &["plugin", "uninstall", "one"],
        #[cfg(any(target_os = "linux", windows))]
        &["core", "upgrade", "--local", "dir"],
    ] {
        assert!(parse(command).is_ok(), "{command:?}");
    }
}

#[test]
fn nested_help_precedes_option_values_but_respects_literal_arguments() {
    for arguments in [
        vec!["core", "upgrade", "--local", "--help"],
        vec!["plugin", "install", "--local", "--help"],
        vec!["config", "validate", "-h"],
        vec!["run", "--help"],
    ] {
        assert!(matches!(parse(&arguments).unwrap(), Parse::Help(_)));
    }
    for command in ["core", "config", "import", "plugin"] {
        assert!(parse(&[command, "unknown", "--help"]).is_err());
    }
    assert!(parse(&["core", "upgrade", "--", "--help"]).is_err());
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn daemon_join_failure_drains_reload_and_presets_before_returning() {
    let daemon = tokio::spawn(async { panic!("injected daemon failure") });
    let result = daemon.await;
    assert!(result.is_err());
    let reload_done = CancellationToken::new();
    let guard = reload_done.clone().drop_guard();
    let mut reload = Some(tokio::spawn(async move {
        let _guard = guard;
        std::future::pending::<()>().await;
    }));
    let presets_done = CancellationToken::new();
    let finalizing = super::host_cli::finish_daemon_shutdown(result, &mut reload, async {
        assert!(reload_done.is_cancelled());
        presets_done.cancel();
        Ok(())
    });
    let error = tokio::time::timeout(Duration::from_secs(1), finalizing)
        .await
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("Service Host task failed"));
    assert!(reload.is_none() && presets_done.is_cancelled());
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test(start_paused = true)]
async fn a_quiet_host_wakes_diagnostics_only_when_the_generation_closes() {
    let (publisher, generations) = tokio::sync::watch::channel(ServiceHostDiagnostics::default());
    let observer = tokio::spawn(async move {
        let mut report = std::pin::pin!(super::host_cli::log_service_host_diagnostics(generations));
        let mut polls = 0;
        std::future::poll_fn(|cx| {
            polls += 1;
            report.as_mut().poll(cx)
        })
        .await;
        polls
    });
    tokio::time::sleep(HOST_DIAGNOSTICS_INTERVAL * 3 + Duration::from_millis(1)).await;
    drop(publisher);
    assert_eq!(observer.await.unwrap(), 2);
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn service_host_diagnostics_write_only_intervals_with_anomalies() {
    let mut output = Vec::new();
    let mut delta = ServiceHostDiagnosticsSnapshot {
        accepted_connections: 2,
        ..Default::default()
    };
    for final_delta in [false, true] {
        write_service_host_anomalies(&mut output, delta, final_delta);
        assert!(output.is_empty());
    }
    delta.api.rejected_requests = 1;
    for final_delta in [false, true] {
        write_service_host_anomalies(&mut output, delta, final_delta);
        assert_eq!(output, format!(
            "Service Host diagnostics final={final_delta} accepted_connections=2 api_rejected_requests=1\n"
        ).as_bytes());
        output.clear();
    }
}

fn parse(arguments: &[&str]) -> rsi::Result<Parse> {
    cli::parse_cli(arguments.iter().map(OsString::from))
}

#[test]
fn global_resets_share_one_parser_and_application_arguments_remain_literal() {
    for command in [
        vec!["tui"],
        vec!["run", "cli"],
        vec!["host", "start"],
        vec!["host", "serve"],
        vec!["host", "restart"],
    ] {
        let input = ["--reset-config", "--reset-state"]
            .into_iter()
            .chain(command)
            .map(OsString::from);
        let (options, arguments) = super::launch::parse(input).unwrap();
        assert!(options.reset_config && options.reset_state);
        assert!(super::cli::parse_cli(arguments).is_ok());
    }
    for tail in [vec!["--reset-state"], vec!["--", "--reset-state"]] {
        let mut input = vec!["run", "headless"];
        input.extend(tail.iter().copied());
        let Parse::Application(application) = parse(&input).unwrap() else {
            panic!("application")
        };
        assert_eq!(application.arguments, tail);
    }
    assert!(parse(&["host", "start", "--reset-state"]).is_err());
}

#[test]
fn agent_store_commands_have_a_strict_absolute_root_contract() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("agent-store");
    for verb in ["verify", "compact"] {
        let Parse::AgentStore(command) = parse(&[
            "agent-store",
            verb,
            "--root",
            root.to_str().unwrap(),
            "--output",
            "json",
        ])
        .unwrap() else {
            panic!("agent-store")
        };
        assert_eq!(command.root.as_ref(), Some(&root));
        assert_eq!(command.output, ManagementOutput::Json);
        assert_eq!(command.compact, verb == "compact");
        assert!(parse(&["agent-store", verb, "--root", "relative"]).is_err());
        assert!(parse(&["agent-store", verb, "--root", "/a", "--root", "/b"]).is_err());
        assert!(parse(&["agent-store", verb, "--output", "invalid"]).is_err());
    }
    assert!(parse(&["agent-store", "unknown"]).is_err());
    assert!(cli::AGENT_STORE_HELP.contains("compact   Vacuum"));
}

#[test]
fn parses_named_applications_and_strict_profile_management() {
    let Parse::Application(application) =
        parse(&["run", "headless", "task", "--session-id", "session-one"]).unwrap()
    else {
        panic!("application")
    };
    assert_eq!(application.profile.as_str(), "headless");
    assert_eq!(application.arguments.len(), 3);

    let Parse::Profile(profile) = parse(&[
        "profile", "host", "copy", "standard", "custom", "--output", "json",
    ])
    .unwrap() else {
        panic!("profile")
    };
    let ProfileOperation::CopyHost(from, to) = profile.operation else {
        panic!("host copy")
    };
    assert_eq!(from.as_str(), "standard");
    assert_eq!(to.as_str(), "custom");
    for input in [
        &["profile", "application", "copy", "a/b", "target"][..],
        &["profile", "host", "copy", "source", "a/b"],
        &["profile", "host", "show", ".."],
        &["profile", "application", "list", "extra"],
        &[
            "profile", "host", "show", "standard", "--output", "text", "--output", "json",
        ],
    ] {
        assert!(parse(input).is_err(), "{input:?}");
    }
    assert_eq!(profile.output, ManagementOutput::Json);
    assert!(parse(&["profile", "application", "preview", "session"]).is_err());
    assert!(parse(&["profile", "host", "delete"]).is_err());
}

#[test]
#[cfg(any(target_os = "linux", windows))]
fn counter_management_syntax_requires_the_instrumented_build() {
    let command = parse(&["host", "parity-counters", "--reset"]);
    #[cfg(not(feature = "parity-counters"))]
    assert!(command.is_err());
    #[cfg(feature = "parity-counters")]
    assert!(matches!(
        command.unwrap(),
        Parse::Host(HostCommand {
            operation: HostOperation::ParityCounters { reset: true },
            ..
        })
    ));
    assert!(parse(&["host", "parity-counters", "--profile", "custom"]).is_err());
    assert!(parse(&["host", "parity-counters", "--reset", "--reset"]).is_err());
}

#[test]
#[cfg(any(target_os = "linux", windows))]
fn parses_explicit_host_lifecycle_without_ambiguous_targets() {
    let Parse::Host(command) =
        parse(&["host", "restart", "--profile", "custom", "--force"]).unwrap()
    else {
        panic!("host")
    };
    assert_eq!(command.operation, HostOperation::Restart);
    assert_eq!(command.profile.as_str(), "custom");
    assert!(command.force);
    assert!(parse(&["host", "status", "--profile", "custom"]).is_err());
    assert!(parse(&["host", "reload", "--force"]).is_err());

    let Parse::Host(detached) = parse(&["host", "serve", "--detached-child"]).unwrap() else {
        panic!("detached serve")
    };
    assert!(detached.detached_child);
    assert!(parse(&["host", "start", "--detached-child"]).is_err());
}

#[test]
#[cfg(not(any(target_os = "linux", windows)))]
fn host_commands_validate_syntax_but_have_no_daemon_state_on_this_platform() {
    assert!(matches!(
        parse(&["host", "start"]).unwrap(),
        Parse::HostUnsupported
    ));
    assert!(matches!(
        parse(&["host", "--help"]).unwrap(),
        Parse::Help(_)
    ));
    assert!(parse(&["host", "reload", "--force"]).is_err());
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn graceful_host_stop_wait_includes_drain_and_shutdown_margin() {
    assert!(FORCE_HOST_STOP_TIMEOUT < rsi_service_host::SERVICE_HOST_STOP_TIMEOUT);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn daemon_stop_selection_remains_live_during_reload() {
    let mut daemon_task = tokio::spawn(std::future::pending::<rsi::Result<()>>());
    let mut reload_task = tokio::spawn(std::future::pending::<()>());

    let event = next_daemon_control_event(
        &mut daemon_task,
        std::future::ready(Some(())),
        std::future::pending::<Option<()>>(),
        std::future::pending::<Option<()>>(),
        false,
        Some(&mut reload_task),
    )
    .await;

    assert!(matches!(event, DaemonControlEvent::Stop));
    assert!(!reload_task.is_finished());
    let mut reload_task = Some(reload_task);
    stop_reload_task(&mut reload_task).await;
    assert!(reload_task.is_none());
    // Once TERM starts shutdown, a ready SIGHUP must not start another reload.
    daemon_task.abort();
    let event = next_daemon_control_event(
        &mut daemon_task,
        std::future::pending::<Option<()>>(),
        std::future::pending::<Option<()>>(),
        std::future::ready(Some(())),
        false,
        None,
    )
    .await;
    assert!(matches!(event, DaemonControlEvent::Daemon(_)));
}

#[test]
fn run_selects_a_named_application_and_preserves_opaque_arguments() {
    let Parse::Application(application) = parse(&["run", "task", "--", "--config-home"]).unwrap()
    else {
        panic!("application");
    };
    assert_eq!(application.profile.as_str(), "task");
    assert_eq!(application.arguments, ["--", "--config-home"]);
    assert!(parse(&["run"]).is_err());
    assert!(parse(&["--profile", "tui"]).is_err());
    assert!(parse(&["__dev", "web"]).is_err());
}

#[test]
fn tui_alias_preserves_application_arguments() {
    let Parse::Application(alias) = parse(&["tui", "--resume", "saved"]).unwrap() else {
        panic!("application");
    };
    let Parse::Application(profile) = parse(&["run", "tui", "--resume", "saved"]).unwrap() else {
        panic!("application");
    };
    assert_eq!(alias.profile, profile.profile);
    assert_eq!(alias.arguments, profile.arguments);
    assert!(matches!(parse(&[]).unwrap(), Parse::DefaultApplication));
}

#[test]
fn application_reset_option_cannot_consume_task_or_option_values() {
    for arguments in [
        vec!["task", "--reset-state"],
        vec!["--model", "--reset-state", "task"],
        vec!["--image", "--reset-state", "task"],
        vec!["--", "--reset-state"],
    ] {
        let mut input = vec!["run", "headless"];
        input.extend(arguments.iter().copied());
        let Parse::Application(application) = parse(&input).unwrap() else {
            panic!("application");
        };
        assert_eq!(application.arguments, arguments);
    }
}

#[test]
fn web_alias_preserves_application_arguments() {
    for tail in [
        vec![],
        vec!["--help"],
        vec!["--reset-state", "--port", "0", "--no-open"],
        vec!["--assets", "/a b/assets"],
    ] {
        let mut short = vec!["web"];
        short.extend(tail.iter().copied());
        let mut long = vec!["run", "web"];
        long.extend(tail);
        let Parse::Application(alias) = parse(&short).unwrap() else {
            panic!("application")
        };
        let Parse::Application(explicit) = parse(&long).unwrap() else {
            panic!("application")
        };
        assert_eq!(alias.profile, explicit.profile);
        assert_eq!(alias.arguments, explicit.arguments);
    }
}

#[test]
fn lifecycle_commands_reject_reset_before_home_initialization() {
    let options = super::launch::Options {
        reset_state: true,
        ..Default::default()
    };
    for arguments in [
        ["web", "status"],
        ["web", "stop"],
        ["host", "status"],
        ["host", "stop"],
        ["host", "reload"],
    ] {
        let command = parse(&arguments).unwrap();
        #[cfg(any(target_os = "linux", windows))]
        assert!(super::launch::validate_command(&options, &command).is_err());
        #[cfg(not(any(target_os = "linux", windows)))]
        if arguments[0] == "web" {
            assert!(super::launch::validate_command(&options, &command).is_err());
        }
    }
    assert!(super::launch::validate_command(&options, &parse(&["tui"]).unwrap()).is_ok());
}

#[test]
fn management_help_requires_valid_command_paths_and_never_consumes_literal_help() {
    for args in [
        vec!["agent-store", "verify", "--root", "--help"],
        vec!["agent-preset", "copy", "--from", "--help"],
        vec!["profile", "host", "show", "--output", "--help"],
        vec!["host", "start", "--profile", "--help"],
        vec!["addon", "install", "--root", "--help"],
        vec!["web", "stop", "--help"],
    ] {
        assert!(matches!(parse(&args), Ok(Parse::Help(_))), "{args:?}");
    }
    for args in [
        vec!["agent-store", "unknown", "--help"],
        vec!["agent-preset", "default", "unknown", "--help"],
        vec!["profile", "host", "unknown", "--help"],
        vec!["host", "unknown", "--help"],
        vec!["addon", "unknown", "--help"],
        vec!["agent-store", "verify", "--", "--help"],
        vec!["profile", "host", "show", "--", "--help"],
    ] {
        assert!(!matches!(parse(&args), Ok(Parse::Help(_))), "{args:?}");
    }
}

#[test]
fn missing_and_unknown_command_paths_use_the_owning_help() {
    for (name, expected) in [
        ("config", cli::CONFIG_HELP),
        ("import", cli::IMPORT_HELP),
        ("core", cli::CORE_HELP),
        ("host", cli::HOST_HELP),
        ("plugin", cli::PLUGIN_HELP),
    ] {
        for args in [
            vec![name],
            vec![name, "unknown"],
            vec![name, "unknown", "--help"],
        ] {
            let message = parse(&args)
                .err()
                .expect("invalid command path")
                .to_string();
            assert!(message.contains(expected), "{message}");
            assert!(!message.contains("Applications:"), "{message}");
        }
    }
}
