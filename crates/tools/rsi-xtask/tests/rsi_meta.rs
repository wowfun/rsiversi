use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde::Deserialize;

fn repository() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .expect("xtask is nested three levels below the repository")
}

#[test]
fn desktop_ci_report_paths_fit_the_native_socket_and_retain_evidence() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    let steps = workflow["jobs"]["rsi-desktop"]["steps"]
        .as_sequence()
        .unwrap();
    for step in steps {
        let run = step["run"].as_str().unwrap_or_default();
        let modes = run
            .lines()
            .find_map(|line| {
                line.trim()
                    .strip_prefix("for mode in ")
                    .and_then(|line| line.strip_suffix("; do"))
            })
            .unwrap_or("");
        for line in run
            .lines()
            .filter(|line| line.contains("desktop-product/verify.py"))
        {
            let (display, _) = line.split_once("dbus-run-session --").unwrap();
            assert!(
                display.contains("xvfb-run"),
                "expected a private display before D-Bus"
            );
            let report = line
                .split_once("--report \"")
                .unwrap()
                .1
                .split('"')
                .next()
                .unwrap();
            for mode in modes.split_whitespace().chain(std::iter::once("")) {
                let path = report
                    .replace("$RUNNER_TEMP", "/home/runner/work/_temp")
                    .replace("$mode", mode);
                let socket = format!("{path}/xdg_state_home/rsi/session-host/runtime/host.sock");
                assert!(socket.len() < 108, "Linux sockaddr_un cannot hold {socket}");
            }
        }
    }
    let archive = steps
        .iter()
        .find(|step| step["with"]["name"] == "rsi-desktop-evidence")
        .unwrap();
    let paths = archive["with"]["path"].as_str().unwrap();
    for root in ["rsi-auto-evidence", "rsi-desk-*"] {
        assert!(
            paths
                .lines()
                .any(|line| line == format!("${{{{ runner.temp }}}}/{root}"))
        );
    }
}

#[test]
fn ci_executes_offline_install_policy_and_an_isolated_ordinary_runtime_smoke() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    let steps = workflow["jobs"]["rsi-meta-browser"]["steps"]
        .as_sequence()
        .unwrap();
    let build = steps
        .iter()
        .find(|step| step["id"].as_str() == Some("web_build"))
        .unwrap();
    assert!(
        build["run"]
            .as_str()
            .unwrap()
            .contains("npm --prefix ../../../apps/web test")
    );
    assert!(build["run"].as_str().unwrap().contains(
        "cargo run --locked -p rsi-app-tools -- fixture-dist web --edition full --debug"
    ));
    let smoke = steps
        .iter()
        .find(|step| step["id"].as_str() == Some("standard_dev_runtime"))
        .unwrap();
    assert_eq!(
        smoke["if"].as_str(),
        Some("${{ !cancelled() && steps.standard_dev_build.outcome == 'success' }}")
    );
    let compile = steps
        .iter()
        .find(|step| step["id"].as_str() == Some("standard_dev_build"))
        .unwrap();
    assert!(
        compile["run"]
            .as_str()
            .unwrap()
            .contains("--test resident_listeners --no-run")
    );
    assert!(compile["timeout-minutes"].as_u64().unwrap() >= 20);
    assert!(smoke["timeout-minutes"].as_u64().unwrap() >= 10);
    assert!(smoke["continue-on-error"].is_null());
    let run = smoke["run"].as_str().unwrap();
    assert!(run.contains("--test resident_listeners ordinary_product_runtime_smoke -- --exact"));
    assert!(run.contains(
        "--test resident_listeners frontend::ordinary_product_watched_smoke -- --ignored --exact"
    ));
    assert!(run.contains("source \"$GITHUB_WORKSPACE/.github/scripts/sandbox-policy.sh\" full"));
    assert!(!run.contains("API_KEY"));
}

fn run(cwd: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rsi-xtask"))
        .args(arguments)
        .current_dir(cwd)
        .output()
        .expect("rsi-xtask should run")
}

#[test]
fn fixture_paths_and_minimal_installers_have_native_ci_coverage() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    for job in workflow["jobs"].as_mapping().unwrap().values() {
        for step in job["steps"].as_sequence().unwrap() {
            if step["working-directory"]
                .as_str()
                .is_some_and(|cwd| cwd != ".")
                && let Some(run) = step["run"].as_str()
            {
                for line in run.lines().filter(|line| line.contains("-- fixture-path")) {
                    assert!(
                        line.contains("$(cd \"$GITHUB_WORKSPACE\" && cargo run"),
                        "{line}"
                    );
                }
            }
        }
    }
    for job in ["lockfiles", "windows-repository-tools"] {
        let steps = workflow["jobs"][job]["steps"].as_sequence().unwrap();
        let build = steps
            .iter()
            .position(|step| {
                step["run"]
                    .as_str()
                    .is_some_and(|run| run.contains("cargo build --locked -p rsi-uninstall"))
            })
            .unwrap();
        let removal = steps
            .iter()
            .position(|step| {
                step["run"]
                    .as_str()
                    .is_some_and(|run| run.contains("apps/devtools/tests/uninstall.test.mjs"))
            })
            .unwrap();
        assert!(
            build < removal,
            "{job} must build the native tool before testing removal"
        );
        assert!(
            steps[removal]["if"]
                .as_str()
                .unwrap()
                .contains("steps.maintenance_tool.outcome == 'success'")
        );
        assert!(
            workflow["jobs"][job]["steps"]
                .as_sequence()
                .unwrap()
                .iter()
                .any(|step| {
                    step["run"]
                        .as_str()
                        .is_some_and(|run| run.contains("apps/devtools/tests/install.test.mjs"))
                        && step["timeout-minutes"].as_u64().is_some()
                        && step["if"]
                            .as_str()
                            .is_some_and(|guard| guard.contains("!cancelled()"))
                }),
            "{job} must run the isolated minimal installer tests"
        );
    }
    let desktop = workflow["jobs"]["windows-repository-tools"]["steps"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|step| {
            step["run"]
                .as_str()
                .is_some_and(|run| run.contains("-p rsi-desktop"))
        })
        .unwrap();
    assert!(desktop["timeout-minutes"].as_u64().unwrap() >= 15);
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

const DIRECT_RSI_META_AUTHORITIES: [&str; 3] = [
    "cargo clippy --locked -p rsi-meta",
    "cargo test --locked -p rsi-meta",
    "fixtures/rsi-meta/foundation-probe/Cargo.toml",
];

fn direct_rsi_meta_authorities(workflow: &str) -> Vec<&'static str> {
    DIRECT_RSI_META_AUTHORITIES
        .into_iter()
        .filter(|command| workflow.contains(command))
        .collect()
}

#[test]
fn rsi_meta_commands_are_recognized_and_require_the_repository_root() {
    let directory = tempfile::tempdir().unwrap();

    let output = run(directory.path(), &["rsi-meta", "conformance"]);
    assert!(!output.status.success());
    let error = stderr(&output);
    assert!(
        error.contains("must run from the repository root"),
        "unexpected conformance error: {error}"
    );
    assert!(!error.contains("usage: rsi-xtask"));
}

#[test]
fn rsi_meta_commands_reject_extra_arguments() {
    let output = run(repository(), &["rsi-meta", "conformance", "--unexpected"]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("usage: rsi-xtask"));
}

#[test]
fn ci_delegates_rsi_meta_enumeration_only_to_conformance() {
    let workflow = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    assert_eq!(
        workflow.matches("cargo xtask rsi-meta conformance").count(),
        2,
        "the Unix matrix and Windows job must invoke the same authority"
    );
    assert_eq!(
        direct_rsi_meta_authorities(&workflow),
        Vec::<&str>::new(),
        "CI retained a second rsi-meta authority"
    );
    assert!(
        !workflow.contains("--exclude rsi-meta"),
        "product jobs must select their packages instead of reconstructing a workspace complement"
    );
}

