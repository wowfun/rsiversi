use rsi_execution::{ExecutionLease, ExecutionLocation, ResolvedProgram};
use rsi_files_protocol::{FileStamp, Files, FilesBinding, FilesCaller, FilesError, RelativePath};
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
const FAST_IMPORT: &[&str] = &[
    // These imports only construct bare objects. A remote name need not be
    // checkout-safe on the Windows host that stores the comparison.
    #[cfg(windows)]
    "-c",
    #[cfg(windows)]
    "core.protectNTFS=false",
    "-c",
    "fastimport.unpackLimit=0",
    "fast-import",
    "--quiet",
    "--done",
];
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
    binding: Option<FilesBinding>,
    cache: BTreeMap<String, CachedFile>,
    pub directory: Option<tempfile::TempDir>,
    pub tasks: tokio_util::task::TaskTracker,
    permit: Option<OwnedSemaphorePermit>,
}
#[derive(Debug)]
struct CachedFile {
    stamp: FileStamp,
    executable: bool,
    kind: CachedKind,
}
#[derive(Debug)]
enum CachedKind {
    Text(String),
    Binary,
    Oversize,
}
impl CachedFile {
    fn include(&self, path: String, capture: &mut Capture, bytes: &mut usize) {
        if self.stamp.len > (CAPTURE_BYTES - *bytes).min(FILE_BYTES) as u64 {
            capture.exclude(path, OmissionKind::Limit);
            return;
        }
        *bytes += self.stamp.len as usize;
        match &self.kind {
            CachedKind::Binary => capture.exclude(path, OmissionKind::Binary),
            CachedKind::Text(oid) => {
                capture
                    .files
                    .insert(path, (oid.clone(), mode(self.executable)));
            }
            CachedKind::Oversize => unreachable!("checked single file size"),
        }
    }
}
fn mode(executable: bool) -> u32 {
    if executable { 0o100_755 } else { 0o100_644 }
}
impl Scratch {
    pub fn path(&self) -> &Path {
        self.directory.as_ref().expect("live scratch").path()
    }
    fn reserve(&mut self, quota: &Arc<Semaphore>, bytes: usize) -> Result<()> {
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
        let permit = quota
            .clone()
            .try_acquire_many_owned(count)
            .map_err(|_| OmissionKind::Capacity)?;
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
    pub(super) fn tracks(&self, path: &str) -> bool {
        self.files.contains_key(path) || self.excluded.contains(path)
    }
    pub(super) fn can_compare(&self) -> bool {
        self.listed_complete || !self.files.is_empty()
    }

    fn omit(&mut self, reason: OmissionKind) {
        record_omission(&mut self.omissions, reason, 1);
    }
    fn exclude(&mut self, path: String, reason: OmissionKind) {
        self.excluded.insert(path);
        self.omit(reason);
    }
    fn changes<'a>(&'a self, other: &'a Self) -> impl Iterator<Item = (&'a str, &'a str, u32)> {
        self.files.iter().filter_map(move |(path, file)| {
            let changed = match other.files.get(path) {
                Some(peer) => peer != file,
                None => other.listed_complete && !other.excluded.contains(path),
            };
            changed.then_some((path.as_str(), file.0.as_str(), file.1))
        })
    }
}
#[derive(Default)]
struct ImportBatch {
    input: Vec<u8>,
    files: Vec<(String, bool, Option<FileStamp>)>,
}

impl ImportBatch {
    // The first file is unframed until a second one joins it. Allow for both
    // headers (two-digit marks, seven-digit lengths) and the final command.
    const FRAMING: usize =
        2 * b"blob\nmark :64\ndata 4194304\n\nget-mark :64\n".len() + b"done\n".len();

    fn needs_flush(&self, next_bytes: usize) -> bool {
        self.files.len() == 64
            || (!self.files.is_empty()
                && self.input.len() + next_bytes + Self::FRAMING
                    > rsi_process::MAXIMUM_PROCESS_STDIN_BYTES)
    }

    fn push(&mut self, path: String, data: Vec<u8>, executable: bool, stamp: Option<FileStamp>) {
        self.files.push((path, executable, stamp));
        let mark = self.files.len();
        if mark == 1 {
            self.input = data;
            return;
        }
        if mark == 2 {
            let first = std::mem::take(&mut self.input);
            self.input.reserve(first.len() + data.len() + Self::FRAMING);
            self.blob(1, &first);
        }
        self.blob(mark, &data);
    }

