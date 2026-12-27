use async_trait::async_trait;
use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
#[cfg(unix)]
use rsi_sandbox::MAXIMUM_SANDBOX_WRAPPER_BYTES;
#[cfg(unix)]
use rsi_sandbox::{
    ProcessRequest, SandboxBackend, SandboxError, SandboxFileSystem, SandboxNetwork, SandboxScratch,
};
use rsi_sandbox::{SandboxContract, SandboxMode};
use rsi_sandbox_local::{SandboxLocalFactory, SandboxProbe};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(unix)]
#[tokio::test]
async fn executable_alias_preserves_multicall_invocation_name() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = tempfile::tempdir().unwrap();
    let implementation = root.path().join("implementation");
    std::fs::write(
        &implementation,
        "#!/bin/sh\nprintf '%s\\n' \"$(basename \"$0\")\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&implementation, std::fs::Permissions::from_mode(0o700)).unwrap();
    let alias = root.path().join("cargo");
    std::os::unix::fs::symlink("implementation", &alias).unwrap();
    let runtime = Runtime::default();
    runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "sandbox",
                "test",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::default()),
            ),
            json!({"bubblewrap":[],"landlock":[]}),
        )
        .await
        .unwrap();
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
    let plan = sandbox
        .confine(ProcessRequest {
            program: alias.clone(),
            arguments: vec![],
            cwd: root.path().into(),
            workspace: root.path().into(),
            stdio: rsi_sandbox::ProcessStdio::Pipes,
            mode: SandboxMode::DangerFullAccess,
        })
        .await
        .unwrap();
    assert_eq!(plan.program, alias);
    let output = std::process::Command::new(&plan.program)
        .args(&plan.arguments)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"cargo\n");
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn workspace_scopes_preserve_each_mode_and_exact_provider_generation() {
    let runtime = Runtime::default();
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    let mut previous = None;
    for _ in 0..2 {
        let fiber = runtime
            .root()
            .apply(
                ResolvedFactory::linked(
                    "sandbox",
                    "test",
                    UpdateMode::Replayable,
                    Arc::new(SandboxLocalFactory::default()),
                ),
                json!({"bubblewrap": [], "landlock": []}),
            )
            .await
            .unwrap();
        let service = runtime.root().lookup_local::<SandboxContract>().unwrap();
        let mut generation = None;
        for mode in [
            SandboxMode::ReadOnly,
            SandboxMode::WorkspaceWrite,
            SandboxMode::DangerFullAccess,
        ] {
            let scope = service
                .workspace_read(rsi_sandbox::WorkspaceReadRequest {
                    mode,
                    cwd: root.join("not-opened-child"),
                    workspace: root.clone(),
                })
                .await
                .unwrap();
            assert_eq!(scope.mode(), mode);
            assert_eq!(scope.cwd(), root.join("not-opened-child"));
            assert_eq!(scope.workspace(), root);
            if let Some(generation) = &generation {
                assert_eq!(scope.generation(), generation);
            }
            if let Some(previous) = &previous {
                assert_ne!(scope.generation(), previous);
            }
            generation = Some(scope.generation().clone());
        }
        previous = generation;
        assert!(fiber.dispose().await.is_clean());
    }
    assert!(runtime.shutdown().await.is_clean());
}

#[cfg(unix)]
#[tokio::test]
async fn foreign_policy_paths_are_rejected_before_native_resolution() {
    let runtime = Runtime::default();
    runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "sandbox",
                "test",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::default()),
            ),
            json!({"bubblewrap": [], "landlock": []}),
        )
        .await
        .unwrap();
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
    let temporary = tempfile::tempdir().unwrap();
    for mode in [
        SandboxMode::ReadOnly,
        SandboxMode::WorkspaceWrite,
        SandboxMode::DangerFullAccess,
    ] {
        for field in ["cwd", "workspace"] {
            let native = temporary.path().to_owned();
            let foreign = PathBuf::from(r"C:\project");
            let result = sandbox
                .confine(ProcessRequest {
                    stdio: rsi_sandbox::ProcessStdio::Pipes,
                    mode,
                    program: std::fs::canonicalize("/bin/sh").unwrap(),
                    arguments: vec![],
                    cwd: if field == "cwd" {
                        foreign.clone()
                    } else {
                        native.clone()
                    },
                    workspace: if field == "workspace" {
                        foreign
                    } else {
                        native
                    },
                })
                .await;
            assert!(matches!(result, Err(SandboxError::InvalidInput(message))
                if message.contains(field) && message.contains("native absolute")));
        }
    }
    assert!(runtime.shutdown().await.is_clean());
}

#[derive(Debug)]
struct Probe {
    replace_during_probe: Option<PathBuf>,
    calls: Mutex<Vec<(PathBuf, Vec<String>)>>,
}

#[derive(Debug)]
#[cfg(unix)]
struct FailingThenAvailableProbe {
    calls: Mutex<Vec<Vec<u8>>>,
}

#[derive(Debug)]
struct SlowUnavailableProbe {
    calls: AtomicUsize,
    completed: AtomicUsize,
}

#[derive(Debug)]
struct NeverCompletingProbe {
    calls: AtomicUsize,
}

#[async_trait]
impl SandboxProbe for NeverCompletingProbe {
    async fn available(&self, _path: &Path, _arguments: &[&str]) -> rsi_sandbox::Result<bool> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        std::future::pending().await
    }
}

#[async_trait]
impl SandboxProbe for SlowUnavailableProbe {
    async fn available(&self, _path: &Path, _arguments: &[&str]) -> rsi_sandbox::Result<bool> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
        self.completed.fetch_add(1, Ordering::SeqCst);
        Ok(false)
    }
}

#[async_trait]
#[cfg(unix)]
impl SandboxProbe for FailingThenAvailableProbe {
    async fn available(&self, path: &Path, _arguments: &[&str]) -> rsi_sandbox::Result<bool> {
        let bytes = std::fs::read(path).unwrap();
        self.calls.lock().unwrap().push(bytes.clone());
        if bytes == b"fail" {
            return Err(SandboxError::Probe("candidate timed out".into()));
        }
        Ok(bytes == b"probe")
    }
}

