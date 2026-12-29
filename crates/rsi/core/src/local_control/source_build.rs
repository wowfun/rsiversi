//! One leased build loop per frozen recipe, using the Host's ordinary providers.
use rsi_files_native_fs::{
    Directory, open_absolute_directory_no_follow, open_relative_file_no_follow,
};
use rsi_host_control::{BuildRecipe, BuildUpdate};
use rsi_process::{Process, ProcessSpec};
use rsi_sandbox::{Sandbox, SandboxMode};
use std::{
    collections::BTreeMap,
    io::Read as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

type Result<T> = std::result::Result<T, &'static str>;
pub(super) enum AcquireError {
    Busy,
    Invalid(&'static str),
}
impl From<&'static str> for AcquireError {
    fn from(message: &'static str) -> Self {
        Self::Invalid(message)
    }
}
struct Captured {
    recipe: BuildRecipe,
    directory: Directory,
    output: PathBuf,
    output_key: PathBuf,
}
use crate::source_inputs::{Observation, path_key};
impl Captured {
    fn open(recipe: BuildRecipe) -> Result<Self> {
        if rsi_packages::validate_identifier(&recipe.package).is_err()
            || !recipe.directory.is_absolute()
            || recipe.command.is_empty()
            || recipe.command.len() > 128
            || !Path::new(&recipe.command[0]).is_absolute()
            || recipe
                .command
                .iter()
                .any(|v| v.len() > 16 * 1024 || v.contains('\0'))
            || recipe.inputs.is_empty()
            || recipe.inputs.len() > 256
            || recipe.environment.len() > 256
            || recipe.environment.iter().any(|(k, v)| {
                k.is_empty()
                    || k.contains(['=', '\0'])
                    || k.len() > 256
                    || v.contains('\0')
                    || v.len() > 16 * 1024
            })
        {
            return Err("invalid source recipe");
        }
        if !rsi_shell_native::child_environment_is_scrubbed(recipe.environment.iter()) {
            return Err("source environment contains forbidden inputs");
        }
        crate::source_inputs::layout(&recipe.output, &recipe.inputs)
            .map_err(|_| "invalid source input/output layout")?;
        let output = recipe.output.parent().expect("validated output directory");
        let directory = open_absolute_directory_no_follow(&recipe.directory)
            .map_err(|_| "source directory unavailable")?;
        let output_key = path_key(
            &std::fs::canonicalize(&recipe.directory)
                .map_err(|_| "source directory unavailable")?
                .join(output),
        );
        let output = recipe.directory.join(output);
        Ok(Self {
            recipe,
            directory,
            output,
            output_key,
        })
    }
    fn check_root(&self) -> Result<()> {
        let current = open_absolute_directory_no_follow(&self.recipe.directory)
            .map_err(|_| "source directory unavailable")?;
        if !same_directory(&self.directory, &current).map_err(|_| "source identity unavailable")? {
            return Err("source directory replaced");
        }
        Ok(())
    }
    fn fingerprint(&self) -> Result<String> {
        self.check_root()?;
        crate::source_inputs::fingerprint(&self.directory, &self.recipe.inputs)
            .map_err(|_| "source input capture failed")
    }
}
#[cfg(unix)]
fn same_directory(a: &Directory, b: &Directory) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt as _;
    let (a, b) = (a.dir_metadata()?, b.dir_metadata()?);
    Ok((a.dev(), a.ino()) == (b.dev(), b.ino()))
}
#[cfg(windows)]
fn same_directory(a: &Directory, b: &Directory) -> std::io::Result<bool> {
    Ok(a.version()?.identity == b.version()?.identity)
}
async fn wait_for_inputs(hint: Option<&Observation>, deadline: tokio::time::Instant) {
    const INTERVAL: Duration = Duration::from_millis(300);
    #[cfg(target_os = "linux")]
    if let Some(fd) = hint.and_then(|hint| hint.signal.as_ref()) {
        use std::os::fd::AsFd as _;
        use tokio::io::{Interest, unix::AsyncFd};
        if let Ok(change) = AsyncFd::with_interest(fd.as_fd(), Interest::READABLE) {
            // One-shot kernel watches stay armed while the build runs. A new scan
            // replaces the whole set, even for rename and queue overflow.
            let _ = tokio::time::timeout_at(deadline, change.readable()).await;
        }
    }
    #[cfg(windows)]
    let _ = hint;
    tokio::time::sleep_until(deadline.min(tokio::time::Instant::now() + INTERVAL)).await;
}