#[test]
fn ci_pins_rsi_meta_conformance_to_linux_x86_64_and_macos_arm64() {
    #[derive(Debug, Deserialize, Eq, PartialEq)]
    struct Runner {
        os: String,
        expected_arch: String,
    }

    #[derive(Deserialize)]
    struct Matrix {
        include: Vec<Runner>,
    }

    #[derive(Deserialize)]
    struct Strategy {
        matrix: Matrix,
    }

    #[derive(Deserialize)]
    struct Step {
        name: Option<String>,
        run: Option<String>,
    }

    #[derive(Deserialize)]
    struct Job {
        strategy: Strategy,
        steps: Vec<Step>,
    }

    #[derive(Deserialize)]
    struct Workflow {
        jobs: BTreeMap<String, serde_json::Value>,
    }

    let workflow = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: Workflow = yaml_serde::from_str(&workflow).expect("workflow YAML");
    let conformance: Job = serde_json::from_value(workflow.jobs["rsi-meta-conformance"].clone())
        .expect("rsi-meta-conformance job");
    assert_eq!(
        conformance.strategy.matrix.include,
        vec![
            Runner {
                os: "ubuntu-24.04".into(),
                expected_arch: "x86_64".into(),
            },
            Runner {
                os: "macos-15".into(),
                expected_arch: "arm64".into(),
            },
        ],
        "rsi-meta conformance must retain one pinned native runner per supported Unix architecture"
    );
    let architecture_check = conformance
        .steps
        .iter()
        .find(|step| step.name.as_deref() == Some("Verify runner architecture"))
        .and_then(|step| step.run.as_deref());
    assert_eq!(
        architecture_check,
        Some(r#"test "$(uname -m)" = "${{ matrix.expected_arch }}""#),
        "the conformance matrix must fail closed when a hosted-runner label changes architecture"
    );
}

#[test]
fn ci_exercises_every_agent_package_and_formats_the_repository_once() {
    let workflow = fs::read_to_string(repository().join(".github/workflows/ci.yml"))
        .unwrap()
        .replace("\r\n", "\n");
    assert!(workflow.contains(
        "cargo clippy --locked -p 'rsi-agent*' -p 'rsi-extension*' --all-targets -- -D warnings"
    ));
    assert!(
        workflow.contains("cargo test --locked -p 'rsi-agent*' -p 'rsi-extension*' --all-targets")
    );
    assert!(!workflow.contains(
        "cargo test --locked -p rsi-agent-session-protocol --all-targets --features serde_json/arbitrary_precision"
    ));
    let retired_protocol = ["rsi-agent", "protocol"].join("-");
    assert!(!workflow.contains(&retired_protocol));
    assert_eq!(workflow.matches("cargo fmt --all --check").count(), 1);
    let repository_tools = workflow
        .split_once("  repository-tools:\n")
        .and_then(|(_, suffix)| suffix.split_once("\n  dependency-audit:"))
        .map(|(job, _)| job)
        .expect("repository-tools job boundaries");
    assert!(
        repository_tools.contains("components: clippy, rustfmt"),
        "the job invoking cargo fmt must explicitly install rustfmt"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "This gate checks the complete Windows job composition."
)]
fn windows_clippy_checks_the_workspace_once_and_keeps_native_behavior_checks() {
    let workflow: serde_json::Value = yaml_serde::from_str(
        &fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap(),
    )
    .unwrap();
    let job = &workflow["jobs"]["windows-rsi-checks"];
    assert_eq!(job["runs-on"], "windows-2025");
    let commands = job["steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|step| step["run"].as_str())
        .map(|command| command.split_whitespace().collect::<Vec<_>>())
        .collect::<Vec<_>>();
    assert!(
        !commands
            .iter()
            .any(|command| command.starts_with(&["cargo", "check"]))
    );
    assert!(commands.iter().any(|command| {
        command.starts_with(&["cargo", "clippy"])
            && command.contains(&"--keep-going")
            && command.contains(&"--workspace")
            && whole_package_command(command, "clippy")
            && command.contains(&"--all-targets")
            && command.ends_with(&["--", "-D", "warnings"])
    }));
    assert!(
        commands.iter().any(|command| {
            whole_package_command(command, "test")
                && cargo_packages(command).contains("rsi-files-native-fs")
        }),
        "missing Windows native filesystem behavior target"
    );
    for package in [
        "rsi",
        "rsi-agent-store-sqlite",
        "rsi-storage-json",
        "rsi-storage-sqlite",
        "rsi-settings-local",
        "rsi-process-local",
        "rsi-files",
        "rsi-credentials-local",
        "rsi-acp-application",
        "rsi-media-local",
        "rsi-media-api",
        "rsi-settings-api",
        "rsi-storage-domain",
        "rsi-deploy-check",
        "rsi-installation",
        "rsi-terminal",
        "rsi-serve",
        "rsi-session",
    ] {
        assert!(
            commands.iter().any(|command| {
                command.starts_with(&["cargo", "test"])
                    && cargo_packages(command).contains(package)
                    && command.contains(&"--all-targets")
                    && command.contains(&"--no-fail-fast")
                    && whole_package_command(command, "test")
            }),
            "{package} must execute unfiltered default targets"
        );
    }
    assert!(!commands.iter().any(|command| {
        command.starts_with(&["cargo", "test"]) && command.contains(&"--workspace")
    }));
    assert_windows_architecture_admission(job);
    assert_native_test_budgets(job);
    assert_windows_tooling_gate(&workflow);
    let native = job["steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|step| step["run"].as_str())
        .find(|run| run.contains("rsi-native-tests.jsonl") && run.contains("--no-run"))
        .expect("CLI/catalog test artifacts must execute outside Cargo's Windows Job");
    assert!(
        native
            .contains("-p rsi-cli -p rsi-app-catalog --all-targets --no-run --message-format=json")
    );
    assert!(native.contains("if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }"));
    assert!(native.contains(".github/scripts/windows-native-tests.ps1 -Manifest"));
    assert!(native.contains("exit $LASTEXITCODE"));
    let worker = include_str!("../../../../.github/scripts/windows-native-tests.ps1");
    assert!(worker.contains("if (-not $artifacts.Count)"));
    assert!(worker.contains("foreach ($artifact in $artifacts)"));
    assert!(worker.contains("& $artifact.executable"));
    assert!(worker.contains("if ($LASTEXITCODE -ne 0) { $result = 1 }"));
    assert!(worker.contains("exit $result"));
    assert!(worker.contains("-ExecutionTimeLimit"));
    assert!(worker.contains("Unregister-ScheduledTask -TaskName $taskName -Confirm:$false"));
    for step in job["steps"].as_array().unwrap().iter().filter(|step| {
        step["run"].is_string()
            && step["id"] != "native_architecture"
            && step["name"] != "Enable Git long paths before checkout"
    }) {
        let prerequisite = if step["name"] == "Exercise ordinary Windows frontend watch" {
            "native_cli_tests"
        } else {
            "native_toolchain"
        };
        assert_eq!(
            step["if"],
            format!("${{{{ !cancelled() && steps.{prerequisite}.outcome == 'success' }}}}")
        );
        assert!(step["timeout-minutes"].as_u64().is_some());
    }
}

#[test]
fn workflows_fail_closed_on_pipelines_and_do_not_persist_checkout_credentials() {
    for path in [
        "ci.yml",
        "package-repository.yml",
        "performance-evidence.yml",
    ] {
        let source = fs::read_to_string(repository().join(".github/workflows").join(path)).unwrap();
        let workflow: serde_json::Value = yaml_serde::from_str(&source).unwrap();
        assert_eq!(workflow["defaults"]["run"]["shell"], "bash", "{path}");
        for (name, job) in workflow["jobs"].as_object().unwrap() {
            if job["runs-on"]
                .as_str()
                .is_some_and(|os| os.starts_with("windows-"))
            {
                assert_eq!(job["defaults"]["run"]["shell"], "pwsh", "{path}: {name}");
            }
            for step in job["steps"].as_array().unwrap() {
                if step["uses"]
                    .as_str()
                    .is_some_and(|action| action.starts_with("actions/checkout@"))
                {
                    assert_eq!(step["with"]["persist-credentials"], false, "{path}: {name}");
                }
            }
        }
    }
}

const PAIRED_WEB_CONSUMERS: [&str; 4] = [
    "web_product",
    "web_ptc",
    "web_integrations",
    "web_terminals",
];

#[cfg(unix)]
fn assert_ci_discovery_fails(id: &str, run: &str, stubs: &str, expected: i32) {
    let root = tempfile::tempdir().unwrap();
    let probe = root.path().join("probe");
    let script = format!(
        r#"source() {{ return 0; }}
consumer() {{ printf '%s' "$1" > "$RSI_TEST_PROBE"; exit 0; }}
node() {{ consumer node; }}
npm() {{ consumer npm; }}
{stubs}
{run}"#
    );
    let output = Command::new("bash")
        .args(["--noprofile", "--norc", "-eo", "pipefail", "-c", &script])
        .env("GITHUB_WORKSPACE", repository())
        .env("RUNNER_TEMP", root.path())
        .env("RSI_WEB_REPORT", root.path())
        .env("RSI_TEST_PROBE", &probe)
        .current_dir(repository().join("fixtures/rsi/web-product"))
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(expected),
        "{id}: {}",
        stderr(&output)
    );
    assert!(
        !probe.exists(),
        "{id} ran acceptance after failed discovery"
    );
}

#[cfg(unix)]
#[test]
fn web_acceptance_stops_when_bundle_discovery_fails() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: serde_json::Value = yaml_serde::from_str(&source).unwrap();
    let steps = workflow["jobs"]["rsi-meta-browser"]["steps"]
        .as_array()
        .unwrap();
    for id in PAIRED_WEB_CONSUMERS {
        let step = steps
            .iter()
            .find(|step| step["id"] == id)
            .unwrap_or_else(|| panic!("missing {id}"));
        assert_ci_discovery_fails(
            id,
            step["run"].as_str().unwrap(),
            "cargo() { if [[ $* == *'fixture-path web'* ]]; then return 29; fi; consumer cargo; }",
            29,
        );
    }
}

#[cfg(unix)]
#[test]
fn ptc_consumers_stop_when_node_lookup_fails() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: serde_json::Value = yaml_serde::from_str(&source).unwrap();
    for (job, consumer) in [
        ("rsi-meta-browser", "node ptc-verify.mjs"),
        (
            "rsi-agent",
            "-p rsi-agent-program --test runtime -- --ignored",
        ),
        ("rsi-desktop", "--ptc --restart"),
    ] {
        let run = workflow["jobs"][job]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|step| step["run"].as_str())
            .find(|run| run.contains(consumer))
            .unwrap_or_else(|| panic!("missing {consumer}"));
        let assignment = run.find("RSI_TEST_NODE=").expect("PTC requires Node");
        // Include a declaration builtin if it could mask a failed assignment.
        let from_lookup = &run[run[..assignment].rfind('\n').unwrap_or(0)..];
        assert!(from_lookup.contains(consumer));
        assert_ci_discovery_fails(
            job,
            from_lookup,
            "command() { return 31; }\ncargo() { consumer cargo; }\nxvfb-run() { consumer xvfb; }",
            31,
        );
    }
}

