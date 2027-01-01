//! Native line-numbered `read`, workspace `glob` and `grep`, and confined atomic `write` and `edit` tools.

use crate::error as files_tool_error;
use async_trait::async_trait;
use memchr::{memchr, memchr_iter};
use rsi_execution::ExecutionLocation;
use rsi_files_native_fs::{
    Directory, DirectoryCreationError, EntryKind, create_absolute_directory_and_sync_no_follow,
    create_relative_workspace_file_no_follow, create_workspace_directory_no_follow,
    is_link_rejection, open_absolute_directory_no_follow, open_relative_directory_no_follow,
    open_relative_file_no_follow, resolve_absolute_root_alias,
};
use rsi_files_protocol::{
    DirectoryEntry, FileKind, Files, FilesBinding, FilesCaller, FilesError,
    MAXIMUM_DIRECTORY_PAGE_ENTRIES, MAXIMUM_FILE_PATH_BYTES, PathRead, ReadPage, ReadPath,
    RelativePath,
};
use rsi_sandbox::SandboxMode;
use rsi_tools_protocol::{
    ToolArguments, ToolContent, ToolDefinition, ToolError, ToolExecution, ToolExecutor, ToolPlan,
    ToolProgramRole, ToolRegistration, ToolResult, ToolRunPolicy, ToolScheduling, safe_tool_chars,
    safe_tool_text,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::VecDeque,
    fmt::Write as _,
    fs::Permissions,
    io::{Read as _, Write as _},
    ops::Range,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

const MAX_READ_LINES: usize = 2_000;
const MAX_LINE_CHARS: usize = 2_000;
const MAX_OUTPUT_BYTES: usize = 51_200;
const BINARY_SAMPLE_BYTES: usize = 8_192;
const MAX_READ_SCAN_BYTES: usize = 16 * 1024 * 1024;
const MAX_WALK_ENTRIES: usize = 20_000;
const MAX_WALK_DEPTH: usize = 32;
const MAX_SEARCH_RESULTS: usize = 2_000;
const MAX_GREP_FILE_BYTES: usize = 4 * 1024 * 1024;
const MAX_GREP_SCAN_BYTES: u64 = 32 * 1024 * 1024;
const MAX_EDIT_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_WRITE_BYTES: usize = 16 * 1024 * 1024;
const _: () = assert!(rsi_tools_protocol::MAXIMUM_TOOL_JSON_BYTES <= MAX_WRITE_BYTES);
const MAX_GLOB_BRANCHES: usize = 32;
const MAX_GLOB_SEGMENTS: usize = 64;

pub(super) fn registrations(
    files: &Arc<dyn Files>,
) -> rsi_tools_protocol::Result<Vec<ToolRegistration>> {
    Ok(vec![
        registration(
            "read",
            "Read 1-based numbered UTF-8 lines from a text file. Rejects binary/NUL files cleanly without hex dumps.",
            json!({
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "maxLength": MAXIMUM_FILE_PATH_BYTES },
                    "path": { "type": "string", "maxLength": MAXIMUM_FILE_PATH_BYTES },
                    "offset": { "type": "integer", "minimum": 1 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_READ_LINES }
                },
                "anyOf": [{ "required": ["file_path"] }, { "required": ["path"] }],
                "not": { "required": ["file_path", "path"] },
                "additionalProperties": false
            }),
            ToolScheduling::ParallelSafe,
            Arc::new(LineReadTool {
                files: files.clone(),
            }),
        )?,
        registration(
            "glob",
            "Find files matching a glob pattern (e.g. `**/*.rs`, `src/**/*.{ts,css}`) relative to path or cwd.",
            json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "minLength": 1, "maxLength": 1024 },
                    "path": { "type": "string", "maxLength": MAXIMUM_FILE_PATH_BYTES }
                },
                "required": ["pattern"],
                "additionalProperties": false
            }),
            ToolScheduling::ParallelSafe,
            Arc::new(GlobTool {
                files: files.clone(),
            }),
        )?,
        registration(
            "grep",
            "Search UTF-8 text files for lines matching `pattern`, optionally filtered by `include` glob.",
            json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "minLength": 1, "maxLength": 1024 },
                    "path": { "type": "string", "maxLength": MAXIMUM_FILE_PATH_BYTES },
                    "include": { "type": "string", "maxLength": 512 },
                    "case_insensitive": { "type": "boolean" }
                },
                "required": ["pattern"],
                "additionalProperties": false
            }),
            ToolScheduling::ParallelSafe,
            Arc::new(GrepTool {
                files: files.clone(),
            }),
        )?,
        registration(
            "write",
            "Atomically write complete UTF-8 text to `file_path`, creating parent directories inside the authorized workspace.",
            json!({
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "minLength": 1, "maxLength": MAXIMUM_FILE_PATH_BYTES },
                    "content": { "type": "string" }
                },
                "required": ["file_path", "content"],
                "additionalProperties": false
            }),
            ToolScheduling::Exclusive,
            Arc::new(WriteTool),
        )?,
        registration(
            "edit",
            "Replace `old_string` with `new_string` in a UTF-8 file, preserving existing LF/CRLF line endings.",
            json!({
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "minLength": 1, "maxLength": MAXIMUM_FILE_PATH_BYTES },
                    "old_string": { "type": "string", "minLength": 1 },
                    "new_string": { "type": "string" },
                    "replace_all": { "type": "boolean" }
                },
                "required": ["file_path", "old_string", "new_string"],
                "additionalProperties": false
            }),
            ToolScheduling::Exclusive,
            Arc::new(EditTool),
        )?,
    ])
}

fn registration(
    name: &str,
    description: &str,
    schema: Value,
    scheduling: ToolScheduling,
    executor: Arc<dyn ToolExecutor>,
) -> rsi_tools_protocol::Result<ToolRegistration> {
    Ok(ToolRegistration {
        output: None,
        definition: ToolDefinition::new(name, description, schema)?
            .with_scheduling(scheduling)
            .with_program_role(ToolProgramRole::Callable),
        run_policy: ToolRunPolicy::execution(Duration::from_secs(30)),
        executor,
    })
}

fn tool_err(code: &str, message: impl Into<String>) -> rsi_tools_protocol::Result<ToolResult> {
    let msg = message.into();
    ToolResult::new(
        json!({ "error": code, "message": &msg }),
        vec![ToolContent::Text {
            text: format!("{code}: {msg}"),
        }],
        true,
    )
}

fn body_binding(cwd: &Path) -> Result<FilesBinding, FilesError> {
    FilesBinding::new(
        FilesCaller::default(),
        "files-tools",
        "body",
        cwd.to_owned(),
    )
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LineReadArgs {
    file_path: Option<String>,
    path: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Debug)]
struct LineReadTool {
    files: Arc<dyn Files>,
}

#[async_trait]
impl ToolExecutor for LineReadTool {
    fn read_only(&self) -> bool {
        true
    }

