//! Workspace directory tree paging, bounded full-text streaming search, and
//! authority-gated `@file` / `@dir` fuzzy completion.

use super::ignore_rules::{DEFAULT_EXCLUDED_DIRS, IgnoreStack, VCS_METADATA_DIRS};
use crate::wire::PathSearch;
use crate::{
    MAXIMUM_CACHED_REFERENCE_ROOTS, MAXIMUM_REFERENCE_COMPLETIONS, MAXIMUM_SEARCH_MATCHES,
    MAXIMUM_SEARCH_PREVIEW_BYTES, MAXIMUM_SEARCH_SCAN_BYTES, MAXIMUM_SEARCH_SCAN_FILES,
    REFERENCE_CACHE_TTL, ReferenceCompletion, ReferenceCompletionPage, SearchMatch, SearchOptions,
    SearchPage, TreeEntry, TreeOptions, TreePage,
};
use rsi_execution::ExecutionLocation;
use rsi_files_protocol::{
    DirectoryEntry, FileKind, Files, FilesBinding, FilesError, MAXIMUM_DIRECTORY_PAGE_ENTRIES,
    MAXIMUM_FILE_PAGE_BYTES, RelativePath, Result,
};
use std::{
    borrow::Cow,
    cmp::Ordering,
    collections::{BinaryHeap, VecDeque},
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

const MAX_VISITED_ENTRIES: usize = 50_000;
const MAX_INDEXED_CANDIDATES: usize = 20_000;

#[derive(Debug)]
struct IndexedCandidate {
    path: RelativePath,
    kind: FileKind,
}

#[derive(Debug)]
struct CachedSnapshot {
    built_at: Instant,
    entries: Box<[IndexedCandidate]>,
    incomplete: bool,
}

#[derive(Debug)]
pub(crate) struct ReferenceIndex {
    location: ExecutionLocation,
    provider_generation: u64,
    canonical_root: Box<str>,
    search: Option<PathSearch>,
    snapshot: OnceCell<CachedSnapshot>,
}

impl ReferenceIndex {
    fn expired(&self, now: Instant) -> bool {
        self.snapshot
            .get()
            .is_some_and(|s| now.duration_since(s.built_at) >= REFERENCE_CACHE_TTL)
    }
}

#[derive(Debug, Default)]
pub(crate) struct ReferenceIndexCache {
    entries: Mutex<Vec<Arc<ReferenceIndex>>>,
}

impl ReferenceIndexCache {
    pub(crate) fn for_root(
        &self,
        location: &ExecutionLocation,
        provider_generation: u64,
        canonical_root: &str,
        search: Option<&PathSearch>,
    ) -> Arc<ReferenceIndex> {
        // Drop potentially large directory listings after unlocking.
        let mut retired = Vec::new();
        rsi_counters::observe!(Locking);
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        if let Some(index) = entries.iter().rev().find(|index| {
            index.provider_generation == provider_generation
                && &index.location == location
                && index.canonical_root.as_ref() == canonical_root
                && index.search.as_ref() == search
        }) && !index.expired(now)
        {
            return index.clone();
        }
        retired.extend(entries.extract_if(.., |index| index.expired(now)));
        if entries.len() == MAXIMUM_CACHED_REFERENCE_ROOTS {
            let oldest_idle = entries
                .iter()
                .position(|entry| Arc::strong_count(entry) == 1);
            retired.push(entries.remove(oldest_idle.unwrap_or(0)));
        }
        let index = Arc::new(ReferenceIndex {
            location: location.clone(),
            provider_generation,
            canonical_root: canonical_root.into(),
            search: search.cloned(),
            snapshot: OnceCell::new(),
        });
        entries.push(index.clone());
        index
    }

    pub fn clear(&self) {
        rsi_counters::observe!(Locking);
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

struct TokenReleaseGuard<'a> {
    files: &'a dyn Files,
    binding: &'a FilesBinding,
    token: rsi_files_protocol::FileToken,
}

impl Drop for TokenReleaseGuard<'_> {
    fn drop(&mut self) {
        let _ = self.files.release(self.binding, &self.token);
    }
}

async fn list_confined_directory(
    files: &dyn Files,
    binding: &FilesBinding,
    path: &RelativePath,
    cancellation: &CancellationToken,
) -> Result<Vec<DirectoryEntry>> {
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
        binding,
        token: opened.token,
    };
    let mut entries = Vec::new();
    while (entries.len() as u64) < opened.length {
        if cancellation.is_cancelled() {
            return Err(FilesError::Cancelled);
        }
        let page = files
            .list(
                binding.clone(),
                guard.token,
                entries.len(),
                MAXIMUM_DIRECTORY_PAGE_ENTRIES,
                cancellation.clone(),
            )
            .await?;
        if entries.is_empty() {
            entries = page.entries;
            entries.reserve_exact(page.total - entries.len());
        } else {
            entries.extend(page.entries);
        }
    }
    Ok(entries)
}

struct Visibility<'a> {
    exclusions: Option<&'a [String]>,
    include_hidden: bool,
    respect_gitignore: bool,
}

impl Visibility<'_> {
    const REFERENCES: Self = Self {
        exclusions: None,
        include_hidden: true,
        respect_gitignore: true,
    };

    fn visible(
        &self,
        name: &str,
        path: &RelativePath,
        kind: FileKind,
        rules: &IgnoreStack,
    ) -> bool {
        if VCS_METADATA_DIRS.contains(&name) || (!self.include_hidden && name.starts_with('.')) {
            return false;
        }
        let directory = kind == FileKind::Directory;
        if let Some(paths) = self.exclusions {
            if paths
                .iter()
                .any(|item| item == name || item.as_bytes() == path.as_bytes())
            {
                return false;
            }
        } else if self.respect_gitignore && directory && DEFAULT_EXCLUDED_DIRS.contains(&name) {
            return false;
        }
        !self.respect_gitignore || !rules.ignores_path(path, directory)
    }

    async fn ancestors(
        &self,
        files: &dyn Files,
        binding: &FilesBinding,
        dir: &RelativePath,
        cancellation: &CancellationToken,
    ) -> Result<IgnoreStack> {
        let mut rules = IgnoreStack::default();
        if self.respect_gitignore && !dir.as_bytes().is_empty() {
            let mut ancestor = RelativePath::default();
            let mut parts = dir.as_bytes().split(|&b| b == b'/').peekable();
            while let Some(part) = parts.next() {
                rules = rules
                    .extend(files, binding, &ancestor, None, cancellation)
                    .await;
                if parts.peek().is_some() {
                    ancestor = ancestor.join(part)?;
                }
            }
        }
        Ok(rules)
    }

    async fn directory(
        &self,
        files: &dyn Files,
        binding: &FilesBinding,
        path: &RelativePath,
        inherited: IgnoreStack,
        cancellation: &CancellationToken,
    ) -> Result<(Vec<DirectoryEntry>, IgnoreStack)> {
        let children = list_confined_directory(files, binding, path, cancellation).await?;
        let rules = if self.respect_gitignore {
            inherited
                .extend(files, binding, path, Some(&children), cancellation)
                .await
        } else {
            inherited
        };
        Ok((children, rules))
    }
}