#[test]
fn ci_build_profiles_bound_debug_storage_for_every_job() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: serde_json::Value = yaml_serde::from_str(&source).unwrap();
    for (key, value) in [
        ("CARGO_INCREMENTAL", "0"),
        ("CARGO_PROFILE_DEV_DEBUG", "line-tables-only"),
        ("CARGO_PROFILE_TEST_DEBUG", "line-tables-only"),
    ] {
        assert_eq!(workflow["env"][key], value, "{key}");
        for (name, job) in workflow["jobs"].as_object().unwrap() {
            assert!(job["env"][key].is_null(), "{name} overrides shared {key}");
        }
    }
}

#[cfg(unix)]
#[test]
fn desktop_modes_attempt_every_surface_and_preserve_any_failure() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: serde_json::Value = yaml_serde::from_str(&source).unwrap();
    let step = workflow["jobs"]["rsi-desktop"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| {
            step["name"] == "Exercise WebKitGTK external, Profile, history and language surfaces"
        })
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let log = root.path().join("modes");
    let script = format!(
        "cargo() {{ return 0; }}\nrustup() {{ printf '/fixture/analyzer'; }}\nxvfb-run() {{ printf '%s\\n' \"$*\" >> \"$RSI_TEST_LOG\"; [[ -z $RSI_TEST_FAIL || $* != *\"--$RSI_TEST_FAIL\"* ]]; }}\n{}",
        step["run"].as_str().unwrap()
    );
    for failure in ["", "external", "language", "reload"] {
        fs::write(&log, "").unwrap();
        let output = Command::new("bash")
            .args(["--noprofile", "--norc", "-eo", "pipefail", "-c", &script])
            .env("RSI_TEST_LOG", &log)
            .env("RSI_TEST_FAIL", failure)
            .env("GITHUB_WORKSPACE", root.path())
            .env("RUNNER_TEMP", root.path())
            .output()
            .unwrap();
        assert_eq!(
            output.status.success(),
            failure.is_empty(),
            "{}",
            stderr(&output)
        );
        let calls = fs::read_to_string(&log).unwrap();
        assert_eq!(calls.lines().count(), 12);
        assert!(calls.lines().last().unwrap().ends_with("--reload"));
    }
}

#[test]
fn desktop_sandbox_policy_starts_after_distribution_builds() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: serde_json::Value = yaml_serde::from_str(&source).unwrap();
    let steps = workflow["jobs"]["rsi-desktop"]["steps"].as_array().unwrap();
    let position = |id| steps.iter().position(|step| step["id"] == id).unwrap();
    for build in ["build", "foreign"] {
        assert!(position(build) < position("sandbox"));
    }
    assert_eq!(steps[position("sandbox")]["if"], "${{ !cancelled() }}");
}

fn assert_windows_tooling_gate(workflow: &serde_json::Value) {
    let tools = &workflow["jobs"]["windows-repository-tools"];
    assert_eq!(tools["runs-on"], "windows-2025");
    assert_windows_architecture_admission(tools);
    let steps = tools["steps"].as_array().unwrap();
    assert!(
        steps
            .iter()
            .any(|step| step["run"] == "node --test fixtures/rsi/web-product/service.test.mjs")
    );
    assert!(steps.iter().any(
        |step| step["working-directory"] == "fixtures/rsi/web-product"
            && step["run"] == "npm ci --ignore-scripts"
    ));
    for package in [
        "rsi-xtask",
        "rsi-app-tools",
        "rsi-dev-control",
        "rsi-build-info",
        "rsi-desktop",
    ] {
        assert!(
            tools["steps"].as_array().unwrap().iter().any(|step| {
                let Some(command) = step["run"].as_str() else {
                    return false;
                };
                let command = command.split_whitespace().collect::<Vec<_>>();
                whole_package_command(&command, "test")
                    && command.contains(&"--no-fail-fast")
                    && command.contains(&"--all-targets")
                    && cargo_packages(&command).contains(package)
            }),
            "{package} needs native Windows tooling regression coverage"
        );
    }
}

fn assert_native_test_budgets(job: &serde_json::Value) {
    let native = job["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| {
            step["run"]
                .as_str()
                .is_some_and(|run| run.contains("-p rsi-files-native-fs"))
        })
        .unwrap();
    assert!(native["timeout-minutes"].as_u64().unwrap() >= 10);
}

fn assert_windows_architecture_admission(job: &serde_json::Value) {
    let steps = job["steps"].as_array().unwrap();
    let architecture = steps
        .iter()
        .position(|step| step["id"] == "native_architecture")
        .expect("Windows native checks must verify runner architecture");
    let toolchain = steps
        .iter()
        .position(|step| step["id"] == "native_toolchain")
        .unwrap();
    assert!(architecture < toolchain);
    assert_eq!(job["defaults"]["run"]["shell"], "pwsh");
    let command = steps[architecture]["run"].as_str().unwrap();
    assert!(command.contains("if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64')"));
    assert!(command.contains("throw "));
}

fn cargo_packages<'a>(command: &[&'a str]) -> BTreeSet<&'a str> {
    command
        .windows(2)
        .filter_map(|pair| (pair[0] == "-p").then_some(pair[1]))
        .collect()
}

#[test]
fn every_workspace_package_belongs_to_one_ci_failure_domain() {
    #[derive(Deserialize)]
    struct Workflow {
        jobs: BTreeMap<String, Job>,
    }

    #[derive(Deserialize)]
    struct Job {
        #[serde(default)]
        steps: Vec<Step>,
    }

    #[derive(Deserialize)]
    struct Step {
        run: Option<String>,
    }

    let metadata = workspace_metadata();
    let packages = metadata["packages"]
        .as_array()
        .expect("metadata packages array");
    let meta_packages = BTreeSet::from([
        "rsi-meta",
        "rsi-meta-contract",
        "rsi-meta-execution",
        "rsi-meta-native-loader",
        "rsi-meta-native",
        "rsi-meta-profile",
        "rsi-meta-scope",
    ]);
    let workflow = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: Workflow = yaml_serde::from_str(&workflow).expect("workflow YAML");
    let package_jobs = [
        "rsi-base",
        "rsi-ssh-linux",
        "rsi-ai",
        "rsi-agent",
        "rsi",
        "rsi-desktop",
        "repository-tools",
    ];
    for check in ["test", "clippy"] {
        let job_patterns = package_jobs
            .into_iter()
            .map(|job_name| {
                let patterns = workflow.jobs[job_name]
                    .steps
                    .iter()
                    .filter_map(|step| step.run.as_deref())
                    .flat_map(|command| cargo_package_patterns(command, check))
                    .collect::<BTreeSet<_>>();
                (job_name, patterns)
            })
            .collect::<BTreeMap<_, _>>();

        for package in packages {
            let name = package["name"].as_str().expect("package name");
            let manifest = Path::new(package["manifest_path"].as_str().expect("manifest path"));
            let relative = manifest
                .strip_prefix(repository())
                .expect("workspace manifest below repository");
            let mut components = relative.components();
            let owner = components
                .next()
                .and_then(|value| value.as_os_str().to_str());
            assert!(
                matches!(owner, Some("crates" | "apps")),
                "workspace package {name} escaped crates/ and apps/"
            );
            let product = components
                .next()
                .and_then(|value| value.as_os_str().to_str())
                .expect("product directory");
            if owner == Some("crates") && product == "rsi-meta" {
                assert!(
                    meta_packages.contains(name),
                    "rsi-meta package {name} is absent from the conformance authority"
                );
                continue;
            }
            let owners = job_patterns
                .iter()
                .filter(|(_, patterns)| {
                    patterns
                        .iter()
                        .any(|pattern| package_matches(pattern, name))
                })
                .map(|(job, _)| *job)
                .collect::<Vec<_>>();
            assert_eq!(
                owners.len(),
                1,
                "workspace package {name} at {} has {check} coverage in CI jobs {owners:?}",
                relative.display()
            );
        }
    }
}

fn workspace_metadata() -> serde_json::Value {
    let output = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(repository())
        .output()
        .expect("cargo metadata should run");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("cargo metadata JSON")
}

fn cargo_package_patterns(command: &str, check: &str) -> Vec<String> {
    let expanded;
    let command = if command
        .contains("source \"$GITHUB_WORKSPACE/.github/scripts/standard-packages.sh\"")
    {
        let source = fs::read_to_string(repository().join(".github/scripts/standard-packages.sh"))
            .unwrap()
            .replace("\r\n", "\n");
        let selectors = source
            .split_once("RSI_STANDARD_PACKAGE_ARGS=(\n")
            .and_then(|(_, body)| body.split_once("\n)"))
            .map(|(body, _)| body.split_whitespace().collect::<Vec<_>>().join(" "))
            .expect("standard package helper has one literal argument array");
        expanded = command.replace("\"${RSI_STANDARD_PACKAGE_ARGS[@]}\"", &selectors);
        &expanded
    } else {
        command
    };
    command
        .lines()
        .flat_map(|line| {
            let tokens = line.split_whitespace().collect::<Vec<_>>();
            if !whole_package_command(&tokens, check) {
                return Vec::new();
            }
            tokens
                .windows(2)
                .filter(|pair| pair[0] == "-p" || pair[0] == "--package")
                .map(|pair| pair[1].trim_matches(['\'', '"']).to_owned())
                .collect()
        })
        .collect()
}

