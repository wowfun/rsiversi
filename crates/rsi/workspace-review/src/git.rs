use rsi_execution::{ExecutionLease, ExecutionLocation, ResolvedProgram};
use rsi_files_protocol::{FileKind, Files, FilesBinding, FilesCaller, FilesError, RelativePath};
use rsi_process::{ManagedProcess, Process, ProcessSpec};
use rsi_sandbox::{ProcessRequest, ProcessStdio, Sandbox, SandboxMode, WorkspaceReadRequest};
use rsi_workspace_review_api::{FileChange, Omission, OmissionKind};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

pub(super) type Result<T> = std::result::Result<T, OmissionKind>;
const FILE_BYTES: usize = 4 * 1024 * 1024;
const CAPTURE_BYTES: usize = 128 * 1024 * 1024;
const INTERVAL_SCRATCH: usize = 512 * 1024 * 1024;
/// Fixed Git environment required by workspace inventory on every execution target.
/// Target policy supplies its own HOME and PATH separately.
pub const SOURCE_GIT_ENVIRONMENT: &[(&str, &str)] = &[
    ("LC_ALL", "C"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_SYSTEM", "/dev/null"),
    ("GIT_CONFIG_COUNT", "0"),
    ("GIT_ATTR_NOSYSTEM", "1"),
    ("GIT_OPTIONAL_LOCKS", "0"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_LITERAL_PATHSPECS", "1"),
];
#[derive(Debug)]
pub(super) struct Git {
    pub process: Arc<dyn Process>,
    pub sandbox: Arc<dyn Sandbox>,
    pub files: Arc<dyn Files>,
    pub program: PathBuf,
    pub quota: Arc<Semaphore>,
    pub tasks: tokio_util::task::TaskTracker,
}
#[derive(Debug)]
pub(super) struct Scratch {
    pub directory: Option<tempfile::TempDir>,
    pub tasks: tokio_util::task::TaskTracker,
    permit: Option<OwnedSemaphorePermit>,
}
impl Scratch {
    pub fn path(&self) -> &Path {
        self.directory.as_ref().expect("live scratch").path()
    }
    async fn reserve(
        &mut self,
        quota: &Arc<Semaphore>,
        bytes: usize,
        reclaim: &(dyn Fn() -> Option<Scratch> + Sync),
        stop: &CancellationToken,
    ) -> Result<()> {
        // Git loose-object overhead, index/tree names and compression expansion are
        // charged conservatively, before feeding any original bytes to Git.
        let charged = self
            .permit
            .as_ref()
            .map_or(0, OwnedSemaphorePermit::num_permits);
        if bytes > INTERVAL_SCRATCH - charged {
            return Err(OmissionKind::Capacity);
        }
        let count = u32::try_from(bytes).expect("bounded interval reservation");
        let permit = loop {
            if let Ok(permit) = quota.clone().try_acquire_many_owned(count) {
                break permit;
            }
            if stop.is_cancelled() {
                return Err(OmissionKind::Deadline);
            }
            let mut expired = reclaim().ok_or(OmissionKind::Capacity)?;
            if let Some(deletion) = expired.remove_directory() {
                tokio::select! {
                    () = stop.cancelled() => return Err(OmissionKind::Deadline),
                    result = deletion => result.map_err(|_| OmissionKind::Unreadable)?,
                }
            }
        };
        if let Some(existing) = &mut self.permit {
            existing.merge(permit);
        } else {
            self.permit = Some(permit);
        }
        Ok(())
    }

    fn remove_directory(&mut self) -> Option<tokio::task::JoinHandle<()>> {
        let directory = self.directory.take()?;
        let permit = self.permit.take();
        Some(self.tasks.spawn_blocking(move || {
            drop(directory);
            drop(permit);
        }))
    }
}
#[derive(Debug, Default)]
pub(super) struct Capture {
    files: BTreeMap<String, (String, u32)>,
    excluded: BTreeSet<String>,
    listed_complete: bool,
    pub omissions: Vec<Omission>,
}
pub(super) fn record_omission(rows: &mut Vec<Omission>, kind: OmissionKind, count: u32) {
    match rows.binary_search_by_key(&kind, |row| row.kind) {
        Ok(index) => rows[index].count = rows[index].count.saturating_add(count),
        Err(index) => rows.insert(index, Omission { kind, count }),
    }
}

impl Capture {
    pub(super) fn can_compare(&self) -> bool {
        self.listed_complete || !self.files.is_empty()
    }

    fn omit(&mut self, reason: OmissionKind) {
        record_omission(&mut self.omissions, reason, 1);
    }
    fn known(&self, path: &str) -> bool {
        !self.excluded.contains(path) && (self.listed_complete || self.files.contains_key(path))
    }
}
#[derive(Default)]
struct ImportBatch {
    input: Vec<u8>,
    files: Vec<(String, u32)>,
}

impl ImportBatch {
    fn push(&mut self, path: String, data: &[u8], mode: u32) {
        use std::io::Write as _;
        self.files.push((path, mode));
        let mark = self.files.len();
        writeln!(self.input, "blob\nmark :{mark}\ndata {}", data.len()).expect("Vec write");
        self.input.extend_from_slice(data);
        writeln!(self.input, "\nget-mark :{mark}").expect("Vec write");
    }

    fn full(&self) -> bool {
        self.files.len() >= 64 || self.input.len() >= FILE_BYTES
    }
}

struct Terminate(ManagedProcess);
impl Drop for Terminate {
    fn drop(&mut self) {
        self.0.terminate();
    }
}
struct CallerLease {
    files: Arc<dyn Files>,
    caller: FilesCaller,
}
impl Drop for CallerLease {
    fn drop(&mut self) {
        self.files.release_caller(&self.caller);
    }
}
impl Git {
    async fn run(
        &self,
        cwd: &Path,
        scratch: Option<&Path>,
        args: &[&str],
        input: Vec<u8>,
        stop: &CancellationToken,
    ) -> Result<Vec<u8>> {
        if stop.is_cancelled() {
            return Err(OmissionKind::Deadline);
        }
        let arguments = arguments(args);
        let request = ProcessRequest {
            stdio: ProcessStdio::Pipes,
            mode: if scratch.is_some() {
                SandboxMode::WorkspaceWrite
            } else {
                SandboxMode::ReadOnly
            },
            program: self.program.clone(),
            arguments,
            cwd: cwd.to_owned(),
            workspace: cwd.to_owned(),
        };
        let process = if scratch.is_some() {
            self.sandbox.confine(request).await
        } else {
            self.sandbox.confine_source_reader(request).await
        }
        .map_err(|_| OmissionKind::Git)?;
        let mut environment: Vec<_> = std::iter::once(("PATH", "/usr/bin:/bin"))
            .chain(SOURCE_GIT_ENVIRONMENT.iter().copied())
            .map(|(key, value)| (key.into(), value.into()))
            .collect();
        if let Some(scratch) = scratch {
            environment.push((
                "GIT_DIR".into(),
                scratch.join("repository").into_os_string(),
            ));
            environment.push((
                "GIT_INDEX_FILE".into(),
                scratch.join("index").into_os_string(),
            ));
            environment.push(("HOME".into(), scratch.as_os_str().to_owned()));
        }
        process.prepare_environment(&mut environment);
        let process = self
            .process
            .spawn(ProcessSpec {
                capture: None,
                process,
                stdin: input,
                environment,
                stdout_max_bytes: FILE_BYTES,
                stderr_max_bytes: 8192,
                termination_grace_ms: 200,
            })
            .await
            .map_err(|_| OmissionKind::Git)?;
        collected(process, stop).await
    }
    async fn source_listing(
        &self,
        workspace: &Path,
        execution: Option<&ExecutionLease>,
        stop: &CancellationToken,
    ) -> Result<Vec<u8>> {
        const ARGS: &[&str] = &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
            ".",
        ];
        if stop.is_cancelled() {
            return Err(OmissionKind::Deadline);
        }
        let Some(execution) = execution else {
            if !has_local_git_repository(workspace) {
                return Err(OmissionKind::NonGit);
            }
            return self.run(workspace, None, ARGS, vec![], stop).await;
        };
        let program = match execution.binding().location() {
            ExecutionLocation::Local => {
                if !has_local_git_repository(workspace) {
                    return Err(OmissionKind::NonGit);
                }
                execution
                    .resolve_local_program(ResolvedProgram {
                        program: self.program.clone(),
                        environment: std::iter::once(("PATH", "/usr/bin:/bin"))
                            .chain(SOURCE_GIT_ENVIRONMENT.iter().copied())
                            .map(|(key, value)| (key.into(), value.into()))
                            .collect(),
                    })
                    .await
            }
            ExecutionLocation::Ssh { .. } => execution.resolve_program("review_git").await,
        }
        .map_err(|_| OmissionKind::Unreadable)?;
        if SOURCE_GIT_ENVIRONMENT.iter().any(|(key, value)| {
            !program
                .environment()
                .iter()
                .any(|(actual_key, actual_value)| actual_key == key && actual_value == value)
        }) {
            return Err(OmissionKind::Unreadable);
        }
        if stop.is_cancelled() {
            return Err(OmissionKind::Deadline);
        }
        let process = execution
            .prepare_source_reader(ProcessRequest {
                stdio: ProcessStdio::Pipes,
                mode: SandboxMode::ReadOnly,
                program,
                arguments: arguments(ARGS),
                cwd: workspace.to_owned(),
                workspace: workspace.to_owned(),
            })
            .await
            .map_err(|_| OmissionKind::Unreadable)?;
        let environment = process.environment().to_vec();
        if stop.is_cancelled() {
            return Err(OmissionKind::Deadline);
        }
        let process = execution
            .spawn(ProcessSpec {
                capture: None,
                process,
                stdin: vec![],
                environment,
                stdout_max_bytes: FILE_BYTES,
                stderr_max_bytes: 8192,
                termination_grace_ms: 200,
            })
            .await
            .map_err(|_| OmissionKind::Unreadable)?;
        collected(process, stop).await
    }
    pub fn scratch(&self) -> Scratch {
        Scratch {
            directory: None,
            tasks: self.tasks.clone(),
            permit: None,
        }
    }
    pub async fn initialize(
        &self,
        base: &Path,
        stop: &CancellationToken,
        reclaim: &(dyn Fn() -> Option<Scratch> + Sync),
    ) -> Result<Scratch> {
        let mut scratch = self.scratch();
        scratch
            .reserve(&self.quota, 4 * 1024 * 1024, reclaim, stop)
            .await?;
        scratch.directory = Some(
            crate::scratch_root::interval_directory(base).map_err(|_| OmissionKind::Capacity)?,
        );
        let path = scratch.path().to_owned();
        self.run(
            &path,
            Some(&path),
            &["init", "--bare", "--quiet", "--template=", "repository"],
            vec![],
            stop,
        )
        .await?;
        Ok(scratch)
    }
    #[expect(
        clippy::too_many_lines,
        reason = "one bounded capture keeps admission, reads and exclusions in order"
    )]
    pub async fn capture(
        &self,
        workspace: &Path,
        base: &Path,
        scratch: &mut Scratch,
        stop: &CancellationToken,
        execution: Option<&ExecutionLease>,
        reclaim: &(dyn Fn() -> Option<Scratch> + Sync),
    ) -> Result<Capture> {
        let mut capture = Capture::default();
        let listing = match self.source_listing(workspace, execution, stop).await {
            Ok(bytes) => bytes,
            Err(reason) => {
                capture.omit(reason);
                return Ok(capture);
            }
        };
        let mut names = BTreeSet::new();
        let mut retained = 0;
        capture.listed_complete = true;
        for bytes in listing.split(|b| *b == 0).filter(|s| !s.is_empty()) {
            let Ok(path) = std::str::from_utf8(bytes) else {
                capture.omit(OmissionKind::Unreadable);
                continue;
            };
            if rsi_workspace_review_api::path(path).is_err() {
                capture.omit(OmissionKind::Unreadable);
                continue;
            }
            if names.contains(path) {
                continue;
            }
            if names.len() >= 10_000 || retained + path.len() > 1024 * 1024 {
                capture.listed_complete = false;
                capture.omit(OmissionKind::Limit);
                break;
            }
            retained += path.len();
            names.insert(path.to_owned());
        }
        if names.is_empty() {
            return Ok(capture);
        }
        let request = WorkspaceReadRequest {
            mode: SandboxMode::ReadOnly,
            cwd: workspace.to_owned(),
            workspace: workspace.to_owned(),
        };
        let files = match execution {
            Some(execution) => execution
                .workspace_read(request)
                .await
                .and_then(|_| execution.files())
                .ok(),
            None => self
                .sandbox
                .workspace_read(request)
                .await
                .ok()
                .map(|_| self.files.clone()),
        };
        let Some(files) = files else {
            capture.omit(OmissionKind::Unreadable);
            capture.listed_complete = false;
            return Ok(capture);
        };
        if scratch.directory.is_none() {
            *scratch = self.initialize(base, stop, reclaim).await?;
        }
        let caller = FilesCaller::default();
        let _caller = CallerLease {
            files: files.clone(),
            caller: caller.clone(),
        };
        let binding = FilesBinding::new(caller, "workspace-review", "1", workspace.to_owned())
            .expect("trusted canonical workspace");
        let mut bytes = 0;
        let mut batch = ImportBatch::default();
        for path in names {
            if stop.is_cancelled() {
                capture.listed_complete = false;
                capture.omit(OmissionKind::Deadline);
                break;
            }
            let Ok(relative) = RelativePath::new(path.as_bytes()) else {
                capture.excluded.insert(path);
                capture.omit(OmissionKind::Unreadable);
                continue;
            };
            let opened = match files
                .open(binding.clone(), relative, FileKind::File, stop.clone())
                .await
            {
                Ok(file) => file,
                // Git also lists tracked deletions; only Missing proves absence.
                Err(FilesError::Missing) => continue,
                Err(_) => {
                    capture.excluded.insert(path);
                    capture.omit(OmissionKind::Unreadable);
                    continue;
                }
            };
            let result = async {
                let length = usize::try_from(opened.length).map_err(|_| OmissionKind::Limit)?;
                if length > FILE_BYTES || bytes + length > CAPTURE_BYTES {
                    return Err(OmissionKind::Limit);
                }
                bytes += length;
                let mode = if opened.executable {
                    0o100_755
                } else {
                    0o100_644
                };
                let data = Self::read_file(files.as_ref(), &binding, &opened, stop).await?;
                if data.contains(&0) || std::str::from_utf8(&data).is_err() {
                    return Err(OmissionKind::Binary);
                }
                scratch
                    .reserve(
                        &self.quota,
                        length.saturating_mul(2) + 4096 + path.len() * 128,
                        reclaim,
                        stop,
                    )
                    .await?;
                Ok((data, mode))
            }
            .await;
            let _ = files.release(&binding, &opened.token);
            match result {
                Ok((data, mode)) => batch.push(path, &data, mode),
                Err(reason) => {
                    capture.excluded.insert(path);
                    capture.omit(reason);
                    continue;
                }
            }
            if batch.full() {
                self.import(scratch, &mut capture, std::mem::take(&mut batch), stop)
                    .await;
            }
        }
        if !batch.files.is_empty() {
            self.import(scratch, &mut capture, batch, stop).await;
        }
        Ok(capture)
    }
    async fn import(
        &self,
        scratch: &Scratch,
        capture: &mut Capture,
        mut batch: ImportBatch,
        stop: &CancellationToken,
    ) {
        batch.input.extend_from_slice(b"done\n");
        let result = self
            .run(
                scratch.path(),
                Some(scratch.path()),
                &["fast-import", "--quiet", "--done"],
                batch.input,
                stop,
            )
            .await
            .and_then(|output| {
                let ids = output
                    .split(|byte| *byte == b'\n')
                    .filter(|line| !line.is_empty())
                    .map(object_id)
                    .collect::<Result<Vec<_>>>()?;
                if ids.len() != batch.files.len() {
                    return Err(OmissionKind::Git);
                }
                Ok(ids)
            });
        match result {
            Ok(ids) => {
                for ((path, mode), oid) in batch.files.into_iter().zip(ids) {
                    capture.files.insert(path, (oid, mode));
                }
            }
            Err(reason) => {
                let count = u32::try_from(batch.files.len()).expect("at most 64 files per import");
                record_omission(&mut capture.omissions, reason, count);
                capture
                    .excluded
                    .extend(batch.files.into_iter().map(|(path, _)| path));
            }
        }
    }
    async fn read_file(
        files: &dyn Files,
        binding: &FilesBinding,
        opened: &rsi_files_protocol::OpenedFile,
        stop: &CancellationToken,
    ) -> Result<Vec<u8>> {
        let mut bytes =
            Vec::with_capacity(usize::try_from(opened.length).map_err(|_| OmissionKind::Limit)?);
        while (bytes.len() as u64) < opened.length {
            if stop.is_cancelled() {
                return Err(OmissionKind::Deadline);
            }
            let page = files
                .read(
                    binding.clone(),
                    opened.token.clone(),
                    bytes.len() as u64,
                    65536,
                    stop.clone(),
                )
                .await
                .map_err(|_| OmissionKind::Unreadable)?;
            let chunk = page.bytes;
            if page.total != opened.length
                || page.offset != bytes.len() as u64
                || chunk.is_empty()
                || bytes.len() + chunk.len() > FILE_BYTES
            {
                return Err(OmissionKind::Unreadable);
            }
            bytes.extend(chunk);
        }
        files
            .describe(binding, &opened.token)
            .map_err(|_| OmissionKind::Unreadable)?;
        Ok(bytes)
    }
    async fn tree(
        &self,
        scratch: &Scratch,
        files: &BTreeMap<String, (String, u32)>,
        included: &BTreeSet<String>,
        stop: &CancellationToken,
    ) -> Result<String> {
        self.run(
            scratch.path(),
            Some(scratch.path()),
            &["read-tree", "--empty"],
            vec![],
            stop,
        )
        .await?;
        let mut entries = Vec::new();
        for (path, (oid, mode)) in files {
            if included.contains(path) {
                entries.extend_from_slice(format!("{mode:o} {oid}\t{path}\0").as_bytes());
            }
        }
        if entries.len() > FILE_BYTES {
            return Err(OmissionKind::Limit);
        }
        self.run(
            scratch.path(),
            Some(scratch.path()),
            &["update-index", "-z", "--index-info"],
            entries,
            stop,
        )
        .await?;
        object_id(
            &self
                .run(
                    scratch.path(),
                    Some(scratch.path()),
                    &["write-tree"],
                    vec![],
                    stop,
                )
                .await?,
        )
    }
    pub async fn compare(
        &self,
        scratch: &Scratch,
        before: &Capture,
        after: &Capture,
        stop: &CancellationToken,
    ) -> Result<Option<Comparison>> {
        if stop.is_cancelled() {
            return Err(OmissionKind::Deadline);
        }
        let included: BTreeSet<_> = before
            .files
            .keys()
            .chain(after.files.keys())
            .filter(|p| {
                before.known(p) && after.known(p) && before.files.get(*p) != after.files.get(*p)
            })
            .cloned()
            .collect();
        if included.is_empty() {
            return Ok(None);
        }
        let old = self.tree(scratch, &before.files, &included, stop).await?;
        let new = self.tree(scratch, &after.files, &included, stop).await?;
        let bytes = self
            .run(
                scratch.path(),
                Some(scratch.path()),
                &[
                    "diff-tree",
                    "--no-commit-id",
                    "--numstat",
                    "-z",
                    "-r",
                    "-M",
                    "--no-ext-diff",
                    "--no-textconv",
                    &old,
                    &new,
                ],
                vec![],
                stop,
            )
            .await?;
        Ok(Some(Comparison {
            before: old,
            after: new,
            files: numstat(&bytes)?,
        }))
    }
    pub async fn diff(
        &self,
        scratch: &Scratch,
        comparison: &Comparison,
        file: &FileChange,
        stop: &CancellationToken,
    ) -> Result<String> {
        let mut args = vec![
            "diff-tree",
            "--no-commit-id",
            "-p",
            "-r",
            "-M",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            &comparison.before,
            &comparison.after,
            "--",
            &file.path,
        ];
        if let Some(previous) = &file.previous_path {
            args.push(previous);
        }
        String::from_utf8(
            self.run(scratch.path(), Some(scratch.path()), &args, vec![], stop)
                .await?,
        )
        .map_err(|_| OmissionKind::Binary)
    }
}
#[derive(Debug)]
pub(super) struct Comparison {
    pub before: String,
    pub after: String,
    pub files: Vec<FileChange>,
}
fn object_id(bytes: &[u8]) -> Result<String> {
    let value = std::str::from_utf8(bytes)
        .map_err(|_| OmissionKind::Git)?
        .trim();
    if !matches!(value.len(), 40 | 64)
        || !value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(OmissionKind::Git);
    }
    Ok(value.into())
}
fn numstat(bytes: &[u8]) -> Result<Vec<FileChange>> {
    let mut parts = bytes.split(|b| *b == 0);
    let mut files = Vec::new();
    while let Some(line) = parts.next() {
        if line.is_empty() {
            continue;
        }
        let value = std::str::from_utf8(line).map_err(|_| OmissionKind::Git)?;
        let mut fields = value.splitn(3, '\t');
        let added = fields
            .next()
            .ok_or(OmissionKind::Git)?
            .parse()
            .map_err(|_| OmissionKind::Binary)?;
        let removed = fields
            .next()
            .ok_or(OmissionKind::Git)?
            .parse()
            .map_err(|_| OmissionKind::Binary)?;
        let name = fields.next().ok_or(OmissionKind::Git)?;
        let (path, previous_path) = if name.is_empty() {
            let old = std::str::from_utf8(parts.next().ok_or(OmissionKind::Git)?)
                .map_err(|_| OmissionKind::Git)?;
            let new = std::str::from_utf8(parts.next().ok_or(OmissionKind::Git)?)
                .map_err(|_| OmissionKind::Git)?;
            (new.to_owned(), Some(old.to_owned()))
        } else {
            (name.to_owned(), None)
        };
        let file = FileChange {
            path,
            previous_path,
            added,
            removed,
        };
        file.validate().map_err(|_| OmissionKind::Git)?;
        if files.len() >= 20_000 {
            return Err(OmissionKind::Limit);
        }
        files.push(file);
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

impl Drop for Scratch {
    fn drop(&mut self) {
        self.remove_directory();
    }
}

async fn collected(process: ManagedProcess, stop: &CancellationToken) -> Result<Vec<u8>> {
    let guard = Terminate(process.clone());
    let outcome = tokio::select! {biased;()=stop.cancelled()=>{process.terminate();let _=process.wait().await;return Err(OmissionKind::Deadline);},outcome=process.wait()=>outcome.map_err(|_|OmissionKind::Git)?};
    let output = process
        .stdout()
        .read_from(0)
        .map_err(|_| OmissionKind::Git)?;
    drop(guard);
    if outcome.exit_code != Some(0) {
        let stderr = process
            .stderr()
            .read_from(0)
            .map_err(|_| OmissionKind::Git)?;
        if outcome.exit_code == Some(128)
            && stderr.bytes.starts_with(b"fatal: not a git repository")
        {
            return Err(OmissionKind::NonGit);
        }
        return Err(OmissionKind::Git);
    }
    if output.lossy || output.oldest_offset != 0 || output.next_offset > FILE_BYTES as u64 {
        return Err(OmissionKind::Limit);
    }
    Ok(output.bytes)
}

fn has_local_git_repository(workspace: &Path) -> bool {
    workspace
        .ancestors()
        .any(|dir| dir.join(".git").symlink_metadata().is_ok())
}

fn arguments(args: &[&str]) -> Vec<String> {
    let mut arguments: Vec<String> = [
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.untrackedCache=false",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.quotePath=false",
        "-c",
        "gc.auto=0",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    arguments.extend(args.iter().map(|s| (*s).to_owned()));
    arguments
}

#[cfg(test)]
mod batch_tests {
    use super::*;

    #[test]
    fn import_uses_byte_lengths_and_keeps_only_names_and_modes_with_the_marks() {
        let mut batch = ImportBatch::default();
        batch.push("path with spaces".into(), "界\n".as_bytes(), 0o100_755);
        batch.push("empty".into(), b"", 0o100_644);
        assert_eq!(
            batch.input,
            "blob\nmark :1\ndata 4\n界\n\nget-mark :1\nblob\nmark :2\ndata 0\n\nget-mark :2\n"
                .as_bytes()
        );
        assert_eq!(
            batch.files,
            [
                ("path with spaces".into(), 0o100_755),
                ("empty".into(), 0o100_644)
            ]
        );
        assert!(!batch.full());
        for _ in 2..64 {
            batch.push("tiny".into(), b"x", 0o100_644);
        }
        assert!(batch.full());
        let mut large = ImportBatch::default();
        large.push("large".into(), &vec![b'x'; FILE_BYTES], 0o100_644);
        assert!(large.full());
    }

    #[test]
    fn omission_counts_merge_in_kind_order_and_saturate() {
        use OmissionKind::{Binary, Deadline, Git};
        let mut rows = Vec::new();
        for (kind, count) in [
            (Git, 12),
            (Deadline, 1),
            (Binary, u32::MAX),
            (Git, 52),
            (Binary, 1),
        ] {
            record_omission(&mut rows, kind, count);
        }
        assert_eq!(
            rows,
            [
                Omission {
                    kind: Deadline,
                    count: 1
                },
                Omission {
                    kind: Binary,
                    count: u32::MAX
                },
                Omission {
                    kind: Git,
                    count: 64
                },
            ]
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "lease_tests.rs"]
mod lease_tests;