    async fn execute(
        &self,
        arguments: ToolArguments,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let args: LineReadArgs = match arguments.decode() {
            Ok(v) => v,
            Err(_) => return tool_err("INVALID_ARGUMENTS", "invalid read arguments"),
        };
        let Some(raw_path) = args.file_path.or(args.path) else {
            return tool_err("INVALID_ARGUMENTS", "supply file_path");
        };
        let start_line = args.offset.unwrap_or(1).max(1);
        let limit = args
            .limit
            .unwrap_or(MAX_READ_LINES)
            .clamp(1, MAX_READ_LINES);
        let rel = match ReadPath::new(raw_path.as_bytes()) {
            Ok(p) => p,
            Err(e) => return files_tool_error(&e),
        };
        let files_svc = execution.files(&self.files)?;
        let binding = match body_binding(&execution.policy().cwd) {
            Ok(binding) => binding,
            Err(e) => return files_tool_error(&e),
        };
        let bytes = match files_svc
            .read_host_file(binding, rel, MAX_READ_SCAN_BYTES, execution.cancellation)
            .await
        {
            Ok(res) => res,
            Err(FilesError::Capacity) => {
                return tool_err(
                    "FILE_TOO_LARGE",
                    format!(
                        "file exceeds {} MiB scan ceiling",
                        MAX_READ_SCAN_BYTES / (1024 * 1024)
                    ),
                );
            }
            Err(e) => return files_tool_error(&e),
        };

        let text = match text_body(&bytes) {
            Ok(text) => text,
            Err(message) => return tool_err("READ_BINARY_OR_INVALID_UTF8", message),
        };
        numbered_lines(text, &raw_path, start_line, limit)
    }
}

fn text_body(bytes: &[u8]) -> Result<&str, &'static str> {
    if memchr(0, &bytes[..bytes.len().min(BINARY_SAMPLE_BYTES)]).is_some() {
        return Err("file contains NUL bytes and appears to be binary");
    }
    std::str::from_utf8(bytes).map_err(|_| "file is not valid UTF-8 text")
}

fn numbered_lines(
    text: &str,
    raw_path: &str,
    start_line: usize,
    limit: usize,
) -> rsi_tools_protocol::Result<ToolResult> {
    let end_line_inclusive = start_line.saturating_add(limit - 1);
    let mut total_lines = 0_usize;
    let mut out = String::new();
    let mut shown_end = start_line - 1;
    let mut output_full = false;

    for raw_line in text.split('\n') {
        total_lines += 1;
        if output_full || total_lines < start_line || total_lines > end_line_inclusive {
            continue;
        }
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let previous = out.len();
        write!(out, "L{total_lines}: ").unwrap();
        let mut characters = safe_tool_chars(line);
        out.extend(characters.by_ref().take(MAX_LINE_CHARS));
        if characters.next().is_some() {
            out.push_str("… [line truncated]");
        }
        out.push('\n');
        if out.len() + 128 > MAX_OUTPUT_BYTES {
            out.truncate(previous);
            output_full = true;
            continue;
        }
        shown_end = total_lines;
    }

    if start_line > total_lines {
        let empty_msg = format!("[File has {total_lines} lines; offset {start_line} is past EOF]");
        return ToolResult::new(
            json!({
                "path": raw_path,
                "total_lines": total_lines,
                "shown_start": start_line,
                "shown_end": total_lines,
                "has_more": false
            }),
            vec![ToolContent::Text { text: empty_msg }],
            false,
        );
    }

    let has_more = shown_end < total_lines;
    if has_more {
        write!(out,
                "[Showing lines {start_line}..{shown_end} of {total_lines}; call read with offset={} to continue]",
                shown_end + 1
            ).unwrap();
    }

    ToolResult::new(
        json!({
            "path": raw_path,
            "total_lines": total_lines,
            "shown_start": start_line,
            "shown_end": shown_end,
            "has_more": has_more,
        }),
        vec![ToolContent::Text { text: out }],
        false,
    )
}

fn expand_braces(pattern: &str) -> Vec<String> {
    let mut queue = VecDeque::from([pattern.to_owned()]);
    let mut expanded = Vec::new();
    while let Some(curr) = queue.pop_front() {
        if expanded.len() + queue.len() >= MAX_GLOB_BRANCHES {
            expanded.push(curr);
            while let Some(rem) = queue.pop_front() {
                if expanded.len() >= MAX_GLOB_BRANCHES {
                    break;
                }
                expanded.push(rem);
            }
            break;
        }
        let Some(open) = curr.find('{') else {
            expanded.push(curr);
            continue;
        };
        let mut depth = 0_usize;
        let mut close_opt = None;
        for (idx, b) in curr[open..].bytes().enumerate() {
            match b {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        close_opt = Some(open + idx);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(close) = close_opt else {
            expanded.push(curr);
            continue;
        };
        let prefix = &curr[..open];
        let body = &curr[open + 1..close];
        let suffix = &curr[close + 1..];
        let mut parts = Vec::new();
        let mut part_start = 0_usize;
        let mut sub_depth = 0_usize;
        for (idx, b) in body.bytes().enumerate() {
            match b {
                b'{' => sub_depth += 1,
                b'}' => sub_depth = sub_depth.saturating_sub(1),
                b',' if sub_depth == 0 => {
                    parts.push(&body[part_start..idx]);
                    part_start = idx + 1;
                }
                _ => {}
            }
        }
        parts.push(&body[part_start..]);
        for part in parts {
            queue.push_back(format!("{prefix}{part}{suffix}"));
            if expanded.len() + queue.len() >= MAX_GLOB_BRANCHES {
                break;
            }
        }
    }
    expanded.truncate(MAX_GLOB_BRANCHES);
    expanded
}

fn segment_matches(pattern: &[char], text: &str) -> bool {
    let mut remaining = text.chars();
    let mut index = 0;
    let mut star = None;
    while let Some(ch) = remaining.clone().next() {
        match pattern.get(index) {
            Some('*') => {
                index += 1;
                star = Some((index, remaining.clone()));
            }
            Some(&p) if p == '?' || p == ch => {
                remaining.next();
                index += 1;
            }
            _ => {
                let Some((resume, suffix)) = star.as_mut() else {
                    return false;
                };
                suffix.next();
                remaining = suffix.clone();
                index = *resume;
            }
        }
    }
    pattern[index..].iter().all(|&p| p == '*')
}

#[derive(Debug)]
enum GlobSegment {
    AnyTree,
    Pattern(Vec<char>),
}

#[derive(Debug)]
enum GlobBranch {
    Basename(Vec<char>),
    Path(Vec<GlobSegment>),
}

#[derive(Debug)]
struct CompiledGlob {
    branches: Vec<GlobBranch>,
}

impl CompiledGlob {
    fn new(pattern: &str) -> Result<Self, &'static str> {
        let mut branches = Vec::new();
        for branch in expand_braces(pattern) {
            let path = branch.trim_start_matches("./");
            if !path.is_empty() && path != "**" && !path.contains(['/', '\\']) {
                branches.push(GlobBranch::Basename(path.chars().collect()));
                continue;
            }
            let mut segments = Vec::new();
            for (index, segment) in path
                .split(['/', '\\'])
                .filter(|s| !s.is_empty())
                .enumerate()
            {
                if index >= MAX_GLOB_SEGMENTS {
                    return Err("glob pattern exceeds 64 path segments");
                }
                if segment == "**" {
                    if !matches!(segments.last(), Some(GlobSegment::AnyTree)) {
                        segments.push(GlobSegment::AnyTree);
                    }
                } else {
                    segments.push(GlobSegment::Pattern(segment.chars().collect()));
                }
            }
            branches.push(GlobBranch::Path(segments));
        }
        Ok(Self { branches })
    }

    fn matches(&self, rel_path: &str) -> bool {
        let path = rel_path.trim_start_matches("./");
        let parts = path.split(['/', '\\']).filter(|s| !s.is_empty());
        self.branches.iter().any(|branch| match branch {
            GlobBranch::Basename(pattern) => parts
                .clone()
                .next_back()
                .is_some_and(|name| segment_matches(pattern, name)),
            GlobBranch::Path(segments) => {
                // matched[i] accepts the path seen so far with the first i pattern
                // components. ** consumes one more component or matches none.
                let mut matched = [false; MAX_GLOB_SEGMENTS + 1];
                matched[0] = true;
                matched[1] = matches!(segments.first(), Some(GlobSegment::AnyTree));
                for part in parts.clone() {
                    let mut previous = matched[0];
                    matched[0] = false;
                    for (index, segment) in segments.iter().enumerate() {
                        let prior = matched[index + 1];
                        matched[index + 1] = match segment {
                            GlobSegment::AnyTree => matched[index] || prior,
                            GlobSegment::Pattern(p) => previous && segment_matches(p, part),
                        };
                        previous = prior;
                    }
                }
                matched[segments.len()]
            }
        })
    }
}

fn is_ignored_dir(name: &str) -> bool {
    matches!(
        name,
        ".git" | ".hg" | ".svn" | ".jj" | "node_modules" | "target"
    )
}

#[derive(Clone, Debug)]
struct WalkCandidate {
    display_rel: String,
    exact_read_bytes: Vec<u8>,
}

fn join_read_bytes(prefix: &[u8], child: &[u8]) -> Vec<u8> {
    if prefix.is_empty() || prefix == b"." {
        return child.to_vec();
    }
    let mut out = Vec::with_capacity(prefix.len() + 1 + child.len());
    out.extend_from_slice(prefix);
    if !prefix.ends_with(b"/") {
        out.push(b'/');
    }
    out.extend_from_slice(child);
    out
}

struct TokenHold<'a>(&'a dyn Files, FilesBinding, rsi_files_protocol::FileToken);
impl Drop for TokenHold<'_> {
    fn drop(&mut self) {
        let _ = self.0.release(&self.1, &self.2);
    }
}