fn whole_package_command(command: &[&str], check: &str) -> bool {
    if !command.starts_with(&["cargo", check]) || !command.contains(&"--all-targets") {
        return false;
    }
    let mut arguments = &command[2..];
    while let Some((argument, rest)) = arguments.split_first() {
        match *argument {
            "--locked" | "--offline" | "--all-targets" | "--all-features" | "--no-fail-fast"
            | "--keep-going" | "--workspace" => arguments = rest,
            "-p" | "--package" | "--features" | "--manifest-path" => {
                let Some((value, tail)) = rest.split_first() else {
                    return false;
                };
                if value.starts_with('-') {
                    return false;
                }
                arguments = tail;
            }
            "--" if check == "clippy" => return rest == ["-D", "warnings"],
            _ => return false,
        }
    }
    true
}
#[test]
fn targeted_preflight_does_not_reassign_whole_package_ci_ownership() {
    let preflight = "cargo test --locked -p rsi-sandbox-local --test local native_enforcement -- --ignored --exact";
    assert!(cargo_package_patterns(preflight, "test").is_empty());
    assert_eq!(
        cargo_package_patterns(
            &format!(
                "{preflight}\ncargo clippy --locked -p rsi-desktop --all-targets -- -D warnings"
            ),
            "clippy"
        ),
        vec!["rsi-desktop"]
    );
}

#[test]
fn whole_package_coverage_requires_execution_and_the_matching_check() {
    for command in [
        "cargo test -p rsi-execution --all-targets --no-run",
        "cargo test -p rsi-execution --all-targets -- --ignored",
        "cargo test -p rsi-execution --all-targets -- --list",
        "cargo test -p rsi-execution --all-targets -- --skip filtered",
        "cargo test -p rsi-execution --all-targets filtered",
        "cargo test -p rsi-execution --all-targets --lib",
        "cargo test -p rsi-execution --all-targets --help",
        "cargo test -p rsi-execution --all-targets --version",
        "cargo test -p rsi-execution --all-targets --target wasm32-unknown-unknown",
        "echo cargo test -p rsi-execution --all-targets",
        "cargo clippy -p rsi-execution --all-targets -- -D warnings",
    ] {
        assert!(cargo_package_patterns(command, "test").is_empty());
    }
    assert_eq!(
        cargo_package_patterns("cargo test -p 'rsi-execution*' --all-targets", "test"),
        ["rsi-execution*"]
    );
    let helper = "source \"$GITHUB_WORKSPACE/.github/scripts/standard-packages.sh\"";
    let command = "cargo test --locked \"${RSI_STANDARD_PACKAGE_ARGS[@]}\" --all-targets";
    assert!(cargo_package_patterns(command, "test").is_empty());
    assert!(cargo_package_patterns(&format!("{helper}\n{command} --no-run"), "test").is_empty());
    assert!(
        cargo_package_patterns(&format!("{helper}\n{command}"), "test").contains(&"rsi".to_owned())
    );
}

fn package_matches(pattern: &str, package: &str) -> bool {
    pattern
        .strip_suffix('*')
        .map_or_else(|| package == pattern, |prefix| package.starts_with(prefix))
}

#[test]
fn ci_events_separate_pull_requests_main_pushes_and_manual_runs() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    let events = workflow["on"].as_mapping().unwrap();
    assert_eq!(
        events
            .keys()
            .map(|key| key.as_str().unwrap())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["pull_request", "push", "workflow_dispatch"])
    );
    assert_eq!(workflow["on"]["push"]["branches"][0].as_str(), Some("main"));
    assert_eq!(
        workflow["on"]["push"]["branches"]
            .as_sequence()
            .unwrap()
            .len(),
        1
    );
    assert!(workflow["on"]["pull_request"].is_null());
    assert!(workflow["on"]["workflow_dispatch"].is_null());
    assert_eq!(
        workflow["concurrency"]["group"].as_str(),
        Some(
            "${{ github.workflow }}-${{ github.event_name }}-${{ github.event.pull_request.number || github.ref }}"
        )
    );
    assert_eq!(
        workflow["concurrency"]["cancel-in-progress"].as_bool(),
        Some(true)
    );
    let documentation = workflow["jobs"]["documentation"]["steps"]
        .as_sequence()
        .unwrap();
    for command in [
        "cargo xtask verify-docs --structure-only",
        "cargo xtask verify-architecture",
        "cargo xtask verify-agent-notes",
    ] {
        let verify = documentation
            .iter()
            .find(|step| step["run"].as_str() == Some(command))
            .unwrap();
        assert!(verify["if"].as_str().unwrap().contains("!cancelled()"));
    }
    let protocols = documentation
        .iter()
        .find(|step| step["name"].as_str() == Some("Verify explicit protocol declarations"))
        .unwrap();
    assert_eq!(
        protocols["run"].as_str(),
        Some("cargo xtask verify-protocols")
    );
    assert!(protocols["env"].is_null());
    assert_eq!(protocols["timeout-minutes"].as_u64(), Some(5));
    assert_eq!(
        protocols["if"].as_str(),
        Some("${{ !cancelled() && steps.docs_setup.outcome == 'success' }}")
    );
    assert!(protocols["continue-on-error"].is_null());
    let notes = documentation
        .iter()
        .find(|step| step["name"].as_str() == Some("Verify Agent Notes"))
        .unwrap();
    assert_eq!(
        notes["env"]["RSI_AGENT_NOTES_BASE"].as_str(),
        Some("${{ steps.notes_base.outputs.base }}")
    );
}

#[test]
#[cfg(unix)]
fn ci_audit_selects_only_tracked_lockfiles_and_fetches_each_dependency_graph() {
    use std::os::unix::fs::PermissionsExt;

    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    let steps = workflow["jobs"]["dependency-audit"]["steps"]
        .as_sequence()
        .unwrap();
    let audit = steps
        .iter()
        .find(|step| step["name"].as_str() == Some("Audit every committed Cargo lockfile"))
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    for path in [
        "Cargo.lock",
        "nested with spaces/Cargo.lock",
        "untracked/Cargo.lock",
        "target/Cargo.lock",
    ] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "fixture").unwrap();
    }
    assert!(
        Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .args(["add", "Cargo.lock", "nested with spaces/Cargo.lock"])
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    let cargo = bin.join("cargo");
    fs::write(&cargo, "#!/usr/bin/env python3\nimport json, sys\nprint(json.dumps([arg.removeprefix('./') for arg in sys.argv[1:]]))\n").unwrap();
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let output = Command::new("bash")
        .args([
            "--noprofile",
            "--norc",
            "-e",
            "-o",
            "pipefail",
            "-c",
            audit["run"].as_str().unwrap(),
        ])
        .current_dir(root)
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    let calls = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Vec<String>>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        calls,
        vec![
            vec!["audit", "--file", "Cargo.lock"],
            vec!["audit", "--file", "nested with spaces/Cargo.lock"],
        ]
    );
}

#[test]
fn ci_required_aggregates_every_independent_job_result() {
    #[derive(Deserialize)]
    struct Workflow {
        jobs: BTreeMap<String, Job>,
    }

    #[derive(Deserialize)]
    struct Job {
        #[serde(rename = "if")]
        condition: Option<String>,
        #[serde(default)]
        needs: Vec<String>,
        #[serde(default)]
        steps: Vec<Step>,
    }

    #[derive(Deserialize)]
    struct Step {
        name: Option<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        shell: Option<String>,
        run: Option<String>,
    }

    let workflow = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: Workflow = yaml_serde::from_str(&workflow).expect("workflow YAML");
    let all_jobs = workflow
        .jobs
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    let expected = all_jobs
        .iter()
        .copied()
        .filter(|job| *job != "ci-required")
        .collect::<BTreeSet<_>>();
    let aggregate = workflow.jobs.get("ci-required").expect("ci-required job");
    assert_eq!(aggregate.condition.as_deref(), Some("always()"));
    let needs = aggregate
        .needs
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    assert_eq!(
        aggregate.needs.len(),
        needs.len(),
        "ci-required repeats one of its needed jobs"
    );
    assert_eq!(needs, expected, "ci-required omitted or invented a job");

    let contract = aggregate
        .steps
        .iter()
        .find(|step| step.name.as_deref() == Some("Require every CI contract"))
        .expect("aggregate contract step");
    assert_eq!(
        contract.env,
        BTreeMap::from([("NEEDS_JSON".into(), "${{ toJSON(needs) }}".into())]),
        "the aggregate consumes every result without a second job inventory"
    );
    assert_eq!(contract.shell.as_deref(), Some("python3 {0}"));
    let run = contract.run.as_deref().expect("aggregate contract script");
    let execute = |input: &serde_json::Value| {
        Command::new("python3")
            .args(["-c", run])
            .env("NEEDS_JSON", input.to_string())
            .output()
            .expect("run the workflow's aggregate script")
    };
    let successful: serde_json::Value = expected
        .iter()
        .map(|job| ((*job).to_owned(), serde_json::json!({"result": "success"})))
        .collect::<serde_json::Map<_, _>>()
        .into();
    let output = execute(&successful);
    assert!(output.status.success(), "{}", stderr(&output));
    for job in &expected {
        assert!(String::from_utf8_lossy(&output.stdout).contains(job));
        for result in [
            serde_json::json!({"result": "failure"}),
            serde_json::json!({"result": "cancelled"}),
            serde_json::json!({"result": "skipped"}),
            serde_json::json!({"result": "unknown"}),
            serde_json::json!({"result": null}),
            serde_json::json!({}),
        ] {
            let mut input = successful.clone();
            input[job] = result;
            assert!(!execute(&input).status.success(), "accepted {input}");
        }
    }
    assert!(!execute(&serde_json::json!({})).status.success());
}

#[test]
fn ci_frontend_smoke_retains_the_required_sandbox_policy_until_exit() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    let steps = workflow["jobs"]["rsi"]["steps"].as_sequence().unwrap();
    let step = steps
        .iter()
        .find(|step| {
            step["run"].as_str().is_some_and(|run| {
                run.contains("cargo run --locked -p rsi-app-tools -- fixture-dev tui --smoke")
            })
        })
        .expect("product CI exercises the actual development launcher");
    let condition = step["if"].as_str().unwrap();
    for prerequisite in [
        "!cancelled()",
        "runner.os == 'Linux'",
        "steps.standard_build.outcome == 'success'",
    ] {
        assert!(
            condition.contains(prerequisite),
            "smoke omitted prerequisite: {prerequisite}"
        );
    }
    let run = step["run"].as_str().unwrap();
    let smoke = run
        .find("cargo run --locked -p rsi-app-tools -- fixture-dev tui --smoke")
        .unwrap();
    let setup = "source \"$GITHUB_WORKSPACE/.github/scripts/sandbox-policy.sh\" full";
    assert!(
        run.find(setup).is_some_and(|index| index < smoke),
        "development smoke needs scoped backend policy: {setup}"
    );
}

