//! Workspace directory tree paging, bounded full-text streaming search, and
//! authority-gated `@file` / `@dir` fuzzy completion.

use crate::ignore_rules::{DEFAULT_EXCLUDED_DIRS, IgnoreStack, VCS_METADATA_DIRS, decode_hex};
use rsi_execution::ExecutionLocation;
use rsi_files_protocol::{
    FileKind, Files, FilesBinding, FilesError, MAXIMUM_DIRECTORY_PAGE_ENTRIES,
    MAXIMUM_FILE_PAGE_BYTES, MAXIMUM_FILE_PATH_BYTES, RelativePath, Result,
};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    collections::{BTreeSet, BinaryHeap, HashMap},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

/// Maximum entries returned in one `files/tree` page.
pub const MAXIMUM_TREE_PAGE_ENTRIES: usize = 256;
/// Maximum total bytes scanned across files in one `files/search` request.
pub const MAXIMUM_SEARCH_SCAN_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum regular files opened in one `files/search` request.
pub const MAXIMUM_SEARCH_SCAN_FILES: usize = 20_000;
/// Maximum line/column snippets returned by one `files/search` request.
pub const MAXIMUM_SEARCH_MATCHES: usize = 200;
/// Maximum UTF-8 bytes in one `files/search` query.
pub const MAXIMUM_SEARCH_QUERY_BYTES: usize = 256;
/// Maximum UTF-8 bytes in one `SearchMatch::preview` snippet.
pub const MAXIMUM_SEARCH_PREVIEW_BYTES: usize = 256;
/// Maximum fuzzy completions returned by `files/complete-reference`.
pub const MAXIMUM_REFERENCE_COMPLETIONS: usize = 20;
/// Maximum UTF-8 bytes in one `files/complete-reference` query.
pub const MAXIMUM_REFERENCE_QUERY_BYTES: usize = 512;
/// Maximum distinct `(location, provider_generation, canonical_root)` entries cached.
pub const MAXIMUM_CACHED_REFERENCE_ROOTS: usize = 16;
/// Lifetime of one cached workspace reference snapshot.
pub const REFERENCE_CACHE_TTL: Duration = Duration::from_secs(2);

const MAX_DIR_ENUMERATION_ENTRIES: usize = 20_000;
const MAX_VISITED_ENTRIES: usize = 50_000;
const MAX_INDEXED_CANDIDATES: usize = 20_000;
const MAX_LINE_SCAN_BYTES: usize = 256 * 1024;

const fn default_true() -> bool {
    true
}

/// Bounded workspace tree listing parameters.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TreeOptions {
    /// Directory relative to the Session workspace root (empty for root).
    pub path: RelativePath,
    /// Zero-based entry cursor into the filtered sorted listing.
    pub offset: usize,
    /// Page size (`1..=MAXIMUM_TREE_PAGE_ENTRIES`).
    pub maximum: usize,
    /// Whether dot-prefixed entries are included.
    #[serde(default)]
    pub include_hidden: bool,
    /// Whether workspace `.gitignore` / `.ignore` / `.git/info/exclude` and default build-dir
    /// exclusions apply.
    #[serde(default = "default_true")]
    pub respect_gitignore: bool,
}

impl TreeOptions {
    /// Validates request bounds before Session or execution admission.
    pub fn validate(&self) -> Result<()> {
        if self.maximum == 0
            || self.maximum > MAXIMUM_TREE_PAGE_ENTRIES
            || self.offset > MAX_DIR_ENUMERATION_ENTRIES
        {
            return Err(FilesError::Invalid);
        }
        Ok(())
    }
}

/// One regular file or directory entry in a filtered workspace tree page.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TreeEntry {
    /// Lossy UTF-8 leaf label for display.
    pub name: String,
    /// Exact workspace-relative path for subsequent `open` or `tree` calls.
    pub path: RelativePath,
    /// Regular file or directory (symlinks and special files are excluded).
    pub kind: FileKind,
}

/// Bounded page of filtered workspace directory entries.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TreePage {
    /// Echoed zero-based offset.
    pub offset: usize,
    /// Total filtered entries in this directory snapshot.
    pub total: usize,
    /// True when the underlying directory exceeded enumeration bounds.
    pub truncated: bool,
    /// Ordered entries for this page.
    pub entries: Vec<TreeEntry>,
}