    fn blob(&mut self, mark: usize, data: &[u8]) {
        use std::io::Write as _;
        writeln!(self.input, "blob\nmark :{mark}\ndata {}", data.len()).expect("Vec write");
        self.input.extend_from_slice(data);
        writeln!(self.input, "\nget-mark :{mark}").expect("Vec write");
    }
}

struct Terminate(ManagedProcess);
impl Drop for Terminate {
    fn drop(&mut self) {
        self.0.terminate();
    }
}
impl Git {
    pub(super) async fn reader(
        &self,
        workspace: &Path,
        execution: Option<&ExecutionLease>,
    ) -> Option<Arc<dyn Files>> {
        let request = WorkspaceReadRequest {
            mode: SandboxMode::ReadOnly,
            cwd: workspace.to_owned(),
            workspace: workspace.to_owned(),
        };
        match execution {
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
        }
    }
    pub(super) fn binding(workspace: &Path) -> FilesBinding {
        FilesBinding::new(
            FilesCaller::default(),
            "workspace-review",
            "1",
            workspace.to_owned(),
        )
        .expect("trusted canonical workspace")
    }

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
        let process = if scratch.is_some() || cfg!(windows) {
            self.sandbox.confine(request).await
        } else {
            self.sandbox.confine_source_reader(request).await
        }
        .map_err(|_| OmissionKind::Git)?;
        let mut environment = base_git_environment();
        if let Some(scratch) = scratch {
            environment.push((
                "GIT_DIR".into(),
                scratch.join("repository").into_os_string(),
            ));
            environment.push(("HOME".into(), scratch.as_os_str().to_owned()));
        }
        process.prepare_environment(&mut environment);
        let process = self
            .process
            .spawn(ProcessSpec {
                capture: None,
                process: rsi_process::NativeLaunch {
                    plan: process,
                    environment,
                },
                stdin: input,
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
                        environment: base_git_environment(),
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
        let request = ProcessRequest {
            stdio: ProcessStdio::Pipes,
            mode: SandboxMode::ReadOnly,
            program,
            arguments: arguments(ARGS),
            cwd: workspace.to_owned(),
            workspace: workspace.to_owned(),
        };
        let process = if cfg!(windows)
            && matches!(execution.binding().location(), ExecutionLocation::Local)
        {
            execution.prepare(request).await
        } else {
            execution.prepare_source_reader(request).await
        }
        .map_err(|_| OmissionKind::Unreadable)?;
        if stop.is_cancelled() {
            return Err(OmissionKind::Deadline);
        }
        let process = execution
            .spawn(ProcessSpec {
                capture: None,
                process,
                stdin: vec![],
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
            binding: None,
            cache: BTreeMap::new(),
            directory: None,
            tasks: self.tasks.clone(),
            permit: None,
        }
    }
    pub async fn initialize(&self, base: &Path, stop: &CancellationToken) -> Result<Scratch> {
        let mut scratch = self.scratch();
        scratch.reserve(&self.quota, 4 * 1024 * 1024)?;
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
    pub async fn capture(
        &self,
        workspace: &Path,
        base: &Path,
        scratch: &mut Scratch,
        stop: &CancellationToken,
        execution: Option<&ExecutionLease>,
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
        let files = self.reader(workspace, execution).await;
        let Some(files) = files else {
            capture.omit(OmissionKind::Unreadable);
            capture.listed_complete = false;
            return Ok(capture);
        };
        if scratch.directory.is_none() {
            *scratch = self.initialize(base, stop).await?;
        }
        let binding = Self::binding(workspace);
        if scratch.binding.as_ref() != Some(&binding) {
            scratch.cache.clear();
            scratch.binding = Some(binding.clone());
        } else {
            scratch.cache.retain(|path, _| names.contains(path));
        }
        let mut bytes = 0;
        let mut batch = ImportBatch::default();
        for path in names {
            if stop.is_cancelled() {
                capture.listed_complete = false;
                capture.omit(OmissionKind::Deadline);
                break;
            }
            let Ok(relative) = RelativePath::new(path.as_bytes()) else {
                capture.exclude(path, OmissionKind::Unreadable);
                continue;
            };
            let maximum = FILE_BYTES.min(CAPTURE_BYTES - bytes);
            if let Some(entry) = scratch.cache.get(&path) {
                if matches!(files.stat_workspace_file(binding.clone(), relative.clone(), stop.clone()).await, Ok(identity) if identity == (entry.stamp, entry.executable))
                {
                    entry.include(path, &mut capture, &mut bytes);
                    continue;
                }
                scratch.cache.remove(&path);
            }
            let file = match files
                .read_workspace_file(binding.clone(), relative.clone(), maximum, stop.clone())
                .await
            {
                Ok(file) => file,
                // Git also lists tracked deletions; only Missing proves absence.
                Err(FilesError::Missing) => continue,
                Err(FilesError::Capacity) => {
                    if maximum == FILE_BYTES
                        && let Ok((stamp, executable)) = files
                            .stat_workspace_file(binding.clone(), relative, stop.clone())
                            .await
                        && stamp.len > FILE_BYTES as u64
                    {
                        scratch.cache.insert(
                            path.clone(),
                            CachedFile {
                                stamp,
                                executable,
                                kind: CachedKind::Oversize,
                            },
                        );
                    }
                    capture.exclude(path, OmissionKind::Limit);
                    continue;
                }
                Err(_) => {
                    capture.exclude(path, OmissionKind::Unreadable);
                    continue;
                }
            };
            bytes += file.bytes.len();
            if file.bytes.contains(&0) || std::str::from_utf8(&file.bytes).is_err() {
                if let Some(stamp) = file.stamp {
                    scratch.cache.insert(
                        path.clone(),
                        CachedFile {
                            stamp,
                            executable: file.executable,
                            kind: CachedKind::Binary,
                        },
                    );
                }
                capture.exclude(path, OmissionKind::Binary);
                continue;
            }
            if let Err(reason) =
                scratch.reserve(&self.quota, file.bytes.len() * 2 + 4096 + path.len() * 128)
            {
                capture.exclude(path, reason);
                continue;
            }
            if batch.needs_flush(file.bytes.len()) {
                self.import(scratch, &mut capture, std::mem::take(&mut batch), stop)
                    .await;
            }
            batch.push(path, file.bytes, file.executable, file.stamp);
        }
        if !batch.files.is_empty() {
            self.import(scratch, &mut capture, batch, stop).await;
        }
        Ok(capture)
    }
    async fn import(
        &self,
        scratch: &mut Scratch,
        capture: &mut Capture,
        mut batch: ImportBatch,
        stop: &CancellationToken,
    ) {
        let args: &[&str] = if batch.files.len() == 1 {
            &["hash-object", "-w", "--stdin"]
        } else {
            batch.input.extend_from_slice(b"done\n");
            FAST_IMPORT
        };
        let result = self
            .run(
                scratch.path(),
                Some(scratch.path()),
                args,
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
                for ((path, executable, stamp), oid) in batch.files.into_iter().zip(ids) {
                    if let Some(stamp) = stamp {
                        scratch.cache.insert(
                            path.clone(),
                            CachedFile {
                                stamp,
                                executable,
                                kind: CachedKind::Text(oid.clone()),
                            },
                        );
                    }
                    capture.files.insert(path, (oid, mode(executable)));
                }
            }
            Err(reason) => {
                let count = u32::try_from(batch.files.len()).expect("at most 64 files per import");
                record_omission(&mut capture.omissions, reason, count);
                capture
                    .excluded
                    .extend(batch.files.into_iter().map(|(path, ..)| path));
            }
        }
    }
    async fn tree<'a>(
        &self,
        scratch: &Scratch,
        files: impl Iterator<Item = (&'a str, &'a str, u32)>,
        stop: &CancellationToken,
    ) -> Result<String> {
        use std::io::Write as _;
        // Read the root tree inside the import, then drop the temporary ref.
        let mut input = b"commit refs/heads/snapshot\ncommitter Review <review@example.invalid> 0 +0000\ndata 0\n\n".to_vec();
        for (path, oid, mode) in files {
            write!(input, "M {mode:o} {oid} \"").expect("Vec write");
            for byte in path.bytes() {
                match byte {
                    b'"' => input.extend_from_slice(b"\\\""),
                    b'\n' => input.extend_from_slice(b"\\n"),
                    b'\r' => input.extend_from_slice(b"\\r"),
                    _ => input.push(byte),
                }
            }
            input.extend_from_slice(b"\"\n");
        }
        input.extend_from_slice(b"ls \"\"\n\nreset refs/heads/snapshot\n\ndone\n");
        let output = self
            .run(
                scratch.path(),
                Some(scratch.path()),
                FAST_IMPORT,
                input,
                stop,
            )
            .await?;
        let id = output
            .strip_prefix(b"040000 tree ")
            .and_then(|line| line.strip_suffix(b"\t\n"))
            .ok_or(OmissionKind::Git)?;
        object_id(id)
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
        let mut old = before.changes(after).peekable();
        let mut new = after.changes(before).peekable();
        if old.peek().is_none() && new.peek().is_none() {
            return Ok(None);
        }
        let old = self.tree(scratch, old, stop).await?;
        let new = self.tree(scratch, new, stop).await?;
        let args = [
            "diff-tree",
            "--no-commit-id",
            "--numstat",
            "-p",
            "--no-color",
            "-z",
            "-r",
            "-M",
            "--no-ext-diff",
            "--no-textconv",
            &old,
            &new,
        ];
        let bytes = match self
            .run(scratch.path(), Some(scratch.path()), &args, vec![], stop)
            .await
        {
            Err(OmissionKind::Limit) => {
                let threshold = format!(
                    "core.bigFileThreshold={}",
                    rsi_agent_session_protocol::MAXIMUM_REVIEW_BYTES - 1
                );
                let mut bounded = vec!["-c", &threshold];
                bounded.extend_from_slice(&args);
                self.run(scratch.path(), Some(scratch.path()), &bounded, vec![], stop)
                    .await?
            }
            other => other?,
        };
        comparison(&bytes)
    }
}
#[derive(Debug)]
pub(super) struct Comparison {
    pub files: Vec<FileChange>,
    pub patches: Vec<String>,
    pub omitted: u32,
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
fn comparison(bytes: &[u8]) -> Result<Option<Comparison>> {
    if bytes.is_empty() {
        return Ok(None);
    }
    let separator = bytes
        .windows(2)
        .position(|pair| pair == [0, 0])
        .ok_or(OmissionKind::Git)?;
    let mut parts = bytes[..separator].split(|b| *b == 0);
    let mut files = Vec::new();
    let mut omitted = 0;
    let mut patches = Vec::new();
    // With -z --numstat -p, the empty field separates ordered statistics from patches.
    let text = std::str::from_utf8(&bytes[separator + 2..]).map_err(|_| OmissionKind::Binary)?;
    let mut ends = text
        .match_indices("\ndiff --git ")
        .map(|(at, _)| at + 1)
        .chain([text.len()]);
    let mut start = 0;
    while let Some(line) = parts.next() {
        if line.is_empty() {
            continue;
        }
        let value = std::str::from_utf8(line).map_err(|_| OmissionKind::Git)?;
        let mut fields = value.splitn(3, '\t');
        let added = fields.next().ok_or(OmissionKind::Git)?;
        let removed = fields.next().ok_or(OmissionKind::Git)?;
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
        let end = ends.next().ok_or(OmissionKind::Git)?;
        let diff = &text[start..end];
        start = end;
        if added == "-" && removed == "-" {
            omitted += 1;
            continue;
        }
        let file = FileChange {
            path,
            previous_path,
            added: added.parse().map_err(|_| OmissionKind::Git)?,
            removed: removed.parse().map_err(|_| OmissionKind::Git)?,
        };
        file.validate().map_err(|_| OmissionKind::Git)?;
        files.push(file);
        patches.push(diff.to_owned());
    }
    if ends.next().is_some() {
        return Err(OmissionKind::Git);
    }
    Ok(Some(Comparison {
        files,
        patches,
        omitted,
    }))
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

fn base_git_environment() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    #[cfg(windows)]
    let extra = std::iter::once((
        std::ffi::OsString::from("SystemRoot"),
        std::env::var_os("SystemRoot")
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| std::ffi::OsString::from(r"C:\Windows")),
    ));
    #[cfg(not(windows))]
    let extra = std::iter::empty::<(std::ffi::OsString, std::ffi::OsString)>();