#[async_trait]
impl SandboxProbe for Probe {
    async fn available(&self, path: &Path, arguments: &[&str]) -> rsi_sandbox::Result<bool> {
        self.calls.lock().unwrap().push((
            path.to_owned(),
            arguments
                .iter()
                .map(|argument| (*argument).to_owned())
                .collect(),
        ));
        let available = std::fs::read(path).is_ok_and(|bytes| bytes == b"probe");
        if available && let Some(source) = &self.replace_during_probe {
            std::fs::write(source, b"replacement").unwrap();
        }
        Ok(available)
    }
}

#[tokio::test]
#[cfg(unix)]
async fn bubblewrap_precedes_landlock_and_stamp_matches_selected_wrapper() {
    let temporary = tempfile::tempdir().unwrap();
    let bwrap = temporary.path().join("bwrap");
    let landlock = temporary.path().join("landlock-run");
    std::fs::write(&bwrap, b"probe").unwrap();
    std::fs::write(&landlock, b"probe").unwrap();
    let probe = Arc::new(Probe {
        replace_during_probe: Some(bwrap.clone()),
        calls: Mutex::new(vec![]),
    });
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.sandbox.local",
                "test",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::with_probe(probe.clone())),
            ),
            json!({"bubblewrap":[bwrap],"landlock":[landlock]}),
        )
        .await
        .unwrap();
    assert_eq!(probe.calls.lock().unwrap().len(), 1);
    assert_ne!(probe.calls.lock().unwrap()[0].0, bwrap);
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
    let plan = sandbox
        .confine(ProcessRequest {
            stdio: rsi_sandbox::ProcessStdio::Pipes,
            mode: SandboxMode::WorkspaceWrite,
            program: std::fs::canonicalize("/bin/sh").unwrap(),
            arguments: vec!["-c".into(), "true".into()],
            cwd: temporary.path().to_owned(),
            workspace: temporary.path().to_owned(),
        })
        .await
        .unwrap();
    assert!(matches!(
        plan.stamp.backend,
        SandboxBackend::Bubblewrap { ref sha256 }
            if sha256.len() == 64 && sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
    ));
    assert_eq!(plan.stamp.filesystem, SandboxFileSystem::WorkspaceWrite);
    assert_eq!(plan.stamp.scratch, SandboxScratch::PrivateTmp);
    assert_eq!(plan.stamp.network, SandboxNetwork::Host);
    assert!(plan.arguments.windows(3).any(|args| args[0] == "--bind"));
    assert_eq!(std::fs::read(&plan.program).unwrap(), b"probe");

    drop(sandbox);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
#[cfg(unix)]
#[expect(
    clippy::too_many_lines,
    reason = "One plan fixture checks private mounts, executable visibility, and protected roots together"
)]
async fn bubblewrap_private_mounts_precede_descendant_bind_and_unsafe_roots_are_rejected() {
    let temporary = tempfile::tempdir().unwrap();
    let bwrap = temporary.path().join("bwrap");
    std::fs::write(&bwrap, b"probe").unwrap();
    let probe = Arc::new(Probe {
        replace_during_probe: None,
        calls: Mutex::new(vec![]),
    });
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.sandbox.local",
                "private-tmp-test",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::with_probe(probe)),
            ),
            json!({"bubblewrap":[bwrap],"landlock":[]}),
        )
        .await
        .unwrap();
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
    let workspace_root = tempfile::tempdir_in("/tmp").unwrap();
    let workspace = std::fs::canonicalize(workspace_root.path()).unwrap();
    let shell = std::fs::canonicalize("/bin/sh").unwrap();
    let plan = sandbox
        .confine(ProcessRequest {
            stdio: rsi_sandbox::ProcessStdio::Pipes,
            mode: SandboxMode::WorkspaceWrite,
            program: shell.clone(),
            arguments: vec![],
            cwd: workspace.clone(),
            workspace: workspace.clone(),
        })
        .await
        .unwrap();
    let tmpfs = plan
        .arguments
        .windows(2)
        .position(|pair| pair[0] == "--tmpfs" && pair[1] == "/tmp")
        .unwrap();
    let bind = plan
        .arguments
        .windows(3)
        .position(|triple| triple[0] == "--bind" && triple[1] == workspace)
        .unwrap();
    assert!(tmpfs < bind);
    let read_only = sandbox
        .confine(ProcessRequest {
            stdio: rsi_sandbox::ProcessStdio::Pipes,
            mode: SandboxMode::ReadOnly,
            program: shell.clone(),
            arguments: vec![],
            cwd: workspace.clone(),
            workspace: workspace.clone(),
        })
        .await
        .unwrap();
    let read_only_tmpfs = read_only
        .arguments
        .windows(2)
        .position(|pair| pair[0] == "--tmpfs" && pair[1] == "/tmp")
        .unwrap();
    let read_only_bind = read_only
        .arguments
        .windows(3)
        .position(|triple| triple[0] == "--ro-bind" && triple[1] == workspace)
        .expect("read-only workspace below /tmp must be rebound after the private tmpfs");
    assert!(read_only_tmpfs < read_only_bind);
    let helpers = tempfile::tempdir_in("/tmp").unwrap();
    let helper = helpers.path().join("helper");
    std::fs::copy(&shell, &helper).unwrap();
    for mode in [SandboxMode::ReadOnly, SandboxMode::WorkspaceWrite] {
        let plan = sandbox
            .confine(ProcessRequest {
                stdio: rsi_sandbox::ProcessStdio::Pipes,
                mode,
                program: helper.clone(),
                arguments: vec![],
                cwd: workspace.clone(),
                workspace: workspace.clone(),
            })
            .await
            .unwrap();
        let mount = plan
            .arguments
            .windows(3)
            .position(|args| args[0] == "--ro-bind" && args[1] == helper && args[2] == helper)
            .expect("the helper remains visible as one read-only file");
        assert!(tmpfs < mount);
        assert!(!plan.arguments.iter().any(|arg| arg == helpers.path()));
    }
    for mode in [SandboxMode::ReadOnly, SandboxMode::WorkspaceWrite] {
        assert!(matches!(
            sandbox
                .confine(ProcessRequest {
                    stdio: rsi_sandbox::ProcessStdio::Pipes,
                    mode,
                    program: shell.clone(),
                    arguments: vec![],
                    cwd: PathBuf::from("/tmp"),
                    workspace: PathBuf::from("/tmp"),
                })
                .await,
            Err(SandboxError::InvalidInput(message)) if message.contains("system temporary root")
        ));
        assert!(matches!(
            sandbox
                .confine(ProcessRequest {
                    stdio: rsi_sandbox::ProcessStdio::Pipes,
                    mode,
                    program: shell.clone(),
                    arguments: vec![],
                    cwd: PathBuf::from("/"),
                    workspace: PathBuf::from("/"),
                })
                .await,
            Err(SandboxError::InvalidInput(message)) if message.contains("filesystem root")
        ));
    }

    drop(sandbox);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