struct Job {
    captured: Captured,
    leases: std::sync::atomic::AtomicUsize,
    stop: CancellationToken,
    updates: watch::Sender<BuildUpdate>,
}
pub(super) struct Lease {
    job: Arc<Job>,
    pub updates: watch::Receiver<BuildUpdate>,
}
impl Drop for Lease {
    fn drop(&mut self) {
        if self
            .job
            .leases
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel)
            == 1
        {
            self.job.stop.cancel();
        }
    }
}
pub(super) struct Manager {
    process: Arc<dyn Process>,
    sandbox: Arc<dyn Sandbox>,
    packages: PathBuf,
    interfaces: Vec<rsi_packages::Interface>,
    jobs: Mutex<BTreeMap<PathBuf, Arc<Job>>>,
    stop: CancellationToken,
    tasks: TaskTracker,
}
impl Manager {
    pub fn new(
        process: Arc<dyn Process>,
        sandbox: Arc<dyn Sandbox>,
        packages: PathBuf,
        interfaces: Vec<rsi_packages::Interface>,
    ) -> Arc<Self> {
        Arc::new(Self {
            process,
            sandbox,
            packages,
            interfaces,
            jobs: Mutex::new(BTreeMap::new()),
            stop: CancellationToken::new(),
            tasks: TaskTracker::new(),
        })
    }
    pub async fn acquire(
        self: &Arc<Self>,
        recipe: BuildRecipe,
    ) -> std::result::Result<Lease, AcquireError> {
        let captured = tokio::task::spawn_blocking(|| Captured::open(recipe))
            .await
            .map_err(|_| "source admission worker failed")??;
        let mut jobs = self.jobs.lock().expect("source builds");
        if self.stop.is_cancelled() {
            return Err("source builds are stopping".into());
        }
        for (output, job) in jobs.iter() {
            if captured.output_key.starts_with(output) || output.starts_with(&captured.output_key) {
                if captured.recipe != job.captured.recipe || job.stop.is_cancelled() {
                    return Err(AcquireError::Busy);
                }
                job.leases
                    .fetch_update(
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Acquire,
                        |count| (count > 0 && count < 256).then_some(count + 1),
                    )
                    .map_err(|_| "source lease is closing or at capacity")?;
                return Ok(Lease {
                    job: job.clone(),
                    updates: job.updates.subscribe(),
                });
            }
        }
        if jobs.len() >= 8 {
            return Err("source build capacity exhausted".into());
        }
        let (updates, receiver) = watch::channel(BuildUpdate::Building {});
        let job = Arc::new(Job {
            captured,
            leases: std::sync::atomic::AtomicUsize::new(1),
            stop: self.stop.child_token(),
            updates,
        });
        jobs.insert(job.captured.output_key.clone(), job.clone());
        let owner = self.clone();
        let work = job.clone();
        self.tasks.spawn(async move {
            owner.observe(&work).await;
            owner
                .jobs
                .lock()
                .expect("source builds")
                .remove(&work.captured.output_key);
        });
        Ok(Lease {
            job,
            updates: receiver,
        })
    }
    pub async fn shutdown(&self) {
        self.stop.cancel();
        self.tasks.close();
        self.tasks.wait().await;
    }
    async fn observe(self: &Arc<Self>, job: &Arc<Job>) {
        let mut previous = None;
        let mut hint: Option<Observation> = None;
        let mut deadline = tokio::time::Instant::now();
        while !job.stop.is_cancelled() {
            let scanning = Arc::clone(job);
            let previous_hint = hint
                .take()
                .filter(|_| tokio::time::Instant::now() < deadline);
            let scan = tokio::task::spawn_blocking(move || {
                let captured = &scanning.captured;
                captured.check_root()?;
                Observation::scan(
                    &captured.directory,
                    &captured.recipe.inputs,
                    previous_hint.as_ref(),
                )
                .map_err(|_| "source input capture failed")
            })
            .await
            .unwrap_or(Err("source scanner failed"));
            let current = match scan {
                Ok((observed, content)) => {
                    hint = Some(observed);
                    content.map(Ok)
                }
                Err(reason) => Some(Err(reason)),
            };
            if let Some(current) = current {
                deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                if previous.as_ref() != Some(&current) {
                    let outcome = match &current {
                        Ok(fingerprint) => {
                            job.updates.send_replace(BuildUpdate::Building {});
                            self.build(job, fingerprint.clone()).await
                        }
                        Err(reason) => Err(*reason),
                    };
                    previous = Some(current);
                    if job.stop.is_cancelled() {
                        break;
                    }
                    job.updates.send_replace(outcome.unwrap_or_else(|reason| {
                        BuildUpdate::Failed {
                            reason: reason.into(),
                        }
                    }));
                }
            }
            tokio::select! {
                () = job.stop.cancelled() => break,
                () = wait_for_inputs(hint.as_ref(), deadline) => {}
            }
        }
    }
    async fn build(self: &Arc<Self>, job: &Arc<Job>, fingerprint: String) -> Result<BuildUpdate> {
        struct Terminate(rsi_process::ManagedProcess);
        impl Drop for Terminate {
            fn drop(&mut self) {
                self.0.terminate();
            }
        }
        let recipe = &job.captured.recipe;
        let confined = self
            .sandbox
            .confine(rsi_sandbox::ProcessRequest {
                stdio: rsi_sandbox::ProcessStdio::Pipes,
                mode: SandboxMode::DangerFullAccess,
                program: PathBuf::from(&recipe.command[0]),
                arguments: recipe.command[1..].to_vec(),
                cwd: recipe.directory.clone(),
                workspace: recipe.directory.clone(),
            })
            .await
            .map_err(|_| "source Sandbox admission failed")?;
        if job.stop.is_cancelled() {
            return Err("source build cancelled");
        }
        let managed = self
            .process
            .spawn(ProcessSpec {
                capture: None,
                process: rsi_process::NativeLaunch {
                    plan: confined,
                    environment: recipe
                        .environment
                        .iter()
                        .map(|(k, v)| (k.into(), v.into()))
                        .collect(),
                },
                stdin: vec![],
                stdout_max_bytes: 64 * 1024,
                stderr_max_bytes: 64 * 1024,
                termination_grace_ms: 100,
            })
            .await
            .map_err(|_| "source process spawn failed")?;
        let _terminate = Terminate(managed.clone());
        let outcome = tokio::select! { biased;
            () = job.stop.cancelled() => { managed.terminate(); let _ = managed.wait().await; return Err("source build cancelled"); },
            () = tokio::time::sleep(Duration::from_mins(30)) => { managed.terminate(); let _ = managed.wait().await; return Err("source build deadline elapsed"); },
            result = managed.wait() => result.map_err(|_| "source process settlement failed")?,
        };
        if outcome.exit_code != Some(0) {
            return Err("source command failed; previous package retained");
        }
        let owner = Arc::clone(self);
        let job = Arc::clone(job);
        tokio::task::spawn_blocking(move || owner.publish(&job, &fingerprint))
            .await
            .map_err(|_| "source publication worker failed")?
    }

