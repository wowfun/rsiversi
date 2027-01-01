#![cfg(unix)]

use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
use rsi_process::{Process, ProcessContract, ProcessError, ProcessSpec};
use rsi_process_local::ProcessLocalFactory;
use rsi_sandbox::{
    ConfinedProcess, EnforcementStamp, SandboxBackend, SandboxFileSystem, SandboxMode,
    SandboxNetwork, SandboxScratch,
};
use rsi_spill::{SpillError, SpillLocator, SpillScope};
use serde_json::json;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

fn unconfined_shell(script: &str) -> ConfinedProcess {
    let workspace = std::env::current_dir().unwrap().canonicalize().unwrap();
    ConfinedProcess {
        owner: None,
        stdio: rsi_sandbox::ProcessStdio::Pipes,
        program: PathBuf::from("/bin/sh").canonicalize().unwrap(),
        arguments: vec![OsString::from("-c"), OsString::from(script)],
        cwd: workspace.clone(),
        stamp: EnforcementStamp {
            extra_workspaces: vec![],
            requested: SandboxMode::DangerFullAccess,
            backend: SandboxBackend::Unconfined,
            workspace,
            filesystem: SandboxFileSystem::Unconfined,
            scratch: SandboxScratch::Host,
            network: SandboxNetwork::Host,
        },
    }
}

fn spec(script: &str, capture: usize) -> ProcessSpec {
    ProcessSpec {
        capture: None,
        process: rsi_process::NativeLaunch {
            plan: unconfined_shell(script),
            environment: Vec::new(),
        },
        stdin: Vec::new(),
        stdout_max_bytes: capture,
        stderr_max_bytes: capture,
        termination_grace_ms: 50,
    }
}

async fn activated(config: serde_json::Value) -> (rsi_meta::FiberHandle, Arc<dyn Process>) {
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.process.local",
                "test",
                UpdateMode::Replayable,
                Arc::new(ProcessLocalFactory),
            ),
            config,
        )
        .await
        .unwrap();
    let process = runtime.root().lookup_local::<ProcessContract>().unwrap();
    (fiber, process)
}

async fn spill(runtime: &Runtime, directory: &std::path::Path) {
    runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "spill",
                "test",
                UpdateMode::Replayable,
                Arc::new(rsi_spill_local::SpillLocalFactory),
            ),
            json!({"directory":directory,"minimum_free_bytes":0}),
        )
        .await
        .unwrap();
}
async fn activated_with_spill(
    config: serde_json::Value,
    directory: &std::path::Path,
) -> (Runtime, rsi_meta::FiberHandle, Arc<dyn Process>) {
    let runtime = Runtime::default();
    spill(&runtime, directory).await;
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.process.local",
                "test",
                UpdateMode::Replayable,
                Arc::new(ProcessLocalFactory),
            ),
            config,
        )
        .await
        .unwrap();
    let process = runtime.root().lookup_local::<ProcessContract>().unwrap();
    (runtime, fiber, process)
}