#[cfg(unix)]
async fn landlock_rejects_the_filesystem_root_as_a_restricted_workspace() {
    let temporary = tempfile::tempdir().unwrap();
    let landlock = temporary.path().join("landlock-run");
    std::fs::write(&landlock, b"probe").unwrap();
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.sandbox.local",
                "landlock-root-test",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::with_probe(Arc::new(Probe {
                    replace_during_probe: None,
                    calls: Mutex::new(vec![]),
                }))),
            ),
            json!({"bubblewrap":[],"landlock":[landlock]}),
        )
        .await
        .unwrap();
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();

    assert!(matches!(
        sandbox
            .confine(ProcessRequest {
                stdio: rsi_sandbox::ProcessStdio::Pipes,
                mode: SandboxMode::WorkspaceWrite,
                program: std::fs::canonicalize("/bin/sh").unwrap(),
                arguments: vec![],
                cwd: PathBuf::from("/"),
                workspace: PathBuf::from("/"),
            })
            .await,
        Err(SandboxError::InvalidInput(message)) if message.contains("filesystem root")
    ));

    drop(sandbox);
    assert!(fiber.dispose().await.is_clean());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn restricted_plan_preserves_non_utf8_workspace_bytes() {
    use std::ffi::OsString;
    use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};

    let temporary = tempfile::tempdir().unwrap();
    let bwrap = temporary.path().join("bwrap");
    std::fs::write(&bwrap, b"probe").unwrap();
    let workspace = temporary
        .path()
        .join(OsString::from_vec(b"workspace-\xff".to_vec()));
    std::fs::create_dir(&workspace).unwrap();
    let probe = Arc::new(Probe {
        replace_during_probe: None,
        calls: Mutex::new(vec![]),
    });
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.sandbox.local",
                "test",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::with_probe(probe)),
            ),
            json!({"bubblewrap":[bwrap],"landlock":[]}),
        )
        .await
        .unwrap();
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
    let plan = sandbox
        .confine(ProcessRequest {
            stdio: rsi_sandbox::ProcessStdio::Pipes,
            mode: SandboxMode::WorkspaceWrite,
            program: std::fs::canonicalize("/bin/sh").unwrap(),
            arguments: vec![],
            cwd: workspace.clone(),
            workspace: workspace.clone(),
        })
        .await
        .unwrap();
    assert!(
        plan.arguments
            .iter()
            .any(|argument| argument.as_os_str().as_bytes() == workspace.as_os_str().as_bytes())
    );

    drop(sandbox);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
#[cfg(unix)]
async fn failed_probe_falls_through_to_the_next_explicit_candidate() {
    let temporary = tempfile::tempdir().unwrap();
    let first = temporary.path().join("first-bwrap");
    let second = temporary.path().join("second-bwrap");
    std::fs::write(&first, b"fail").unwrap();
    std::fs::write(&second, b"probe").unwrap();
    let probe = Arc::new(FailingThenAvailableProbe {
        calls: Mutex::new(vec![]),
    });
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.sandbox.local",
                "test",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::with_probe(probe.clone())),
            ),
            json!({"bubblewrap":[first,second],"landlock":[]}),
        )
        .await
        .unwrap();
    let sandbox = runtime
        .root()
        .lookup_local::<SandboxContract>()
        .expect("later candidate should still activate the sandbox service");
    let plan = sandbox
        .confine(ProcessRequest {
            stdio: rsi_sandbox::ProcessStdio::Pipes,
            mode: SandboxMode::ReadOnly,
            program: std::fs::canonicalize("/bin/sh").unwrap(),
            arguments: vec![],
            cwd: temporary.path().to_owned(),
            workspace: temporary.path().to_owned(),
        })
        .await
        .unwrap();
    assert!(matches!(
        plan.stamp.backend,
        SandboxBackend::Bubblewrap { sha256 } if sha256.len() == 64
    ));
    assert_eq!(
        probe.calls.lock().unwrap().as_slice(),
        [b"fail".to_vec(), b"probe".to_vec()]
    );

    drop(sandbox);
    assert!(fiber.dispose().await.is_clean());
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_fifo_and_oversized_candidates_are_rejected_before_copy_or_probe() {
    use std::os::unix::fs::symlink;

    let temporary = tempfile::tempdir().unwrap();
    let victim = temporary.path().join("victim");
    let symlink_candidate = temporary.path().join("symlink-bwrap");
    std::fs::write(&victim, b"probe").unwrap();
    symlink(&victim, &symlink_candidate).unwrap();

    let fifo = temporary.path().join("fifo-bwrap");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(status.success());

    let oversized = temporary.path().join("oversized-bwrap");
    let oversized_file = std::fs::File::create(&oversized).unwrap();
    oversized_file
        .set_len(u64::try_from(MAXIMUM_SANDBOX_WRAPPER_BYTES).unwrap() + 1)
        .unwrap();

    let valid = temporary.path().join("valid-bwrap");
    std::fs::write(&valid, b"probe").unwrap();
    let probe = Arc::new(Probe {
        replace_during_probe: None,
        calls: Mutex::new(vec![]),
    });
    let runtime = Runtime::default();
    let fiber = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        runtime.root().apply(
            ResolvedFactory::linked(
                "rsi.sandbox.local",
                "candidate-boundary-test",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::with_probe(probe.clone())),
            ),
            json!({
                "bubblewrap":[symlink_candidate, fifo, oversized, valid],
                "landlock":[]
            }),
        ),
    )
    .await
    .expect("a FIFO candidate must not block activation")
    .unwrap();

    {
        let calls = probe.calls.lock().unwrap();
        assert_eq!(
            calls.len(),
            1,
            "only the valid regular file reaches probing"
        );
        assert_ne!(calls[0].0, valid);
        assert!(
            !calls[0].0.exists(),
            "ephemeral probe staging is cleaned up immediately after probing"
        );
    }
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
    let plan = sandbox
        .confine(ProcessRequest {
            stdio: rsi_sandbox::ProcessStdio::Pipes,
            mode: SandboxMode::ReadOnly,
            program: std::fs::canonicalize("/bin/sh").unwrap(),
            arguments: vec!["-c".into(), "true".into()],
            cwd: temporary.path().to_owned(),
            workspace: temporary.path().to_owned(),
        })
        .await
        .unwrap();
    assert_eq!(std::fs::read(&plan.program).unwrap(), b"probe");
    assert_eq!(std::fs::read(&victim).unwrap(), b"probe");
    drop(plan);
    drop(sandbox);

    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