    std::iter::once(("PATH", "/usr/bin:/bin"))
        .chain(SOURCE_GIT_ENVIRONMENT.iter().copied())
        .map(|(key, value)| (key.into(), value.into()))
        .chain(extra)
        .collect()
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
    #[cfg(windows)]
    {
        arguments.push("-c".to_owned());
        arguments.push("safe.directory=*".to_owned());
    }
    arguments.extend(args.iter().map(|s| (*s).to_owned()));
    arguments
}

#[cfg(test)]
mod batch_tests {
    use super::*;

    #[test]
    fn cached_blobs_recheck_the_current_capture_limit() {
        let cached = CachedFile {
            stamp: FileStamp {
                len: 4,
                modified: (0, 0),
                changed: (0, 0),
                file_id: [0; 24],
            },
            executable: true,
            kind: CachedKind::Text("oid".into()),
        };
        let mut full = Capture::default();
        let mut bytes = CAPTURE_BYTES - 3;
        cached.include("x".into(), &mut full, &mut bytes);
        assert!(full.excluded.contains("x"));
        assert_eq!(bytes, CAPTURE_BYTES - 3);
        let mut fresh = Capture::default();
        bytes = 0;
        cached.include("x".into(), &mut fresh, &mut bytes);
        assert_eq!(fresh.files["x"], ("oid".into(), 0o100_755));
        assert_eq!(bytes, 4);
    }

