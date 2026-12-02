//! Native line-numbered `read`, workspace `glob` and `grep`, and atomic `write` and `edit` tools.

use crate::error as files_tool_error;
use async_trait::async_trait;
use rsi_execution::ExecutionLocation;
use rsi_files_protocol::{
    DirectoryEntry, FileKind, Files, FilesError, MAXIMUM_DIRECTORY_PAGE_ENTRIES,
    MAXIMUM_FILE_PAGE_BYTES, MAXIMUM_FILE_PATH_BYTES, PathRead, ReadPage, ReadPath,
};
use rsi_sandbox::SandboxMode;
use rsi_tools_protocol::{
    ToolContent, ToolDefinition, ToolError, ToolExecution, ToolExecutor, ToolProgramRole,
    ToolRegistration, ToolResult, ToolRunPolicy, ToolScheduling, safe_tool_text,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const MAX_READ_LINES: usize = 2_000;
const MAX_LINE_CHARS: usize = 2_000;
const MAX_OUTPUT_BYTES: usize = 51_200;
const BINARY_SAMPLE_BYTES: usize = 8_192;
const MAX_READ_SCAN_BYTES: u64 = 16 * 1024 * 1024;
const MAX_WALK_ENTRIES: usize = 20_000;
const MAX_WALK_DEPTH: usize = 32;
const MAX_SEARCH_RESULTS: usize = 2_000;
const MAX_GREP_SCAN_BYTES: u64 = 32 * 1024 * 1024;
const MAX_EDIT_FILE_BYTES: u64 = 16 * 1024 * 1024;

pub(super) fn registrations(
    files: &Arc<dyn Files>,
) -> rsi_tools_protocol::Result<Vec<ToolRegistration>> {
    let timeout = ToolRunPolicy::execution(Duration::from_secs(30));

    let read_schema = json!({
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
    });
    let read_reg = ToolRegistration {
        output: None,
        definition: ToolDefinition::new(
            "read",
            "Read 1-based numbered UTF-8 lines from a text file. Rejects binary/NUL files cleanly without hex dumps.",
            read_schema,
        )?
        .with_scheduling(ToolScheduling::ParallelSafe)
        .with_program_role(ToolProgramRole::Callable),
        run_policy: timeout,
        executor: Arc::new(LineReadTool {
            files: files.clone(),
        }),
    };

    let glob_schema = json!({
        "type": "object",
        "properties": {
            "pattern": { "type": "string", "minLength": 1, "maxLength": 1024 },
            "path": { "type": "string", "maxLength": MAXIMUM_FILE_PATH_BYTES }
        },
        "required": ["pattern"],
        "additionalProperties": false
    });
    let glob_reg = ToolRegistration {
        output: None,
        definition: ToolDefinition::new(
            "glob",
            "Find files matching a glob pattern (e.g. `**/*.rs`, `src/**/*.{ts,css}`) relative to path or cwd.",
            glob_schema,
        )?
        .with_scheduling(ToolScheduling::ParallelSafe)
        .with_program_role(ToolProgramRole::Callable),
        run_policy: timeout,
        executor: Arc::new(GlobTool {
            files: files.clone(),
        }),
    };

    let grep_schema = json!({
        "type": "object",
        "properties": {
            "pattern": { "type": "string", "minLength": 1, "maxLength": 1024 },
            "path": { "type": "string", "maxLength": MAXIMUM_FILE_PATH_BYTES },
            "include": { "type": "string", "maxLength": 512 },
            "case_insensitive": { "type": "boolean" }
        },
        "required": ["pattern"],
        "additionalProperties": false
    });
    let grep_reg = ToolRegistration {
        output: None,
        definition: ToolDefinition::new(
            "grep",
            "Search UTF-8 text files for lines matching `pattern`, optionally filtered by `include` glob.",
            grep_schema,
        )?
        .with_scheduling(ToolScheduling::ParallelSafe)
        .with_program_role(ToolProgramRole::Callable),
        run_policy: timeout,
        executor: Arc::new(GrepTool {
            files: files.clone(),
        }),
    };

    let write_schema = json!({
        "type": "object",
        "properties": {
            "file_path": { "type": "string", "minLength": 1, "maxLength": MAXIMUM_FILE_PATH_BYTES },
            "content": { "type": "string" }
        },
        "required": ["file_path", "content"],
        "additionalProperties": false
    });
    let write_reg = ToolRegistration {
        output: None,
        definition: ToolDefinition::new(
            "write",
            "Atomically write complete UTF-8 text to `file_path`, creating parent directories inside the authorized workspace.",
            write_schema,
        )?
        .with_scheduling(ToolScheduling::Exclusive),
        run_policy: timeout,
        executor: Arc::new(WriteTool),
    };

    let edit_schema = json!({
        "type": "object",
        "properties": {
            "file_path": { "type": "string", "minLength": 1, "maxLength": MAXIMUM_FILE_PATH_BYTES },
            "old_string": { "type": "string", "minLength": 1 },
            "new_string": { "type": "string" },
            "replace_all": { "type": "boolean" }
        },
        "required": ["file_path", "old_string", "new_string"],
        "additionalProperties": false
    });
    let edit_reg = ToolRegistration {
        output: None,
        definition: ToolDefinition::new(
            "edit",
            "Replace `old_string` with `new_string` in a UTF-8 file, preserving existing LF/CRLF line endings.",
            edit_schema,
        )?
        .with_scheduling(ToolScheduling::Exclusive),
        run_policy: timeout,
        executor: Arc::new(EditTool),
    };

    Ok(vec![read_reg, glob_reg, grep_reg, write_reg, edit_reg])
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

async fn read_full_file_bounded(
    files: &dyn Files,
    cwd: &Path,
    rel: ReadPath,
    max_bytes: u64,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<(Vec<u8>, u64), FilesError> {
    let mut offset = 0_u64;
    let mut buf = Vec::new();
    let mut total_size;
    loop {
        if cancel.is_cancelled() {
            return Err(FilesError::Cancelled);
        }
        let req = PathRead::new(
            cwd.to_path_buf(),
            rel.clone(),
            FileKind::File,
            offset,
            MAXIMUM_FILE_PAGE_BYTES,
        )?;
        let resp = files.read_path(req, cancel.clone()).await?;
        let ReadPage::File(page) = resp.page else {
            return Err(FilesError::Invalid);
        };
        total_size = page.total;
        if total_size > max_bytes {
            return Err(FilesError::Capacity);
        }
        let chunk = hex::decode(&page.bytes_hex).map_err(|_| FilesError::Invalid)?;
        if chunk.is_empty() {
            break;
        }
        offset = page.offset + chunk.len() as u64;
        buf.extend_from_slice(&chunk);
        if offset >= page.total {
            break;
        }
    }
    Ok((buf, total_size))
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
    async fn execute(
        &self,
        arguments: Value,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let args: LineReadArgs = match serde_json::from_value(arguments) {
            Ok(v) => v,
            Err(_) => return tool_err("INVALID_ARGUMENTS", "invalid read arguments"),
        };
        let Some(raw_path) = args.file_path.or(args.path) else {
            return tool_err("INVALID_ARGUMENTS", "supply file_path");
        };
        let start_line = args.offset.unwrap_or(1).max(1);
        let limit = args.limit.unwrap_or(MAX_READ_LINES).clamp(1, MAX_READ_LINES);
        let rel = match ReadPath::new(raw_path.as_bytes()) {
            Ok(p) => p,
            Err(e) => return files_tool_error(&e),
        };
        let files_svc = execution.files(&self.files)?;
        let (bytes, _) = match read_full_file_bounded(
            files_svc.as_ref(),
            &execution.policy().cwd,
            rel,
            MAX_READ_SCAN_BYTES,
            &execution.cancellation,
        )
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

        let sample_end = bytes.len().min(BINARY_SAMPLE_BYTES);
        if bytes[..sample_end].contains(&0) {
            return tool_err(
                "READ_BINARY_OR_INVALID_UTF8",
                "file contains NUL bytes and appears to be binary",
            );
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return tool_err(
                "READ_BINARY_OR_INVALID_UTF8",
                "file is not valid UTF-8 text",
            );
        };

        let all_lines: Vec<&str> = text
            .split('\n')
            .map(|l| l.strip_suffix('\r').unwrap_or(l))
            .collect();
        let total_lines = all_lines.len();
        if start_line > total_lines {
            let empty_msg = format!("[File has {total_lines} lines; offset {start_line} is past EOF]");
            return ToolResult::new(
                json!({ "path": raw_path, "total_lines": total_lines, "shown_start": start_line, "shown_end": total_lines, "has_more": false }),
                vec![ToolContent::Text { text: empty_msg }],
                false,
            );
        }

        let mut out = String::new();
        let mut shown_end = start_line - 1;
        let end_bound = (start_line - 1 + limit).min(total_lines);
        for (idx, &line) in all_lines[(start_line - 1)..end_bound].iter().enumerate() {
            let line_no = start_line + idx;
            let formatted_line = if line.chars().count() > MAX_LINE_CHARS {
                let prefix: String = line.chars().take(MAX_LINE_CHARS).collect();
                format!("L{line_no}: {prefix}… [line truncated]\n")
            } else {
                format!("L{line_no}: {line}\n")
            };
            if out.len() + formatted_line.len() + 128 > MAX_OUTPUT_BYTES && !out.is_empty() {
                break;
            }
            out.push_str(&formatted_line);
            shown_end = line_no;
        }

        let has_more = shown_end < total_lines;
        if has_more {
            out.push_str(&format!(
                "[Showing lines {start_line}..{shown_end} of {total_lines}; call read with offset={} to continue]",
                shown_end + 1
            ));
        }

        let safe_out = safe_tool_text(out.as_bytes());
        ToolResult::new(
            json!({
                "path": raw_path,
                "total_lines": total_lines,
                "shown_start": start_line,
                "shown_end": shown_end,
                "has_more": has_more,
            }),
            vec![ToolContent::Text { text: safe_out }],
            false,
        )
    }
}

fn expand_braces(pattern: &str) -> Vec<String> {
    let Some(open) = pattern.find('{') else {
        return vec![pattern.to_owned()];
    };
    let Some(rel_close) = pattern[open + 1..].find('}') else {
        return vec![pattern.to_owned()];
    };
    let close = open + 1 + rel_close;
    let prefix = &pattern[..open];
    let suffix = &pattern[close + 1..];
    let mut results = Vec::new();
    for part in pattern[open + 1..close].split(',') {
        for tail in expand_braces(suffix) {
            results.push(format!("{prefix}{part}{tail}"));
            if results.len() >= 32 {
                return results;
            }
        }
    }
    results
}

fn segment_matches(pat: &[char], text: &[char]) -> bool {
    let (mut pi, mut ti) = (0, 0);
    let (mut star_pi, mut star_ti) = (None, 0);
    while ti < text.len() {
        if pi < pat.len() && (pat[pi] == '?' || pat[pi] == text[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pat.len() && pat[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == '*' {
        pi += 1;
    }
    pi == pat.len()
}

fn glob_segments_match(pat_segs: &[&str], path_segs: &[&str]) -> bool {
    if pat_segs.is_empty() {
        return path_segs.is_empty();
    }
    if pat_segs[0] == "**" {
        if glob_segments_match(&pat_segs[1..], path_segs) {
            return true;
        }
        return !path_segs.is_empty() && glob_segments_match(pat_segs, &path_segs[1..]);
    }
    if path_segs.is_empty() {
        return false;
    }
    let pat_chars: Vec<char> = pat_segs[0].chars().collect();
    let txt_chars: Vec<char> = path_segs[0].chars().collect();
    segment_matches(&pat_chars, &txt_chars) && glob_segments_match(&pat_segs[1..], &path_segs[1..])
}

fn glob_matches(pattern: &str, rel_path: &str) -> bool {
    let normalized_path = rel_path.trim_start_matches("./").replace('\\', "/");
    let path_segs: Vec<&str> = normalized_path.split('/').filter(|s| !s.is_empty()).collect();
    for expanded in expand_braces(pattern) {
        let norm_pat = expanded.trim_start_matches("./").replace('\\', "/");
        if !norm_pat.contains('/')
            && let Some(last) = path_segs.last()
        {
            let pc: Vec<char> = norm_pat.chars().collect();
            let tc: Vec<char> = last.chars().collect();
            if segment_matches(&pc, &tc) {
                return true;
            }
        }
        let pat_segs: Vec<&str> = norm_pat.split('/').filter(|s| !s.is_empty()).collect();
        if glob_segments_match(&pat_segs, &path_segs) {
            return true;
        }
    }
    false
}

fn is_ignored_dir(name: &str) -> bool {
    matches!(
        name,
        ".git" | ".hg" | ".svn" | ".jj" | "node_modules" | "target"
    )
}

async fn walk_workspace_files(
    files: &dyn Files,
    cwd: &Path,
    base: Option<&str>,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<Vec<String>, FilesError> {
    let root_rel = base.unwrap_or(".");
    let mut queue = VecDeque::from([(root_rel.to_owned(), String::new(), 0_usize)]);
    let mut visited = 0_usize;
    let mut out = Vec::new();

    while let Some((dir_read_str, display_prefix, depth)) = queue.pop_front() {
        if depth > MAX_WALK_DEPTH || visited >= MAX_WALK_ENTRIES {
            break;
        }
        let mut page_offset = 0_u64;
        loop {
            if cancel.is_cancelled() {
                return Err(FilesError::Cancelled);
            }
            let rel = ReadPath::new(dir_read_str.as_bytes())?;
            let req = PathRead::new(
                cwd.to_path_buf(),
                rel,
                FileKind::Directory,
                page_offset,
                MAXIMUM_DIRECTORY_PAGE_ENTRIES,
            )?;
            let resp = files.read_path(req, cancel.clone()).await?;
            let ReadPage::Directory(dir_page) = resp.page else {
                break;
            };
            if dir_page.entries.is_empty() {
                break;
            }
            let count = dir_page.entries.len();
            for DirectoryEntry { name, kind, .. } in dir_page.entries {
                visited += 1;
                if visited > MAX_WALK_ENTRIES {
                    break;
                }
                let child_display = if display_prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{display_prefix}/{name}")
                };
                let child_read = if dir_read_str == "." {
                    name.clone()
                } else {
                    format!("{dir_read_str}/{name}")
                };
                match kind {
                    Some(FileKind::Directory) => {
                        if !is_ignored_dir(&name) {
                            queue.push_back((child_read, child_display, depth + 1));
                        }
                    }
                    Some(FileKind::File) => {
                        out.push(child_display);
                    }
                    None => {}
                }
            }
            page_offset += count as u64;
            if page_offset >= dir_page.total as u64 {
                break;
            }
        }
    }
    out.sort();
    Ok(out)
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
    async fn execute(
        &self,
        arguments: Value,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let args: GlobArgs = match serde_json::from_value(arguments) {
            Ok(v) => v,
            Err(_) => return tool_err("INVALID_ARGUMENTS", "invalid glob arguments"),
        };
        let files_svc = execution.files(&self.files)?;
        let candidates = match walk_workspace_files(
            files_svc.as_ref(),
            &execution.policy().cwd,
            args.path.as_deref(),
            &execution.cancellation,
        )
        .await
        {
            Ok(list) => list,
            Err(e) => return files_tool_error(&e),
        };
        let mut matched: Vec<String> = candidates
            .into_iter()
            .filter(|rel| glob_matches(&args.pattern, rel))
            .take(MAX_SEARCH_RESULTS)
            .collect();
        let count = matched.len();
        let text = if matched.is_empty() {
            "No matching files found.".to_owned()
        } else {
            matched.join("\n")
        };
        matched.truncate(MAX_SEARCH_RESULTS);
        ToolResult::new(
            json!({ "count": count, "matches": matched }),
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

#[async_trait]
impl ToolExecutor for GrepTool {
    async fn execute(
        &self,
        arguments: Value,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let args: GrepArgs = match serde_json::from_value(arguments) {
            Ok(v) => v,
            Err(_) => return tool_err("INVALID_ARGUMENTS", "invalid grep arguments"),
        };
        if args.pattern.is_empty() {
            return tool_err("INVALID_ARGUMENTS", "grep pattern must not be empty");
        }
        let needle_folded = if args.case_insensitive {
            args.pattern.to_lowercase()
        } else {
            String::new()
        };
        let files_svc = execution.files(&self.files)?;
        let base = args.path.as_deref();
        let candidates = match walk_workspace_files(
            files_svc.as_ref(),
            &execution.policy().cwd,
            base,
            &execution.cancellation,
        )
        .await
        {
            Ok(list) => list,
            Err(e) => return files_tool_error(&e),
        };

        let mut scanned_bytes = 0_u64;
        let mut match_count = 0_usize;
        let mut out = String::new();

        for rel_display in candidates {
            if execution.cancellation.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            if let Some(inc) = &args.include
                && !glob_matches(inc, &rel_display)
            {
                continue;
            }
            let read_target = match base {
                Some(b) if b != "." => format!("{b}/{rel_display}"),
                _ => rel_display.clone(),
            };
            let Ok(rel_path) = ReadPath::new(read_target.as_bytes()) else {
                continue;
            };
            let Ok((bytes, _)) = read_full_file_bounded(
                files_svc.as_ref(),
                &execution.policy().cwd,
                rel_path,
                4 * 1024 * 1024,
                &execution.cancellation,
            )
            .await
            else {
                continue;
            };
            scanned_bytes += bytes.len() as u64;
            if scanned_bytes > MAX_GREP_SCAN_BYTES {
                break;
            }
            if bytes[..bytes.len().min(BINARY_SAMPLE_BYTES)].contains(&0) {
                continue;
            }
            let Ok(text) = std::str::from_utf8(&bytes) else {
                continue;
            };
            for (idx, raw_line) in text.split('\n').enumerate() {
                let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
                let hit = if args.case_insensitive {
                    line.to_lowercase().contains(&needle_folded)
                } else {
                    line.contains(&args.pattern)
                };
                if hit {
                    match_count += 1;
                    let preview: String = line.chars().take(500).collect();
                    let formatted = format!("{}:{}:{preview}\n", read_target, idx + 1);
                    if out.len() + formatted.len() <= MAX_OUTPUT_BYTES {
                        out.push_str(&formatted);
                    }
                    if match_count >= MAX_SEARCH_RESULTS {
                        break;
                    }
                }
            }
            if match_count >= MAX_SEARCH_RESULTS {
                break;
            }
        }

        if match_count == 0 {
            out = "No matches found.".to_owned();
        }
        ToolResult::new(
            json!({ "matches": match_count, "scanned_bytes": scanned_bytes }),
            vec![ToolContent::Text {
                text: safe_tool_text(out.as_bytes()),
            }],
            false,
        )
    }
}

fn resolve_authorized_local_write_path(
    raw_path: &str,
    execution: &ToolExecution,
) -> Result<PathBuf, (String, String)> {
    if raw_path.is_empty() || raw_path.as_bytes().contains(&0) {
        return Err((
            "INVALID_PATH".into(),
            "file_path must be non-empty without NUL".into(),
        ));
    }
    if execution
        .execution_lease()
        .is_some_and(|l| *l.binding().location() != ExecutionLocation::Local)
    {
        return Err((
            "UNSUPPORTED_REMOTE_MUTATION".into(),
            "use apply_patch or shell tools on remote SSH execution targets".into(),
        ));
    }
    let policy = execution.policy();
    if policy.mode == SandboxMode::ReadOnly {
        return Err((
            "SANDBOX_READ_ONLY".into(),
            "file mutation is denied in ReadOnly sandbox mode".into(),
        ));
    }

    let joined = if Path::new(raw_path).is_absolute() {
        PathBuf::from(raw_path)
    } else {
        policy.cwd.join(raw_path)
    };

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

    if policy.mode == SandboxMode::WorkspaceWrite {
        let ws_root = &policy.workspace;
        let canon_ws = std::fs::canonicalize(ws_root).unwrap_or_else(|_| ws_root.clone());
        if !normalized.starts_with(&canon_ws) && !normalized.starts_with(ws_root) {
            return Err((
                "SANDBOX_OUTSIDE_WORKSPACE".into(),
                format!(
                    "WorkspaceWrite mode forbids writing outside workspace {}",
                    ws_root.display()
                ),
            ));
        }
        let mut cursor = PathBuf::new();
        for comp in normalized.components() {
            cursor.push(comp.as_os_str());
            if (cursor.starts_with(ws_root) || cursor.starts_with(&canon_ws))
                && let Ok(meta) = std::fs::symlink_metadata(&cursor)
                && meta.file_type().is_symlink()
            {
                return Err((
                    "SANDBOX_SYMLINK_REJECTED".into(),
                    format!("refusing to write through symlink {}", cursor.display()),
                ));
            }
        }
    }

    Ok(normalized)
}

fn atomic_write_utf8(target: &Path, content: &[u8]) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| "target path has no parent directory".to_owned())?;
    std::fs::create_dir_all(parent).map_err(|e| format!("create parent directory: {e}"))?;

    let existing_perms = std::fs::symlink_metadata(target)
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.permissions());

    let mut nonce = [0_u8; 8];
    let _ = getrandom::fill(&mut nonce);
    let tmp_name = format!(
        ".rsi-write-{}-{}.tmp",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file"),
        hex::encode(nonce)
    );
    let tmp_path = parent.join(tmp_name);
    std::fs::write(&tmp_path, content).map_err(|e| format!("write temp file: {e}"))?;
    if let Some(perms) = existing_perms {
        let _ = std::fs::set_permissions(&tmp_path, perms);
    }
    if let Err(err) = std::fs::rename(&tmp_path, target) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("atomic rename to {}: {err}", target.display()));
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteArgs {
    file_path: String,
    content: String,
}

#[derive(Debug)]
struct WriteTool;

#[async_trait]
impl ToolExecutor for WriteTool {
    async fn execute(
        &self,
        arguments: Value,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let args: WriteArgs = match serde_json::from_value(arguments) {
            Ok(v) => v,
            Err(_) => return tool_err("INVALID_ARGUMENTS", "invalid write arguments"),
        };
        if args.content.as_bytes().contains(&0) {
            return tool_err("INVALID_CONTENT", "write content must not contain NUL bytes");
        }
        let target = match resolve_authorized_local_write_path(&args.file_path, &execution) {
            Ok(p) => p,
            Err((code, msg)) => return tool_err(&code, msg),
        };
        if let Err(msg) = atomic_write_utf8(&target, args.content.as_bytes()) {
            return tool_err("WRITE_FAILED", msg);
        }
        let lines = args.content.split('\n').count();
        let bytes = args.content.len();
        ToolResult::new(
            json!({ "path": args.file_path, "bytes_written": bytes, "lines": lines }),
            vec![ToolContent::Text {
                text: format!("Wrote {bytes} bytes ({lines} lines) to {}", args.file_path),
            }],
            false,
        )
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditArgs {
    file_path: String,
    old_string: String,
    new_string: String,
    #[serde(default)]
    replace_all: bool,
}

#[derive(Debug)]
struct EditTool;

#[async_trait]
impl ToolExecutor for EditTool {
    async fn execute(
        &self,
        arguments: Value,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let args: EditArgs = match serde_json::from_value(arguments) {
            Ok(v) => v,
            Err(_) => return tool_err("INVALID_ARGUMENTS", "invalid edit arguments"),
        };
        if args.old_string.is_empty() {
            return tool_err("INVALID_ARGUMENTS", "old_string must not be empty");
        }
        if args.old_string == args.new_string {
            return tool_err("NO_OP_EDIT", "old_string and new_string are identical");
        }
        if args.old_string.as_bytes().contains(&0) || args.new_string.as_bytes().contains(&0) {
            return tool_err("INVALID_CONTENT", "edit strings must not contain NUL bytes");
        }
        let target = match resolve_authorized_local_write_path(&args.file_path, &execution) {
            Ok(p) => p,
            Err((code, msg)) => return tool_err(&code, msg),
        };
        let meta = match std::fs::symlink_metadata(&target) {
            Ok(m) if m.is_file() => m,
            Ok(_) => return tool_err("NOT_A_FILE", "target is not a regular file"),
            Err(e) => {
                return tool_err("READ_FAILED", format!("cannot stat {}: {e}", args.file_path));
            }
        };
        if meta.len() > MAX_EDIT_FILE_BYTES {
            return tool_err("FILE_TOO_LARGE", "file exceeds 16 MiB edit limit");
        }
        let raw = match std::fs::read(&target) {
            Ok(b) => b,
            Err(e) => return tool_err("READ_FAILED", format!("read {}: {e}", args.file_path)),
        };
        if raw.contains(&0) {
            return tool_err("BINARY_FILE", "cannot edit binary file containing NUL bytes");
        }
        let Ok(original) = String::from_utf8(raw) else {
            return tool_err("INVALID_UTF8", "target file is not valid UTF-8");
        };

        let (updated, replacements) = if original.contains(&args.old_string) {
            let count = original.matches(&args.old_string).count();
            if count > 1 && !args.replace_all {
                return tool_err(
                    "AMBIGUOUS_MATCH",
                    format!(
                        "old_string matched {count} locations in {}; provide more surrounding context or set replace_all=true",
                        args.file_path
                    ),
                );
            }
            if args.replace_all {
                (original.replace(&args.old_string, &args.new_string), count)
            } else {
                (original.replacen(&args.old_string, &args.new_string, 1), 1)
            }
        } else if original.contains("\r\n") {
            let lf_original = original.replace("\r\n", "\n");
            let lf_old = args.old_string.replace("\r\n", "\n");
            let count = lf_original.matches(&lf_old).count();
            if count == 0 {
                return tool_err(
                    "MATCH_NOT_FOUND",
                    format!("old_string was not found in {}", args.file_path),
                );
            }
            if count > 1 && !args.replace_all {
                return tool_err(
                    "AMBIGUOUS_MATCH",
                    format!(
                        "old_string matched {count} locations in {}; provide more context or set replace_all=true",
                        args.file_path
                    ),
                );
            }
            let lf_new = args.new_string.replace("\r\n", "\n");
            let lf_updated = if args.replace_all {
                lf_original.replace(&lf_old, &lf_new)
            } else {
                lf_original.replacen(&lf_old, &lf_new, 1)
            };
            (
                lf_updated.replace('\n', "\r\n"),
                if args.replace_all { count } else { 1 },
            )
        } else {
            return tool_err(
                "MATCH_NOT_FOUND",
                format!("old_string was not found in {}", args.file_path),
            );
        };

        if let Err(msg) = atomic_write_utf8(&target, updated.as_bytes()) {
            return tool_err("WRITE_FAILED", msg);
        }

        ToolResult::new(
            json!({ "path": args.file_path, "replacements": replacements }),
            vec![ToolContent::Text {
                text: format!("Applied {replacements} replacement(s) in {}", args.file_path),
            }],
            false,
        )
    }
}