#[cfg(unix)]
async fn missing_backend_fails_restricted_mode_but_explicit_bypass_is_truthful() {
    let temporary = tempfile::tempdir().unwrap();
    let probe = Arc::new(Probe {
        replace_during_probe: None,
        calls: Mutex::new(vec![]),
    });
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.sandbox.local",
                "test",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::with_probe(probe)),
            ),
            json!({"bubblewrap":[],"landlock":[]}),
        )
        .await
        .unwrap();
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
    let request = |mode| ProcessRequest {
        stdio: rsi_sandbox::ProcessStdio::Pipes,
        mode,
        program: std::fs::canonicalize("/bin/sh").unwrap(),
        arguments: vec![],
        cwd: temporary.path().to_owned(),
        workspace: temporary.path().to_owned(),
    };
    assert_eq!(
        sandbox.confine(request(SandboxMode::ReadOnly)).await,
        Err(SandboxError::Unsupported(SandboxMode::ReadOnly))
    );
    let bypass = sandbox
        .confine(request(SandboxMode::DangerFullAccess))
        .await
        .unwrap();
    assert_eq!(bypass.stamp.backend, SandboxBackend::Unconfined);

    drop(sandbox);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
#[cfg(not(windows))]
async fn required_backend_rejects_activation_before_publishing_sandbox() {
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.sandbox.local",
                "required-test",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::default().require_restricted_backend()),
            ),
            json!({"bubblewrap":[],"landlock":[]}),
        )
        .await
        .unwrap();

    assert!(matches!(
        fiber.snapshot().state,
        rsi_meta::FiberState::Failed(message)
            if message.contains("restricted sandbox backend is required")
    ));
    assert!(runtime.root().lookup_local::<SandboxContract>().is_none());
}

#[cfg(windows)]
#[tokio::test]
async fn required_native_backend_publishes_without_external_wrappers() {
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.sandbox.local",
                "required-native-test",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::default().require_restricted_backend()),
            ),
            json!({"bubblewrap":[],"landlock":[]}),
        )
        .await
        .unwrap();
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let source = sandbox
        .confine_source_reader(rsi_sandbox::ProcessRequest {
            mode: SandboxMode::ReadOnly,
            stdio: rsi_sandbox::ProcessStdio::Pipes,
            program: std::env::current_exe().unwrap(),
            arguments: Vec::new(),
            cwd: workspace.path().into(),
            workspace: workspace.path().into(),
        })
        .await;
    match source {
        Ok(plan) => assert_eq!(plan.stamp.network, rsi_sandbox::SandboxNetwork::Isolated),
        Err(error) => assert!(matches!(
            error,
            rsi_sandbox::SandboxError::Unsupported(SandboxMode::ReadOnly)
        )),
    }
    drop(sandbox);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn required_backend_publishes_after_a_valid_probe() {
    let temporary = tempfile::tempdir().unwrap();
    let bwrap = temporary.path().join("bwrap");
    std::fs::write(&bwrap, b"probe").unwrap();
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.sandbox.local",
                "required-test",
                UpdateMode::Replayable,
                Arc::new(
                    SandboxLocalFactory::with_probe(Arc::new(Probe {
                        replace_during_probe: None,
                        calls: Mutex::new(vec![]),
                    }))
                    .require_restricted_backend(),
                ),
            ),
            json!({"bubblewrap":[bwrap],"landlock":[]}),
        )
        .await
        .unwrap();

    assert!(runtime.root().lookup_local::<SandboxContract>().is_some());
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test(start_paused = true)]
async fn all_behavior_probes_share_one_activation_budget() {
    let temporary = tempfile::tempdir().unwrap();
    let first = temporary.path().join("first");
    let second = temporary.path().join("second");
    std::fs::write(&first, b"first").unwrap();
    std::fs::write(&second, b"second").unwrap();
    let probe = Arc::new(SlowUnavailableProbe {
        calls: AtomicUsize::new(0),
        completed: AtomicUsize::new(0),
    });
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.sandbox.local",
                "shared-probe-budget-test",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::with_probe(probe.clone())),
            ),
            json!({"bubblewrap":[first, second],"landlock":[]}),
        )
        .await
        .unwrap();

    assert_eq!(probe.calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        probe.completed.load(Ordering::SeqCst),
        1,
        "the second probe must be cancelled at the shared deadline"
    );
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test(start_paused = true)]
async fn required_activation_distinguishes_probe_exhaustion_from_native_readiness() {
    let temporary = tempfile::tempdir().unwrap();
    let bubblewrap = temporary.path().join("bubblewrap");
    let landlock = temporary.path().join("landlock");
    std::fs::write(&bubblewrap, b"bubblewrap").unwrap();
    std::fs::write(&landlock, b"landlock").unwrap();
    let probe = Arc::new(NeverCompletingProbe {
        calls: AtomicUsize::new(0),
    });
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.sandbox.local",
                "exhausted-probe-budget-test",
                UpdateMode::Replayable,
                Arc::new(
                    SandboxLocalFactory::with_probe(probe.clone()).require_restricted_backend(),
                ),
            ),
            json!({"bubblewrap":[bubblewrap],"landlock":[landlock]}),
        )
        .await
        .unwrap();

    assert_eq!(
        probe.calls.load(Ordering::SeqCst),
        1,
        "the later tier must remain unprobed after the shared budget expires"
    );
    if cfg!(windows) {
        assert!(runtime.root().lookup_local::<SandboxContract>().is_some());
        assert!(fiber.dispose().await.is_clean());
    } else {
        assert!(matches!(
            fiber.snapshot().state,
            rsi_meta::FiberState::Failed(message)
                if message.contains(
                    "shared behavior-probe budget was exhausted during candidate probing; 1 later configured candidate was skipped"
                )
        ));
        assert!(runtime.root().lookup_local::<SandboxContract>().is_none());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn version_only_executable_is_not_accepted_as_a_working_bubblewrap() {
    use std::os::unix::fs::PermissionsExt as _;

    let temporary = tempfile::tempdir().unwrap();
    let fake = temporary.path().join("fake-bwrap");
    std::fs::write(&fake, b"#!/bin/sh\ntest \"$1\" = --version\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();

    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.sandbox.local",
                "probe-test",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::default()),
            ),
            json!({"bubblewrap":[fake],"landlock":[]}),
        )
        .await
        .unwrap();
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
    let request = ProcessRequest {
        stdio: rsi_sandbox::ProcessStdio::Pipes,
        mode: SandboxMode::ReadOnly,
        program: std::fs::canonicalize("/bin/sh").unwrap(),
        arguments: vec![],
        cwd: temporary.path().to_owned(),
        workspace: temporary.path().to_owned(),
    };
    assert_eq!(
        sandbox.confine(request).await,
        Err(SandboxError::Unsupported(SandboxMode::ReadOnly))
    );

    drop(sandbox);
    assert!(fiber.dispose().await.is_clean());
}