#[test]
fn ci_native_acceptance_requires_exact_tests_and_owning_runtime() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    for (job, name) in [
        (
            "rsi-base",
            "host_does_not_shorten_client_setup_and_close_phase_budgets",
        ),
        ("rsi-base", "tests::native_sandbox_private_git_comparison"),
        (
            "rsi",
            "browser::session_browser_real_http_ws_nodes_images_and_presentation_detach",
        ),
    ] {
        let steps = workflow["jobs"][job]["steps"].as_sequence().unwrap();
        let step = steps
            .iter()
            .find(|step| step["run"].as_str().is_some_and(|run| run.contains(name)))
            .unwrap();
        let command = step["run"].as_str().unwrap();
        let listing = format!(
            "{name} -- --ignored --exact --list | rg --fixed-strings --line-regexp '{name}: test'"
        );
        let execution = format!("{name} -- --ignored --exact\n");
        assert!(command.find(&listing).unwrap() < command.find(&execution).unwrap());
        assert!(
            step["if"]
                .as_str()
                .unwrap()
                .contains("runner.os == 'Linux'")
        );
        assert!(step["continue-on-error"].is_null());
        if job == "rsi" {
            assert!(
                step["if"]
                    .as_str()
                    .unwrap()
                    .contains("steps.browser_runtime_setup.outcome == 'success'")
            );
        }
    }
}

#[test]
fn ci_standard_package_selection_is_shared_without_shell_glob_expansion() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    let steps = workflow["jobs"]["rsi"]["steps"].as_sequence().unwrap();
    for name in [
        "Lint standard rsi",
        "Compile standard rsi tests",
        "Exercise standard rsi on Linux",
        "Exercise standard rsi on macOS",
    ] {
        let step = steps
            .iter()
            .find(|step| step["name"].as_str() == Some(name))
            .unwrap();
        let command = step["run"].as_str().unwrap();
        assert!(
            command.contains("source \"$GITHUB_WORKSPACE/.github/scripts/standard-packages.sh\"")
        );
        if name == "Exercise standard rsi on Linux" {
            assert!(command.contains("cargo test --locked -p rsi-plugin-host "));
        }
        assert!(command.contains("\"${RSI_STANDARD_PACKAGE_ARGS[@]}\""));
    }
}

#[test]
fn scheduled_parser_campaigns_retain_only_provenance_and_fixed_failure_inputs() {
    let source =
        fs::read_to_string(repository().join(".github/workflows/performance-evidence.yml"))
            .unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    let steps = workflow["jobs"]["parser-check"]["steps"]
        .as_sequence()
        .unwrap();
    for target in ["apply_patch", "mcp_frame"] {
        let step = steps
            .iter()
            .find(|step| {
                step["run"]
                    .as_str()
                    .is_some_and(|run| run.contains(&format!("campaign.py {target} ")))
            })
            .unwrap();
        assert!(step["if"].as_str().unwrap().contains("!cancelled()"));
        assert!(
            step["if"]
                .as_str()
                .unwrap()
                .contains("steps.fuzz_setup.outcome == 'success'")
        );
        assert!(step["continue-on-error"].is_null());
    }
    let upload = steps
        .iter()
        .find(|step| {
            step["uses"]
                .as_str()
                .is_some_and(|uses| uses.starts_with("actions/upload-artifact@"))
        })
        .unwrap();
    assert_eq!(upload["if"].as_str(), Some("always()"));
    let paths: Vec<_> = upload["with"]["path"].as_str().unwrap().lines().collect();
    assert_eq!(paths.len(), 4);
    assert!(
        paths
            .iter()
            .all(|path| path.ends_with("/metadata.json") || path.ends_with("/failure.bin"))
    );
}

#[test]
fn ci_job_deadlines_cover_step_budgets_within_the_hosted_runner_limit() {
    let workflow = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    assert_ci_job_deadlines(&workflow);
}

#[test]
fn ci_job_deadlines_accept_the_hosted_runner_ceiling() {
    assert_ci_job_deadlines(
        "jobs:
  bounded:
    timeout-minutes: 360
    steps:
      - run: cargo test
        timeout-minutes: 350
  unbounded:
    timeout-minutes: 360
    steps:
      - run: cargo test
",
    );
}

#[test]
#[should_panic(expected = "fixture job budget 361m exceeds the 360m GitHub-hosted runner limit")]
fn ci_job_deadlines_reject_over_limit_despite_sufficient_headroom() {
    assert_ci_job_deadlines(
        "jobs:
  fixture:
    timeout-minutes: 361
    steps:
      - run: cargo test
        timeout-minutes: 350
",
    );
}

#[test]
#[should_panic(expected = "fixture job budget 361m exceeds the 360m GitHub-hosted runner limit")]
fn ci_job_deadlines_reject_over_limit_without_explicit_step_budgets() {
    assert_ci_job_deadlines(
        "jobs:
  fixture:
    timeout-minutes: 361
    steps:
      - run: cargo test
",
    );
}

fn assert_ci_job_deadlines(workflow: &str) {
    #[derive(Deserialize)]
    struct Workflow {
        jobs: BTreeMap<String, Job>,
    }

    #[derive(Deserialize)]
    struct Job {
        #[serde(rename = "timeout-minutes")]
        timeout_minutes: Option<u64>,
        #[serde(default)]
        steps: Vec<Step>,
    }

    #[derive(Deserialize)]
    struct Step {
        run: Option<String>,
        #[serde(rename = "timeout-minutes")]
        timeout_minutes: Option<u64>,
    }

    let workflow: Workflow = yaml_serde::from_str(workflow).expect("workflow YAML");
    for (name, job) in workflow.jobs {
        if let Some(job_budget) = job.timeout_minutes {
            assert!(
                job_budget <= 360,
                "{name} job budget {job_budget}m exceeds the 360m GitHub-hosted runner limit"
            );
        }
        let explicit_step_budget = job
            .steps
            .iter()
            .filter_map(|step| step.timeout_minutes)
            .sum::<u64>();
        if name == "rsi-meta-browser" {
            assert!(
                job.steps
                    .iter()
                    .filter(|step| step.run.is_some())
                    .all(|step| step.timeout_minutes.is_some()),
                "browser commands require explicit deadlines"
            );
        }
        if explicit_step_budget == 0 {
            continue;
        }
        let job_budget = job
            .timeout_minutes
            .unwrap_or_else(|| panic!("{name} has bounded steps but no job deadline"));
        assert!(
            job_budget >= explicit_step_budget + 10,
            "{name} job budget {job_budget}m does not cover {explicit_step_budget}m of explicit steps plus 10m setup headroom"
        );
    }
}

#[test]
fn direct_foundation_probe_invocation_is_a_second_ci_authority() {
    let workflow =
        "cargo run --locked --manifest-path fixtures/rsi-meta/foundation-probe/Cargo.toml";
    assert_eq!(
        direct_rsi_meta_authorities(workflow),
        vec!["fixtures/rsi-meta/foundation-probe/Cargo.toml"]
    );
}

#[test]
fn gui_jobs_exercise_document_types_and_native_failure_boundaries() {
    #[derive(Deserialize)]
    struct Workflow {
        jobs: BTreeMap<String, Job>,
    }
    #[derive(Deserialize)]
    struct Job {
        steps: Vec<Step>,
    }
    #[derive(Deserialize)]
    struct Step {
        run: Option<String>,
    }
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: Workflow = yaml_serde::from_str(&source).unwrap();
    let scripts = |name: &str| {
        workflow.jobs[name]
            .steps
            .iter()
            .filter_map(|step| step.run.as_deref())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let browser = scripts("rsi-meta-browser");
    for command in [
        "npm --prefix ../../../apps/web run typecheck",
        "npm --prefix ../../../apps/web test",
    ] {
        assert!(
            browser.contains(command),
            "document check omitted: {command}"
        );
    }
    let desktop = scripts("rsi-desktop");
    for seam in [
        "fixtures/rsi/desktop-admission/Cargo.toml",
        "--foreign-bundle",
        "--close-timeout",
        "--close-veto",
        "--restart",
        "--refresh-during-click",
    ] {
        assert!(desktop.contains(seam), "native boundary omitted: {seam}");
    }
}

#[test]
fn evaluation_evidence_is_independent_of_standard_tests_and_always_retained() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    let jobs = workflow["jobs"].as_mapping().unwrap();
    let steps = jobs
        .values()
        .find_map(|job| {
            let steps = job["steps"].as_sequence()?;
            steps
                .iter()
                .any(|step| step["id"].as_str() == Some("session_eval_build"))
                .then_some(steps)
        })
        .unwrap();
    let evaluation = steps
        .iter()
        .find(|step| {
            step["run"]
                .as_str()
                .is_some_and(|run| run.contains("session_api.py --self-test"))
        })
        .unwrap();
    let run = evaluation["run"].as_str().unwrap();
    assert!(!run.contains("cargo test") && !run.contains("dev tui"));
    assert!(
        !run.contains("python-tests.py"),
        "eval unit failures must not suppress oracle/API evidence"
    );
    let unit = steps
        .iter()
        .find(|step| {
            step["run"]
                .as_str()
                .is_some_and(|run| run.contains("python-tests.py crates/rsi/core/eval"))
        })
        .unwrap();
    assert!(unit["if"].as_str().unwrap().contains("!cancelled()"));
    assert!(evaluation["if"].as_str().unwrap().contains("!cancelled()"));
    assert!(evaluation["timeout-minutes"].as_u64().unwrap() >= 3 * 8 + 20);
    let upload = steps
        .iter()
        .find(|step| step["with"]["name"].as_str() == Some("rsi-session-api-evaluation"))
        .unwrap();
    assert!(upload["if"].as_str().unwrap().contains("always()"));
    assert!(
        upload["with"]["path"]
            .as_str()
            .unwrap()
            .contains("rsi-session-api-evaluation")
    );
}