async fn list_directory_entries_pinned(
    files: &dyn Files,
    cwd: &Path,
    dir_bytes: &[u8],
    cancel: &CancellationToken,
) -> Result<Vec<DirectoryEntry>, FilesError> {
    let rel = ReadPath::new(dir_bytes)?;
    let req = PathRead::new(
        cwd.to_path_buf(),
        rel,
        FileKind::Directory,
        0,
        MAXIMUM_DIRECTORY_PAGE_ENTRIES,
    )?;
    let first = files.read_path(req, cancel.clone()).await?;
    let ReadPage::Directory(first_page) = first.page else {
        return Ok(Vec::new());
    };
    if first_page.entries.len() >= first_page.total {
        return Ok(first_page.entries);
    }

    // Continuations need a single pinned directory version.
    #[cfg(unix)]
    let resolved_dir = {
        use std::os::unix::ffi::OsStrExt as _;
        PathBuf::from(std::ffi::OsStr::from_bytes(first.path.as_bytes()))
    };
    #[cfg(not(unix))]
    let resolved_dir =
        PathBuf::from(std::str::from_utf8(first.path.as_bytes()).map_err(|_| FilesError::Invalid)?);
    let binding = FilesBinding::new(FilesCaller::default(), "files-tools", "walk", resolved_dir)?;
    let opened = files
        .open(
            binding.clone(),
            RelativePath::default(),
            FileKind::Directory,
            cancel.clone(),
        )
        .await?;
    let hold = TokenHold(files, binding, opened.token);
    let mut all = Vec::with_capacity(
        usize::try_from(opened.length)
            .unwrap_or(0)
            .min(MAX_WALK_ENTRIES),
    );
    let mut offset = 0_usize;
    loop {
        if cancel.is_cancelled() {
            return Err(FilesError::Cancelled);
        }
        let page = files
            .list(
                hold.1.clone(),
                hold.2,
                offset,
                MAXIMUM_DIRECTORY_PAGE_ENTRIES,
                cancel.clone(),
            )
            .await?;
        if page.entries.is_empty() {
            break;
        }
        offset += page.entries.len();
        all.extend(page.entries);
        if offset >= page.total || all.len() >= MAX_WALK_ENTRIES {
            break;
        }
    }
    Ok(all)
}