#[cfg(unix)]
#[tokio::test]
async fn zero_exit_executable_is_not_accepted_as_a_working_bubblewrap() {
    use std::os::unix::fs::PermissionsExt as _;

    let temporary = tempfile::tempdir().unwrap();
    let fake = temporary.path().join("fake-bwrap");
    std::fs::write(&fake, b"#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();

    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.sandbox.local",
                "probe-test",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::default()),
            ),
            json!({"bubblewrap":[fake],"landlock":[]}),
        )
        .await
        .unwrap();
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
    let request = ProcessRequest {
        stdio: rsi_sandbox::ProcessStdio::Pipes,
        mode: SandboxMode::ReadOnly,
        program: std::fs::canonicalize("/bin/sh").unwrap(),
        arguments: vec![],
        cwd: temporary.path().to_owned(),
        workspace: temporary.path().to_owned(),
    };
    assert_eq!(
        sandbox.confine(request).await,
        Err(SandboxError::Unsupported(SandboxMode::ReadOnly))
    );

    drop(sandbox);
    assert!(fiber.dispose().await.is_clean());
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires native bubblewrap and user namespace support"]
async fn native_bubblewrap_rejects_workspace_scratch_before_execution() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().canonicalize().unwrap();
    let runtime = Runtime::default();
    let fiber = runtime.root().apply(ResolvedFactory::linked(
        "sandbox", "overlap", UpdateMode::Replayable, Arc::new(SandboxLocalFactory::default())),
        json!({"bubblewrap":["/usr/bin/bwrap"], "landlock":[], "temporary_root":workspace.join(".tmp")})).await.unwrap();
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
    let request = |mode| ProcessRequest {
        stdio: rsi_sandbox::ProcessStdio::Pipes,
        mode,
        program: PathBuf::from("/bin/sh"),
        arguments: vec!["-c".into(), "touch must-not-run".into()],
        cwd: workspace.clone(),
        workspace: workspace.clone(),
    };
    let read_only = sandbox
        .confine(request(SandboxMode::ReadOnly))
        .await
        .unwrap();
    assert!(matches!(
        read_only.stamp.backend,
        SandboxBackend::Bubblewrap { .. }
    ));
    assert!(read_only.program.starts_with(workspace.join(".tmp")));
    for _ in 0..2 {
        assert!(
            matches!(sandbox.confine(request(SandboxMode::WorkspaceWrite)).await,
            Err(SandboxError::InvalidInput(message)) if message.contains("launcher overlaps"))
        );
    }
    assert!(!workspace.join("must-not-run").exists());
    assert!(fiber.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires native bubblewrap and user namespace support"]
async fn native_bubblewrap_enforces_read_only_and_workspace_write_plans() {
    let bubblewrap = PathBuf::from("/usr/bin/bwrap");
    assert!(bubblewrap.is_file(), "native bubblewrap is unavailable");
    let temporary = tempfile::tempdir().unwrap();
    let workspace = std::fs::canonicalize(temporary.path()).unwrap();
    let host_tmp_marker = PathBuf::from(format!(
        "/tmp/rsi-sandbox-host-marker-{}",
        std::process::id()
    ));
    std::fs::write(&host_tmp_marker, b"host").unwrap();
    let outside = tempfile::tempdir_in("/var/tmp").unwrap();
    let outside_marker = outside.path().join("host-only");
    std::fs::write(&outside_marker, b"unchanged").unwrap();
    let setsid = PathBuf::from("/usr/bin/setsid");
    assert!(setsid.is_file(), "native setsid is unavailable");
    let helpers = tempfile::tempdir_in("/tmp").unwrap();
    let shell = helpers.path().join("helper");
    std::fs::copy(std::fs::canonicalize("/bin/sh").unwrap(), &shell).unwrap();
    let neighboring_secret = helpers.path().join("host-only");
    std::fs::write(&neighboring_secret, b"hidden").unwrap();
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.sandbox.local",
                "native-test",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::default()),
            ),
            json!({"bubblewrap":[bubblewrap],"landlock":[]}),
        )
        .await
        .unwrap();
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
    let request = |mode, script: &str| ProcessRequest {
        stdio: rsi_sandbox::ProcessStdio::Pipes,
        mode,
        program: shell.clone(),
        arguments: vec!["-c".into(), script.into()],
        cwd: workspace.clone(),
        workspace: workspace.clone(),
    };

    let read_only = sandbox
        .confine(request(
            SandboxMode::ReadOnly,
            "/usr/bin/setsid /bin/sh -c 'printf blocked > denied'",
        ))
        .await
        .unwrap();
    let denied = tokio::process::Command::new(&read_only.program)
        .args(&read_only.arguments)
        .current_dir(&read_only.cwd)
        .output()
        .await
        .unwrap();
    assert!(!denied.status.success());
    assert!(!workspace.join("denied").exists());

    let writable = sandbox
        .confine(request(
            SandboxMode::WorkspaceWrite,
            &format!(
                r#"set -eu
                test ! -e '{}'
                test ! -e '{}'
                test -r /proc/self/status
                test ! -e /proc/{}
                capabilities=missing
                while read -r field value rest; do
                    if [ "$field" = CapEff: ]; then capabilities=$value; fi
                done < /proc/self/status
                test "$capabilities" = 0000000000000000
                test -c /dev/null
                for device in /dev/*; do
                    case "$device" in
                        /dev/core|/dev/fd|/dev/full|/dev/null|/dev/ptmx|/dev/pts|/dev/random|/dev/shm|/dev/stderr|/dev/stdin|/dev/stdout|/dev/tty|/dev/urandom|/dev/zero) ;;
                        *) exit 41 ;;
                    esac
                done
                if printf changed > '{}'; then exit 42; fi
                printf allowed > allowed
                /usr/bin/setsid /bin/sh -c 'printf nested > nested'"#,
                host_tmp_marker.display(), neighboring_secret.display(), std::process::id(), outside_marker.display()
            ),
        ))
        .await
        .unwrap();
    let allowed = tokio::process::Command::new(&writable.program)
        .args(&writable.arguments)
        .current_dir(&writable.cwd)
        .output()
        .await
        .unwrap();
    assert!(
        allowed.status.success(),
        "{}",
        String::from_utf8_lossy(&allowed.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("allowed")).unwrap(),
        "allowed"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("nested")).unwrap(),
        "nested"
    );

    assert_eq!(std::fs::read(&outside_marker).unwrap(), b"unchanged");
    std::fs::remove_file(host_tmp_marker).unwrap();
    drop(sandbox);
    assert!(fiber.dispose().await.is_clean());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn system_probe_retries_a_temporarily_writable_executable_without_accepting_a_failed_probe() {
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("probe");
    let mut writer = std::fs::File::create(&path).unwrap();
    writer.write_all(b"#!/bin/sh\nexit 23\n").unwrap();
    writer.sync_all().unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o500)).unwrap();
    let probe = rsi_sandbox_local::SystemSandboxProbe;
    let mut pending = Box::pin(probe.available(&path, &[]));
    assert!(
        futures_poll(&mut pending).await,
        "the busy executable must remain retryable"
    );
    drop(writer);
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(3), pending)
            .await
            .unwrap()
            .unwrap()
    );
    let rejected = temporary.path().join("rejected");
    std::fs::write(&rejected, b"#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&rejected, std::fs::Permissions::from_mode(0o500)).unwrap();
    assert!(!probe.available(&rejected, &[]).await.unwrap());
}

#[cfg(target_os = "linux")]
async fn futures_poll<F: std::future::Future>(future: &mut std::pin::Pin<Box<F>>) -> bool {
    std::future::poll_fn(|cx| std::task::Poll::Ready(future.as_mut().poll(cx).is_pending())).await
}

#[cfg(target_os = "linux")]
#[tokio::test(start_paused = true)]
async fn a_permanently_busy_probe_exhausts_one_absolute_deadline() {
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("probe");
    let mut writer = std::fs::File::create(&path).unwrap();
    writer.write_all(b"#!/bin/sh\nexit 23\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o500)).unwrap();
    let started = tokio::time::Instant::now();
    let result = rsi_sandbox_local::SystemSandboxProbe
        .available(&path, &[])
        .await;
    assert!(matches!(result, Err(SandboxError::Probe(message)) if message.contains("timed out")));
    assert_eq!(started.elapsed(), std::time::Duration::from_secs(2));
    drop(writer);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn pty_plan_preserves_confinement_and_pins_workspace_across_rename() {
    let temporary = tempfile::tempdir().unwrap();
    let bwrap = temporary.path().join("bwrap");
    std::fs::write(&bwrap, b"probe").unwrap();
    let runtime = Runtime::default();
    runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "sandbox",
                "pty-plan",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::with_probe(Arc::new(Probe {
                    replace_during_probe: None,
                    calls: Mutex::new(vec![]),
                }))),
            ),
            json!({"bubblewrap":[bwrap],"landlock":[]}),
        )
        .await
        .unwrap();
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
    for mode in [SandboxMode::ReadOnly, SandboxMode::WorkspaceWrite] {
        let directory = temporary.path().join(format!("workspace-{mode:?}"));
        std::fs::create_dir(&directory).unwrap();
        let workspace = directory.canonicalize().unwrap();
        std::fs::write(workspace.join("marker"), b"original").unwrap();
        let request = ProcessRequest {
            stdio: rsi_sandbox::ProcessStdio::Pty,
            mode,
            program: "/bin/bash".into(),
            arguments: vec!["--noprofile".into(), "--norc".into(), "-i".into()],
            cwd: workspace.clone(),
            workspace: workspace.clone(),
        };
        let plan = sandbox.confine(request.clone()).await.unwrap();
        assert!(!plan.arguments.iter().any(|arg| arg == "--new-session"));
        for required in [
            "--die-with-parent",
            "--unshare-all",
            "--tmpfs",
            "--proc",
            "--dev",
        ] {
            assert!(plan.arguments.iter().any(|arg| arg == required));
        }
        assert_eq!(plan.stamp.requested, mode);
        let bind = if mode == SandboxMode::WorkspaceWrite {
            "--bind-fd"
        } else {
            "--ro-bind-fd"
        };
        assert!(
            plan.arguments
                .windows(3)
                .any(|args| args[0] == bind && args[1] == "3" && args[2] == workspace)
        );
        let source = plan.cwd.clone();
        let clone = plan.clone();
        drop(plan);
        let original = workspace.with_extension("original");
        std::fs::rename(&workspace, &original).unwrap();
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("marker"), b"replacement").unwrap();
        assert_eq!(std::fs::read(source.join("marker")).unwrap(), b"original");
        drop(clone);
        // Another test may reuse the process-global fd number after Drop.
        assert_ne!(
            std::fs::read_link(&source).ok().as_deref(),
            Some(original.as_path())
        );
        let rejected = ProcessRequest {
            mode: SandboxMode::DangerFullAccess,
            ..request
        };
        assert!(matches!(
            sandbox.confine(rejected).await,
            Err(SandboxError::Unsupported(_))
        ));
    }
    assert!(runtime.shutdown().await.is_clean());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn system_probe_does_not_inherit_parent_environment() {
    use std::os::unix::fs::PermissionsExt as _;
    const CHILD: &str = "RSI_SANDBOX_ENVIRONMENT_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("probe");
        std::fs::write(&path, b"#!/bin/sh\n[ -z \"${HOME+x}${NOTIFY_SOCKET+x}${WATCHDOG_USEC+x}${DBUS_SESSION_BUS_ADDRESS+x}${RSI_PROBE_SENTINEL+x}\" ] || exit 1\nexit 23\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o500)).unwrap();
        assert!(
            rsi_sandbox_local::SystemSandboxProbe
                .available(&path, &[])
                .await
                .unwrap()
        );
        return;
    }
    let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "system_probe_does_not_inherit_parent_environment",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .kill_on_drop(true);
    for name in [
        "HOME",
        "NOTIFY_SOCKET",
        "WATCHDOG_USEC",
        "DBUS_SESSION_BUS_ADDRESS",
        "RSI_PROBE_SENTINEL",
    ] {
        command.env(name, "fixture-must-not-enter-probe");
    }
    let output = tokio::time::timeout(std::time::Duration::from_secs(5), command.output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "child probe test failed: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn source_reader_view_is_read_only_pipe_only_and_separate_from_ordinary_scratch() {
    let temporary = tempfile::tempdir().unwrap();
    let bwrap = temporary.path().join("bwrap");
    std::fs::write(&bwrap, b"probe").unwrap();
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "sandbox",
                "source-reader",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::with_probe(Arc::new(Probe {
                    replace_during_probe: None,
                    calls: Mutex::new(vec![]),
                }))),
            ),
            json!({"bubblewrap":[bwrap],"landlock":[]}),
        )
        .await
        .unwrap();
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
    let request = ProcessRequest {
        stdio: rsi_sandbox::ProcessStdio::Pipes,
        mode: SandboxMode::ReadOnly,
        program: std::fs::canonicalize("/bin/sh").unwrap(),
        arguments: vec![],
        cwd: temporary.path().into(),
        workspace: temporary.path().into(),
    };
    let source = sandbox
        .confine_source_reader(request.clone())
        .await
        .unwrap();
    assert_eq!(source.stamp.scratch, SandboxScratch::Host);
    assert_eq!(source.stamp.network, SandboxNetwork::Isolated);
    assert!(
        !source
            .arguments
            .iter()
            .any(|arg| arg == "--tmpfs" || arg == "--share-net")
    );
    assert!(source.arguments.iter().any(|arg| arg == "--unshare-all"));
    let ordinary = sandbox.confine(request.clone()).await.unwrap();
    assert_eq!(ordinary.stamp.scratch, SandboxScratch::PrivateTmp);
    assert_eq!(ordinary.stamp.network, SandboxNetwork::Host);
    for mode in [SandboxMode::WorkspaceWrite, SandboxMode::DangerFullAccess] {
        assert!(
            sandbox
                .confine_source_reader(ProcessRequest {
                    mode,
                    ..request.clone()
                })
                .await
                .is_err()
        );
    }
    assert!(
        sandbox
            .confine_source_reader(ProcessRequest {
                stdio: rsi_sandbox::ProcessStdio::Pty,
                ..request
            })
            .await
            .is_err()
    );
    drop(sandbox);
    assert!(fiber.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires native Linux Bubblewrap user and network namespaces"]
async fn native_source_reader_reads_tmp_ancestors_without_write_or_host_network_access() {
    let temporary = tempfile::tempdir().unwrap();
    let workspace = temporary.path().join("child");
    std::fs::create_dir(&workspace).unwrap();
    let marker = temporary.path().join("ancestor");
    std::fs::write(&marker, b"ancestor\n").unwrap();
    let new_file = temporary.path().join("must-not-create");
    let host_network = std::fs::read_link("/proc/self/ns/net").unwrap();
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "sandbox",
                "native-source-reader",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::default().require_restricted_backend()),
            ),
            json!({"bubblewrap":["/usr/bin/bwrap"],"landlock":[]}),
        )
        .await
        .unwrap();
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
    let plan = sandbox.confine_source_reader(ProcessRequest { stdio: rsi_sandbox::ProcessStdio::Pipes, mode: SandboxMode::ReadOnly,
        program: std::fs::canonicalize("/bin/sh").unwrap(),
        arguments: vec!["-c".into(), "cat \"$1\"; if printf changed >\"$1\"; then exit 42; fi; if printf changed >\"$2\"; then exit 43; fi; readlink /proc/self/ns/net".into(), "source-fixture".into(), marker.to_str().unwrap().into(), new_file.to_str().unwrap().into()],
        cwd: workspace.clone(), workspace }).await.unwrap();
    let output = std::process::Command::new(&plan.program)
        .args(&plan.arguments)
        .current_dir(&plan.cwd)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.starts_with("ancestor\n"));
    assert_ne!(
        stdout.lines().nth(1).unwrap(),
        host_network.to_str().unwrap()
    );
    assert_eq!(std::fs::read(&marker).unwrap(), b"ancestor\n");
    assert!(!new_file.exists());
    drop(sandbox);
    assert!(fiber.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn isolated_plan_keeps_namespaces_resource_limits_mounts_and_literal_arguments() {
    let temporary = tempfile::tempdir().unwrap();
    let bwrap = temporary.path().join("bwrap");
    let supervisor = temporary.path().join("systemd-run");
    let node = temporary.path().join("node");
    for path in [&bwrap, &supervisor, &node] {
        std::fs::write(path, b"probe").unwrap();
    }
    let runtime = Runtime::default();
    runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "sandbox",
                "isolated",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::with_probe(Arc::new(Probe {
                    replace_during_probe: None,
                    calls: Mutex::new(vec![]),
                }))),
            ),
            json!({"bubblewrap":[bwrap],"landlock":[]}),
        )
        .await
        .unwrap();
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
    let plan = sandbox
        .confine_isolated(rsi_sandbox::IsolatedProcessRequest {
            supervisor: supervisor.clone(),
            unit: "rsi-browser-plan".into(),
            program: "/runtime/node".into(),
            arguments: vec!["worker.mjs".into(), "literal $() argument".into()],
            workspace: temporary.path().into(),
            mounts: vec![rsi_sandbox::ReadOnlyMount {
                source: node.clone(),
                destination: "/runtime/node".into(),
            }],
        })
        .await
        .unwrap();
    assert_eq!(plan.program, supervisor);
    let args = plan
        .arguments
        .iter()
        .map(|s| s.to_str().unwrap())
        .collect::<Vec<_>>();
    for required in [
        "--user",
        "--pipe",
        "--wait",
        "--unit=rsi-browser-plan",
        "--property=MemoryMax=1073741824",
        "--property=TasksMax=256",
        "--property=RuntimeMaxSec=600",
        "--property=KillMode=control-group",
        "--property=TimeoutStopSec=10",
        "--unshare-all",
        "--die-with-parent",
        "--clearenv",
    ] {
        assert!(args.contains(&required), "missing {required}");
    }
    for triple in [
        ["--ro-bind", node.to_str().unwrap(), "/runtime/node"],
        ["--tmpfs", "/tmp", "--chdir"],
    ] {
        assert!(args.windows(3).any(|window| window == triple));
    }
    assert!(!args.contains(&"--share-net"));
    assert_eq!(
        &args[args.len() - 4..],
        ["--", "/runtime/node", "worker.mjs", "literal $() argument"]
    );
    assert_eq!(plan.stamp.network, SandboxNetwork::Isolated);
    assert_eq!(plan.stamp.scratch, SandboxScratch::PrivateTmp);
    drop(plan);
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
#[cfg(unix)]
async fn activation_leaves_zero_staged_wrapper_files_until_first_confined_plan() {
    let temporary = tempfile::tempdir().unwrap();
    let scratch = temporary.path().join("lazy-scratch");
    let bwrap = temporary.path().join("bwrap");
    std::fs::write(&bwrap, b"probe").unwrap();
    let probe = Arc::new(Probe {
        replace_during_probe: Some(bwrap.clone()),
        calls: Mutex::new(vec![]),
    });
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.sandbox.local",
                "lazy-stage-test",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::with_probe(probe.clone())),
            ),
            json!({"temporary_root": scratch, "bubblewrap": [bwrap], "landlock": []}),
        )
        .await
        .unwrap();
    assert_eq!(probe.calls.lock().unwrap().len(), 1);
    assert!(
        !scratch.exists(),
        "activating an idle sandbox must leave zero staged wrapper files on disk"
    );
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
    let plan = sandbox
        .confine(ProcessRequest {
            stdio: rsi_sandbox::ProcessStdio::Pipes,
            mode: SandboxMode::ReadOnly,
            program: std::fs::canonicalize("/bin/sh").unwrap(),
            arguments: vec!["-c".into(), "true".into()],
            cwd: temporary.path().to_owned(),
            workspace: temporary.path().to_owned(),
        })
        .await
        .unwrap();
    assert_eq!(std::fs::read(&plan.program).unwrap(), b"probe");
    assert_eq!(
        plan.program.parent().and_then(Path::parent),
        Some(scratch.as_path())
    );
    drop(sandbox);
    assert!(fiber.dispose().await.is_clean());
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires native bubblewrap and user namespace support"]
async fn native_bubblewrap_pins_extra_roots_without_escalating_read_only_access() {
    let base = tempfile::tempdir().unwrap();
    let workspace = base.path().join("main");
    let extra = base.path().join("extra");
    let original = base.path().join("original");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir(&extra).unwrap();
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "sandbox",
                "turn-root",
                UpdateMode::Replayable,
                Arc::new(SandboxLocalFactory::default()),
            ),
            json!({"bubblewrap":["/usr/bin/bwrap"], "landlock":[]}),
        )
        .await
        .unwrap();
    let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
    let request = |mode| ProcessRequest {
        stdio: rsi_sandbox::ProcessStdio::Pipes,
        mode,
        program: PathBuf::from("/bin/sh"),
        arguments: vec![
            "-c".into(),
            format!("printf pinned > '{}/value'", extra.display()),
        ],
        cwd: workspace.clone(),
        workspace: workspace.clone(),
    };
    for mode in [SandboxMode::ReadOnly, SandboxMode::WorkspaceWrite] {
        let plan = sandbox
            .confine_workspace(request(mode), vec![extra.clone()])
            .await
            .unwrap();
        assert_eq!(plan.stamp.extra_workspaces, std::slice::from_ref(&extra));
        std::fs::rename(&extra, &original).unwrap();
        std::fs::create_dir(&extra).unwrap();
        let mut command = tokio::process::Command::new(&plan.program);
        plan.owner
            .as_ref()
            .unwrap()
            .prepare_command(command.as_std_mut());
        let output = command
            .args(&plan.arguments)
            .current_dir(&plan.cwd)
            .output()
            .await
            .unwrap();
        assert_eq!(
            output.status.success(),
            mode == SandboxMode::WorkspaceWrite,
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!extra.join("value").exists());
        if mode == SandboxMode::ReadOnly {
            assert!(!original.join("value").exists());
        } else {
            assert_eq!(std::fs::read(original.join("value")).unwrap(), b"pinned");
        }
        std::fs::remove_dir(&extra).unwrap();
        std::fs::rename(&original, &extra).unwrap();
    }
    std::os::unix::fs::symlink(&extra, &original).unwrap();
    for invalid in [original, PathBuf::from("/tmp"), PathBuf::from("/")] {
        assert!(
            sandbox
                .confine_workspace(request(SandboxMode::WorkspaceWrite), vec![invalid])
                .await
                .is_err()
        );
    }
    drop(sandbox);
    assert!(fiber.dispose().await.is_clean());
}