#[tokio::test]
async fn raw_tail_reads_use_global_offsets_and_report_an_expired_cursor() {
    let (fiber, process) = activated(json!({})).await;
    let mut request = spec("exec /bin/cat", 65_536);
    request.stdin = vec![b'x'; 65_537];
    let managed = process.spawn(request).await.unwrap();
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), managed.wait())
        .await
        .expect("stdin delivery and stdout draining must progress together through EOF")
        .unwrap();
    assert_eq!(outcome.exit_code, Some(0));
    let complete = managed.stdout().read_from(0).unwrap();
    assert_eq!(complete.bytes.len(), 65_536);
    assert_eq!(complete.oldest_offset, 1);
    assert_eq!(complete.next_offset, 65_537);
    assert!(complete.lossy);
    assert!(complete.bytes.iter().all(|byte| *byte == b'x'));
    let delta = managed.stdout().read_from(65_536).unwrap();
    assert_eq!(delta.bytes, b"x");
    assert!(!delta.lossy);

    drop(managed);
    drop(process);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn conditional_capture_preserves_wrapped_prefix_and_non_inline_bytes() {
    let temporary = tempfile::tempdir().unwrap();
    let (runtime, fiber, process) = activated_with_spill(
        json!({"capture_output": true}),
        &temporary.path().canonicalize().unwrap().join("cache"),
    )
    .await;
    let store = runtime
        .root()
        .lookup_local::<rsi_spill::SpillStoreContract>()
        .unwrap();
    let scope = SpillScope::new("test", "conditional");
    let sink = store.scope(scope.clone());
    let retained = Arc::downgrade(&sink);
    let spawn = |script| {
        let mut request = spec(script, 70_000);
        request.capture = Some(rsi_process::ProcessCapture {
            sink: sink.clone(),
            inline: Some(|bytes| std::str::from_utf8(bytes).is_ok()),
        });
        process.spawn(request)
    };
    let small = spawn("printf hello; head -c 70000 /dev/zero >&2")
        .await
        .unwrap();
    assert_eq!(small.wait().await.unwrap().exit_code, Some(0));
    for stream in [small.stdout(), small.stderr()] {
        let read = stream.read_from(0).unwrap();
        assert!(!read.lossy);
        assert!(read.full_output.is_none());
    }
    assert!(store.is_clean(&scope).await.unwrap());

    let managed =
        spawn("printf prefix; head -c 100000 /dev/zero; printf suffix; printf '\\377' >&2")
            .await
            .unwrap();
    assert_eq!(managed.wait().await.unwrap().exit_code, Some(0));
    drop(sink);
    assert!(retained.upgrade().is_none(), "finished tails kept the sink");
    let read = managed.stdout().read_from(0).unwrap();
    assert_eq!(read.oldest_offset, 30_012);
    assert!(read.lossy);
    let reference = read.full_output.unwrap();
    let mut expected = b"prefix".to_vec();
    expected.resize(100_006, 0);
    expected.extend_from_slice(b"suffix");
    for (offset, size) in [(0, 65_536), (65_536, 34_476)] {
        let page = store
            .read(&reference.locator, offset as u64, size)
            .await
            .unwrap();
        assert_eq!(page.bytes.as_ref(), &expected[offset..offset + size]);
    }
    let stderr = managed.stderr().read_from(0).unwrap();
    assert!(!stderr.lossy);
    let id = stderr.full_output.unwrap().locator;
    assert_eq!(store.read(&id, 0, 8).await.unwrap().bytes.as_ref(), b"\xff");
    drop((small, managed, process));
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn complete_cache_keeps_bytes_before_the_tail_without_changing_process_outcomes() {
    let temporary = tempfile::tempdir().unwrap();
    let runtime = Runtime::default();
    spill(
        &runtime,
        &temporary.path().canonicalize().unwrap().join("output"),
    )
    .await;
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.process.local",
                "test",
                UpdateMode::Replayable,
                Arc::new(ProcessLocalFactory),
            ),
            json!({"capture_output":true}),
        )
        .await
        .unwrap();
    let process = runtime.root().lookup_local::<ProcessContract>().unwrap();
    let cache = runtime
        .root()
        .lookup_local::<rsi_spill::SpillReaderContract>()
        .unwrap();
    let managed = process
        .spawn(spec(
            "printf prefix; head -c 5242880 /dev/zero; printf suffix; printf warning >&2; exit 7",
            32,
        ))
        .await
        .unwrap();
    assert_eq!(managed.wait().await.unwrap().exit_code, Some(7));
    let read = managed.stdout().read_from(0).unwrap();
    assert!(read.lossy);
    assert_eq!(read.bytes.len(), 32);
    let id = read.full_output.unwrap();
    let page = cache.read(&id.locator, 0, 16).await.unwrap();
    assert_eq!(&page.bytes[..6], b"prefix");
    assert_eq!(page.total_bytes, 5_242_892);
    assert_eq!(
        cache
            .read(&id.locator, page.total_bytes - 6, 16)
            .await
            .unwrap()
            .bytes
            .as_ref(),
        b"suffix"
    );
    let stderr_id = managed.stderr().read_from(0).unwrap().full_output.unwrap();
    assert_eq!(
        cache
            .read(&stderr_id.locator, 0, 16)
            .await
            .unwrap()
            .bytes
            .as_ref(),
        b"warning"
    );
    assert!(fiber.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn capture_reservation_survives_exit_until_the_handle_is_dropped() {
    let (fiber, process) = activated(json!({"maximum_capture_bytes":65536})).await;
    let retained = process.spawn(spec("exit 0", 32_768)).await.unwrap();
    retained.wait().await.unwrap();
    assert!(matches!(
        process.spawn(spec("exit 0", 1)).await,
        Err(ProcessError::Capacity)
    ));
    drop(retained);
    let after_compaction = process.spawn(spec("exit 0", 1)).await.unwrap();
    after_compaction.wait().await.unwrap();
    drop(after_compaction);
    drop(process);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
#[cfg(target_os = "linux")]
async fn active_capacity_releases_after_settlement_and_termination_kills_the_group() {
    let (fiber, process) = activated(json!({"maximum_active_processes":1})).await;
    let managed = process
        .spawn(spec("/bin/sleep 30 & child=$!; echo $child; wait", 1024))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            if !managed.stdout().read_from(0).unwrap().bytes.is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        process.spawn(spec("exit 0", 1)).await,
        Err(ProcessError::Capacity)
    ));
    let child = String::from_utf8(managed.stdout().read_from(0).unwrap().bytes)
        .unwrap()
        .trim()
        .parse::<u32>()
        .unwrap();
    managed.terminate();
    let outcome = managed.wait().await.unwrap();
    assert!(outcome.signal.is_some());
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while PathBuf::from(format!("/proc/{child}")).exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("managed process-group child must be reaped");

    let replacement = process.spawn(spec("exit 0", 1)).await.unwrap();
    replacement.wait().await.unwrap();
    drop((replacement, managed));
    drop(process);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
#[cfg(target_os = "linux")]
async fn successful_leader_exit_closes_descendants_before_outcome_and_capacity_release() {
    let (fiber, process) = activated(json!({"maximum_active_processes":1})).await;
    let managed = process
        .spawn(spec("/bin/sleep 30 & child=$!; echo $child; exit 0", 1024))
        .await
        .unwrap();
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), managed.wait())
        .await
        .expect("managed descendants must be closed within the termination grace")
        .unwrap();
    assert_eq!(outcome.exit_code, Some(0));
    let child = String::from_utf8(managed.stdout().read_from(0).unwrap().bytes)
        .unwrap()
        .trim()
        .parse::<u32>()
        .unwrap();
    assert!(
        !PathBuf::from(format!("/proc/{child}")).exists(),
        "wait returned while a managed descendant remained live"
    );

    let replacement = process.spawn(spec("exit 0", 1)).await.unwrap();
    replacement.wait().await.unwrap();
    drop((replacement, managed));
    drop(process);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