async fn walk_workspace_files(
    files: &dyn Files,
    cwd: &Path,
    base: Option<&str>,
    cancel: &CancellationToken,
) -> Result<(Vec<WalkCandidate>, bool), FilesError> {
    let root_bytes = base.unwrap_or(".").as_bytes().to_vec();
    let mut queue = VecDeque::from([(root_bytes, String::new(), 0_usize)]);
    let mut visited = 0_usize;
    let mut truncated = false;
    let mut out = Vec::new();

    while let Some((dir_bytes, display_prefix, depth)) = queue.pop_front() {
        if cancel.is_cancelled() {
            return Err(FilesError::Cancelled);
        }
        if depth > MAX_WALK_DEPTH {
            truncated = true;
            continue;
        }
        if visited >= MAX_WALK_ENTRIES {
            truncated = true;
            break;
        }
        let entries = match list_directory_entries_pinned(files, cwd, &dir_bytes, cancel).await {
            Ok(list) => list,
            Err(FilesError::Cancelled) => return Err(FilesError::Cancelled),
            Err(FilesError::OutcomeUnknown) => return Err(FilesError::OutcomeUnknown),
            Err(e) if depth == 0 => return Err(e),
            Err(_) => {
                truncated = true;
                continue;
            }
        };
        for DirectoryEntry { name, path, kind } in entries {
            visited += 1;
            if visited > MAX_WALK_ENTRIES {
                truncated = true;
                break;
            }
            let exact_child = join_read_bytes(&dir_bytes, path.as_bytes());
            if exact_child.len() > MAXIMUM_FILE_PATH_BYTES {
                truncated = true;
                continue;
            }
            let child_display = if display_prefix.is_empty() {
                name.clone()
            } else {
                format!("{display_prefix}/{name}")
            };
            match kind {
                Some(FileKind::Directory) => {
                    if !is_ignored_dir(&name) {
                        if depth + 1 > MAX_WALK_DEPTH {
                            truncated = true;
                        } else {
                            queue.push_back((exact_child, child_display, depth + 1));
                        }
                    }
                }
                Some(FileKind::File) => {
                    out.push(WalkCandidate {
                        display_rel: child_display,
                        exact_read_bytes: exact_child,
                    });
                }
                None => {}
            }
        }
        if visited >= MAX_WALK_ENTRIES {
            truncated = true;
            break;
        }
    }
    out.sort_by(|a, b| {
        a.display_rel
            .cmp(&b.display_rel)
            .then_with(|| a.exact_read_bytes.cmp(&b.exact_read_bytes))
    });
    Ok((out, truncated))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobArgs {
    pattern: String,
    path: Option<String>,
}

#[derive(Debug)]
struct GlobTool {
    files: Arc<dyn Files>,
}

#[async_trait]
impl ToolExecutor for GlobTool {
    fn read_only(&self) -> bool {
        true
    }

    async fn execute(
        &self,
        arguments: ToolArguments,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let args: GlobArgs = match arguments.decode() {
            Ok(v) => v,
            Err(_) => return tool_err("INVALID_ARGUMENTS", "invalid glob arguments"),
        };
        let compiled = match CompiledGlob::new(&args.pattern) {
            Ok(c) => c,
            Err(msg) => return tool_err("INVALID_ARGUMENTS", msg),
        };
        let files_svc = execution.files(&self.files)?;
        let (candidates, walk_truncated) = match walk_workspace_files(
            files_svc.as_ref(),
            &execution.policy().cwd,
            args.path.as_deref(),
            &execution.cancellation,
        )
        .await
        {
            Ok(res) => res,
            Err(e) => return files_tool_error(&e),
        };
        let mut matched = Vec::new();
        let mut match_capped = false;
        for cand in candidates {
            if compiled.matches(&cand.display_rel) {
                if matched.len() >= MAX_SEARCH_RESULTS {
                    match_capped = true;
                    break;
                }
                matched.push(cand.display_rel);
            }
        }
        let truncated = walk_truncated || match_capped;
        let count = matched.len();
        let mut text = if matched.is_empty() {
            if truncated {
                format!(
                    "No matching files found within the first {MAX_WALK_ENTRIES} directory entries (narrow `path`)."
                )
            } else {
                "No matching files found.".to_owned()
            }
        } else {
            matched.join("\n")
        };
        if !matched.is_empty() && truncated {
            write!(text,
                "\n[Results truncated at {count} match(es); narrow `path` or `pattern` for complete coverage]"
            ).unwrap();
        }
        ToolResult::new(
            json!({ "count": count, "matches": matched, "truncated": truncated }),
            vec![ToolContent::Text {
                text: safe_tool_text(text.as_bytes()),
            }],
            false,
        )
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GrepArgs {
    pattern: String,
    path: Option<String>,
    include: Option<String>,
    #[serde(default)]
    case_insensitive: bool,
}

#[derive(Debug)]
struct GrepTool {
    files: Arc<dyn Files>,
}

#[derive(Default)]
struct GrepResult {
    scanned_bytes: u64,
    matches: usize,
    skipped_files: usize,
    budget_stopped: bool,
    output_truncated: bool,
    text: String,
}

impl GrepResult {
    fn record(&mut self, base: Option<&str>, path: &str, number: usize, line: &str) {
        self.matches += 1;
        let start = self.text.len();
        if let Some(dir) = base.filter(|&dir| dir != ".") {
            self.text.extend(safe_tool_chars(dir));
            self.text.push('/');
        }
        self.text.extend(safe_tool_chars(path));
        write!(self.text, ":{number}:").unwrap();
        self.text.extend(safe_tool_chars(line).take(500));
        self.text.push('\n');
        if self.text.len() + 256 > MAX_OUTPUT_BYTES {
            self.text.truncate(start);
            self.output_truncated = true;
        }
    }

    fn finish(self) -> rsi_tools_protocol::Result<ToolResult> {
        let Self {
            matches,
            scanned_bytes,
            skipped_files,
            budget_stopped,
            output_truncated,
            mut text,
        } = self;
        let incomplete = budget_stopped || output_truncated || skipped_files > 0;
        if matches == 0 {
            if incomplete {
                write!(text, "No matches found in scanned UTF-8 files (incomplete coverage: skipped_files={skipped_files}, budget_stopped={budget_stopped}).").unwrap();
            } else {
                text.push_str("No matches found.");
            }
        } else if incomplete {
            write!(text, "[Search coverage note: matches={matches}, skipped_files={skipped_files}, budget_stopped={budget_stopped}, output_truncated={output_truncated}]").unwrap();
        }
        ToolResult::new(
            json!({ "matches": matches, "scanned_bytes": scanned_bytes, "skipped_files": skipped_files, "incomplete": incomplete }),
            vec![ToolContent::Text { text }],
            false,
        )
    }
}

#[async_trait]
impl ToolExecutor for GrepTool {
    fn read_only(&self) -> bool {
        true
    }

    async fn execute(
        &self,
        arguments: ToolArguments,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let args: GrepArgs = match arguments.decode() {
            Ok(v) => v,
            Err(_) => return tool_err("INVALID_ARGUMENTS", "invalid grep arguments"),
        };
        if args.pattern.is_empty() {
            return tool_err("INVALID_ARGUMENTS", "grep pattern must not be empty");
        }
        let include_glob = match args.include.as_deref().map(CompiledGlob::new).transpose() {
            Ok(glob) => glob,
            Err(msg) => return tool_err("INVALID_ARGUMENTS", msg),
        };
        let needle = if args.case_insensitive {
            args.pattern.to_lowercase()
        } else {
            args.pattern
        };
        let binding = match body_binding(&execution.policy().cwd) {
            Ok(binding) => binding,
            Err(e) => return files_tool_error(&e),
        };
        let files_svc = execution.files(&self.files)?;
        let base = args.path.as_deref();
        let (candidates, walk_truncated) = match walk_workspace_files(
            files_svc.as_ref(),
            &execution.policy().cwd,
            base,
            &execution.cancellation,
        )
        .await
        {
            Ok(res) => res,
            Err(e) => return files_tool_error(&e),
        };

        let mut result = GrepResult {
            budget_stopped: walk_truncated,
            ..GrepResult::default()
        };
        let mut folded = String::new();
        for cand in candidates {
            if execution.cancellation.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            if let Some(inc) = &include_glob
                && !inc.matches(&cand.display_rel)
            {
                continue;
            }
            let Ok(rel_path) = ReadPath::new(&cand.exact_read_bytes) else {
                result.skipped_files += 1;
                continue;
            };
            let bytes = match files_svc
                .read_host_file(
                    binding.clone(),
                    rel_path,
                    MAX_GREP_FILE_BYTES,
                    execution.cancellation.clone(),
                )
                .await
            {
                Ok(b) => b,
                Err(FilesError::Cancelled) => return Err(ToolError::Cancelled),
                Err(FilesError::OutcomeUnknown) => return Err(ToolError::OutcomeUnknown),
                Err(_) => {
                    result.skipped_files += 1;
                    continue;
                }
            };
            if result.scanned_bytes + bytes.len() as u64 > MAX_GREP_SCAN_BYTES {
                result.budget_stopped = true;
                break;
            }
            result.scanned_bytes += bytes.len() as u64;
            let Ok(text) = text_body(&bytes) else {
                result.skipped_files += 1;
                continue;
            };
            for (idx, raw_line) in text.split('\n').enumerate() {
                let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
                let hit = if !args.case_insensitive {
                    line.contains(&needle)
                } else if line.is_ascii() {
                    folded.clear();
                    folded.push_str(line);
                    folded.make_ascii_lowercase();
                    folded.contains(&needle)
                } else {
                    line.to_lowercase().contains(&needle)
                };
                if hit {
                    result.record(base, &cand.display_rel, idx + 1, line);
                    if result.matches >= MAX_SEARCH_RESULTS {
                        result.budget_stopped = true;
                        return result.finish();
                    }
                }
            }
        }
        result.finish()
    }
}

fn join_write_path(cwd: &Path, raw_path: &str) -> Result<PathBuf, (String, String)> {
    if raw_path.is_empty() || memchr(0, raw_path.as_bytes()).is_some() {
        return Err((
            "INVALID_PATH".into(),
            "file_path must be non-empty without NUL".into(),
        ));
    }
    Ok(cwd.join(raw_path))
}

fn write_target(joined: &Path) -> Result<(PathBuf, String), (String, String)> {
    let mut normalized = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::Prefix(p) => normalized.push(p.as_os_str()),
            Component::RootDir => normalized.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::Normal(seg) => normalized.push(seg),
            Component::ParentDir => {
                if !normalized.pop() {
                    return Err(("INVALID_PATH".into(), "path escapes filesystem root".into()));
                }
            }
        }
    }
    let file_name = normalized
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| {
            (
                "INVALID_PATH".into(),
                "file_path must name a valid UTF-8 regular file".into(),
            )
        })?
        .to_owned();
    Ok((normalized, file_name))
}