pub(crate) async fn execute_tree(
    files: &dyn Files,
    binding: FilesBinding,
    options: &TreeOptions,
    cancellation: CancellationToken,
) -> Result<TreePage> {
    let visibility = Visibility {
        exclusions: None,
        include_hidden: options.include_hidden,
        respect_gitignore: options.respect_gitignore,
    };
    let inherited = visibility
        .ancestors(files, &binding, &options.path, &cancellation)
        .await?;
    let (children, rules) = visibility
        .directory(files, &binding, &options.path, inherited, &cancellation)
        .await?;
    let mut entries = Vec::with_capacity(options.maximum.min(children.len()));
    let mut total = 0;
    for child in children {
        let Some(kind) = child.kind else { continue };
        if visibility.visible(&child.name, &child.path, kind, &rules) {
            if total >= options.offset
                && rsi_counters::observe!(Budgets, entries.len() < options.maximum)
            {
                entries.push(TreeEntry {
                    name: child.name,
                    path: child.path,
                    kind,
                });
            }
            total += 1;
        }
    }
    if options.offset > total {
        return Err(FilesError::Invalid);
    }
    Ok(TreePage {
        offset: options.offset,
        total,
        truncated: false,
        entries,
    })
}

enum Scan<'a> {
    Search(SearchPattern, &'a mut SearchPage),
    Index(&'a mut Vec<IndexedCandidate>),
}

async fn walk_workspace(
    files: &dyn Files,
    binding: &FilesBinding,
    root: RelativePath,
    visibility: Visibility<'_>,
    mut scan: Scan<'_>,
    cancellation: &CancellationToken,
) -> Result<bool> {
    let initial = visibility
        .ancestors(files, binding, &root, cancellation)
        .await?;
    let root_len = root.as_bytes().len();
    let mut pending = VecDeque::from([(root, initial)]);
    let mut visited = 0;
    let mut incomplete = false;
    while let Some((dir, inherited)) = pending.pop_front() {
        if cancellation.is_cancelled() {
            return Err(FilesError::Cancelled);
        }
        let (children, rules) = match visibility
            .directory(files, binding, &dir, inherited, cancellation)
            .await
        {
            Ok(pair) => pair,
            Err(err) if dir.as_bytes().len() == root_len || err == FilesError::Cancelled => {
                return Err(err);
            }
            Err(_) => {
                incomplete = true;
                continue;
            }
        };
        for child in children {
            if cancellation.is_cancelled() {
                return Err(FilesError::Cancelled);
            }
            let Some(kind) = child.kind else { continue };
            visited += 1;
            rsi_counters::observe!(Budgets);
            if visited > MAX_VISITED_ENTRIES {
                return Ok(true);
            }
            if !visibility.visible(&child.name, &child.path, kind, &rules) {
                continue;
            }
            match &mut scan {
                Scan::Search(pattern, page) => {
                    if kind == FileKind::Directory {
                        pending.push_back((child.path, rules.clone()));
                        continue;
                    }
                    if rsi_counters::observe!(
                        Budgets,
                        page.scanned_files >= MAXIMUM_SEARCH_SCAN_FILES
                    ) || rsi_counters::observe!(
                        Budgets,
                        page.scanned_bytes >= MAXIMUM_SEARCH_SCAN_BYTES
                    ) || rsi_counters::observe!(
                        Budgets,
                        page.matches.len() >= MAXIMUM_SEARCH_MATCHES
                    ) {
                        return Ok(true);
                    }
                    page.scanned_files += 1;
                    if scan_single_file(
                        files,
                        binding,
                        &child.path,
                        &rsi_counters::observe!(
                            Encoding,
                            String::from_utf8_lossy(child.path.as_bytes())
                        ),
                        pattern,
                        page,
                        cancellation,
                    )
                    .await?
                    {
                        return Ok(true);
                    }
                }
                Scan::Index(entries) => {
                    if kind == FileKind::Directory {
                        pending.push_back((child.path.clone(), rules.clone()));
                    }
                    entries.push(IndexedCandidate {
                        path: child.path,
                        kind,
                    });
                    rsi_counters::observe!(Budgets);
                    if entries.len() >= MAX_INDEXED_CANDIDATES {
                        return Ok(true);
                    }
                }
            }
        }
    }
    Ok(incomplete)
}

pub(crate) async fn execute_search(
    files: &dyn Files,
    binding: FilesBinding,
    options: SearchOptions,
    cancellation: CancellationToken,
) -> Result<SearchPage> {
    let mut page = SearchPage {
        matches: Vec::new(),
        scanned_files: 0,
        scanned_bytes: 0,
        incomplete: false,
    };
    let pattern = SearchPattern::new(options.query, options.case_sensitive);
    page.incomplete = walk_workspace(
        files,
        &binding,
        options.path_prefix,
        Visibility {
            exclusions: None,
            include_hidden: options.include_hidden,
            respect_gitignore: options.respect_gitignore,
        },
        Scan::Search(pattern, &mut page),
        &cancellation,
    )
    .await?;
    Ok(page)
}

async fn scan_single_file(
    files: &dyn Files,
    binding: &FilesBinding,
    path: &RelativePath,
    display_path: &str,
    pattern: &mut SearchPattern,
    page: &mut SearchPage,
    cancellation: &CancellationToken,
) -> Result<bool> {
    let opened = match files
        .open(
            binding.clone(),
            path.clone(),
            FileKind::File,
            cancellation.clone(),
        )
        .await
    {
        Ok(opened) => opened,
        Err(FilesError::Cancelled) => return Err(FilesError::Cancelled),
        Err(_) => return Ok(false),
    };
    let guard = TokenReleaseGuard {
        files,
        binding,
        token: opened.token,
    };
    let before = page.matches.len();
    let mut lines = FileLines {
        pattern,
        path,
        display_path,
        matches: &mut page.matches,
        line: 1,
        skipped_columns: 0,
        matched: false,
        overflow: false,
    };
    let mut pending = Vec::new();
    let limit = opened
        .length
        .min(MAXIMUM_SEARCH_SCAN_BYTES - page.scanned_bytes);
    for offset in (0..limit).step_by(MAXIMUM_FILE_PAGE_BYTES) {
        if cancellation.is_cancelled() {
            return Err(FilesError::Cancelled);
        }
        let maximum = usize::try_from((limit - offset).min(MAXIMUM_FILE_PAGE_BYTES as u64))
            .expect("page length fits usize");
        let bytes = match files
            .read(
                binding.clone(),
                guard.token,
                offset,
                maximum,
                cancellation.clone(),
            )
            .await
        {
            Ok(part) => part.bytes,
            Err(FilesError::Cancelled) => return Err(FilesError::Cancelled),
            Err(_) => break,
        };
        page.scanned_bytes += bytes.len() as u64;
        let end = offset + bytes.len() as u64;
        if lines
            .page(&mut pending, &bytes, end == opened.length)
            .is_none()
        {
            break;
        }
        if end == opened.length {
            return Ok(lines.overflow);
        }
        if end == limit {
            lines.matches.truncate(before);
            return Ok(true);
        }
    }
    // A partial or binary file publishes none of its candidate matches.
    lines.matches.truncate(before);
    Ok(false)
}

struct FileLines<'a> {
    pattern: &'a mut SearchPattern,
    path: &'a RelativePath,
    display_path: &'a str,
    matches: &'a mut Vec<SearchMatch>,
    line: u64,
    skipped_columns: u64,
    matched: bool,
    overflow: bool,
}