impl TreePage {
    /// Client-side structural validation against the originating request.
    pub fn validate_for(&self, request: &TreeOptions) -> Result<()> {
        if self.offset != request.offset
            || self.total > MAX_DIR_ENUMERATION_ENTRIES
            || self.offset > self.total
            || self.entries.len() > request.maximum
            || self.offset.saturating_add(self.entries.len()) > self.total
            || (self.offset < self.total && self.entries.is_empty())
        {
            return Err(FilesError::Invalid);
        }
        let prefix = request.path.as_bytes();
        let mut previous: Option<&[u8]> = None;
        for entry in &self.entries {
            if entry.name.is_empty()
                || entry.name.len() > MAXIMUM_FILE_PATH_BYTES
                || entry.path.as_bytes().is_empty()
            {
                return Err(FilesError::Invalid);
            }
            if !prefix.is_empty() {
                let Some(rest) = entry
                    .path
                    .as_bytes()
                    .strip_prefix(prefix)
                    .and_then(|s| s.strip_prefix(b"/"))
                else {
                    return Err(FilesError::Invalid);
                };
                if rest.is_empty() || rest.contains(&b'/') {
                    return Err(FilesError::Invalid);
                }
            } else if entry.path.as_bytes().contains(&b'/') {
                return Err(FilesError::Invalid);
            }
            if previous.is_some_and(|prev| prev >= entry.path.as_bytes()) {
                return Err(FilesError::Invalid);
            }
            previous = Some(entry.path.as_bytes());
        }
        Ok(())
    }
}

/// Bounded streaming full-text search parameters.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchOptions {
    /// Non-empty UTF-8 substring to find.
    pub query: String,
    /// Optional workspace subdirectory scope (empty searches entire workspace).
    #[serde(default)]
    pub path_prefix: RelativePath,
    /// Match exact case when true; case-insensitive when false.
    #[serde(default)]
    pub case_sensitive: bool,
    /// Include dot-prefixed files and directories.
    #[serde(default)]
    pub include_hidden: bool,
    /// Respect workspace ignore files and default build-directory exclusions.
    #[serde(default = "default_true")]
    pub respect_gitignore: bool,
}

impl SearchOptions {
    /// Validates query bounds before Session or execution admission.
    pub fn validate(&self) -> Result<()> {
        if self.query.is_empty()
            || self.query.len() > MAXIMUM_SEARCH_QUERY_BYTES
            || self
                .query
                .chars()
                .any(|c| c == '\0' || (c.is_control() && c != '\t'))
        {
            return Err(FilesError::Invalid);
        }
        Ok(())
    }
}

/// Exact line/column snippet from workspace full-text search.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchMatch {
    /// Exact workspace-relative file path.
    pub path: RelativePath,
    /// Lossy UTF-8 workspace-relative path for display.
    pub display_path: String,
    /// 1-based line number.
    pub line: u64,
    /// 1-based UTF-8 character column.
    pub column: u64,
    /// Bounded UTF-8 line preview (`<= MAXIMUM_SEARCH_PREVIEW_BYTES`).
    pub preview: String,
}

/// Bounded workspace full-text search result.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchPage {
    /// Up to [`MAXIMUM_SEARCH_MATCHES`] ordered matches.
    pub matches: Vec<SearchMatch>,
    /// Number of regular files inspected (`<= MAXIMUM_SEARCH_SCAN_FILES`).
    pub scanned_files: usize,
    /// Total file bytes scanned (`<= MAXIMUM_SEARCH_SCAN_BYTES`).
    pub scanned_bytes: u64,
    /// True when scan caps or the 200-match cap stopped traversal early.
    pub incomplete: bool,
}

impl SearchPage {
    /// Client-side structural validation of a search reply.
    pub fn validate_for(&self, request: &SearchOptions) -> Result<()> {
        let _ = request;
        if self.matches.len() > MAXIMUM_SEARCH_MATCHES
            || self.scanned_files > MAXIMUM_SEARCH_SCAN_FILES
            || self.scanned_bytes > MAXIMUM_SEARCH_SCAN_BYTES
        {
            return Err(FilesError::Invalid);
        }
        for item in &self.matches {
            if item.path.as_bytes().is_empty()
                || item.display_path.is_empty()
                || item.display_path.len() > MAXIMUM_FILE_PATH_BYTES
                || item.line == 0
                || item.column == 0
                || item.preview.len() > MAXIMUM_SEARCH_PREVIEW_BYTES
            {
                return Err(FilesError::Invalid);
            }
        }
        Ok(())
    }
}

/// One `@file` or `@dir` fuzzy completion candidate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceCompletion {
    /// Exact workspace-relative path.
    pub path: RelativePath,
    /// Slash-separated UTF-8 display path.
    pub display_path: String,
    /// Regular file or directory.
    pub kind: FileKind,
}

/// Bounded fuzzy completion reply (`<= 20` items).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceCompletionPage {
    /// Ranked completion candidates.
    pub items: Vec<ReferenceCompletion>,
    /// True when workspace indexing stopped at the entry ceiling.
    pub incomplete: bool,
}