fn acquire_workspace_root_handle(
    workspace: &Path,
) -> Result<(Directory, Cow<'_, Path>), (String, String)> {
    if let Ok(dir) = open_absolute_directory_no_follow(workspace) {
        return Ok((dir, Cow::Borrowed(workspace)));
    }
    let meta = std::fs::symlink_metadata(workspace).map_err(|e| {
        (
            "SANDBOX_OUTSIDE_WORKSPACE".into(),
            format!("cannot inspect workspace root {}: {e}", workspace.display()),
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err((
            "SANDBOX_SYMLINK_REJECTED".into(),
            format!(
                "workspace root {} must be a real non-symlink directory",
                workspace.display()
            ),
        ));
    }
    let resolved = resolve_absolute_root_alias(workspace, false).map_err(|e| {
        (
            "SANDBOX_SYMLINK_REJECTED".into(),
            format!("cannot resolve workspace root {}: {e}", workspace.display()),
        )
    })?;
    let dir = open_absolute_directory_no_follow(&resolved).map_err(|e| {
        let code = if is_link_rejection(&e) {
            "SANDBOX_SYMLINK_REJECTED"
        } else {
            "WRITE_FAILED"
        };
        (
            code.into(),
            format!("cannot open workspace root {}: {e}", workspace.display()),
        )
    })?;
    Ok((dir, Cow::Owned(resolved)))
}

fn workspace_root<'a>(
    workspace: &Path,
    additional: &[PathBuf],
    target_parent: &'a Path,
) -> Result<(Directory, &'a Path), (String, String)> {
    let (current, rel_parent) = if let Some((root, relative)) = additional.iter().find_map(|root| {
        target_parent
            .strip_prefix(root)
            .ok()
            .map(|path| (root, path))
    }) {
        let dir = open_absolute_directory_no_follow(root).map_err(|e| {
            (
                "SANDBOX_SYMLINK_REJECTED".into(),
                format!("cannot open admitted workspace {}: {e}", root.display()),
            )
        })?;
        (dir, relative)
    } else {
        let (root, resolved) = acquire_workspace_root_handle(workspace)?;
        let relative = target_parent
            .strip_prefix(&resolved)
            .or_else(|_| target_parent.strip_prefix(workspace))
            .map_err(|_| {
                (
                    "SANDBOX_OUTSIDE_WORKSPACE".into(),
                    format!(
                        "WorkspaceWrite mode forbids writing outside workspace {}",
                        workspace.display()
                    ),
                )
            })?;
        (root, relative)
    };
    Ok((current, rel_parent))
}

fn walk_parent(
    mut current: Directory,
    rel_parent: &Path,
    create_parents: bool,
) -> Result<Directory, (String, String)> {
    for comp in rel_parent.components() {
        let Component::Normal(seg) = comp else {
            return Err((
                "SANDBOX_OUTSIDE_WORKSPACE".into(),
                "invalid relative workspace path component".into(),
            ));
        };
        current = match open_relative_directory_no_follow(&current, Path::new(seg)) {
            Ok(child) => child,
            Err(e) if is_link_rejection(&e) => {
                return Err((
                    "SANDBOX_SYMLINK_REJECTED".into(),
                    format!(
                        "refusing to traverse symlink or non-directory component `{}`",
                        seg.to_string_lossy()
                    ),
                ));
            }
            Err(e) if create_parents && e.kind() == std::io::ErrorKind::NotFound => {
                match create_workspace_directory_no_follow(&current, seg) {
                    Ok(child) => {
                        current.sync_all().map_err(|se| {
                            (
                                "WRITE_FAILED".into(),
                                format!("sync parent directory after mkdir: {se}"),
                            )
                        })?;
                        child
                    }
                    Err(DirectoryCreationError::NotCreated(ce))
                        if ce.kind() == std::io::ErrorKind::AlreadyExists =>
                    {
                        open_relative_directory_no_follow(&current, Path::new(seg)).map_err(
                            |e2| {
                                let code = if is_link_rejection(&e2) {
                                    "SANDBOX_SYMLINK_REJECTED"
                                } else {
                                    "WRITE_FAILED"
                                };
                                (code.into(), format!("open directory: {e2}"))
                            },
                        )?
                    }
                    Err(ce) => {
                        return Err((
                            "WRITE_FAILED".into(),
                            format!("create directory `{}`: {ce}", seg.to_string_lossy()),
                        ));
                    }
                }
            }
            Err(e) => {
                let code = if create_parents {
                    "WRITE_FAILED"
                } else {
                    "READ_FAILED"
                };
                return Err((
                    code.into(),
                    format!(
                        "cannot open parent directory `{}`: {e}",
                        seg.to_string_lossy()
                    ),
                ));
            }
        };
    }
    Ok(current)
}

/// Keep a no-follow handle to the parent through staging and atomic publication.
fn acquire_confined_target_parent(
    raw_path: &str,
    mode: SandboxMode,
    cwd: &Path,
    workspace: &Path,
    additional: &[PathBuf],
    create_parents: bool,
) -> Result<(Directory, String), (String, String)> {
    let (normalized, file_name) = write_target(&join_write_path(cwd, raw_path)?)?;
    let target_parent = normalized.parent().ok_or_else(|| {
        (
            "INVALID_PATH".into(),
            "target path has no parent directory".into(),
        )
    })?;

    let parent_dir = match mode {
        SandboxMode::ReadOnly => {
            return Err((
                "SANDBOX_READ_ONLY".into(),
                "file mutation is denied in ReadOnly sandbox mode".into(),
            ));
        }
        SandboxMode::WorkspaceWrite => {
            let (dir, relative) = workspace_root(workspace, additional, target_parent)?;
            walk_parent(dir, relative, create_parents)?
        }
        SandboxMode::DangerFullAccess => {
            let resolved_parent = resolve_absolute_root_alias(target_parent, create_parents)
                .map_err(|e| {
                    (
                        "INVALID_PATH".into(),
                        format!("invalid parent directory {}: {e}", target_parent.display()),
                    )
                })?;
            let open_res = if create_parents {
                create_absolute_directory_and_sync_no_follow(&resolved_parent)
            } else {
                open_absolute_directory_no_follow(&resolved_parent)
            };
            open_res.map_err(|e| {
                let code = if is_link_rejection(&e) {
                    "SANDBOX_SYMLINK_REJECTED"
                } else if create_parents {
                    "WRITE_FAILED"
                } else {
                    "READ_FAILED"
                };
                (
                    code.into(),
                    format!("open parent directory {}: {e}", target_parent.display()),
                )
            })?
        }
    };

    check_target(&parent_dir, &file_name)?;
    Ok((parent_dir, file_name))
}

fn check_target(parent_dir: &Directory, file_name: &str) -> Result<(), (String, String)> {
    match parent_dir.child_kind(Path::new(file_name)) {
        Ok(EntryKind::File) => {}
        Ok(EntryKind::Link) => {
            return Err((
                "SANDBOX_SYMLINK_REJECTED".into(),
                format!("refusing to write through symlink `{file_name}`"),
            ));
        }
        Ok(EntryKind::Directory | EntryKind::Other) => {
            return Err((
                "NOT_A_FILE".into(),
                format!("target `{file_name}` exists and is not a regular file"),
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err((
                "WRITE_FAILED".into(),
                format!("inspect target `{file_name}`: {e}"),
            ));
        }
    }

    Ok(())
}

/// The first missing directory, if any, is created only by the admitted body.
struct PreparedWrite {
    directory: Directory,
    remaining: PathBuf,
    name: String,
}

fn workspace_plan(joined: &Path, workspace: &Path, roots: &[PathBuf]) -> Option<ToolPlan> {
    let (target, name) = write_target(joined).ok()?;
    let (mut directory, relative) = workspace_root(workspace, roots, target.parent()?).ok()?;
    let mut remaining = relative;
    while let Some(Component::Normal(part)) = remaining.components().next() {
        match open_relative_directory_no_follow(&directory, Path::new(part)) {
            Ok(child) => directory = child,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) => return None,
        }
        remaining = remaining.strip_prefix(part).ok()?;
    }
    if remaining.as_os_str().is_empty() {
        check_target(&directory, &name).ok()?;
    }
    let handle = PreparedWrite {
        directory,
        remaining: remaining.to_owned(),
        name,
    };
    Some(ToolPlan::workspace_mutation(vec![target], handle))
}

async fn prepare_write(
    arguments: &Value,
    execution: &ToolExecution,
) -> rsi_tools_protocol::Result<ToolPlan> {
    if !execution.classify_workspace_write() {
        return Ok(ToolPlan::default());
    }
    let Some(path) = arguments.get("file_path").and_then(Value::as_str) else {
        return Ok(ToolPlan::default());
    };
    let policy = execution.policy();
    let Ok(joined) = join_write_path(&policy.cwd, path) else {
        return Ok(ToolPlan::default());
    };
    let Ok(lease) = local_lease(execution) else {
        return Ok(ToolPlan::default());
    };
    let workspace = policy.workspace.clone();
    tokio::task::spawn_blocking(move || {
        workspace_plan(
            &joined,
            &workspace,
            lease
                .as_deref()
                .map_or(&[], rsi_execution::ExecutionLease::workspace_roots),
        )
        .unwrap_or_default()
    })
    .await
    .map_err(|e| ToolError::Execution(e.to_string()))
}

fn write_parent(
    execution: &ToolExecution,
    path: &str,
    create: bool,
) -> Result<(Directory, String), (String, String)> {
    if let Some(handle) = execution.extension::<PreparedWrite>() {
        let directory = handle
            .directory
            .try_clone()
            .map_err(|e| ("WRITE_FAILED".into(), e.to_string()))?;
        let parent = walk_parent(directory, &handle.remaining, create)?;
        return Ok((parent, handle.name.clone()));
    }
    let lease = local_lease(execution)?;
    let policy = execution.policy();
    acquire_confined_target_parent(
        path,
        policy.mode,
        &policy.cwd,
        &policy.workspace,
        lease
            .as_deref()
            .map_or(&[], rsi_execution::ExecutionLease::workspace_roots),
        create,
    )
}

struct StagedTempGuard<'a> {
    parent: &'a Directory,
    tmp_name: &'a str,
    armed: bool,
}

impl Drop for StagedTempGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.parent.remove_child(Path::new(self.tmp_name));
        }
    }
}