#[test]
fn paired_web_consumers_have_independent_failure_domains() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    let steps = workflow["jobs"]["rsi-meta-browser"]["steps"]
        .as_sequence()
        .unwrap();
    let step = |id| {
        steps
            .iter()
            .find(|step| step["id"].as_str() == Some(id))
            .unwrap()
    };
    let ptc = step("web_ptc")["run"].as_str().unwrap();
    assert!(ptc.contains("node ptc-verify.mjs"));
    assert!(ptc.contains("$RUNNER_TEMP/rsi-web-evidence/ptc"));
    let harness = step("web_harness");
    assert_eq!(
        harness["working-directory"].as_str(),
        Some("fixtures/rsi/web-product")
    );
    assert!(
        harness["run"]
            .as_str()
            .unwrap()
            .contains("npm ci --ignore-scripts")
    );
    let build = step("web_build");
    assert!(build["run"].as_str().unwrap().contains(
        "cargo run --locked -p rsi-app-tools -- fixture-dist web --edition full --debug"
    ));
    assert!(!build["run"].as_str().unwrap().contains("sudo sysctl"));
    let readiness = step("web_readiness");
    let condition = readiness["if"].as_str().unwrap();
    assert!(condition.contains("!cancelled()"));
    assert!(condition.contains("steps.browsers.outcome == 'success'"));
    assert!(condition.contains("steps.web_harness.outcome == 'success'"));
    assert!(!condition.contains("steps.web_build"));
    let command = readiness["run"].as_str().unwrap();
    assert!(
        command.contains("node --test task-checks.test.mjs ../desktop-product/readiness.test.mjs")
    );
    assert!(command.contains("evidence.test.mjs"));
    assert!(command.contains("../../../crates/rsi/browser/runtime/proxy-flow.test.mjs"));
    assert!(command.contains("tee \"$RUNNER_TEMP/rsi-browser-logs/web_readiness.log\""));
    for id in PAIRED_WEB_CONSUMERS {
        let consumer = step(id);
        let condition = consumer["if"].as_str().unwrap();
        assert!(condition.contains("!cancelled()"));
        assert!(condition.contains("steps.web_build.outcome == 'success'"));
        assert!(condition.contains("steps.web_harness.outcome == 'success'"));
        for other in PAIRED_WEB_CONSUMERS.into_iter().chain(["web_readiness"]) {
            assert!(
                !condition.contains(&format!("steps.{other}.outcome")),
                "{id} depends on {other}"
            );
        }
        assert!(
            consumer["run"]
                .as_str()
                .unwrap()
                .contains("source \"$GITHUB_WORKSPACE/.github/scripts/sandbox-policy.sh\" full")
        );
    }
    let product = step("web_product")["run"].as_str().unwrap();
    assert!(product.contains("npm test"));
    assert!(!product.contains("workbench-reference"));
    assert!(!product.contains("provenance.test.mjs"));
    let probes = step("web_integrations")["run"].as_str().unwrap();
    assert!(probes.contains("cargo run --locked -p rsi-app-tools -- fixture-dist addon-workbench"));
    assert!(probes.contains("--ignored --exact --list"));
    assert!(!product.contains("dist addon-workbench"));
}

#[test]
fn paired_addon_archive_retains_evidence_without_frozen_executables() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    let steps = workflow["jobs"]["rsi-meta-browser"]["steps"]
        .as_sequence()
        .unwrap();
    let archive = steps
        .iter()
        .find(|step| step["with"]["name"] == "rsi-addon-paired-evidence")
        .unwrap();
    let paths = archive["with"]["path"].as_str().unwrap();
    assert!(
        paths
            .lines()
            .any(|path| path == "${{ runner.temp }}/rsi-addon-paired-evidence")
    );
    for binary in ["paired-workbench-addon", "browser/workbench-addon"] {
        assert!(
            paths.lines().any(|path| path
                == format!("!${{{{ runner.temp }}}}/rsi-addon-paired-evidence/{binary}"))
        );
    }
}

#[test]
fn paired_web_failures_publish_evidence_before_integration_probes() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    let steps = workflow["jobs"]["rsi-meta-browser"]["steps"]
        .as_sequence()
        .unwrap();
    let step = |id| {
        steps
            .iter()
            .find(|step| step["id"].as_str() == Some(id))
            .unwrap()
    };
    let probes_index = steps
        .iter()
        .position(|step| step["id"] == "web_integrations")
        .unwrap();
    let build_index = steps
        .iter()
        .position(|step| step["id"] == "web_build")
        .unwrap();
    for (id, artifact, log) in [
        (
            "web_readiness",
            "rsi-fixture-readiness-failure-log",
            "web_readiness.log",
        ),
        (
            "web_product",
            "rsi-web-product-failure-evidence",
            "web_product.log",
        ),
        ("web_ptc", "rsi-ptc-failure-evidence", "web_ptc.log"),
    ] {
        let consumer_index = steps.iter().position(|step| step["id"] == id).unwrap();
        let log_index = steps
            .iter()
            .position(|step| step["with"]["name"] == artifact)
            .unwrap();
        let next_expensive_step = if id == "web_readiness" {
            build_index
        } else {
            probes_index
        };
        assert!(consumer_index < log_index && log_index < next_expensive_step);
        assert_eq!(
            steps[log_index]["if"].as_str().unwrap(),
            format!("${{{{ !cancelled() && steps.{id}.outcome == 'failure' }}}}")
        );
        assert!(
            step(id)["run"]
                .as_str()
                .unwrap()
                .contains(&format!("tee \"$RUNNER_TEMP/rsi-browser-logs/{log}\""))
        );
        assert!(
            steps[log_index]["with"]["path"]
                .as_str()
                .unwrap()
                .lines()
                .any(|line| line == format!("${{{{ runner.temp }}}}/rsi-browser-logs/{log}"))
        );
    }
    let archive_path = |name| {
        steps
            .iter()
            .find(|step| step["with"]["name"] == name)
            .unwrap()["with"]["path"]
            .as_str()
            .unwrap()
    };
    let ptc_archive = archive_path("rsi-ptc-failure-evidence");
    let product_archive = archive_path("rsi-web-product-failure-evidence");
    for suffix in [
        "**/failure*",
        "**/*-failure*",
        "**/*-source-pointer.json",
        "**/binary.json",
    ] {
        assert!(
            product_archive.lines().any(|line| {
                line == format!("${{{{ runner.temp }}}}/rsi-web-evidence/{suffix}")
            })
        );
    }
    assert!(
        ptc_archive
            .lines()
            .any(|line| line == "${{ runner.temp }}/rsi-web-evidence/ptc")
    );
    for archive in [ptc_archive, archive_path("rsi-web-evidence")] {
        assert!(
            archive
                .lines()
                .any(|line| line == "!${{ runner.temp }}/rsi-web-evidence/ptc/rsi")
        );
    }
}