impl ReferenceCompletionPage {
    /// Client-side structural validation of a completion reply.
    pub fn validate(&self) -> Result<()> {
        if self.items.len() > MAXIMUM_REFERENCE_COMPLETIONS {
            return Err(FilesError::Invalid);
        }
        let mut seen = BTreeSet::new();
        for item in &self.items {
            if item.path.as_bytes().is_empty()
                || item.display_path.is_empty()
                || item.display_path.len() > MAXIMUM_FILE_PATH_BYTES
                || !seen.insert(&item.path)
            {
                return Err(FilesError::Invalid);
            }
        }
        Ok(())
    }
}

/// Exact authority-checked cache key for workspace reference indexing.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct ReferenceCacheKey {
    pub location: ExecutionLocation,
    pub provider_generation: u64,
    pub canonical_root: String,
}

#[derive(Clone, Debug)]
struct IndexedCandidate {
    path: RelativePath,
    display_path: String,
    kind: FileKind,
    has_hidden_segment: bool,
}

#[derive(Clone, Debug)]
struct CachedSnapshot {
    built_at: Instant,
    entries: Arc<Vec<IndexedCandidate>>,
    incomplete: bool,
}

/// Bounded 16-root, 2-second TTL cache consulted ONLY after live Session and ExecutionLease checks.
#[derive(Debug, Default)]
pub(crate) struct ReferenceIndexCache {
    entries: Mutex<HashMap<ReferenceCacheKey, CachedSnapshot>>,
}

impl ReferenceIndexCache {
    fn get_fresh(&self, key: &ReferenceCacheKey) -> Option<(Arc<Vec<IndexedCandidate>>, bool)> {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.get(key) {
            if entry.built_at.elapsed() < REFERENCE_CACHE_TTL {
                return Some((entry.entries.clone(), entry.incomplete));
            }
            guard.remove(key);
        }
        None
    }

    fn insert(&self, key: ReferenceCacheKey, entries: Arc<Vec<IndexedCandidate>>, incomplete: bool) {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|_, v| v.built_at.elapsed() < REFERENCE_CACHE_TTL);
        if !guard.contains_key(&key)
            && guard.len() >= MAXIMUM_CACHED_REFERENCE_ROOTS
            && let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, v)| v.built_at)
                .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest_key);
        }
        guard.insert(
            key,
            CachedSnapshot {
                built_at: Instant::now(),
                entries,
                incomplete,
            },
        );
    }

    pub fn clear(&self) {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

struct TokenReleaseGuard<'a> {
    files: &'a dyn Files,
    binding: FilesBinding,
    token: rsi_files_protocol::FileToken,
}

impl Drop for TokenReleaseGuard<'_> {
    fn drop(&mut self) {
        let _ = self.files.release(&self.binding, &self.token);
    }
}

async fn list_confined_directory(
    files: &dyn Files,
    binding: &FilesBinding,
    path: &RelativePath,
    cancellation: &CancellationToken,
) -> Result<(Vec<rsi_files_protocol::DirectoryEntry>, bool)> {
    let opened = files
        .open(
            binding.clone(),
            path.clone(),
            FileKind::Directory,
            cancellation.clone(),
        )
        .await?;
    let guard = TokenReleaseGuard {
        files,
        binding: binding.clone(),
        token: opened.token,
    };
    let mut entries = Vec::new();
    let mut offset = 0usize;
    let mut truncated = false;
    loop {
        if cancellation.is_cancelled() {
            return Err(FilesError::Cancelled);
        }
        if opened.length == 0 {
            break;
        }
        let page = files
            .list(
                guard.binding.clone(),
                guard.token.clone(),
                offset,
                MAXIMUM_DIRECTORY_PAGE_ENTRIES,
                cancellation.clone(),
            )
            .await?;
        let count = page.entries.len();
        if count == 0 {
            break;
        }
        for entry in page.entries {
            if entries.len() >= MAX_DIR_ENUMERATION_ENTRIES {
                truncated = true;
                break;
            }
            entries.push(entry);
        }
        offset += count;
        if offset >= page.total || truncated {
            break;
        }
    }
    Ok((entries, truncated))
}

async fn build_ignore_stack_for_dir(
    files: &dyn Files,
    binding: &FilesBinding,
    dir: &RelativePath,
    respect_gitignore: bool,
    cancellation: &CancellationToken,
) -> IgnoreStack {
    let mut stack =
        IgnoreStack::from_workspace_root(files, binding, respect_gitignore, cancellation).await;
    if !respect_gitignore || dir.as_bytes().is_empty() {
        return stack;
    }
    let mut current = RelativePath::default();
    let mut current_str = String::new();
    for part in dir.as_bytes().split(|&b| b == b'/') {
        let Ok(next) = current.join(part) else {
            break;
        };
        let seg_lossy = String::from_utf8_lossy(part);
        if !current_str.is_empty() {
            current_str.push('/');
        }
        current_str.push_str(&seg_lossy);
        stack = stack
            .extend_subdir(
                files,
                binding,
                &next,
                &current_str,
                true,
                true,
                true,
                cancellation,
            )
            .await;
        current = next;
    }
    stack
}