/// Remove an unpublished staging file on every error or cancellation.
fn stage_and_publish_in_parent(
    parent_dir: &Directory,
    file_name: &str,
    existing_perms: Option<Permissions>,
    content: &[u8],
    cancel: &CancellationToken,
) -> Result<(), (String, String)> {
    if cancel.is_cancelled() {
        return Err(("CANCELLED".into(), "operation cancelled".into()));
    }
    let mut nonce = [0_u8; 16];
    getrandom::fill(&mut nonce)
        .map_err(|e| ("WRITE_FAILED".into(), format!("entropy failed: {e}")))?;
    let tmp_name = format!(".rsi-tmp-{}", hex::encode(nonce));
    let replace = existing_perms.is_some();
    let create = if cfg!(unix) && replace {
        rsi_files_native_fs::create_relative_private_file_no_follow
    } else {
        create_relative_workspace_file_no_follow
    };
    let mut staged = create(parent_dir, Path::new(&tmp_name))
        .map_err(|e| ("WRITE_FAILED".into(), format!("create staging file: {e}")))?;
    let mut guard = StagedTempGuard {
        parent: parent_dir,
        tmp_name: &tmp_name,
        armed: true,
    };

    for chunk in content.chunks(128 * 1024) {
        if cancel.is_cancelled() {
            return Err(("CANCELLED".into(), "operation cancelled".into()));
        }
        staged
            .write_all(chunk)
            .map_err(|e| ("WRITE_FAILED".into(), format!("write staging file: {e}")))?;
    }
    if let Some(perms) = existing_perms {
        staged.set_permissions(perms).map_err(|e| {
            (
                "WRITE_FAILED".into(),
                format!("preserve file permissions on `{file_name}`: {e}"),
            )
        })?;
    }
    staged
        .sync_all()
        .map_err(|e| ("WRITE_FAILED".into(), format!("sync staged file: {e}")))?;
    drop(staged);

    if cancel.is_cancelled() {
        return Err(("CANCELLED".into(), "operation cancelled".into()));
    }
    let source = Path::new(&tmp_name);
    let destination = Path::new(file_name);
    #[cfg(unix)]
    let published = parent_dir.publish_child(source, destination, EntryKind::File, replace);
    #[cfg(windows)]
    let published =
        parent_dir.move_workspace_child(source, parent_dir, destination, EntryKind::File, replace);
    published.map_err(|e| {
        let code = if is_link_rejection(&e) {
            "SANDBOX_SYMLINK_REJECTED"
        } else {
            "WRITE_FAILED"
        };
        (code.into(), format!("atomic rename to `{file_name}`: {e}"))
    })?;
    guard.armed = false;

    parent_dir
        .sync_all()
        .map_err(|e| ("WRITE_FAILED".into(), format!("sync parent directory: {e}")))?;
    Ok(())
}