#[test]
fn browser_acceptance_has_explicit_independent_prerequisites_and_outcomes() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    let steps = workflow["jobs"]["rsi-meta-browser"]["steps"]
        .as_sequence()
        .unwrap();
    for step in steps.iter().filter(|step| {
        step["run"]
            .as_str()
            .is_some_and(|run| run.contains("npm test"))
    }) {
        let id = step["id"]
            .as_str()
            .expect("every browser test step needs a recorded ID");
        let condition = step["if"].as_str().unwrap();
        for prerequisite in [
            "!cancelled()",
            "steps.bindings.outcome == 'success'",
            "steps.browsers.outcome == 'success'",
        ] {
            assert!(
                condition.contains(prerequisite),
                "{id} omitted {prerequisite}"
            );
        }
        if id == "web_product" {
            assert!(condition.contains("steps.web_native.outcome == 'success'"));
        }
        assert!(!condition.contains("steps.controllers.outcome"));
        assert!(!condition.contains("success()"));
    }
    let outcomes = steps
        .iter()
        .find(|step| step["name"].as_str() == Some("Record browser step outcomes"))
        .unwrap();
    assert_eq!(outcomes["if"].as_str(), Some("always()"));
    let run = outcomes["run"].as_str().unwrap();
    assert!(run.contains("outcomes.json"));
    assert!(run.contains("results.json"));
    #[cfg(unix)]
    {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("rsi-web-evidence")).unwrap();
        let execute = || {
            std::process::Command::new("bash").args(["-c",run])
            .env("RUNNER_TEMP",root.path()).env("PRODUCT_OUTCOME","success")
            .env("STEP_OUTCOMES",r#"{"web_product":{"outcome":"success","conclusion":"success","outputs":{"secret":"must-not-copy"}}}"#)
            .output().unwrap()
        };
        assert!(
            !execute().status.success(),
            "an empty report directory is not acceptance evidence"
        );
        fs::write(root.path().join("rsi-web-evidence/results.json"),r#"{"results":[{"browser":"chromium","status":"passed"},{"browser":"firefox","status":"failed"}]}"#).unwrap();
        assert!(
            !execute().status.success(),
            "both browser results must pass"
        );
        fs::write(root.path().join("rsi-web-evidence/results.json"),r#"{"results":[{"browser":"chromium","status":"passed"},{"browser":"firefox","status":"passed"}]}"#).unwrap();
        assert!(execute().status.success());
        let retained =
            fs::read_to_string(root.path().join("rsi-browser-logs/outcomes.json")).unwrap();
        assert!(!retained.contains("must-not-copy"));
        assert!(!retained.contains("outputs"));
    }
}

#[cfg(unix)]
#[test]
fn audit_command_collects_every_lockfile_and_preserves_any_failure() {
    use std::os::unix::fs::PermissionsExt as _;
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    let step = workflow["jobs"]["dependency-audit"]["steps"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|step| step["name"].as_str() == Some("Audit every committed Cargo lockfile"))
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    for (name, body) in [
        (
            "git",
            "#!/bin/sh\nprintf 'one/Cargo.lock\\0two/Cargo.lock\\0'\n[ \"$RSI_TEST_FAIL\" != git ]\n",
        ),
        (
            "cargo",
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$RSI_TEST_LOG\"\ncase \"$*\" in *\"$RSI_TEST_FAIL\"*) exit 1;; esac\n",
        ),
    ] {
        let path = root.path().join(name);
        fs::write(&path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    for (failure, success) in [
        ("./Cargo.lock", false),
        ("one/Cargo.lock", false),
        ("two/Cargo.lock", false),
        ("git", false),
        ("never-match", true),
    ] {
        let log = root.path().join("calls");
        fs::write(&log, "").unwrap();
        let output = std::process::Command::new("bash")
            .args(["-e", "-o", "pipefail", "-c", step["run"].as_str().unwrap()])
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    root.path().display(),
                    std::env::var("PATH").unwrap()
                ),
            )
            .env("RSI_TEST_LOG", &log)
            .env("RSI_TEST_FAIL", failure)
            .output()
            .unwrap();
        assert_eq!(output.status.success(), success);
        assert_eq!(
            fs::read_to_string(log).unwrap().lines().collect::<Vec<_>>(),
            [
                "audit --file ./Cargo.lock",
                "audit --file one/Cargo.lock",
                "audit --file two/Cargo.lock",
            ]
        );
    }
}

#[test]
fn ci_baseline_script_fetches_exact_nonancestor_commits_and_rejects_missing_input() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    let steps = workflow["jobs"]["documentation"]["steps"]
        .as_sequence()
        .unwrap();
    let script = steps
        .iter()
        .find(|step| step["id"].as_str() == Some("notes_base"))
        .unwrap()["run"]
        .as_str()
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let origin = temp.path().join("origin.git");
    let source = temp.path().join("source");
    let checkout = temp.path().join("checkout");
    fs::create_dir(&source).unwrap();
    let git = |cwd: &std::path::Path, args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", stderr(&output));
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git(temp.path(), &["init", "--bare", origin.to_str().unwrap()]);
    git(&source, &["init", "-b", "main"]);
    git(&source, &["config", "user.name", "Fixture"]);
    git(
        &source,
        &["config", "user.email", "fixture@example.invalid"],
    );
    git(&source, &["commit", "--allow-empty", "-m", "initial"]);
    let initial = git(&source, &["rev-parse", "HEAD"]);
    git(
        &source,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&source, &["push", "origin", "main"]);
    git(
        temp.path(),
        &[
            "clone",
            "--depth=1",
            "--single-branch",
            "-b",
            "main",
            &format!(
                "file:///{}",
                origin
                    .to_string_lossy()
                    .replace('\\', "/")
                    .trim_start_matches('/')
            ),
            checkout.to_str().unwrap(),
        ],
    );
    git(&source, &["checkout", "--orphan", "previous"]);
    git(
        &source,
        &["commit", "--allow-empty", "-m", "force predecessor"],
    );
    let previous = git(&source, &["rev-parse", "HEAD"]);
    git(&source, &["push", "origin", "previous"]);
    let run = |event: &str, sha: &str, succeeds: bool| {
        let receipt = temp.path().join("output");
        fs::write(&receipt, "").unwrap();
        let output = Command::new("python3")
            .args(["-c", script])
            .current_dir(&checkout)
            .env("NOTES_EVENT", event)
            .env("NOTES_PR_BASE", sha)
            .env("NOTES_PUSH_BEFORE", sha)
            .env("GITHUB_OUTPUT", &receipt)
            .output()
            .unwrap();
        assert_eq!(output.status.success(), succeeds, "{}", stderr(&output));
        fs::read_to_string(receipt).unwrap()
    };
    assert_eq!(
        run("pull_request", &initial, true),
        format!("base={initial}\n")
    );
    assert_eq!(run("push", &previous, true), format!("base={previous}\n"));
    assert_eq!(
        run("workflow_dispatch", "", true),
        format!("base={initial}\n")
    );
    assert_eq!(
        run("push", &"0".repeat(40), true),
        format!("base={}\n", "0".repeat(40))
    );
    for (event, sha) in [
        ("push", ""),
        ("pull_request", ""),
        ("push", "1111111111111111111111111111111111111111"),
        ("pull_request", "0000000000000000000000000000000000000000"),
    ] {
        assert!(run(event, sha, false).is_empty());
    }
}

#[test]
fn ci_guard_step_references_resolve_to_unique_steps() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    assert!(ci_guard_step_errors(&workflow).is_empty());
    for (job, id) in [
        ("rsi-ssh-linux", "ssh_setup"),
        ("rsi-ssh-linux", "ssh_prerequisites"),
        ("rsi-ssh-linux", "ssh_helper_build"),
        ("rsi-ssh-linux", "ssh_native"),
        ("rsi-base", "base_setup"),
    ] {
        for replacement in [None, Some("renamed")] {
            let mut broken = workflow.clone();
            let steps = broken["jobs"][job]["steps"].as_sequence_mut().unwrap();
            let step = steps
                .iter_mut()
                .find(|step| step["id"].as_str() == Some(id))
                .unwrap();
            step["id"] = replacement.map_or(yaml_serde::Value::Null, Into::into);
            assert!(!ci_guard_step_errors(&broken).is_empty(), "{job}: {id}");
        }
    }
    let mut duplicate = workflow.clone();
    let steps = duplicate["jobs"]["rsi-base"]["steps"]
        .as_sequence_mut()
        .unwrap();
    steps[0]["id"] = "base_setup".into();
    assert!(!ci_guard_step_errors(&duplicate).is_empty());
}

fn ci_guard_step_errors(workflow: &yaml_serde::Value) -> Vec<String> {
    let mut errors = Vec::new();
    for (job, value) in workflow["jobs"].as_mapping().unwrap() {
        let Some(steps) = value["steps"].as_sequence() else {
            continue;
        };
        let mut ids = std::collections::BTreeSet::new();
        for id in steps.iter().filter_map(|step| step["id"].as_str()) {
            if !ids.insert(id) {
                errors.push(format!("{job:?}: duplicate step {id}"));
            }
        }
        for condition in steps.iter().filter_map(|step| step["if"].as_str()) {
            for reference in condition.split("steps.").skip(1) {
                let id = reference.split('.').next().unwrap();
                if !ids.contains(id) {
                    errors.push(format!("{job:?}: unresolved guard step {id}"));
                }
            }
        }
    }
    errors
}

#[test]
fn native_verification_depends_on_toolchain_not_cache_success() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    for job in workflow["jobs"].as_mapping().unwrap().values() {
        let Some(steps) = job["steps"].as_sequence() else {
            continue;
        };
        for id in ["docs_setup", "base_setup", "native_setup"] {
            let Some(setup) = steps.iter().find(|step| step["id"].as_str() == Some(id)) else {
                continue;
            };
            assert!(
                setup["uses"]
                    .as_str()
                    .unwrap()
                    .starts_with("dtolnay/rust-toolchain@")
            );
            // A skipped consumer must not erase a prerequisite failure from the job result.
            assert!(job["continue-on-error"].is_null());
            assert!(setup["continue-on-error"].is_null());
            if id == "docs_setup" {
                continue;
            }
            let cache = steps
                .iter()
                .find(|step| {
                    step["uses"]
                        .as_str()
                        .is_some_and(|uses| uses.starts_with("Swatinem/rust-cache@"))
                })
                .unwrap();
            assert!(cache["id"].is_null());
            assert!(cache["continue-on-error"].is_null());
            for step in steps.iter().filter(|step| {
                step["if"]
                    .as_str()
                    .is_some_and(|condition| condition.contains(id))
            }) {
                assert!(step["if"].as_str().unwrap().contains("!cancelled()"));
            }
        }
    }
}

#[test]
fn ssh_native_prerequisites_have_owned_ids_guards_and_timeouts() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    let steps = workflow["jobs"]["rsi-ssh-linux"]["steps"]
        .as_sequence()
        .unwrap();
    for (name, id) in [
        (
            "Install isolated Linux SSH prerequisites",
            "ssh_prerequisites",
        ),
        ("Build receipt-compatible static helper", "ssh_helper_build"),
        ("Verify native manager and namespace support", "ssh_native"),
    ] {
        let step = steps
            .iter()
            .find(|step| step["name"].as_str() == Some(name))
            .unwrap();
        assert_eq!(step["id"].as_str(), Some(id));
    }
    let setup = steps
        .iter()
        .find(|step| step["id"].as_str() == Some("ssh_setup"))
        .unwrap();
    assert!(
        setup["uses"]
            .as_str()
            .unwrap()
            .starts_with("dtolnay/rust-toolchain@")
    );
    assert_eq!(setup["with"]["toolchain"].as_str(), Some("1.97.0"));
    for step in steps.iter().take(4) {
        assert!(step["timeout-minutes"].as_u64().is_some());
    }
    let native = steps
        .iter()
        .find(|step| step["id"].as_str() == Some("ssh_native"))
        .unwrap();
    assert!(native["timeout-minutes"].as_u64().is_some());
    assert!(native["continue-on-error"].is_null());
    let condition = native["if"].as_str().unwrap();
    assert!(condition.contains("!cancelled()"));
    assert!(!condition.contains("ssh_helper_build"));
    for prerequisite in ["ssh_setup", "ssh_prerequisites"] {
        assert!(condition.contains(&format!("steps.{prerequisite}.outcome == 'success'")));
    }
}