pub(crate) async fn execute_tree(
    files: &dyn Files,
    binding: FilesBinding,
    options: TreeOptions,
    cancellation: CancellationToken,
) -> Result<TreePage> {
    let excluded_defaults: BTreeSet<&str> = DEFAULT_EXCLUDED_DIRS.iter().copied().collect();
    let stack = build_ignore_stack_for_dir(
        files,
        &binding,
        &options.path,
        options.respect_gitignore,
        &cancellation,
    )
    .await;
    let (raw_entries, dir_truncated) =
        list_confined_directory(files, &binding, &options.path, &cancellation).await?;
    let base_str = String::from_utf8_lossy(options.path.as_bytes()).into_owned();

    let mut filtered = Vec::with_capacity(raw_entries.len());
    for item in raw_entries {
        let Some(kind) = item.kind else {
            continue;
        };
        let name = item.name;
        if VCS_METADATA_DIRS.contains(&name.as_str()) {
            continue;
        }
        if !options.include_hidden && name.starts_with('.') {
            continue;
        }
        let is_dir = kind == FileKind::Directory;
        if options.respect_gitignore && is_dir && excluded_defaults.contains(name.as_str()) {
            continue;
        }
        let rel_str = if base_str.is_empty() {
            name.clone()
        } else {
            format!("{base_str}/{name}")
        };
        if options.respect_gitignore && stack.is_ignored(&rel_str, is_dir) {
            continue;
        }
        filtered.push(TreeEntry {
            name,
            path: item.path,
            kind,
        });
    }

    filtered.sort_by(|a, b| a.path.cmp(&b.path));
    let total = filtered.len();
    if options.offset > total {
        return Err(FilesError::Invalid);
    }
    let end = options.offset.saturating_add(options.maximum).min(total);
    let entries = filtered
        .into_iter()
        .skip(options.offset)
        .take(end - options.offset)
        .collect();
    Ok(TreePage {
        offset: options.offset,
        total,
        truncated: dir_truncated,
        entries,
    })
}

pub(crate) async fn execute_search(
    files: &dyn Files,
    binding: FilesBinding,
    options: SearchOptions,
    cancellation: CancellationToken,
) -> Result<SearchPage> {
    let excluded_defaults: BTreeSet<&str> = DEFAULT_EXCLUDED_DIRS.iter().copied().collect();
    let needle_folded = if options.case_sensitive {
        options.query.clone()
    } else {
        options.query.to_lowercase()
    };
    let needle_is_ascii = needle_folded.is_ascii();

    let initial_stack = build_ignore_stack_for_dir(
        files,
        &binding,
        &options.path_prefix,
        options.respect_gitignore,
        &cancellation,
    )
    .await;
    let initial_rel = String::from_utf8_lossy(options.path_prefix.as_bytes()).into_owned();

    let mut queue = vec![(options.path_prefix.clone(), initial_rel, initial_stack)];
    let mut cursor = 0usize;
    let mut visited_entries = 0usize;
    let mut scanned_files = 0usize;
    let mut scanned_bytes = 0_u64;
    let mut matches = Vec::new();
    let mut incomplete = false;

    while cursor < queue.len() {
        if cancellation.is_cancelled() {
            return Err(FilesError::Cancelled);
        }
        let (dir_path, dir_str, dir_stack) = queue[cursor].clone();
        cursor += 1;

        let (mut children, dir_trunc) =
            match list_confined_directory(files, &binding, &dir_path, &cancellation).await {
                Ok(v) => v,
                Err(FilesError::Missing) if cursor == 1 => return Err(FilesError::Missing),
                Err(_) => continue,
            };
        if dir_trunc {
            incomplete = true;
        }
        children.sort_by(|a, b| a.path.cmp(&b.path));

        let has_gitignore = options.respect_gitignore
            && !dir_str.is_empty()
            && children
                .iter()
                .any(|c| c.name == ".gitignore" && c.kind == Some(FileKind::File));
        let has_ignore = options.respect_gitignore
            && !dir_str.is_empty()
            && children
                .iter()
                .any(|c| c.name == ".ignore" && c.kind == Some(FileKind::File));
        let active_stack = dir_stack
            .extend_subdir(
                files,
                &binding,
                &dir_path,
                &dir_str,
                has_gitignore,
                has_ignore,
                options.respect_gitignore,
                &cancellation,
            )
            .await;

        for child in children {
            if cancellation.is_cancelled() {
                return Err(FilesError::Cancelled);
            }
            let Some(kind) = child.kind else {
                // Symlinks and special files have `kind == None` and are strictly skipped.
                continue;
            };
            visited_entries += 1;
            if visited_entries > MAX_VISITED_ENTRIES {
                incomplete = true;
                break;
            }
            let name = child.name;
            if VCS_METADATA_DIRS.contains(&name.as_str()) {
                continue;
            }
            if !options.include_hidden && name.starts_with('.') {
                continue;
            }
            let is_dir = kind == FileKind::Directory;
            if options.respect_gitignore && is_dir && excluded_defaults.contains(name.as_str()) {
                continue;
            }
            let rel_str = if dir_str.is_empty() {
                name.clone()
            } else {
                format!("{dir_str}/{name}")
            };
            if options.respect_gitignore && active_stack.is_ignored(&rel_str, is_dir) {
                continue;
            }
            if is_dir {
                queue.push((child.path, rel_str, active_stack.clone()));
                continue;
            }

            if scanned_files >= MAXIMUM_SEARCH_SCAN_FILES
                || scanned_bytes >= MAXIMUM_SEARCH_SCAN_BYTES
                || matches.len() >= MAXIMUM_SEARCH_MATCHES
            {
                incomplete = true;
                break;
            }
            scanned_files += 1;
            let hit_cap = scan_single_file(
                files,
                &binding,
                &child.path,
                &rel_str,
                &needle_folded,
                needle_is_ascii,
                options.case_sensitive,
                &mut scanned_bytes,
                &mut matches,
                &cancellation,
            )
            .await?;
            if hit_cap {
                incomplete = true;
                break;
            }
        }
        if incomplete
            && (scanned_files >= MAXIMUM_SEARCH_SCAN_FILES
                || scanned_bytes >= MAXIMUM_SEARCH_SCAN_BYTES
                || matches.len() >= MAXIMUM_SEARCH_MATCHES
                || visited_entries > MAX_VISITED_ENTRIES)
        {
            break;
        }
    }

    Ok(SearchPage {
        matches,
        scanned_files,
        scanned_bytes,
        incomplete,
    })
}