impl FileLines<'_> {
    fn page(&mut self, pending: &mut Vec<u8>, mut bytes: &[u8], last: bool) -> Option<()> {
        if bytes.contains(&0) {
            return None;
        }
        if !pending.is_empty()
            && let Some(end) = bytes.iter().position(|&b| b == b'\n')
        {
            pending.extend_from_slice(&bytes[..end]);
            self.finish(rsi_counters::observe!(Encoding, std::str::from_utf8(pending)).ok()?);
            pending.clear();
            bytes = &bytes[end + 1..];
        }
        let end = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        rsi_counters::observe!(Encoding);
        let complete = std::str::from_utf8(&bytes[..end]).ok()?;
        for line in complete.split_terminator('\n') {
            self.finish(line);
        }
        pending.extend_from_slice(&bytes[end..]);
        if last {
            if !pending.is_empty() {
                self.finish(rsi_counters::observe!(Encoding, std::str::from_utf8(pending)).ok()?);
            }
        } else if rsi_counters::observe!(Budgets, pending.len() >= MAXIMUM_FILE_PAGE_BYTES) {
            let text = pending.utf8_chunks().next()?.valid();
            rsi_counters::observe!(Budgets);
            if pending.len() - text.len() > 3 {
                return None;
            }
            self.record(text, false);
            // A source scalar spans at most four bytes and folds to at least one
            // byte. Preserve every potential crossing hit plus its preview context.
            let keep = (self.pattern.needle.len() * 4).max(MAXIMUM_SEARCH_PREVIEW_BYTES)
                + MAXIMUM_SEARCH_PREVIEW_BYTES / 4;
            let cut = if self.matched || self.overflow {
                text.len()
            } else {
                let cut = text.floor_char_boundary(text.len().saturating_sub(keep));
                self.skipped_columns +=
                    rsi_counters::observe!(Counting, text[..cut].chars().count()) as u64;
                cut
            };
            pending.drain(..cut);
        }
        Some(())
    }

    fn finish(&mut self, line: &str) {
        self.record(line.strip_suffix('\r').unwrap_or(line), true);
        self.line += 1;
        self.skipped_columns = 0;
        self.matched = false;
    }

    fn record(&mut self, line: &str, complete: bool) {
        if self.overflow || self.matched {
            return;
        }
        let Some((byte, column)) = self.pattern.find(line) else {
            return;
        };
        if !complete
            && rsi_counters::observe!(Budgets, line.len() - byte <= MAXIMUM_SEARCH_PREVIEW_BYTES)
        {
            return;
        }
        if self.matches.len() == MAXIMUM_SEARCH_MATCHES {
            self.overflow = true;
            return;
        }
        self.matches.push(SearchMatch {
            path: self.path.clone(),
            display_path: self.display_path.to_owned(),
            line: self.line,
            column: self.skipped_columns + column,
            preview: build_preview(line, byte),
        });
        self.matched = true;
    }
}

struct SearchPattern {
    needle: String,
    case_sensitive: bool,
    scratch: String,
}

impl SearchPattern {
    fn new(query: String, case_sensitive: bool) -> Self {
        let needle = if case_sensitive {
            query
        } else {
            query.chars().flat_map(char::to_lowercase).collect()
        };
        Self {
            needle,
            case_sensitive,
            scratch: String::new(),
        }
    }

    fn find(&mut self, line: &str) -> Option<(usize, u64)> {
        if self.case_sensitive {
            let start = line.find(&self.needle)?;
            return Some((
                start,
                rsi_counters::observe!(Counting, line[..start].chars().count()) as u64 + 1,
            ));
        }
        if line
            .as_bytes()
            .get(..self.needle.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(self.needle.as_bytes()))
        {
            return Some((0, 1));
        }
        self.scratch.clear();
        if line.is_ascii() {
            // Short ASCII lines need no copy. For longer lines, substring search
            // avoids retrying long common prefixes at every byte.
            rsi_counters::observe!(Budgets);
            if line.len() <= 64 {
                let needle = self.needle.as_bytes();
                let start = line.as_bytes().windows(needle.len()).position(|part| {
                    part.iter()
                        .zip(needle)
                        .all(|(ch, n)| ch.to_ascii_lowercase() == *n)
                })?;
                return Some((start, start as u64 + 1));
            }
            self.scratch.push_str(line);
            self.scratch.make_ascii_lowercase();
            let start = self.scratch.find(&self.needle)?;
            return Some((start, start as u64 + 1));
        }
        self.scratch.reserve(line.len());
        for ch in line.chars() {
            self.scratch.extend(ch.to_lowercase());
        }
        let hit = self.scratch.find(&self.needle)?;
        // Reconstruct just the matching source position, starting at the nearer
        // end. Several lowercase scalars can share a single original column.
        let width = |ch: char| ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        let byte = if hit < self.scratch.len() / 2 {
            let mut end = 0;
            line.char_indices().find_map(|(byte, ch)| {
                end += width(ch);
                (end > hit).then_some(byte)
            })
        } else {
            let mut start = self.scratch.len();
            line.char_indices().rev().find_map(|(byte, ch)| {
                start -= width(ch);
                (start <= hit).then_some(byte)
            })
        }?;
        Some((
            byte,
            rsi_counters::observe!(Counting, line[..byte].chars().count()) as u64 + 1,
        ))
    }
}