#[test]
fn ssh_native_checks_report_independent_failures_after_required_setup() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    let job = &workflow["jobs"]["rsi-ssh-linux"];
    let steps = job["steps"].as_sequence().unwrap();
    for name in [
        "Install isolated Linux SSH prerequisites",
        "Lint Execution and SSH packages",
        "Test Execution and SSH packages",
        "Build receipt-compatible static helper",
    ] {
        let step = steps
            .iter()
            .find(|step| step["name"].as_str() == Some(name))
            .unwrap();
        assert!(
            step["timeout-minutes"].as_u64().is_some(),
            "unbounded SSH prerequisite: {name}"
        );
    }
    let position = |name| {
        steps
            .iter()
            .position(|step| step["name"].as_str() == Some(name))
            .unwrap()
    };
    assert!(
        position("Verify SSH cache on the default stack")
            < position("Verify target native lifecycle")
    );
    let cache = steps[position("Verify SSH cache on the default stack")]["run"]
        .as_str()
        .unwrap();
    assert!(cache.contains("env -u RUST_MIN_STACK cargo test --locked -p rsi-ssh-helper --lib --test cache -- --ignored"));
    assert!(
        cache
            .lines()
            .find(|line| line.contains("cargo test") && !line.contains("--list"))
            .unwrap()
            .contains("--test-threads=1")
    );
    assert!(
        !steps[position("Verify cache and execution")]["run"]
            .as_str()
            .unwrap()
            .contains("--test cache")
    );
    for name in [
        "Verify generated OpenSSH policy and trust",
        "Verify target native lifecycle",
        "Verify cache and execution",
        "Verify watchdog and cgroup cleanup",
        "Verify source-reader sandbox",
        "Verify actual SSH execution, context, LSP, MCP and saturated control ACKs",
        "Verify SSH cache on the default stack",
    ] {
        let step = job["steps"]
            .as_sequence()
            .unwrap()
            .iter()
            .find(|step| step["name"].as_str() == Some(name))
            .unwrap();
        let condition = step["if"].as_str().unwrap();
        assert!(condition.contains("!cancelled()"));
        for prerequisite in ["ssh_setup", "ssh_helper_build", "ssh_native"] {
            assert!(condition.contains(&format!("steps.{prerequisite}.outcome == 'success'")));
        }
        assert!(step["continue-on-error"].is_null());
        assert!(step["timeout-minutes"].as_u64().is_some());
        assert_eq!(
            step["run"]
                .as_str()
                .unwrap()
                .lines()
                .filter(|line| line.contains("cargo test") && !line.contains("--list"))
                .count(),
            1
        );
    }
    assert!(job["continue-on-error"].is_null());
}

#[test]
fn uds_test_support_is_checked_independently_of_base_test_outcomes() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    let setup = workflow["jobs"]["rsi-base"]["steps"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|step| step["id"].as_str() == Some("base_setup"))
        .unwrap();
    assert!(
        setup["uses"]
            .as_str()
            .unwrap()
            .starts_with("dtolnay/rust-toolchain@")
    );
    assert_eq!(setup["with"]["toolchain"].as_str(), Some("1.97.0"));
    let step = workflow["jobs"]["rsi-base"]["steps"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|step| step["name"].as_str() == Some("Check UDS test-support contracts"))
        .unwrap();
    let condition = step["if"].as_str().unwrap();
    assert!(condition.contains("!cancelled()"));
    assert!(condition.contains("steps.base_setup.outcome == 'success'"));
    assert!(condition.contains("runner.os == 'Linux'"));
    let run = step["run"].as_str().unwrap();
    assert!(run.contains(
        "cargo clippy --locked -p rsi-api-uds-client --features test-support --all-targets"
    ));
    assert!(run.contains(
        "cargo test --locked -p rsi-api-uds-client --features test-support --test client"
    ));
    assert!(!run.contains("--ignored"));
}

#[test]
fn package_release_has_bounded_topology_and_signing_authority() {
    let source =
        fs::read_to_string(repository().join(".github/workflows/package-repository.yml")).unwrap();
    assert_ci_job_deadlines(&source);
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    assert!(ci_guard_step_errors(&workflow).is_empty());
    assert_eq!(workflow["permissions"]["contents"].as_str(), Some("read"));
    assert_eq!(
        workflow["concurrency"]["cancel-in-progress"].as_bool(),
        Some(false)
    );
    assert!(workflow["jobs"]["native"]["needs"].is_null());
    let native_steps = workflow["jobs"]["native"]["steps"].as_sequence().unwrap();
    assert!(
        native_steps
            .iter()
            .all(|step| step["with"]["name"].as_str() != Some("package-web"))
    );
    assert!(!source.contains("--web-package"));
    assert_eq!(
        workflow["jobs"]["sign"]["needs"].as_sequence().unwrap(),
        &vec![
            yaml_serde::Value::from("web"),
            yaml_serde::Value::from("native")
        ]
    );
    assert_eq!(
        workflow["jobs"]["sign"]["environment"].as_str(),
        Some("package-release")
    );
    for (name, job) in workflow["jobs"].as_mapping().unwrap() {
        assert!(job["continue-on-error"].is_null());
        for step in job["steps"].as_sequence().unwrap() {
            assert!(step["timeout-minutes"].as_u64().is_some(), "{name:?}");
            assert!(step["continue-on-error"].is_null());
            if !step["env"]["RSI_REPOSITORY_SIGNING_KEY"].is_null() {
                assert_eq!(name.as_str(), Some("sign"));
            }
            if let Some(action) = step["uses"].as_str() {
                let (_, pin) = action.split_once('@').unwrap();
                assert!(pin.len() == 40 && pin.bytes().all(|b| b.is_ascii_hexdigit()));
            }
        }
    }
}
#[test]
fn windows_frontend_fixture_consumes_the_exact_test_producer() {
    let source = fs::read_to_string(repository().join(".github/workflows/ci.yml")).unwrap();
    let workflow: yaml_serde::Value = yaml_serde::from_str(&source).unwrap();
    let steps = workflow["jobs"]
        .as_mapping()
        .unwrap()
        .values()
        .flat_map(|job| job["steps"].as_sequence().unwrap())
        .collect::<Vec<_>>();
    let consumer = steps
        .iter()
        .find(|step| step["name"].as_str() == Some("Exercise ordinary Windows frontend watch"))
        .unwrap();
    assert_eq!(
        consumer["if"].as_str(),
        Some("${{ !cancelled() && steps.native_cli_tests.outcome == 'success' }}")
    );
    let producer = steps
        .iter()
        .find(|step| step["id"].as_str() == Some("native_cli_tests"))
        .unwrap();
    assert!(
        producer["run"]
            .as_str()
            .unwrap()
            .contains("--no-run --message-format=json")
    );
}

#[test]
fn release_and_ci_tool_pins_match_their_dependency_owners() {
    let package: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(repository().join("apps/web/package.json")).unwrap(),
    )
    .unwrap();
    assert!(package.get("packageManager").is_none());
    assert!(package.get("dependencies").is_none());
    if let Some(dev_deps) = package.get("devDependencies") {
        let dev_deps = dev_deps
            .as_object()
            .expect("apps/web/package.json devDependencies must be a JSON object");
        let npm_lock: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(repository().join("apps/web/package-lock.json")).unwrap(),
        )
        .unwrap();
        let lock_root_dev = npm_lock["packages"][""]["devDependencies"]
            .as_object()
            .expect("apps/web/package-lock.json root devDependencies");
        for (name, spec) in dev_deps {
            let spec = spec
                .as_str()
                .expect("devDependency version must be a string");
            assert!(
                !spec.starts_with('^')
                    && !spec.starts_with('~')
                    && !spec.contains('*')
                    && !spec.contains('>')
                    && !spec.contains('<')
                    && spec != "latest",
                "apps/web devDependency {name} must use an exact pin, found {spec}"
            );
            let is_exact_semver = spec.split('.').count() == 3
                && spec
                    .split('.')
                    .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()));
            let is_exact_tarball = spec.starts_with("https://")
                && std::path::Path::new(spec)
                    .extension()
                    .is_some_and(|ext| ext == "tgz");
            assert!(
                is_exact_semver || is_exact_tarball,
                "apps/web devDependency {name} must be an exact semver or https .tgz pin, found {spec}"
            );
            assert_eq!(
                lock_root_dev.get(name).and_then(serde_json::Value::as_str),
                Some(spec),
                "apps/web/package-lock.json must match pinned devDependency {name}"
            );
        }
    }
    let lock: toml::Value =
        toml::from_str(&fs::read_to_string(repository().join("Cargo.lock")).unwrap()).unwrap();
    let bindgen = lock["package"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"].as_str() == Some("wasm-bindgen"))
        .unwrap()["version"]
        .as_str()
        .unwrap();
    for path in ["ci.yml", "package-repository.yml"] {
        let source = fs::read_to_string(repository().join(".github/workflows").join(path)).unwrap();
        for line in source.lines() {
            assert!(!line.contains("npm install --global pnpm@"), "{line}");
            if line.contains("cargo install wasm-bindgen-cli") {
                assert!(line.contains(&format!("--version {bindgen}")), "{line}");
            }
        }
    }
}