#[allow(clippy::too_many_arguments)]
async fn scan_single_file(
    files: &dyn Files,
    binding: &FilesBinding,
    path: &RelativePath,
    display_path: &str,
    needle: &str,
    needle_is_ascii: bool,
    case_sensitive: bool,
    scanned_bytes: &mut u64,
    matches: &mut Vec<SearchMatch>,
    cancellation: &CancellationToken,
) -> Result<bool> {
    let Ok(opened) = files
        .open(
            binding.clone(),
            path.clone(),
            FileKind::File,
            cancellation.clone(),
        )
        .await
    else {
        return Ok(false);
    };
    let guard = TokenReleaseGuard {
        files,
        binding: binding.clone(),
        token: opened.token,
    };
    if opened.length == 0 {
        return Ok(false);
    }

    let mut offset = 0_u64;
    let mut line_no = 1_u64;
    let mut utf8_carry = [0u8; 4];
    let mut utf8_carry_len = 0usize;
    let mut line_buf = String::new();
    let mut line_overflow = false;

    while offset < opened.length {
        if cancellation.is_cancelled() {
            return Err(FilesError::Cancelled);
        }
        let remaining_budget = MAXIMUM_SEARCH_SCAN_BYTES.saturating_sub(*scanned_bytes);
        if remaining_budget == 0 {
            return Ok(true);
        }
        let step = ((opened.length - offset) as usize)
            .min(MAXIMUM_FILE_PAGE_BYTES)
            .min(remaining_budget as usize);
        let Ok(page) = files
            .read(
                guard.binding.clone(),
                guard.token.clone(),
                offset,
                step,
                cancellation.clone(),
            )
            .await
        else {
            return Ok(false);
        };
        let Ok(chunk) = decode_hex(&page.bytes_hex) else {
            return Ok(false);
        };
        if chunk.is_empty() {
            break;
        }
        *scanned_bytes = scanned_bytes.saturating_add(chunk.len() as u64);
        offset += chunk.len() as u64;

        // Skip binary files containing NUL immediately.
        if chunk.contains(&0) {
            return Ok(false);
        }

        let mut combined_vec: Vec<u8>;
        let bytes: &[u8] = if utf8_carry_len > 0 {
            combined_vec = Vec::with_capacity(utf8_carry_len + chunk.len());
            combined_vec.extend_from_slice(&utf8_carry[..utf8_carry_len]);
            combined_vec.extend_from_slice(&chunk);
            utf8_carry_len = 0;
            &combined_vec
        } else {
            &chunk
        };

        let text = match std::str::from_utf8(bytes) {
            Ok(valid) => valid,
            Err(err) => {
                if err.error_len().is_some() || offset >= opened.length {
                    // Non-UTF-8 binary content; skip file cleanly.
                    return Ok(false);
                }
                let valid_up_to = err.valid_up_to();
                let rem = &bytes[valid_up_to..];
                if rem.len() > 4 {
                    return Ok(false);
                }
                utf8_carry[..rem.len()].copy_from_slice(rem);
                utf8_carry_len = rem.len();
                std::str::from_utf8(&bytes[..valid_up_to]).unwrap_or_default()
            }
        };

        let mut pos = 0usize;
        while pos < text.len() {
            if let Some(nl_rel) = text[pos..].find('\n') {
                let seg = &text[pos..pos + nl_rel];
                append_bounded_line(&mut line_buf, &mut line_overflow, seg);
                if check_line_match(
                    &line_buf,
                    path,
                    display_path,
                    line_no,
                    needle,
                    needle_is_ascii,
                    case_sensitive,
                    matches,
                ) {
                    return Ok(true);
                }
                line_buf.clear();
                line_overflow = false;
                line_no += 1;
                pos += nl_rel + 1;
            } else {
                append_bounded_line(&mut line_buf, &mut line_overflow, &text[pos..]);
                break;
            }
        }

        if *scanned_bytes >= MAXIMUM_SEARCH_SCAN_BYTES && offset < opened.length {
            return Ok(true);
        }
    }

    if utf8_carry_len == 0
        && !line_buf.is_empty()
        && check_line_match(
            &line_buf,
            path,
            display_path,
            line_no,
            needle,
            needle_is_ascii,
            case_sensitive,
            matches,
        )
    {
        return Ok(true);
    }

    Ok(false)
}