fn build_preview(line: &str, match_byte_idx: usize) -> String {
    rsi_counters::observe!(Budgets);
    if line.len() <= MAXIMUM_SEARCH_PREVIEW_BYTES {
        return line.to_owned();
    }
    let start =
        line.ceil_char_boundary(match_byte_idx.saturating_sub(MAXIMUM_SEARCH_PREVIEW_BYTES / 4));
    let end = line.floor_char_boundary(start + MAXIMUM_SEARCH_PREVIEW_BYTES);
    line[start..end].to_owned()
}

pub(crate) async fn execute_complete_reference(
    index: impl FnOnce(Option<&PathSearch>) -> Arc<ReferenceIndex>,
    files: &dyn Files,
    binding: FilesBinding,
    raw_query: &str,
    search: Option<&PathSearch>,
    cancellation: CancellationToken,
) -> Result<ReferenceCompletionPage> {
    if search.is_none() && (raw_query.is_empty() || raw_query.contains(['/', '\\'])) {
        return reference_directory(files, &binding, raw_query, &cancellation).await;
    }
    let index = index(search);
    let snapshot = index
        .snapshot
        .get_or_try_init(|| scan_workspace_candidates(files, &binding, search, &cancellation))
        .await?;
    Ok(ReferenceCompletionPage {
        items: rank_candidates(&snapshot.entries, raw_query, MAXIMUM_REFERENCE_COMPLETIONS),
        incomplete: snapshot.incomplete,
    })
}

fn reference_child_directory(
    mut entries: Vec<DirectoryEntry>,
    name: &str,
    rules: &IgnoreStack,
) -> Option<RelativePath> {
    // Directory pages are ordered by native name bytes. Labels can coincide.
    let index = entries
        .binary_search_by(|entry| {
            let bytes = entry.path.as_bytes();
            bytes
                .rsplit(|&b| b == b'/')
                .next()
                .unwrap()
                .cmp(name.as_bytes())
        })
        .ok()?;
    let entry = entries.swap_remove(index);
    (entry.kind == Some(FileKind::Directory)
        && Visibility::REFERENCES.visible(name, &entry.path, FileKind::Directory, rules))
    .then_some(entry.path)
}

async fn reference_directory(
    files: &dyn Files,
    binding: &FilesBinding,
    query: &str,
    cancellation: &CancellationToken,
) -> Result<ReferenceCompletionPage> {
    let mut parts = query.split(['/', '\\']);
    let fragment = parts.next_back().unwrap_or_default();
    let mut dir = RelativePath::default();
    let (mut entries, mut rules) = Visibility::REFERENCES
        .directory(files, binding, &dir, IgnoreStack::default(), cancellation)
        .await?;
    for component in parts {
        if component == "." {
            continue;
        }
        let Some(next) = reference_child_directory(entries, component, &rules) else {
            return Ok(ReferenceCompletionPage {
                items: Vec::new(),
                incomplete: false,
            });
        };
        dir = next;
        (entries, rules) = match Visibility::REFERENCES
            .directory(files, binding, &dir, rules, cancellation)
            .await
        {
            Ok(directory) => directory,
            Err(FilesError::Cancelled) => return Err(FilesError::Cancelled),
            Err(_) => {
                return Ok(ReferenceCompletionPage {
                    items: Vec::new(),
                    incomplete: true,
                });
            }
        };
    }
    let candidates: Vec<_> = entries
        .into_iter()
        .filter_map(|entry| {
            let kind = entry.kind?;
            Visibility::REFERENCES
                .visible(&entry.name, &entry.path, kind, &rules)
                .then_some(IndexedCandidate {
                    path: entry.path,
                    kind,
                })
        })
        .collect();
    Ok(ReferenceCompletionPage {
        items: rank_candidates(&candidates, fragment, MAXIMUM_REFERENCE_COMPLETIONS),
        incomplete: false,
    })
}

async fn scan_workspace_candidates(
    files: &dyn Files,
    binding: &FilesBinding,
    search: Option<&PathSearch>,
    cancellation: &CancellationToken,
) -> Result<CachedSnapshot> {
    let mut entries = Vec::new();
    let incomplete = walk_workspace(
        files,
        binding,
        RelativePath::default(),
        search.map_or(Visibility::REFERENCES, |options| Visibility {
            include_hidden: options.include_hidden,
            respect_gitignore: options.respect_gitignore,
            exclusions: Some(&options.excluded_paths),
        }),
        Scan::Index(&mut entries),
        cancellation,
    )
    .await?;
    Ok(CachedSnapshot {
        built_at: Instant::now(),
        entries: entries.into_boxed_slice(),
        incomplete,
    })
}

struct RankedRef<'a> {
    score: i32,
    non_empty_query: bool,
    candidate: &'a IndexedCandidate,
    display_path: Cow<'a, str>,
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
                    self.display_path.len().cmp(&other.display_path.len())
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
    let explicit_hidden = query.starts_with('.');
    let needle_lower = query.to_lowercase();
    let mut ascii = String::new();
    let ascii_query = needle_lower.is_ascii();
    let non_empty_query = !needle_lower.is_empty();

    let mut heap: BinaryHeap<RankedRef<'_>> = BinaryHeap::with_capacity(limit);
    for candidate in indexed {
        rsi_counters::observe!(Encoding);
        let display_path = String::from_utf8_lossy(candidate.path.as_bytes());
        let Some(mut score) = score_candidate(
            &display_path,
            candidate.kind,
            &needle_lower,
            ascii_query,
            &mut ascii,
        ) else {
            continue;
        };
        if !explicit_hidden && (display_path.starts_with('.') || display_path.contains("/.")) {
            score -= 450;
        }
        let entry = RankedRef {
            score,
            non_empty_query,
            candidate,
            display_path,
        };
        rsi_counters::observe!(Budgets);
        if heap.len() < limit {
            heap.push(entry);
        } else if let Some(mut worst) = heap.peek_mut()
            && entry < *worst
        {
            *worst = entry;
        }
    }

    heap.into_sorted_vec()
        .into_iter()
        .map(|r| ReferenceCompletion {
            path: r.candidate.path.clone(),
            display_path: r.display_path.into_owned(),
            kind: r.candidate.kind,
        })
        .collect()
}

fn score_candidate(
    raw: &str,
    kind: FileKind,
    needle: &str,
    ascii_query: bool,
    ascii: &mut String,
) -> Option<i32> {
    let bonus = if kind == FileKind::Directory { 25 } else { 0 };
    if needle.is_empty() {
        return Some(bonus);
    }
    let unicode;
    let path = if raw.is_ascii() {
        if !ascii_query {
            return None;
        }
        ascii.clear();
        ascii.push_str(raw);
        ascii.make_ascii_lowercase();
        ascii.as_str()
    } else {
        unicode = raw.to_lowercase();
        unicode.as_str()
    };
    let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
    let score = match name.find(needle) {
        Some(0) if name.len() == needle.len() => 1000,
        Some(0) => 900,
        Some(_) => 700,
        None if parent.contains(needle) => 500,
        None if needle.len() == 1 => return None,
        None => 300 + subsequence_score(path, needle)?,
    };
    Some(score + bonus)
}

