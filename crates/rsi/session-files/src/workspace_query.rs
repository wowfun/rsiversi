use rsi_files_protocol::{
    FileKind, FilesError, MAXIMUM_DIRECTORY_ENTRIES, MAXIMUM_FILE_PATH_BYTES, RelativePath, Result,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, time::Duration};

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
        rsi_counters::observe!(Verification);
        if self.maximum == 0
            || rsi_counters::observe!(Budgets, self.maximum > MAXIMUM_TREE_PAGE_ENTRIES)
            || rsi_counters::observe!(Budgets, self.offset > MAXIMUM_DIRECTORY_ENTRIES)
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
        rsi_counters::observe!(Verification);
        if self.offset != request.offset
            || rsi_counters::observe!(Budgets, self.total > MAXIMUM_DIRECTORY_ENTRIES)
            || self.offset > self.total
            || rsi_counters::observe!(Budgets, self.entries.len() > request.maximum)
            || self.offset.saturating_add(self.entries.len()) > self.total
            || (self.offset < self.total && self.entries.is_empty())
        {
            return Err(FilesError::Invalid);
        }
        let prefix = request.path.as_bytes();
        let mut previous: Option<&[u8]> = None;
        for entry in &self.entries {
            if entry.name.is_empty()
                || rsi_counters::observe!(Budgets, entry.name.len() > MAXIMUM_FILE_PATH_BYTES)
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
        rsi_counters::observe!(Verification);
        if self.query.is_empty()
            || rsi_counters::observe!(Budgets, self.query.len() > MAXIMUM_SEARCH_QUERY_BYTES)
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
        rsi_counters::observe!(Verification);
        let _ = request;
        if rsi_counters::observe!(Budgets, self.matches.len() > MAXIMUM_SEARCH_MATCHES)
            || rsi_counters::observe!(Budgets, self.scanned_files > MAXIMUM_SEARCH_SCAN_FILES)
            || rsi_counters::observe!(Budgets, self.scanned_bytes > MAXIMUM_SEARCH_SCAN_BYTES)
        {
            return Err(FilesError::Invalid);
        }
        for item in &self.matches {
            if item.path.as_bytes().is_empty()
                || item.display_path.is_empty()
                || rsi_counters::observe!(
                    Budgets,
                    item.display_path.len() > MAXIMUM_FILE_PATH_BYTES
                )
                || item.line == 0
                || item.column == 0
                || rsi_counters::observe!(
                    Budgets,
                    item.preview.len() > MAXIMUM_SEARCH_PREVIEW_BYTES
                )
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
        rsi_counters::observe!(Verification);
        rsi_counters::observe!(Budgets);
        if self.items.len() > MAXIMUM_REFERENCE_COMPLETIONS {
            return Err(FilesError::Invalid);
        }
        let mut seen = BTreeSet::new();
        for item in &self.items {
            if item.path.as_bytes().is_empty()
                || item.display_path.is_empty()
                || rsi_counters::observe!(
                    Budgets,
                    item.display_path.len() > MAXIMUM_FILE_PATH_BYTES
                )
                || !seen.insert(&item.path)
            {
                return Err(FilesError::Invalid);
            }
        }
        Ok(())
    }
}