fn append_bounded_line(line_buf: &mut String, overflow: &mut bool, segment: &str) {
    if *overflow {
        return;
    }
    let avail = MAX_LINE_SCAN_BYTES.saturating_sub(line_buf.len());
    if segment.len() <= avail {
        line_buf.push_str(segment);
    } else {
        let mut end = avail;
        while end > 0 && !segment.is_char_boundary(end) {
            end -= 1;
        }
        line_buf.push_str(&segment[..end]);
        *overflow = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn check_line_match(
    raw_line: &str,
    path: &RelativePath,
    display_path: &str,
    line_no: u64,
    needle: &str,
    needle_is_ascii: bool,
    case_sensitive: bool,
    matches: &mut Vec<SearchMatch>,
) -> bool {
    let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
    let Some((byte_idx, char_col)) = find_match_position(line, needle, needle_is_ascii, case_sensitive)
    else {
        return false;
    };
    if matches.len() >= MAXIMUM_SEARCH_MATCHES {
        return true;
    }
    matches.push(SearchMatch {
        path: path.clone(),
        display_path: display_path.to_owned(),
        line: line_no,
        column: char_col,
        preview: build_preview(line, byte_idx),
    });
    false
}

fn find_match_position(
    line: &str,
    needle: &str,
    needle_is_ascii: bool,
    case_sensitive: bool,
) -> Option<(usize, u64)> {
    if case_sensitive {
        let byte_idx = line.find(needle)?;
        let col = line[..byte_idx].chars().count() as u64 + 1;
        return Some((byte_idx, col));
    }
    if needle_is_ascii && line.is_ascii() {
        let n_bytes = needle.as_bytes();
        let byte_idx = line
            .as_bytes()
            .windows(n_bytes.len())
            .position(|w| w.iter().zip(n_bytes).all(|(a, b)| a.to_ascii_lowercase() == *b))?;
        return Some((byte_idx, byte_idx as u64 + 1));
    }
    let mut folded = String::with_capacity(line.len());
    let mut folded_to_orig = Vec::with_capacity(line.len() + 1);
    for (orig_byte, ch) in line.char_indices() {
        for lower_ch in ch.to_lowercase() {
            let start = folded.len();
            folded.push(lower_ch);
            while folded_to_orig.len() < folded.len() {
                folded_to_orig.push(if folded_to_orig.len() == start {
                    orig_byte
                } else {
                    orig_byte
                });
            }
        }
    }
    let folded_idx = folded.find(needle)?;
    let orig_byte = folded_to_orig.get(folded_idx).copied().unwrap_or(0);
    let col = line[..orig_byte].chars().count() as u64 + 1;
    Some((orig_byte, col))
}

fn build_preview(line: &str, match_byte_idx: usize) -> String {
    if line.len() <= MAXIMUM_SEARCH_PREVIEW_BYTES {
        return line.to_owned();
    }
    let half = MAXIMUM_SEARCH_PREVIEW_BYTES / 2;
    let mut start = match_byte_idx.saturating_sub(half / 2);
    while start < line.len() && !line.is_char_boundary(start) {
        start += 1;
    }
    let mut end = (start + MAXIMUM_SEARCH_PREVIEW_BYTES).min(line.len());
    while end > start && !line.is_char_boundary(end) {
        end -= 1;
    }
    line[start..end].to_owned()
}

pub(crate) async fn execute_complete_reference(
    cache: &ReferenceIndexCache,
    cache_key: ReferenceCacheKey,
    files: &dyn Files,
    binding: FilesBinding,
    raw_query: String,
    cancellation: CancellationToken,
) -> Result<ReferenceCompletionPage> {
    let query = raw_query.replace('\\', "/");
    let (entries, incomplete) = if let Some(hit) = cache.get_fresh(&cache_key) {
        hit
    } else {
        let (scanned, inc) = scan_workspace_candidates(files, &binding, &cancellation).await?;
        let shared = Arc::new(scanned);
        cache.insert(cache_key, shared.clone(), inc);
        (shared, inc)
    };

    let ranked = rank_candidates(&entries, &query, MAXIMUM_REFERENCE_COMPLETIONS);
    Ok(ReferenceCompletionPage {
        items: ranked,
        incomplete,
    })
}

async fn scan_workspace_candidates(
    files: &dyn Files,
    binding: &FilesBinding,
    cancellation: &CancellationToken,
) -> Result<(Vec<IndexedCandidate>, bool)> {
    let excluded_defaults: BTreeSet<&str> = DEFAULT_EXCLUDED_DIRS.iter().copied().collect();
    let root_stack = IgnoreStack::from_workspace_root(files, binding, true, cancellation).await;
    let mut queue = vec![(RelativePath::default(), String::new(), root_stack)];
    let mut cursor = 0usize;
    let mut visited = 0usize;
    let mut out = Vec::new();
    let mut incomplete = false;

    while cursor < queue.len() && out.len() < MAX_INDEXED_CANDIDATES {
        if cancellation.is_cancelled() {
            return Err(FilesError::Cancelled);
        }
        let (dir_path, dir_str, dir_stack) = queue[cursor].clone();
        cursor += 1;

        let Ok((mut children, dir_trunc)) =
            list_confined_directory(files, binding, &dir_path, cancellation).await
        else {
            continue;
        };
        if dir_trunc {
            incomplete = true;
        }
        children.sort_by(|a, b| a.path.cmp(&b.path));

        let has_gitignore = !dir_str.is_empty()
            && children
                .iter()
                .any(|c| c.name == ".gitignore" && c.kind == Some(FileKind::File));
        let has_ignore = !dir_str.is_empty()
            && children
                .iter()
                .any(|c| c.name == ".ignore" && c.kind == Some(FileKind::File));
        let active_stack = dir_stack
            .extend_subdir(
                files,
                binding,
                &dir_path,
                &dir_str,
                has_gitignore,
                has_ignore,
                true,
                cancellation,
            )
            .await;

        for child in children {
            let Some(kind) = child.kind else {
                continue;
            };
            visited += 1;
            if visited > MAX_VISITED_ENTRIES {
                incomplete = true;
                break;
            }
            let name = child.name;
            if VCS_METADATA_DIRS.contains(&name.as_str()) {
                continue;
            }
            let is_dir = kind == FileKind::Directory;
            if is_dir && excluded_defaults.contains(name.as_str()) {
                continue;
            }
            let rel_str = if dir_str.is_empty() {
                name
            } else {
                format!("{dir_str}/{name}")
            };
            if active_stack.is_ignored(&rel_str, is_dir) {
                continue;
            }
            let has_hidden_segment = rel_str.split('/').any(|seg| seg.starts_with('.'));
            out.push(IndexedCandidate {
                path: child.path.clone(),
                display_path: rel_str.clone(),
                kind,
                has_hidden_segment,
            });
            if is_dir {
                queue.push((child.path, rel_str, active_stack.clone()));
            }
            if out.len() >= MAX_INDEXED_CANDIDATES {
                incomplete = true;
                break;
            }
        }
        if incomplete && (visited > MAX_VISITED_ENTRIES || out.len() >= MAX_INDEXED_CANDIDATES) {
            break;
        }
    }

    Ok((out, incomplete))
}

#[derive(Clone, Copy)]
struct RankedRef<'a> {
    score: i32,
    non_empty_query: bool,
    candidate: &'a IndexedCandidate,
}

impl PartialEq for RankedRef<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for RankedRef<'_> {}
impl PartialOrd for RankedRef<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for RankedRef<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .score
            .cmp(&self.score)
            .then_with(|| kind_rank(self.candidate.kind).cmp(&kind_rank(other.candidate.kind)))
            .then_with(|| {
                if self.non_empty_query {
                    self.candidate
                        .display_path
                        .len()
                        .cmp(&other.candidate.display_path.len())
                } else {
                    Ordering::Equal
                }
            })
            .then_with(|| self.candidate.path.cmp(&other.candidate.path))
    }
}