fn subsequence_score(mut target: &str, needle: &str) -> Option<i32> {
    let mut score = 100_usize;
    for ch in needle.chars() {
        let index = target.find(ch)?;
        score = score.saturating_sub(rsi_counters::observe!(
            Counting,
            target[..index].chars().count()
        ));
        target = &target[index + ch.len_utf8()..];
    }
    Some(i32::try_from(score).expect("score starts at 100 and only decreases"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_files::LocalFiles;
    use rsi_files_protocol::{FilesCaller, MAXIMUM_DIRECTORY_ENTRIES};
    use rsi_workspace_path::canonical_native_path;

    #[test]
    fn reference_ranking_retains_the_best_paths_and_counts_scalar_gaps() {
        assert_eq!(subsequence_score("a文🪶b", "ab"), Some(98));
        assert_eq!(
            subsequence_score(&format!("a{}b", "文".repeat(120)), "ab"),
            Some(0)
        );
        assert_eq!(subsequence_score("ab", "ba"), None);
        let entries = ["x/a_b", "aB/foo", "abc", "p/aB", ".x/aB", "zab", "ab", "aB"].map(|name| {
            IndexedCandidate {
                path: RelativePath::new(name.as_bytes()).unwrap(),
                kind: if name == "aB" {
                    FileKind::Directory
                } else {
                    FileKind::File
                },
            }
        });
        let paths = rank_candidates(&entries, "AB", 5);
        assert_eq!(
            paths
                .iter()
                .map(|entry| entry.display_path.as_str())
                .collect::<Vec<_>>(),
            ["aB", "ab", "p/aB", "abc", "zab"]
        );
    }

    #[test]
    fn lossy_labels_keep_the_exact_path_and_rank_by_display_length_then_bytes() {
        let entries = [
            b"\xff/ab".as_slice(),
            b"abc/ab",
            b"\xfe/ab",
            b"zy/ab",
            b"something/ab",
            b"a/.x/ab",
        ]
        .map(|bytes| IndexedCandidate {
            path: RelativePath::new(bytes).unwrap(),
            kind: FileKind::File,
        });
        let items = rank_candidates(&entries, "AB", 6);
        assert_eq!(
            items
                .iter()
                .map(|item| item.path.as_bytes())
                .collect::<Vec<_>>(),
            [
                b"zy/ab".as_slice(),
                b"abc/ab",
                b"\xfe/ab",
                b"\xff/ab",
                b"something/ab",
                b"a/.x/ab"
            ],
        );
        assert_eq!(items[2].display_path, "�/ab");
        assert_eq!(items[3].display_path, "�/ab");
        ReferenceCompletionPage {
            items,
            incomplete: false,
        }
        .validate()
        .unwrap();
    }

    #[tokio::test]
    async fn search_preserves_columns_and_the_source_after_unicode_expansion() {
        let workspace = tempfile::tempdir().unwrap();
        let files = LocalFiles::new().unwrap();
        let binding = FilesBinding::new(
            FilesCaller::default(),
            "unicode",
            "",
            canonical_native_path(workspace.path().canonicalize().unwrap()),
        )
        .unwrap();
        std::fs::write(workspace.path().join("source"), "🪶ΟΣ\nİ甲X\r\nİ\nMixed").unwrap();
        for (query, expected) in [
            ("ΟΣ", vec![(1, 2, "🪶ΟΣ")]),
            ("x", vec![(2, 3, "İ甲X"), (4, 3, "Mixed")]),
            ("\u{307}", vec![(2, 1, "İ甲X"), (3, 1, "İ")]),
        ] {
            let result = execute_search(
                &files,
                binding.clone(),
                SearchOptions {
                    query: query.into(),
                    path_prefix: RelativePath::default(),
                    case_sensitive: false,
                    include_hidden: false,
                    respect_gitignore: false,
                },
                CancellationToken::new(),
            )
            .await
            .unwrap();
            assert_eq!(
                result
                    .matches
                    .iter()
                    .map(|m| (m.line, m.column, m.preview.as_str()))
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[test]
    fn folded_offsets_match_the_original_column_from_either_side() {
        let mut pattern = SearchPattern::new("X".into(), false);
        for (line, expected) in [
            ("İ\u{212a}Xlong", (5, 3)),
            ("longİ\u{212a}X", (9, 7)),
            ("中x", (3, 2)),
        ] {
            assert_eq!(pattern.find(line), Some(expected));
        }
        assert_eq!(SearchPattern::new("X".into(), true).find("中x"), None);
        let repeated = "n".repeat(512);
        assert_eq!(
            SearchPattern::new("n".repeat(240) + "a", false).find(&(repeated + "A")),
            Some((272, 273))
        );
    }

    #[tokio::test]
    async fn search_finds_a_split_match_past_the_first_four_pages_of_a_line() {
        let workspace = tempfile::tempdir().unwrap();
        let files = LocalFiles::new().unwrap();
        let binding = FilesBinding::new(
            FilesCaller::default(),
            "long",
            "",
            canonical_native_path(workspace.path().canonicalize().unwrap()),
        )
        .unwrap();
        let mut source = "a".repeat(5 * MAXIMUM_FILE_PAGE_BYTES - 1);
        source.push_str("汉İx汉İx\r\n汉İX");
        std::fs::write(workspace.path().join("source"), &source).unwrap();
        let result = execute_search(
            &files,
            binding,
            SearchOptions {
                query: "汉İx".into(),
                path_prefix: RelativePath::default(),
                case_sensitive: false,
                include_hidden: false,
                respect_gitignore: false,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(!result.incomplete);
        assert_eq!(result.scanned_bytes, source.len() as u64);
        assert_eq!(result.matches.len(), 2);
        let first = &result.matches[0];
        assert_eq!(
            (first.line, first.column),
            (1, 5 * MAXIMUM_FILE_PAGE_BYTES as u64)
        );
        assert!(first.preview.ends_with("汉İx汉İx"));
        assert_eq!((result.matches[1].line, result.matches[1].column), (2, 1));
    }

    #[tokio::test]
    async fn partial_and_invalid_files_drop_only_their_own_search_candidates() {
        let workspace = tempfile::tempdir().unwrap();
        let files = LocalFiles::new().unwrap();
        let binding = FilesBinding::new(
            FilesCaller::default(),
            "classification",
            "",
            canonical_native_path(workspace.path().canonicalize().unwrap()),
        )
        .unwrap();
        let path = RelativePath::new(b"source").unwrap();
        let mut pattern = SearchPattern::new("hit".into(), true);
        let mut page = SearchPage {
            matches: Vec::new(),
            scanned_files: 0,
            scanned_bytes: 0,
            incomplete: false,
        };
        let cancel = CancellationToken::new();
        let file = workspace.path().join("source");
        std::fs::write(&file, "earlier hit").unwrap();
        assert!(
            !scan_single_file(
                &files,
                &binding,
                &path,
                "source",
                &mut pattern,
                &mut page,
                &cancel
            )
            .await
            .unwrap()
        );
        let mut bytes = "hit\n".repeat(MAXIMUM_SEARCH_MATCHES + 1).into_bytes();
        bytes.resize(MAXIMUM_FILE_PAGE_BYTES - 1, b'a');
        bytes.extend_from_slice("汉".as_bytes());
        std::fs::write(&file, &bytes).unwrap();
        page.scanned_bytes = MAXIMUM_SEARCH_SCAN_BYTES - MAXIMUM_FILE_PAGE_BYTES as u64;
        assert!(
            scan_single_file(
                &files,
                &binding,
                &path,
                "source",
                &mut pattern,
                &mut page,
                &cancel
            )
            .await
            .unwrap()
        );
        assert_eq!(page.scanned_bytes, MAXIMUM_SEARCH_SCAN_BYTES);
        assert_eq!(page.matches.len(), 1);
        for last in [0, 0xff, 0xe2] {
            bytes.truncate(MAXIMUM_FILE_PAGE_BYTES + 2);
            bytes.push(last);
            std::fs::write(&file, &bytes).unwrap();
            page.scanned_bytes = 0;
            assert!(
                !scan_single_file(
                    &files,
                    &binding,
                    &path,
                    "source",
                    &mut pattern,
                    &mut page,
                    &cancel
                )
                .await
                .unwrap()
            );
            assert_eq!(page.matches.len(), 1);
            assert_eq!(page.matches[0].preview, "earlier hit");
        }
    }

    #[test]
    fn crossing_hits_keep_the_whole_preview_and_choose_the_first_match_per_line() {
        let path = RelativePath::new(b"x").unwrap();
        let mut pattern = SearchPattern::new("汉I".into(), false);
        for before_boundary in [0, 1, 2, 3, 4, 5, 64, 255, 256, 257, 320, 321, 512] {
            let prefix = "b".repeat(MAXIMUM_FILE_PAGE_BYTES - before_boundary);
            let text = format!("{prefix}汉i{}汉i\r\n\n汉I", "c".repeat(640));
            let mut matches = Vec::new();
            let mut lines = FileLines {
                pattern: &mut pattern,
                path: &path,
                display_path: "x",
                matches: &mut matches,
                line: 1,
                skipped_columns: 0,
                matched: false,
                overflow: false,
            };
            let mut pending = Vec::new();
            let (first, second) = text.as_bytes().split_at(MAXIMUM_FILE_PAGE_BYTES);
            lines.page(&mut pending, first, false).unwrap();
            lines.page(&mut pending, second, true).unwrap();
            assert_eq!(matches.len(), 2);
            assert_eq!(matches[0].column, prefix.len() as u64 + 1);
            assert_eq!(matches[0].preview, build_preview(&text, prefix.len()));
            assert_eq!((matches[1].line, matches[1].column), (3, 1));
        }
    }

    #[tokio::test]
    async fn tree_pages_count_visible_entries_after_inherited_and_local_exclusions() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        let dir = root.join("src");
        std::fs::create_dir_all(root.join(".git/info")).unwrap();
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(root.join(".git/info/exclude"), "*.tmp\n*.old").unwrap();
        std::fs::write(root.join(".gitignore"), "!src/open.tmp\n*.txt").unwrap();
        std::fs::write(root.join(".ignore"), "!src/*.txt").unwrap();
        std::fs::write(dir.join(".ignore"), "001.txt").unwrap();
        for name in ["open.tmp", "skip.old", "skip.tmp", ".hidden"] {
            std::fs::write(dir.join(name), "hit").unwrap();
        }
        for i in 0..300 {
            std::fs::write(dir.join(format!("{i:03}.txt")), "hit").unwrap();
        }
        let files = LocalFiles::new().unwrap();
        let binding = FilesBinding::new(
            FilesCaller::default(),
            "visibility",
            "",
            canonical_native_path(root.canonicalize().unwrap()),
        )
        .unwrap();
        let cancel = CancellationToken::new();
        let page = execute_tree(
            &files,
            binding.clone(),
            &TreeOptions {
                path: RelativePath::new(b"src").unwrap(),
                offset: 298,
                maximum: 2,
                include_hidden: false,
                respect_gitignore: true,
            },
            cancel.clone(),
        )
        .await
        .unwrap();
        assert_eq!(page.total, 300);
        assert_eq!(
            page.entries
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            ["299.txt", "open.tmp"]
        );
        let CachedSnapshot {
            entries,
            incomplete: partial,
            ..
        } = scan_workspace_candidates(&files, &binding, None, &cancel)
            .await
            .unwrap();
        assert!(!partial);
        let visible = entries
            .iter()
            .filter(|e| {
                e.kind == FileKind::File
                    && !e
                        .path
                        .as_bytes()
                        .split(|b| *b == b'/')
                        .any(|part| part.starts_with(b"."))
            })
            .collect::<Vec<_>>();
        assert_eq!(visible.len(), page.total);
        assert_eq!(visible.last().unwrap().path.as_bytes(), b"src/open.tmp");
        assert!(!entries.iter().any(|e| e.path.as_bytes() == b"src/001.txt"));
        files.close().await;
    }

    #[test]
    fn reference_indexes_isolate_authorities_and_expire_from_completion() {
        let cache = ReferenceIndexCache::default();
        let local = ExecutionLocation::Local;
        let ssh = ExecutionLocation::Ssh {
            target: rsi_agent_session_protocol::ExecutionTargetId::parse(
                "11111111111111111111111111111111",
            )
            .unwrap(),
        };
        let root = || cache.for_root(&local, 1, "repo", None);
        let current = root();
        for other in [
            cache.for_root(&local, 2, "repo", None),
            cache.for_root(&local, 1, "other", None),
            cache.for_root(&ssh, 1, "repo", None),
        ] {
            assert!(!Arc::ptr_eq(&current, &other));
        }
        for generation in 3..=MAXIMUM_CACHED_REFERENCE_ROOTS as u64 + 3 {
            cache.for_root(&local, generation, "other", None);
        }
        assert_eq!(
            cache.entries.lock().unwrap().len(),
            MAXIMUM_CACHED_REFERENCE_ROOTS
        );
        assert!(Arc::ptr_eq(&current, &root()));
        current
            .snapshot
            .set(CachedSnapshot {
                built_at: Instant::now().checked_sub(REFERENCE_CACHE_TTL).unwrap(),
                entries: Box::default(),
                incomplete: false,
            })
            .unwrap();
        assert!(!Arc::ptr_eq(&current, &root()));
    }

    #[tokio::test]
    async fn filtered_search_prunes_before_ranking_and_reuses_only_identical_visibility() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        for dir in [
            ".private",
            "allowed",
            "copy/allowed",
            "copy/cache",
            "ignored",
            "build",
            ".git",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("notes.md"), "").unwrap();
        }
        std::fs::write(root.join(".gitignore"), "ignored/\n").unwrap();
        let files = LocalFiles::new().unwrap();
        let cache = ReferenceIndexCache::default();
        let cwd = canonical_native_path(root.canonicalize().unwrap());
        let binding = FilesBinding::new(FilesCaller::default(), "local", "", cwd).unwrap();
        let find = async |query: &str, search: Option<&PathSearch>| {
            let page = execute_complete_reference(
                |filters| cache.for_root(&ExecutionLocation::Local, 1, "ws", filters),
                &files,
                binding.clone(),
                query,
                search,
                CancellationToken::new(),
            )
            .await
            .unwrap();
            assert!(!page.incomplete);
            let mut paths = page
                .items
                .into_iter()
                .map(|item| item.display_path)
                .collect::<Vec<_>>();
            paths.sort();
            paths
        };
        let mut options = PathSearch {
            include_hidden: false,
            respect_gitignore: true,
            excluded_paths: vec!["cache".into(), "copy/allowed".into()],
        };
        assert_eq!(
            find("notes", Some(&options)).await,
            ["allowed/notes.md", "build/notes.md"]
        );
        assert_eq!(
            find("owed/notes", Some(&options)).await,
            ["allowed/notes.md"]
        );
        options.include_hidden = true;
        options.respect_gitignore = false;
        assert_eq!(
            find("notes", Some(&options)).await,
            [
                ".private/notes.md",
                "allowed/notes.md",
                "build/notes.md",
                "ignored/notes.md"
            ]
        );
        options.excluded_paths.clear();
        assert_eq!(find("notes", Some(&options)).await.len(), 6);
        assert_eq!(
            find("notes", None).await,
            [
                ".private/notes.md",
                "allowed/notes.md",
                "copy/allowed/notes.md",
                "copy/cache/notes.md"
            ]
        );
        assert_eq!(cache.entries.lock().unwrap().len(), 4);
        files.close().await;
    }

    #[tokio::test]
    async fn reference_directory_navigation_stays_live_and_respects_hidden_or_excluded_ancestors() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        for dir in ["my docs/deeper", "other", "ignored", "node_modules", ".git"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("deep.md"), "").unwrap();
        }
        std::fs::write(root.join(".gitignore"), "ignored/\n").unwrap();
        std::fs::write(root.join("my docs/.ignore"), "*.tmp").unwrap();
        std::fs::write(root.join("my docs/main.md"), "").unwrap();
        std::fs::write(root.join("my docs/hide.tmp"), "").unwrap();
        let files = LocalFiles::new().unwrap();
        let cache = ReferenceIndexCache::default();
        let canonical = canonical_native_path(root.canonicalize().unwrap());
        let path = canonical.to_string_lossy().into_owned();
        let binding = FilesBinding::new(FilesCaller::default(), "local", "", canonical).unwrap();
        let list = async |query: &str| {
            let result = execute_complete_reference(
                |search| cache.for_root(&ExecutionLocation::Local, 1, &path, search),
                &files,
                binding.clone(),
                query,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
            assert!(!result.incomplete);
            result
                .items
                .into_iter()
                .map(|item| item.display_path)
                .collect::<Vec<_>>()
        };
        assert!(list("").await.iter().all(|p| !p.contains('/')));
        assert_eq!(list("my docs/main").await, ["my docs/main.md"]);
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let raw = root
                .join("other")
                .join(std::ffi::OsStr::from_bytes(b"\x80"));
            std::fs::create_dir(&raw).unwrap();
            std::fs::write(raw.join("other.md"), "").unwrap();
            assert!(list("other/�/").await.is_empty());
            let literal = root.join("other/�");
            std::fs::create_dir(&literal).unwrap();
            std::fs::write(literal.join("right.md"), "").unwrap();
            assert_eq!(list("other/�/").await, ["other/�/right.md"]);
        }
        assert_eq!(
            list("./my docs/").await,
            ["my docs/deeper", "my docs/main.md", "my docs/.ignore"]
        );
        assert_eq!(list(r"my docs\deeper\").await, ["my docs/deeper/deep.md"]);
        for query in [
            "../",
            "/",
            "my docs/../",
            "missing/",
            "ignored/",
            "node_modules/",
            ".git/",
            "my docs/main.md/",
        ] {
            assert!(list(query).await.is_empty(), "{query}");
        }
        assert!(cache.entries.lock().unwrap().is_empty());
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let error = execute_complete_reference(
            |search| cache.for_root(&ExecutionLocation::Local, 1, &path, search),
            &files,
            binding.clone(),
            "deep.md",
            None,
            cancelled,
        )
        .await
        .unwrap_err();
        assert_eq!(error, FilesError::Cancelled);
        let queries = (0..2 * rsi_files_protocol::MAXIMUM_FILE_JOBS)
            .map(|i| list(if i % 2 == 0 { "deep.md" } else { "main.md" }));
        for (i, hits) in futures_util::future::join_all(queries)
            .await
            .into_iter()
            .enumerate()
        {
            if i % 2 == 0 {
                assert_eq!(hits, ["other/deep.md", "my docs/deeper/deep.md"]);
            } else {
                assert_eq!(hits, ["my docs/main.md"]);
            }
        }
        assert_eq!(cache.entries.lock().unwrap().len(), 1);
        std::fs::write(root.join("my docs/new.md"), "").unwrap();
        assert_eq!(list("my docs/new").await, ["my docs/new.md"]);
        files.close().await;
    }

    #[tokio::test]
    async fn nested_search_keeps_breadth_first_order_and_local_ignore_precedence() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        let prefix = root.join("src");
        std::fs::create_dir(&prefix).unwrap();
        std::fs::write(root.join(".gitignore"), "*.log\n").unwrap();
        std::fs::write(prefix.join(".gitignore"), "!keep.log\n").unwrap();
        std::fs::write(prefix.join("keep.log"), "needle\n").unwrap();
        std::fs::write(prefix.join("skip.log"), "needle\n").unwrap();
        let mut deep = prefix.join("a");
        for _ in 0..16 {
            std::fs::create_dir(&deep).unwrap();
            deep = deep.join("d");
        }
        std::fs::create_dir(&deep).unwrap();
        std::fs::write(deep.join("last.txt"), "needle\n").unwrap();
        std::fs::create_dir(prefix.join("b")).unwrap();
        std::fs::write(prefix.join("b/early.txt"), "needle\n").unwrap();
        let files = LocalFiles::new().unwrap();
        let binding = FilesBinding::new(
            FilesCaller::default(),
            "walk",
            "rev-1",
            canonical_native_path(root.canonicalize().unwrap()),
        )
        .unwrap();
        let cancel = CancellationToken::new();
        let search = execute_search(
            &files,
            binding.clone(),
            SearchOptions {
                query: "needle".into(),
                path_prefix: RelativePath::new(b"src").unwrap(),
                case_sensitive: true,
                include_hidden: false,
                respect_gitignore: true,
            },
            cancel.clone(),
        )
        .await
        .unwrap();
        let expected_last = format!("src/a/{}last.txt", "d/".repeat(16));
        let paths: Vec<_> = search
            .matches
            .iter()
            .map(|item| item.display_path.as_str())
            .collect();
        assert_eq!(paths, ["src/keep.log", "src/b/early.txt", &expected_last]);
        assert!(!search.incomplete);
        let CachedSnapshot {
            entries: candidates,
            incomplete,
            ..
        } = scan_workspace_candidates(&files, &binding, None, &cancel)
            .await
            .unwrap();
        assert!(!incomplete);
        assert!(
            candidates
                .iter()
                .any(|item| item.path.as_bytes() == expected_last.as_bytes())
        );
        assert!(
            candidates
                .iter()
                .any(|item| item.path.as_bytes() == b"src/keep.log")
        );
        assert!(
            !candidates
                .iter()
                .any(|item| item.path.as_bytes() == b"src/skip.log")
        );
        files.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::too_many_lines)]
    async fn search_and_completion_distinguish_overlimit_root_descendants_and_multipage_binary_files()
     {
        let files = LocalFiles::new().unwrap();
        let cancel = CancellationToken::new();

        // 1. Over-limit root (> 4,096 entries) fails with `FilesError::Capacity` instead of returning empty success.
        let over_root = tempfile::tempdir().unwrap();
        for idx in 0..=MAXIMUM_DIRECTORY_ENTRIES {
            std::fs::write(over_root.path().join(format!("f-{idx:04}.txt")), b"needle").unwrap();
        }
        let root_canonical =
            canonical_native_path(std::fs::canonicalize(over_root.path()).unwrap());
        let over_binding = FilesBinding::new(
            FilesCaller::default(),
            "sess-over",
            "rev-1",
            root_canonical.clone(),
        )
        .unwrap();
        let root_search_err = execute_search(
            &files,
            over_binding.clone(),
            SearchOptions {
                query: "needle".into(),
                path_prefix: RelativePath::default(),
                case_sensitive: true,
                include_hidden: false,
                respect_gitignore: true,
            },
            cancel.clone(),
        )
        .await
        .unwrap_err();
        assert_eq!(root_search_err, FilesError::Capacity);

        let cache = ReferenceIndexCache::default();
        let root_complete_err = execute_complete_reference(
            |search| {
                cache.for_root(
                    &ExecutionLocation::Local,
                    1,
                    &root_canonical.to_string_lossy(),
                    search,
                )
            },
            &files,
            over_binding,
            "f-",
            None,
            cancel.clone(),
        )
        .await
        .unwrap_err();
        assert_eq!(root_complete_err, FilesError::Capacity);

        // 2. Valid root with:
        //    - over-limit descendant `big_sub/` (reports `incomplete: true` while preserving sibling results),
        //    - `mixed_nul.bin` with matching UTF-8 text on page 1 (64 KiB) and a NUL byte on page 2 (must withhold matches),
        //    - `mixed_invalid.bin` with matching UTF-8 text on page 1 (64 KiB) and invalid UTF-8 `0xff` on page 2 (must withhold matches),
        //    - `valid_two_page.txt` with matching UTF-8 text across two pages (must publish matches).
        let ws = tempfile::tempdir().unwrap();
        let big_sub = ws.path().join("big_sub");
        std::fs::create_dir(&big_sub).unwrap();
        for idx in 0..=MAXIMUM_DIRECTORY_ENTRIES {
            std::fs::write(big_sub.join(format!("s-{idx:04}.txt")), b"needle").unwrap();
        }

        let mut page1 = b"alpha needle line one\n".to_vec();
        page1.resize(MAXIMUM_FILE_PAGE_BYTES, b'x');
        page1[MAXIMUM_FILE_PAGE_BYTES - 1] = b'\n';

        let mut nul_tail = page1.clone();
        nul_tail.extend_from_slice(b"second page\0binary");
        std::fs::write(ws.path().join("mixed_nul.bin"), &nul_tail).unwrap();

        let mut bad_utf8_tail = page1.clone();
        bad_utf8_tail.extend_from_slice(&[b'b', b'a', b'd', 0xff, 0xfe]);
        std::fs::write(ws.path().join("mixed_invalid.bin"), &bad_utf8_tail).unwrap();

        let mut valid_two_page = page1;
        valid_two_page.extend_from_slice(b"omega needle line two\n");
        std::fs::write(ws.path().join("valid_two_page.txt"), &valid_two_page).unwrap();

        let ws_canonical = canonical_native_path(std::fs::canonicalize(ws.path()).unwrap());
        let ws_binding = FilesBinding::new(
            FilesCaller::default(),
            "sess-ws",
            "rev-1",
            ws_canonical.clone(),
        )
        .unwrap();

        let search_res = execute_search(
            &files,
            ws_binding.clone(),
            SearchOptions {
                query: "needle".into(),
                path_prefix: RelativePath::default(),
                case_sensitive: true,
                include_hidden: false,
                respect_gitignore: true,
            },
            cancel.clone(),
        )
        .await
        .unwrap();
        assert!(
            search_res.incomplete,
            "skipped over-limit descendant must mark search incomplete"
        );
        assert_eq!(search_res.matches.len(), 2);
        assert!(
            search_res
                .matches
                .iter()
                .all(|m| m.display_path == "valid_two_page.txt"),
            "binary/invalid-UTF8 second page must withhold page-1 matches: {:?}",
            search_res.matches
        );

        let complete_res = execute_complete_reference(
            |search| {
                cache.for_root(
                    &ExecutionLocation::Local,
                    1,
                    &ws_canonical.to_string_lossy(),
                    search,
                )
            },
            &files,
            ws_binding,
            "valid_two",
            None,
            cancel,
        )
        .await
        .unwrap();
        assert!(complete_res.incomplete);
        assert_eq!(complete_res.items[0].display_path, "valid_two_page.txt");

        files.close().await;
    }
}