fn local_lease(
    execution: &ToolExecution,
) -> Result<Option<Arc<rsi_execution::ExecutionLease>>, (String, String)> {
    let lease = execution.execution_lease();
    if lease
        .as_ref()
        .is_some_and(|l| *l.binding().location() != ExecutionLocation::Local)
    {
        return Err((
            "UNSUPPORTED_REMOTE_MUTATION".into(),
            "use apply_patch or shell tools on remote SSH execution targets".into(),
        ));
    }
    Ok(lease)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteArgs<'a> {
    file_path: String,
    content: &'a str,
}

#[derive(Debug)]
struct WriteTool;

#[async_trait]
impl ToolExecutor for WriteTool {
    async fn prepare(
        &self,
        arguments: &Value,
        execution: &ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolPlan> {
        prepare_write(arguments, execution).await
    }

    async fn execute(
        &self,
        arguments: ToolArguments,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let write_outcome = tokio::task::spawn_blocking(move || -> Result<_, (String, String)> {
            let WriteArgs { file_path, content } = arguments
                .decode()
                .map_err(|_| ("INVALID_ARGUMENTS".into(), "invalid write arguments".into()))?;
            if memchr(0, content.as_bytes()).is_some() {
                return Err((
                    "INVALID_CONTENT".into(),
                    "write content must not contain NUL bytes".into(),
                ));
            }
            let (parent_dir, file_name) = write_parent(&execution, &file_path, true)?;
            let existing_perms =
                match open_relative_file_no_follow(&parent_dir, Path::new(&file_name)) {
                    Ok(existing) => {
                        let meta = existing.metadata().map_err(|e| {
                            (
                                "WRITE_FAILED".into(),
                                format!("stat existing `{file_name}`: {e}"),
                            )
                        })?;
                        meta.is_file().then(|| meta.permissions())
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                    Err(e) if is_link_rejection(&e) => {
                        return Err((
                            "SANDBOX_SYMLINK_REJECTED".into(),
                            format!("refusing to write through symlink `{file_name}`"),
                        ));
                    }
                    Err(e) => {
                        return Err((
                            "WRITE_FAILED".into(),
                            format!("inspect existing `{file_name}`: {e}"),
                        ));
                    }
                };
            stage_and_publish_in_parent(
                &parent_dir,
                &file_name,
                existing_perms,
                content.as_bytes(),
                &execution.cancellation,
            )?;
            Ok((
                file_path,
                content.len(),
                1 + memchr_iter(b'\n', content.as_bytes()).count(),
            ))
        })
        .await
        .map_err(|e| ToolError::Execution(format!("write worker failed: {e}")))?;

        match write_outcome {
            Ok((file_path, bytes, lines)) => ToolResult::new(
                json!({ "path": file_path, "bytes_written": bytes, "lines": lines }),
                vec![ToolContent::Text {
                    text: format!("Wrote {bytes} bytes ({lines} lines) to {file_path}"),
                }],
                false,
            ),
            Err((code, _)) if code == "CANCELLED" => Err(ToolError::Cancelled),
            Err((code, msg)) => tool_err(&code, msg),
        }
    }
}

fn edit_spans<'a>(
    original: &'a str,
    source: &'a str,
    needle: &'a str,
) -> impl Iterator<Item = Range<usize>> + Clone + 'a {
    // Match boundaries are monotonic. Each CR stripped for the fallback shifts
    // every subsequent byte offset by one, including the end of its own match.
    let mut cursor = 0;
    let mut removed = 0;
    let mut original_offset = move |pos: usize| {
        if original.len() != source.len() {
            while cursor < pos + removed {
                if original.as_bytes()[cursor..].starts_with(b"\r\n") {
                    removed += 1;
                    cursor += 1;
                }
                cursor += 1;
            }
        }
        pos + removed
    };
    source
        .match_indices(needle)
        .map(move |(pos, text)| original_offset(pos)..original_offset(pos + text.len()))
}

fn normalize_lines(text: &str) -> Cow<'_, str> {
    if text.contains("\r\n") {
        Cow::Owned(text.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(text)
    }
}

fn apply_bounded_edit(
    original: &str,
    file_label: &str,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
) -> Result<(String, usize), (String, String)> {
    let literal = original.contains(old_string);
    let (source, needle) = if literal {
        (Cow::Borrowed(original), Cow::Borrowed(old_string))
    } else {
        (normalize_lines(original), normalize_lines(old_string))
    };
    let spans = edit_spans(original, &source, &needle);
    let mut count = 0;
    let mut matched = 0;
    let mut crlf_count = 0;
    for span in spans.clone() {
        count += 1;
        matched += span.len();
        crlf_count += usize::from(span.len() > needle.len());
    }
    if count == 0 {
        return Err((
            "MATCH_NOT_FOUND".into(),
            format!("old_string was not found in {file_label}"),
        ));
    }
    if count > 1 && !replace_all {
        return Err((
            "AMBIGUOUS_MATCH".into(),
            format!(
                "old_string matched {count} locations in {file_label}; provide more surrounding context or set replace_all=true"
            ),
        ));
    }

    let replacement = if literal {
        Cow::Borrowed(new_string)
    } else {
        normalize_lines(new_string)
    };
    let added = if crlf_count == 0 {
        0
    } else {
        replacement.matches('\n').count()
    };
    // Both inputs are at most 16 MiB. Even one replacement per byte fits u64.
    let size = (original.len() - matched) as u64
        + count as u64 * replacement.len() as u64
        + crlf_count as u64 * added as u64;
    if size > MAX_WRITE_BYTES as u64 {
        return Err((
            "FILE_TOO_LARGE".into(),
            "edited file exceeds 16 MiB write limit".into(),
        ));
    }
    let crlf = (added != 0).then(|| replacement.replace('\n', "\r\n"));
    if size == 0 {
        return Ok((String::new(), count));
    }
    let mut out = String::with_capacity(usize::try_from(size).expect("bounded by MAX_WRITE_BYTES"));
    let mut cursor = 0;
    for span in spans {
        out.push_str(&original[cursor..span.start]);
        if span.len() > needle.len()
            && let Some(text) = &crlf
        {
            out.push_str(text);
        } else {
            out.push_str(&replacement);
        }
        cursor = span.end;
    }
    out.push_str(&original[cursor..]);
    Ok((out, count))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditArgs<'a> {
    file_path: String,
    old_string: &'a str,
    new_string: &'a str,
    #[serde(default)]
    replace_all: bool,
}