    fn publish(&self, job: &Job, fingerprint: &str) -> Result<BuildUpdate> {
        use rsi_packages::Error;
        let captured = &job.captured;
        let recipe = &captured.recipe;
        let check = || {
            if job.stop.is_cancelled() || captured.fingerprint()? != fingerprint {
                return Err("source inputs changed before publication");
            }
            Ok(())
        };
        check()?;
        let mut manifest = Vec::new();
        open_relative_file_no_follow(&captured.directory, &recipe.output)
            .map_err(|_| "source manifest unavailable")?
            .take(rsi_packages::MAX_DOCUMENT as u64 + 1)
            .read_to_end(&mut manifest)
            .map_err(|_| "source manifest unreadable")?;
        let name = rsi_packages::Manifest::parse(&manifest)
            .map_err(|_| "source manifest invalid")?
            .name;
        if name != recipe.package {
            return Err("source package identity differs");
        }
        let store = rsi_packages::PackageStore::open(&self.packages)
            .map_err(|_| "package store unavailable")?;
        let source = [rsi_packages::InstallSource {
            directory: captured.output.clone(),
            manifest,
            provenance: rsi_packages::Provenance::Local,
        }];
        let target = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut selected = loop {
            if job.stop.is_cancelled() {
                return Err("source build cancelled");
            }
            match store.install_checked(&source, &[], &self.interfaces, &target, || {
                check().map_err(|e| Error::Invalid(e.into()))
            }) {
                Ok(resolution) => break resolution,
                Err(Error::Busy) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(Error::Busy) => {
                    return Err("package writer remained busy; previous selection retained");
                }
                Err(Error::Digest) => {
                    return Err("source package digest differs; previous selection retained");
                }
                Err(Error::Io(_)) => {
                    return Err(
                        "source package filesystem admission failed; previous selection retained",
                    );
                }
                Err(_) => {
                    return Err(
                        "source package contract or input fence rejected; previous selection retained",
                    );
                }
            }
        };
        Ok(BuildUpdate::Published {
            digest: selected
                .packages
                .remove(&name)
                .expect("installed source is selected")
                .digest,
            restart_required: matches!(name.as_str(), "core" | "tui"),
        })
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn output_case_aliases_cannot_bypass_input_or_writer_separation() {
        assert_eq!(
            path_key(Path::new("C:\\Source\\OUT")),
            path_key(Path::new("c:\\source\\out"))
        );
        let temporary = tempfile::tempdir().unwrap();
        let recipe = BuildRecipe {
            package: "web".into(),
            directory: temporary.path().into(),
            command: vec![std::env::current_exe().unwrap().to_str().unwrap().into()],
            output: "OUT/package.json".into(),
            inputs: vec!["out".into()],
            environment: BTreeMap::new(),
        };
        assert_eq!(
            Captured::open(recipe).err(),
            Some("invalid source input/output layout")
        );
    }
}