    #[test]
    fn import_uses_byte_lengths_and_keeps_only_names_and_modes_with_the_marks() {
        let mut batch = ImportBatch::default();
        batch.push(
            "path with spaces".into(),
            "界\n".as_bytes().to_vec(),
            true,
            None,
        );
        assert_eq!(batch.input, "界\n".as_bytes());
        batch.push("empty".into(), Vec::new(), false, None);
        assert_eq!(
            batch.input,
            "blob\nmark :1\ndata 4\n界\n\nget-mark :1\nblob\nmark :2\ndata 0\n\nget-mark :2\n"
                .as_bytes()
        );
        assert_eq!(
            batch.files,
            [
                ("path with spaces".into(), true, None),
                ("empty".into(), false, None)
            ]
        );
        assert!(!batch.needs_flush(0));
        for _ in 2..64 {
            batch.push("tiny".into(), b"x".to_vec(), false, None);
        }
        assert!(batch.needs_flush(0));
        let mut large = ImportBatch::default();
        assert!(!large.needs_flush(FILE_BYTES));
        let bytes = vec![b'x'; FILE_BYTES];
        let address = bytes.as_ptr();
        large.push("large".into(), bytes, false, None);
        assert_eq!(large.input.as_ptr(), address);
        assert_eq!(large.input.len(), rsi_process::MAXIMUM_PROCESS_STDIN_BYTES);
        assert!(large.needs_flush(0));
    }