fn read_for_edit(
    parent_dir: &Directory,
    file_name: &str,
    file_path: &str,
) -> Result<(String, Permissions), (String, String)> {
    let file = open_relative_file_no_follow(parent_dir, Path::new(file_name)).map_err(|e| {
        if is_link_rejection(&e) {
            (
                "SANDBOX_SYMLINK_REJECTED".into(),
                format!("refusing to edit symlink `{file_name}`"),
            )
        } else {
            (
                "READ_FAILED".into(),
                format!("cannot open {file_path}: {e}"),
            )
        }
    })?;
    let meta = file.metadata().map_err(|e| {
        (
            "READ_FAILED".into(),
            format!("cannot stat {file_path}: {e}"),
        )
    })?;
    if !meta.is_file() {
        return Err(("NOT_A_FILE".into(), "target is not a regular file".into()));
    }
    if meta.len() > MAX_EDIT_FILE_BYTES {
        return Err((
            "FILE_TOO_LARGE".into(),
            "file exceeds 16 MiB edit limit".into(),
        ));
    }
    let existing_perms = meta.permissions();
    let mut raw = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    file.take(MAX_EDIT_FILE_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|e| ("READ_FAILED".into(), format!("read {file_path}: {e}")))?;
    if raw.len() as u64 > MAX_EDIT_FILE_BYTES {
        return Err((
            "FILE_TOO_LARGE".into(),
            "file exceeds 16 MiB edit limit".into(),
        ));
    }
    if memchr(0, &raw).is_some() {
        return Err((
            "BINARY_FILE".into(),
            "cannot edit binary file containing NUL bytes".into(),
        ));
    }
    let original = String::from_utf8(raw).map_err(|_| {
        (
            "INVALID_UTF8".into(),
            "target file is not valid UTF-8".into(),
        )
    })?;

    Ok((original, existing_perms))
}

#[derive(Debug)]
struct EditTool;

#[async_trait]
impl ToolExecutor for EditTool {
    async fn prepare(
        &self,
        arguments: &Value,
        execution: &ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolPlan> {
        prepare_write(arguments, execution).await
    }

    async fn execute(
        &self,
        arguments: ToolArguments,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let edit_outcome = tokio::task::spawn_blocking(move || -> Result<_, (String, String)> {
            let EditArgs {
                file_path,
                old_string,
                new_string,
                replace_all,
            } = arguments
                .decode()
                .map_err(|_| ("INVALID_ARGUMENTS".into(), "invalid edit arguments".into()))?;
            if old_string.is_empty() {
                return Err((
                    "INVALID_ARGUMENTS".into(),
                    "old_string must not be empty".into(),
                ));
            }
            if old_string == new_string {
                return Err((
                    "NO_OP_EDIT".into(),
                    "old_string and new_string are identical".into(),
                ));
            }
            if memchr(0, old_string.as_bytes()).is_some()
                || memchr(0, new_string.as_bytes()).is_some()
            {
                return Err((
                    "INVALID_CONTENT".into(),
                    "edit strings must not contain NUL bytes".into(),
                ));
            }
            let (parent_dir, file_name) = write_parent(&execution, &file_path, false)?;
            let (original, existing_perms) = read_for_edit(&parent_dir, &file_name, &file_path)?;
            let (updated, replacements) =
                apply_bounded_edit(&original, &file_path, old_string, new_string, replace_all)?;

            stage_and_publish_in_parent(
                &parent_dir,
                &file_name,
                Some(existing_perms),
                updated.as_bytes(),
                &execution.cancellation,
            )?;
            Ok((file_path, replacements))
        })
        .await
        .map_err(|e| ToolError::Execution(format!("edit worker failed: {e}")))?;

        match edit_outcome {
            Ok((file_path, replacements)) => ToolResult::new(
                json!({ "path": file_path, "replacements": replacements }),
                vec![ToolContent::Text {
                    text: format!("Applied {replacements} replacement(s) in {file_path}"),
                }],
                false,
            ),
            Err((code, _)) if code == "CANCELLED" => Err(ToolError::Cancelled),
            Err((code, msg)) => tool_err(&code, msg),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CompiledGlob, apply_bounded_edit};

    #[test]
    fn write_and_edit_borrow_the_admitted_file_text() {
        let write = super::ToolArguments::try_from(serde_json::json!({
            "file_path": "file.txt", "content": "字".repeat(128 * 1024)
        }))
        .unwrap();
        let args: super::WriteArgs<'_> = write.decode().unwrap();
        assert!(std::ptr::eq(
            args.content.as_bytes(),
            write["content"].as_str().unwrap().as_bytes()
        ));

        let edit = super::ToolArguments::try_from(serde_json::json!({
            "file_path": "file.txt",
            "old_string": "a".repeat(128 * 1024),
            "new_string": "β".repeat(128 * 1024)
        }))
        .unwrap();
        let args: super::EditArgs<'_> = edit.decode().unwrap();
        assert!(std::ptr::eq(
            args.old_string.as_bytes(),
            edit["old_string"].as_str().unwrap().as_bytes()
        ));
        assert!(std::ptr::eq(
            args.new_string.as_bytes(),
            edit["new_string"].as_str().unwrap().as_bytes()
        ));
    }

    #[test]
    fn wildcards_accept_literal_stars_and_count_unicode_scalars() {
        for (pattern, name, hit) in [
            ("*a", "*ba", true),
            ("?a", "目录/🍎a", true),
            ("?a", "书页a", false),
            ("a*b?c", "a🍎b跳c", true),
            ("a*b?c", "abc", false),
            ("src/**/lib.{rs,ts}", "src/lib.ts", true),
            ("src/**/lib.{rs,ts}", "src/lib.js", false),
            ("src/**/**/lib.rs", "src/子/src/lib.rs", true),
            ("src/*/lib.rs", "src/子/src/lib.rs", false),
            ("src/**/lib.rs", "src\\子\\lib.rs", true),
            ("**/a/**/b/**", "a/b", true),
            ("**/a/**/b/**", "a/c", false),
        ] {
            assert_eq!(
                CompiledGlob::new(pattern).unwrap().matches(name),
                hit,
                "{pattern} {name}"
            );
        }
    }

    #[test]
    fn literal_hits_take_priority_over_normalized_ones() {
        let source = "a\r\nb\n尾\na\nb";
        assert_eq!(
            apply_bounded_edit(source, "source", "a\nb", "x\ny", true).unwrap(),
            ("a\r\nb\n尾\nx\ny".to_owned(), 1)
        );
    }

    #[test]
    fn fallback_tracks_original_offsets_and_per_match_endings() {
        let source = "前\r\nA\r\nB\nC\nA\nB\nC\r\n尾";
        let needle = "A\r\nB\r\nC";
        let error = apply_bounded_edit(source, "file", needle, "x\ny", false).unwrap_err();
        assert_eq!(error.0, "AMBIGUOUS_MATCH");
        assert!(error.1.contains("matched 2 locations"));
        assert_eq!(
            apply_bounded_edit(source, "file", needle, "x\r\ny", true).unwrap(),
            ("前\r\nx\r\ny\nx\ny\r\n尾".to_owned(), 2)
        );
    }

    #[test]
    fn dense_matches_are_non_overlapping_and_counted_even_when_deleted() {
        let source = "a".repeat(100_000);
        let (out, count) = apply_bounded_edit(&source, "s", "aa", "", true).unwrap();
        assert!(out.is_empty());
        assert_eq!(count, 50_000);
    }
}