const fn kind_rank(kind: FileKind) -> u8 {
    match kind {
        FileKind::Directory => 0,
        FileKind::File => 1,
    }
}

fn rank_candidates(
    indexed: &[IndexedCandidate],
    query: &str,
    limit: usize,
) -> Vec<ReferenceCompletion> {
    let trimmed = query.trim_start_matches("./");
    let explicit_hidden = trimmed.starts_with('.') || trimmed.contains("/.");
    let needle_lower = trimmed.to_lowercase();
    let needle_is_ascii = needle_lower.is_ascii();
    let non_empty_query = !needle_lower.is_empty();

    let mut heap: BinaryHeap<RankedRef<'_>> = BinaryHeap::with_capacity(limit + 1);
    for candidate in indexed {
        let Some(mut score) = score_candidate(candidate, &needle_lower, needle_is_ascii) else {
            continue;
        };
        if candidate.has_hidden_segment && !explicit_hidden {
            score -= 450;
        }
        let entry = RankedRef {
            score,
            non_empty_query,
            candidate,
        };
        if heap.len() < limit {
            heap.push(entry);
        } else if heap.peek().is_some_and(|worst| entry < *worst) {
            heap.pop();
            heap.push(entry);
        }
    }

    heap.into_sorted_vec()
        .into_iter()
        .map(|r| ReferenceCompletion {
            path: r.candidate.path.clone(),
            display_path: r.candidate.display_path.clone(),
            kind: r.candidate.kind,
        })
        .collect()
}