    #[test]
    fn changes_distinguish_mode_changes_absence_and_incomplete_inventory() {
        let mut current = Capture::default();
        for path in ["excluded", "mode", "new", "same"] {
            current
                .files
                .insert(path.to_owned(), ("oid".into(), 0o100_755));
        }
        let mut peer = Capture::default();
        peer.files.insert("mode".into(), ("oid".into(), 0o100_644));
        peer.files.insert("same".into(), ("oid".into(), 0o100_755));
        peer.excluded.insert("excluded".into());
        assert_eq!(
            current.changes(&peer).collect::<Vec<_>>(),
            [("mode", "oid", 0o100_755)]
        );
        assert_eq!(
            peer.changes(&current).collect::<Vec<_>>(),
            [("mode", "oid", 0o100_644)]
        );
        peer.listed_complete = true;
        assert_eq!(
            current.changes(&peer).collect::<Vec<_>>(),
            [("mode", "oid", 0o100_755), ("new", "oid", 0o100_755)]
        );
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

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use async_trait::async_trait;
    use rsi_execution::{
        BackendPlan, ExecutionAdmission, ExecutionAdmissionKind, ExecutionBackend,
        ExecutionOperation, ExecutionPin, ExecutionProvider, ExecutionTargetId, HostEpoch,
    };
    use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
    use rsi_process::{
        DuplexProcessSpec, ManagedDuplexProcess, ManagedPtyProcess, ProcessContract, ProcessError,
        PtyProcessSpec,
    };
    use rsi_sandbox::{SandboxContract, SandboxGeneration, WorkspaceReadScope};
    use std::{
        ffi::OsString,
        sync::atomic::{AtomicUsize, Ordering},
    };

    #[derive(Debug)]
    struct RoutingBackend {
        prepare_calls: AtomicUsize,
        source_reader_calls: AtomicUsize,
        files: Arc<dyn Files>,
    }

    #[async_trait]
    impl ExecutionBackend for RoutingBackend {
        async fn canonicalize(&self, path: &str) -> rsi_process::Result<String> {
            Ok(path.to_owned())
        }
        async fn resolve_program(&self, selector: &str) -> rsi_process::Result<ResolvedProgram> {
            assert_eq!(selector, "review_git");
            Ok(ResolvedProgram {
                program: "/usr/bin/git".into(),
                environment: SOURCE_GIT_ENVIRONMENT
                    .iter()
                    .map(|(k, v)| ((*k).into(), (*v).into()))
                    .collect(),
            })
        }
        async fn resolve_local_program(
            &self,
            program: ResolvedProgram,
        ) -> rsi_process::Result<ResolvedProgram> {
            Ok(program)
        }
        async fn prepare(
            &self,
            request: ProcessRequest,
            _environment: Vec<(OsString, OsString)>,
            _: Vec<std::path::PathBuf>,
        ) -> rsi_process::Result<BackendPlan> {
            assert_eq!(request.mode, SandboxMode::ReadOnly);
            assert_eq!(request.stdio, ProcessStdio::Pipes);
            self.prepare_calls.fetch_add(1, Ordering::SeqCst);
            Err(ProcessError::Unsupported)
        }
        async fn prepare_source_reader(
            &self,
            request: ProcessRequest,
            _environment: Vec<(OsString, OsString)>,
        ) -> rsi_process::Result<BackendPlan> {
            assert_eq!(request.mode, SandboxMode::ReadOnly);
            assert_eq!(request.stdio, ProcessStdio::Pipes);
            self.source_reader_calls.fetch_add(1, Ordering::SeqCst);
            Err(ProcessError::Unsupported)
        }
        async fn spawn(
            &self,
            _spec: ProcessSpec<BackendPlan>,
            _pin: ExecutionPin,
        ) -> rsi_process::Result<ManagedProcess> {
            panic!("prepare intentionally stopped before spawn");
        }
        async fn spawn_duplex(
            &self,
            _spec: DuplexProcessSpec<BackendPlan>,
            _pin: ExecutionPin,
        ) -> rsi_process::Result<ManagedDuplexProcess> {
            panic!("batch only");
        }
        async fn spawn_pty(
            &self,
            _spec: PtyProcessSpec<BackendPlan>,
            _pin: ExecutionPin,
        ) -> rsi_process::Result<ManagedPtyProcess> {
            panic!("batch only");
        }
        async fn workspace_read(
            &self,
            request: WorkspaceReadRequest,
        ) -> rsi_process::Result<WorkspaceReadScope> {
            WorkspaceReadScope::new(request, SandboxGeneration::default())
                .map_err(ProcessError::Sandbox)
        }
        fn files(&self) -> Arc<dyn Files> {
            self.files.clone()
        }
    }

    #[derive(Debug, Default)]
    struct AllowAll;

    impl ExecutionAdmission for AllowAll {
        fn admit(&self, _kind: ExecutionAdmissionKind) -> rsi_process::Result<ExecutionOperation> {
            Ok(ExecutionOperation::new(()))
        }
    }

    fn discover_windows_git() -> Option<PathBuf> {
        let candidates = [
            PathBuf::from(r"D:\Program Files\Git\bin\git.exe"),
            PathBuf::from(r"C:\Program Files\Git\bin\git.exe"),
            PathBuf::from(r"C:\Program Files\Git\cmd\git.exe"),
        ];
        if let Some(found) = candidates.into_iter().find(|path| path.is_file()) {
            return Some(found);
        }
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|dir| dir.join("git.exe"))
            .find(|path| path.is_file())
    }

    fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
        let text = path.to_string_lossy();
        if let Some(stripped) = text.strip_prefix(r"\\?\") {
            PathBuf::from(stripped)
        } else {
            path
        }
    }

    #[test]
    fn windows_environment_and_arguments_include_system_root_and_safe_directory() {
        let env = base_git_environment();
        assert!(
            env.iter().any(|(k, v)| k == "SystemRoot" && !v.is_empty()),
            "SystemRoot must be present on Windows"
        );
        for (expected_key, expected_value) in SOURCE_GIT_ENVIRONMENT {
            assert!(
                env.iter()
                    .any(|(k, v)| k == expected_key && v == expected_value),
                "missing SOURCE_GIT_ENVIRONMENT entry {expected_key}"
            );
        }
        let args = arguments(&["ls-files"]);
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "-c" && pair[1] == "safe.directory=*"),
            "missing -c safe.directory=* in {args:?}"
        );
        assert_eq!(args.last().map(String::as_str), Some("ls-files"));
    }

    #[tokio::test]
    async fn local_windows_lease_uses_prepare_while_ssh_uses_source_reader() {
        let temporary = tempfile::tempdir().unwrap();
        let workspace = temporary.path().join("repo");
        std::fs::create_dir_all(workspace.join(".git")).unwrap();

        let runtime = Runtime::default();
        let process_owner = crate::test_support::install_process(&runtime).await;
        let process = runtime.root().lookup_local::<ProcessContract>().unwrap();
        let local_files = Arc::new(rsi_files::LocalFiles::new().unwrap());
        let files: Arc<dyn Files> = local_files.clone();
        let tasks = tokio_util::task::TaskTracker::new();
        let git = Git {
            process,
            sandbox: Arc::new(crate::test_support::TestSandbox),
            files: files.clone(),
            program: PathBuf::from(r"C:\Program Files\Git\bin\git.exe"),
            quota: Arc::new(Semaphore::new(64 * 1024 * 1024)),
            tasks: tasks.clone(),
        };
        let stop = CancellationToken::new();

        let local_backend = Arc::new(RoutingBackend {
            prepare_calls: AtomicUsize::new(0),
            source_reader_calls: AtomicUsize::new(0),
            files: files.clone(),
        });
        let local_lease = ExecutionProvider::new(
            HostEpoch::from_bytes([1; 16]),
            ExecutionLocation::Local,
            0,
            0,
            local_backend.clone(),
        )
        .unwrap()
        .lease(Arc::new(AllowAll))
        .unwrap();
        let local_err = git
            .source_listing(&workspace, Some(&local_lease), &stop)
            .await
            .unwrap_err();
        assert_eq!(local_err, OmissionKind::Unreadable);
        assert_eq!(local_backend.prepare_calls.load(Ordering::SeqCst), 1);
        assert_eq!(local_backend.source_reader_calls.load(Ordering::SeqCst), 0);

        let ssh_backend = Arc::new(RoutingBackend {
            prepare_calls: AtomicUsize::new(0),
            source_reader_calls: AtomicUsize::new(0),
            files,
        });
        let ssh_lease = ExecutionProvider::new(
            HostEpoch::from_bytes([2; 16]),
            ExecutionLocation::Ssh {
                target: ExecutionTargetId::parse("a".repeat(32)).unwrap(),
            },
            1,
            1,
            ssh_backend.clone(),
        )
        .unwrap()
        .lease(Arc::new(AllowAll))
        .unwrap();
        let ssh_err = git
            .source_listing(&workspace, Some(&ssh_lease), &stop)
            .await
            .unwrap_err();
        assert_eq!(ssh_err, OmissionKind::Unreadable);
        assert_eq!(ssh_backend.prepare_calls.load(Ordering::SeqCst), 0);
        assert_eq!(ssh_backend.source_reader_calls.load(Ordering::SeqCst), 1);

        drop((local_lease, ssh_lease, git));
        tasks.close();
        tasks.wait().await;
        local_files.close().await;
        assert!(process_owner.dispose().await.is_clean());
        assert!(runtime.shutdown().await.is_clean());
    }

    #[tokio::test]
    async fn real_windows_sandbox_captures_and_diffs_workspace_changes() {
        let Some(git_exe) = discover_windows_git() else {
            return;
        };
        let temporary = tempfile::tempdir().unwrap();
        let workspace = temporary.path().join("repo");
        std::fs::create_dir_all(&workspace).unwrap();
        let workspace = strip_windows_verbatim_prefix(std::fs::canonicalize(&workspace).unwrap());
        crate::test_support::git_command(&git_exe, &workspace, &["init", "--quiet"]);
        std::fs::write(workspace.join("hello.txt"), "before\n").unwrap();
        crate::test_support::git_command(&git_exe, &workspace, &["add", "hello.txt"]);

        let runtime = Runtime::default();
        let process_owner = crate::test_support::install_process(&runtime).await;
        let sandbox_owner = runtime
            .root()
            .apply(
                ResolvedFactory::linked(
                    "sandbox",
                    "test",
                    UpdateMode::Replayable,
                    Arc::new(rsi_sandbox_local::SandboxLocalFactory::default()),
                ),
                serde_json::json!({}),
            )
            .await
            .unwrap();
        let process = runtime.root().lookup_local::<ProcessContract>().unwrap();
        let sandbox = runtime.root().lookup_local::<SandboxContract>().unwrap();
        let local_files = Arc::new(rsi_files::LocalFiles::new().unwrap());
        let files: Arc<dyn Files> = local_files.clone();
        let tasks = tokio_util::task::TaskTracker::new();
        let git = Git {
            process,
            sandbox,
            files,
            program: git_exe,
            quota: Arc::new(Semaphore::new(256 * 1024 * 1024)),
            tasks: tasks.clone(),
        };
        let scratch_base = strip_windows_verbatim_prefix(
            std::fs::canonicalize(temporary.path())
                .unwrap()
                .join("scratch"),
        );
        let root = crate::scratch_root::Root::open(scratch_base).await.unwrap();
        let stop = CancellationToken::new();
        let mut scratch = git.scratch();

        std::fs::write(workspace.join("max.txt"), vec![b'x'; FILE_BYTES]).unwrap();
        let before = git
            .capture(&workspace, &root.path, &mut scratch, &stop, None)
            .await
            .unwrap();
        assert!(
            before.listed_complete && before.omissions.is_empty(),
            "unexpected baseline capture state: listed_complete={}, omissions={:?}",
            before.listed_complete,
            before.omissions
        );
        assert!(before.files.contains_key("hello.txt"));
        assert!(before.files.contains_key("max.txt"));

        std::fs::write(workspace.join("hello.txt"), "after\n").unwrap();
        std::fs::write(workspace.join("added.txt"), "brand new\n").unwrap();
        let after = git
            .capture(&workspace, &root.path, &mut scratch, &stop, None)
            .await
            .unwrap();
        assert!(
            after.listed_complete && after.omissions.is_empty(),
            "unexpected ending capture state: listed_complete={}, omissions={:?}",
            after.listed_complete,
            after.omissions
        );

        let comparison = git
            .compare(&scratch, &before, &after, &stop)
            .await
            .unwrap()
            .expect("comparison must report modified and added files");
        assert_eq!(comparison.files.len(), 2);
        let hello = comparison
            .files
            .iter()
            .position(|item| item.path == "hello.txt")
            .expect("hello.txt change");
        assert!(comparison.files.iter().any(|item| item.path == "added.txt"));
        let patch = &comparison.patches[hello];
        assert!(patch.contains("-before"), "unexpected patch:\n{patch}");
        assert!(patch.contains("+after"), "unexpected patch:\n{patch}");

        check_remote_filename(&git, &scratch, &before, &stop).await;
        drop((comparison, before, after, scratch, git));
        tasks.close();
        tasks.wait().await;
        local_files.close().await;
        assert!(process_owner.dispose().await.is_clean());
        assert!(sandbox_owner.dispose().await.is_clean());
        assert!(runtime.shutdown().await.is_clean());
    }

    async fn check_remote_filename(
        git: &Git,
        scratch: &Scratch,
        before: &Capture,
        stop: &CancellationToken,
    ) {
        // A Linux target can supply a valid path that has no NTFS spelling.
        let name = "路径/ \"script\"\n\ndeleteall\ndone";
        let empty = Capture {
            listed_complete: true,
            ..Capture::default()
        };
        let mut remote = Capture {
            listed_complete: true,
            ..Capture::default()
        };
        remote
            .files
            .insert(name.to_owned(), before.files["hello.txt"].clone());
        let foreign = git
            .compare(scratch, &empty, &remote, stop)
            .await
            .unwrap()
            .expect("compare remote filename");
        assert_eq!(foreign.files[0].path, name);
        assert!(foreign.patches[0].contains("+before"));
    }
}