#[cfg(target_os = "linux")]
async fn outcome_waits_for_blocked_stdin_delivery_to_settle() {
    let (fiber, process) = activated(json!({})).await;
    let mut request = spec("/bin/sleep 30 & child=$!; echo $child; exit 0", 1024);
    request.stdin = vec![b'x'; rsi_process::MAXIMUM_PROCESS_STDIN_BYTES];
    let managed = process.spawn(request).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), managed.wait())
        .await
        .expect("group cleanup must settle blocked stdin delivery")
        .unwrap();
    let child = String::from_utf8(managed.stdout().read_from(0).unwrap().bytes)
        .unwrap()
        .trim()
        .parse::<u32>()
        .unwrap();
    assert!(!PathBuf::from(format!("/proc/{child}")).exists());

    drop(managed);
    drop(process);
    assert!(fiber.dispose().await.is_clean());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn escaped_stdin_reader_cannot_block_settlement_forever() {
    let (fiber, process) = activated(json!({})).await;
    let temporary = tempfile::tempdir().unwrap();
    let marker = temporary.path().join("escaped-pgid");
    let script = format!(
        "exec 3<&0; /usr/bin/setsid /bin/sh -c 'exec 0<&3; echo $$ > {}; /bin/sleep 30' & while [ ! -s {} ]; do :; done; exit 0",
        marker.display(),
        marker.display()
    );
    let mut request = spec(&script, 1024);
    request.stdin = vec![b'x'; rsi_process::MAXIMUM_PROCESS_STDIN_BYTES];
    let managed = process.spawn(request).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while marker.metadata().map_or(0, |metadata| metadata.len()) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("escaped descendant did not publish its process-group id");
    let escaped_group = std::fs::read_to_string(&marker)
        .unwrap()
        .trim()
        .parse::<u32>()
        .unwrap();

    let first_wait =
        tokio::time::timeout(std::time::Duration::from_millis(250), managed.wait()).await;
    if first_wait.is_err() {
        let status = std::process::Command::new("/bin/kill")
            .args(["-KILL", "--", &format!("-{escaped_group}")])
            .status()
            .unwrap();
        assert!(status.success());
        tokio::time::timeout(std::time::Duration::from_secs(2), managed.wait())
            .await
            .expect("escaped descendant cleanup did not release stdin")
            .unwrap();
    }
    assert!(
        first_wait.is_ok(),
        "an escaped descendant kept stdin delivery and process capacity live"
    );

    drop(managed);
    drop(process);
    assert!(fiber.dispose().await.is_clean());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn escaped_pipe_writer_makes_terminal_output_explicitly_incomplete() {
    let temporary = tempfile::tempdir().unwrap();
    let (runtime, fiber, process) = activated_with_spill(
        json!({"capture_output":true}),
        &temporary.path().canonicalize().unwrap().join("output"),
    )
    .await;
    let marker = temporary.path().join("escaped-pipe-pgid");
    let script = format!(
        "/usr/bin/setsid /bin/sh -c 'echo $$ > {}; /bin/sleep 30' & while [ ! -s {} ]; do :; done; exit 0",
        marker.display(),
        marker.display()
    );
    let managed = process.spawn(spec(&script, 1024)).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while marker.metadata().map_or(0, |metadata| metadata.len()) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("escaped pipe writer did not publish its process-group id");
    let escaped_group = std::fs::read_to_string(&marker)
        .unwrap()
        .trim()
        .parse::<u32>()
        .unwrap();

    let outcome = tokio::time::timeout(std::time::Duration::from_secs(1), managed.wait())
        .await
        .expect("escaped pipe writer kept process settlement live");
    let status = std::process::Command::new("/bin/kill")
        .args(["-KILL", "--", &format!("-{escaped_group}")])
        .status()
        .unwrap();
    assert!(status.success());
    assert!(
        matches!(outcome, Err(ProcessError::Io(message)) if message.contains("drain timed out"))
    );
    assert!(managed.stdout().read_from(0).unwrap().full_output.is_none());
    assert!(managed.stderr().read_from(0).unwrap().full_output.is_none());
    // Retaining a failed process must not keep either abandoned capture publishable.
    let next = process.spawn(spec("printf recovered", 32)).await.unwrap();
    next.wait().await.unwrap();
    assert!(next.stdout().read_from(0).unwrap().full_output.is_some());
    assert!(next.stderr().read_from(0).unwrap().full_output.is_none());

    drop(managed);
    drop(process);
    assert!(fiber.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn readers_preserve_utf8_sequences_split_across_pipe_chunks_as_raw_bytes() {
    let (fiber, process) = activated(json!({})).await;
    let managed = process
        .spawn(spec(
            "printf '\\342\\202'; /bin/sleep 0.05; printf '\\254'",
            16,
        ))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            if managed.stdout().read_from(0).unwrap().next_offset >= 2 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(managed.stdout().read_from(0).unwrap().bytes, [0xe2, 0x82]);
    managed.wait().await.unwrap();
    assert_eq!(managed.stdout().read_from(0).unwrap().bytes, "€".as_bytes());

    drop(managed);
    drop(process);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn per_stream_capture_limit_rejects_limit_plus_one_before_spawn() {
    let (fiber, process) = activated(json!({})).await;
    let mut request = spec("exit 0", rsi_process::MAXIMUM_PROCESS_STREAM_BYTES);
    request.stderr_max_bytes = 1;
    let maximum = process.spawn(request).await.unwrap();
    maximum.wait().await.unwrap();
    drop(maximum);

    let mut overflow = spec("printf must-not-run", 1);
    overflow.stdout_max_bytes = rsi_process::MAXIMUM_PROCESS_STREAM_BYTES + 1;
    assert!(matches!(
        process.spawn(overflow).await,
        Err(ProcessError::InvalidInput(message)) if message.contains("stdout_max_bytes")
    ));
    drop(process);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
#[cfg(target_os = "linux")]
async fn provider_retirement_escalates_term_to_kill_and_waits_for_reaping() {
    let (fiber, process) = activated(json!({"shutdown_timeout_ms":1000})).await;
    let managed = process
        .spawn(spec(
            "trap '' TERM; printf ready; while :; do /bin/sleep 1; done",
            1024,
        ))
        .await
        .unwrap();
    let pid = managed.pid();
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while managed.stdout().read_from(0).unwrap().bytes != b"ready" {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("fixture process did not install its TERM handler");
    drop(process);
    assert!(fiber.dispose().await.is_clean());
    let outcome = managed.wait().await.unwrap();
    assert_eq!(outcome.signal, Some(9));
    assert!(!PathBuf::from(format!("/proc/{pid}")).exists());
}

#[tokio::test]
#[cfg(target_os = "linux")]
async fn timed_out_provider_retirement_keeps_escalation_ownership_until_reaping() {
    let temporary = tempfile::tempdir().unwrap();
    let config = json!({"shutdown_timeout_ms":1,"capture_output":true});
    let (runtime, fiber, process) = activated_with_spill(
        config,
        &temporary.path().canonicalize().unwrap().join("output"),
    )
    .await;
    let mut request = spec(
        "trap '' TERM; printf ready; while :; do /bin/sleep 1; done",
        1024,
    );
    request.termination_grace_ms = 100;
    let managed = process.spawn(request).await.unwrap();
    let pid = managed.pid();
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while managed.stdout().read_from(0).unwrap().bytes != b"ready" {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("fixture process did not install its TERM handler");

    drop(process);
    assert!(
        !fiber.dispose().await.is_clean(),
        "the one-millisecond provider deadline must remain an honest cleanup failure"
    );
    let settled = tokio::time::timeout(std::time::Duration::from_secs(2), managed.wait()).await;
    if settled.is_err() {
        let _cleanup = std::process::Command::new("/bin/kill")
            .args(["-KILL", "--", &format!("-{pid}")])
            .status();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), managed.wait()).await;
    }
    let outcome = settled
        .expect("provider timeout dropped ownership before TERM-to-KILL escalation completed")
        .unwrap();
    assert_eq!(outcome.signal, Some(9));
    assert!(!PathBuf::from(format!("/proc/{pid}")).exists());
    // Process cleanup settles its sinks; the independent Spill owner remains readable.
    let reference = managed.stdout().read_from(0).unwrap().full_output.unwrap();
    let reader = runtime
        .root()
        .lookup_local::<rsi_spill::SpillReaderContract>()
        .unwrap();
    assert_eq!(
        reader
            .read(&reference.locator, 0, 32)
            .await
            .unwrap()
            .bytes
            .as_ref(),
        b"ready"
    );
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[cfg(target_os = "linux")]
async fn provider_retirement_joins_every_spawn_racing_admission_publication() {
    const SPAWNS: usize = 128;
    let (fiber, process) = activated(json!({"maximum_active_processes":256})).await;
    let barrier = Arc::new(tokio::sync::Barrier::new(SPAWNS + 1));
    let mut spawns = Vec::with_capacity(SPAWNS);
    for _ in 0..SPAWNS {
        let process = Arc::clone(&process);
        let barrier = Arc::clone(&barrier);
        spawns.push(tokio::spawn(async move {
            barrier.wait().await;
            process.spawn(spec("/bin/sleep 30", 1)).await
        }));
    }
    drop(process);
    let disposal = tokio::spawn(async move {
        barrier.wait().await;
        fiber.dispose().await
    });

    let mut admitted = Vec::new();
    for spawn in spawns {
        match spawn.await.unwrap() {
            Ok(process) => admitted.push(process),
            Err(ProcessError::ShuttingDown) => {}
            Err(error) => panic!("unexpected racing spawn outcome: {error}"),
        }
    }
    assert!(disposal.await.unwrap().is_clean());
    for process in admitted {
        let pid = process.pid();
        process.wait().await.unwrap();
        assert!(!PathBuf::from(format!("/proc/{pid}")).exists());
    }
}

#[tokio::test]
async fn unavailable_cache_directory_preserves_command_execution_and_read_capability() {
    let temporary = tempfile::tempdir().unwrap();
    let directory = temporary
        .path()
        .canonicalize()
        .unwrap()
        .join("not-a-directory");
    std::fs::write(&directory, b"keep this file").unwrap();
    let runtime = Runtime::default();
    spill(&runtime, &directory).await;
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.process.local",
                "unavailable-cache",
                UpdateMode::Replayable,
                Arc::new(ProcessLocalFactory),
            ),
            json!({"capture_output":true}),
        )
        .await
        .unwrap();
    let process = runtime.root().lookup_local::<ProcessContract>().unwrap();
    let cache = runtime
        .root()
        .lookup_local::<rsi_spill::SpillReaderContract>()
        .unwrap();
    let managed = process
        .spawn(spec("printf command-still-runs; exit 7", 32))
        .await
        .unwrap();
    assert_eq!(managed.wait().await.unwrap().exit_code, Some(7));
    let output = managed.stdout().read_from(0).unwrap();
    assert_eq!(output.bytes, b"command-still-runs");
    assert!(output.full_output.is_none());
    assert!(matches!(
        cache
            .read(
                &SpillLocator::new(&SpillScope::new("test", "unavailable"), [0; 16]),
                0,
                16
            )
            .await,
        Err(SpillError::Unavailable(_))
    ));
    assert_eq!(std::fs::read(directory).unwrap(), b"keep this file");
    drop((cache, process, managed));
    assert!(fiber.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[path = "process/duplex.rs"]
mod duplex;

#[cfg(target_os = "linux")]
#[path = "process/pty.rs"]
mod pty;