fn score_candidate(
    candidate: &IndexedCandidate,
    needle_lower: &str,
    needle_is_ascii: bool,
) -> Option<i32> {
    let dir_bonus = if candidate.kind == FileKind::Directory {
        25
    } else {
        0
    };
    if needle_lower.is_empty() {
        return Some(dir_bonus);
    }
    let path = candidate.display_path.as_str();
    if needle_is_ascii && path.is_ascii() {
        let name = path.rsplit('/').next().unwrap_or(path);
        if name.eq_ignore_ascii_case(needle_lower) {
            return Some(1000 + dir_bonus);
        }
        if starts_with_ascii_nocase(name.as_bytes(), needle_lower.as_bytes()) {
            return Some(900 + dir_bonus);
        }
        if contains_ascii_nocase(name.as_bytes(), needle_lower.as_bytes()) {
            return Some(700 + dir_bonus);
        }
        if contains_ascii_nocase(path.as_bytes(), needle_lower.as_bytes()) {
            return Some(500 + dir_bonus);
        }
        return subsequence_score_ascii_nocase(path.as_bytes(), needle_lower.as_bytes())
            .map(|sub| 300 + sub + dir_bonus);
    }

    let path_lower = path.to_lowercase();
    let name_lower = path_lower.rsplit('/').next().unwrap_or(path_lower.as_str());
    if name_lower == needle_lower {
        return Some(1000 + dir_bonus);
    }
    if name_lower.starts_with(needle_lower) {
        return Some(900 + dir_bonus);
    }
    if name_lower.contains(needle_lower) {
        return Some(700 + dir_bonus);
    }
    if path_lower.contains(needle_lower) {
        return Some(500 + dir_bonus);
    }
    subsequence_score_utf8(&path_lower, needle_lower).map(|sub| 300 + sub + dir_bonus)
}

fn starts_with_ascii_nocase(haystack: &[u8], needle_lower: &[u8]) -> bool {
    haystack.len() >= needle_lower.len()
        && haystack[..needle_lower.len()]
            .iter()
            .zip(needle_lower)
            .all(|(h, n)| h.to_ascii_lowercase() == *n)
}

fn contains_ascii_nocase(haystack: &[u8], needle_lower: &[u8]) -> bool {
    haystack
        .windows(needle_lower.len())
        .any(|w| w.iter().zip(needle_lower).all(|(h, n)| h.to_ascii_lowercase() == *n))
}

fn subsequence_score_ascii_nocase(target: &[u8], needle_lower: &[u8]) -> Option<i32> {
    let mut pos = 0usize;
    let mut gap = 0i32;
    for &nb in needle_lower {
        let rel = target[pos..]
            .iter()
            .position(|b| b.to_ascii_lowercase() == nb)?;
        gap += rel as i32;
        pos += rel + 1;
    }
    Some((100 - gap).max(0))
}

fn subsequence_score_utf8(target_lower: &str, needle_lower: &str) -> Option<i32> {
    let mut remainder = target_lower;
    let mut gap = 0i32;
    for ch in needle_lower.chars() {
        let byte_idx = remainder.find(ch)?;
        gap += remainder[..byte_idx].chars().count() as i32;
        remainder = &remainder[byte_idx + ch.len_utf8()..];
    }
    Some((100 - gap).max(0))
}
