#![cfg(windows)]

use rsi_process_native::{Job, PipeChild, PipeSpawn};
use std::{ffi::OsString, path::PathBuf, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Fixture {
    directory: tempfile::TempDir,
    program: PathBuf,
    arguments: Vec<OsString>,
    environment: Vec<(OsString, OsString)>,
}

impl Fixture {
    fn new(script: &str) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("child.ps1");
        std::fs::write(&file, script).unwrap();
        let root = std::env::var_os("SystemRoot").unwrap();
        Self {
            directory,
            program: PathBuf::from(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
            arguments: [
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ]
            .into_iter()
            .map(OsString::from)
            .chain([file.into_os_string()])
            .collect(),
            environment: vec![
                ("SystemRoot".into(), root),
                ("RSI_PIPE_FIXTURE".into(), "exact".into()),
            ],
        }
    }

    async fn spawn(&self) -> PipeChild {
        PipeChild::spawn(PipeSpawn {
            program: &self.program,
            arguments: &self.arguments,
            environment: &self.environment,
            cwd: self.directory.path(),
            token: None,
        })
        .await
        .unwrap()
    }
}

#[test]
fn pipes_and_wait_progress_with_the_only_blocking_worker_occupied() {
    let mut fixture = Fixture::new(
        r"
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
[IO.File]::WriteAllText((Join-Path $pwd 'started'), 'yes')
$receipt = @{ arguments = @($args); cwd = $pwd.Path; environment = $env:RSI_PIPE_FIXTURE; absent = $env:RSI_PIPE_ABSENT }
[Console]::Error.Write(($receipt | ConvertTo-Json -Compress))
[Console]::OpenStandardInput().CopyTo([Console]::OpenStandardOutput())
exit 7
",
    );
    fixture.arguments.extend(
        ["with spaces", "with\"quote", "trailing\\", "汉字", ""]
            .into_iter()
            .map(OsString::from),
    );
    // Compare the actual PowerShell argv semantics with the previous launcher.
    let baseline = std::process::Command::new(&fixture.program)
        .args(&fixture.arguments)
        .env_clear()
        .envs(fixture.environment.iter().cloned())
        .current_dir(fixture.directory.path())
        .output()
        .unwrap();
    assert_eq!(baseline.status.code(), Some(7));
    let receipt: serde_json::Value = serde_json::from_slice(&baseline.stderr).unwrap();
    assert_eq!(receipt["environment"], "exact");
    assert!(receipt["absent"].is_null());
    std::fs::remove_file(fixture.directory.path().join("started")).unwrap();

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    let (ready, started) = std::sync::mpsc::channel();
    let worker = runtime.spawn_blocking(move || {
        ready.send(()).unwrap();
        let _ = blocked.recv();
    });
    started.recv().unwrap();
    runtime.block_on(async {
        let job = Job::new().unwrap();
        let mut child = fixture.spawn().await;
        assert!(child.try_wait().unwrap().is_none());
        assert!(!fixture.directory.path().join("started").exists());
        child.resume(&job).unwrap();
        assert_eq!(job.active().unwrap(), 1);
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let bytes: Vec<_> = (0..512 * 1024)
            .map(|n| u8::try_from(n % 251).unwrap())
            .collect();
        let mut received = Vec::new();
        let mut diagnostic = Vec::new();
        let status = tokio::time::timeout(Duration::from_secs(15), async {
            let ((), _, _, status) = tokio::try_join!(
                async {
                    stdin.write_all(&bytes).await?;
                    drop(stdin);
                    Ok::<_, std::io::Error>(())
                },
                stdout.read_to_end(&mut received),
                stderr.read_to_end(&mut diagnostic),
                child.wait(),
            )?;
            Ok::<_, std::io::Error>(status)
        })
        .await
        .expect("pipe I/O and exit waiting must not borrow the occupied blocking worker")
        .unwrap();
        assert_eq!(status.code(), Some(7));
        assert_eq!(received, bytes);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&diagnostic).unwrap(),
            receipt
        );
        assert_eq!(child.try_wait().unwrap(), Some(status));
        assert_eq!(job.active().unwrap(), 0);
    });
    drop(release);
    runtime.block_on(worker).unwrap();
}

#[tokio::test]
async fn cancelling_a_wait_retains_the_child_and_exit_259_is_not_pending() {
    let fixture = Fixture::new("[Console]::OpenStandardInput().ReadByte() | Out-Null; exit 259");
    let job = Job::new().unwrap();
    let mut child = fixture.spawn().await;
    child.resume(&job).unwrap();
    for _ in 0..8 {
        assert!(
            tokio::time::timeout(Duration::from_millis(2), child.wait())
                .await
                .is_err()
        );
        assert!(child.try_wait().unwrap().is_none());
    }
    child.stdin.take().unwrap().write_all(b"x").await.unwrap();
    let status = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.code(), Some(259));
    assert_eq!(child.try_wait().unwrap(), Some(status));
    assert_eq!(job.active().unwrap(), 0);
}

#[tokio::test]
async fn dropping_a_suspended_child_does_not_execute_user_code() {
    let fixture = Fixture::new("[IO.File]::WriteAllText((Join-Path $pwd 'started'), 'yes')");
    let child = fixture.spawn().await;
    let handle = rsi_process_native::ProcessHandle::open(child.id()).unwrap();
    drop(child);
    assert!(!fixture.directory.path().join("started").exists());
    assert!(!handle.is_running().unwrap());
}
