//! Confined `.gitignore`, `.ignore` and `.git/info/exclude` evaluation with
//! zero-allocation stack-bitset glob matching and shared immutable rule layers.

use rsi_files_protocol::{DirectoryEntry, FileKind, Files, FilesBinding, RelativePath};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const MAX_IGNORE_FILE_BYTES: usize = 128 * 1024;
const MAX_RULES_PER_FILE: usize = 2048;
const MAX_PATTERN_BYTES: usize = 512;
const BITSET_WORDS: usize = (MAX_PATTERN_BYTES + 2).div_ceil(64);

pub(crate) const VCS_METADATA_DIRS: &[&str] = &[".git", ".svn", ".hg", ".bzr", ".jj", ".sl"];

pub(crate) const DEFAULT_EXCLUDED_DIRS: &[&str] = &[
    "node_modules",
    "dist",
    "build",
    "out",
    "coverage",
    "target",
    ".next",
    ".nuxt",
    ".turbo",
    ".venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".gradle",
];

#[derive(Debug)]
enum GlobToken {
    Literal {
        bytes: [u8; 4],
        len: usize,
    },
    AnyNonSlash,
    CharClass {
        negated: bool,
        ranges: Vec<(u8, u8)>,
    },
    Star,
    GlobStar,
    GlobStarSlash,
}

#[derive(Debug)]
struct IgnoreRule {
    negated: bool,
    dir_only: bool,
    anchored: bool,
    tokens: Vec<GlobToken>,
}

#[derive(Debug)]
struct IgnoreLayer {
    base_rel: String,
    rules: Vec<IgnoreRule>,
}

/// Sibling directories share the layer list until one adds local rules.
/// Inherited compiled rules remain shared across the resulting lists.
#[derive(Clone, Debug, Default)]
pub(crate) struct IgnoreStack {
    layers: Arc<Vec<Arc<IgnoreLayer>>>,
}

impl IgnoreStack {
    /// An unlisted ancestor still contributes its rules to a nested request.
    pub async fn extend(
        mut self,
        files: &dyn Files,
        binding: &FilesBinding,
        dir: &RelativePath,
        listed: Option<&[DirectoryEntry]>,
        cancellation: &CancellationToken,
    ) -> Self {
        let root = dir.as_bytes().is_empty();
        for (name, kind, source) in [
            (".git", FileKind::Directory, ".git/info/exclude"),
            (".gitignore", FileKind::File, ".gitignore"),
            (".ignore", FileKind::File, ".ignore"),
        ] {
            if !root && kind == FileKind::Directory {
                continue;
            }
            if let Some(entries) = listed
                && !entries
                    .iter()
                    .any(|e| e.kind == Some(kind) && e.name.eq_ignore_ascii_case(name))
            {
                continue;
            }
            let path = if root {
                RelativePath::new(source.as_bytes())
            } else {
                dir.join(source.as_bytes())
            };
            if let Ok(path) = path
                && let Some(text) =
                    read_confined_ignore_file(files, binding, path, cancellation).await
            {
                self.push_layer(
                    &rsi_counters::observe!(Encoding, String::from_utf8_lossy(dir.as_bytes())),
                    &text,
                );
            }
        }
        self
    }

    fn push_layer(&mut self, base_rel: &str, text: &str) {
        let rules = parse_ignore_rules(text);
        if !rules.is_empty() {
            Arc::make_mut(&mut self.layers).push(Arc::new(IgnoreLayer {
                base_rel: base_rel.to_owned(),
                rules,
            }));
        }
    }

    #[cfg(test)]
    fn from_texts(entries: &[(&str, &str)]) -> Self {
        let mut stack = Self::default();
        for (base_rel, text) in entries {
            stack.push_layer(base_rel, text);
        }
        stack
    }

    pub fn ignores_path(&self, path: &RelativePath, is_dir: bool) -> bool {
        !self.layers.is_empty()
            && self.is_ignored(
                &rsi_counters::observe!(Encoding, String::from_utf8_lossy(path.as_bytes())),
                is_dir,
            )
    }

    fn is_ignored(&self, rel_path: &str, is_dir: bool) -> bool {
        for layer in self.layers.iter().rev() {
            let scoped = if layer.base_rel.is_empty() {
                rel_path
            } else if let Some(rest) = rel_path
                .strip_prefix(&layer.base_rel)
                .and_then(|s| s.strip_prefix('/'))
            {
                rest
            } else {
                continue;
            };
            for rule in layer.rules.iter().rev() {
                if rule.matches(scoped, is_dir) {
                    return !rule.negated;
                }
            }
        }
        false
    }
}

async fn read_confined_ignore_file(
    files: &dyn Files,
    binding: &FilesBinding,
    path: RelativePath,
    cancellation: &CancellationToken,
) -> Option<String> {
    let file = files
        .read_workspace_file(
            binding.clone(),
            path,
            MAX_IGNORE_FILE_BYTES,
            cancellation.clone(),
        )
        .await
        .ok()?;
    rsi_counters::observe!(Encoding);
    String::from_utf8(file.bytes).ok()
}

fn parse_ignore_rules(text: &str) -> Vec<IgnoreRule> {
    let mut out = Vec::new();
    for raw_line in text.lines() {
        rsi_counters::observe!(Budgets);
        if out.len() >= MAX_RULES_PER_FILE {
            break;
        }
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let trimmed = trim_unescaped_trailing_spaces(line);
        if trimmed.is_empty() {
            continue;
        }
        let (negated, rest) = if let Some(after_bang) = trimmed.strip_prefix('!') {
            (true, after_bang)
        } else if trimmed.starts_with(r"\!") || trimmed.starts_with(r"\#") {
            (false, &trimmed[1..])
        } else {
            (false, trimmed)
        };
        if rest.is_empty() {
            continue;
        }
        let (dir_only, rest) = match rest.strip_suffix('/') {
            Some(without_slash) => (true, without_slash),
            None => (false, rest),
        };
        if rest.is_empty() {
            continue;
        }
        let (leading_slash, rest) = match rest.strip_prefix('/') {
            Some(without_leading) => (true, without_leading),
            None => (false, rest),
        };
        if rest.is_empty() || rsi_counters::observe!(Budgets, rest.len() > MAX_PATTERN_BYTES) {
            continue;
        }
        let anchored = leading_slash || rest.contains('/');
        let tokens = compile_glob(rest.as_bytes());
        rsi_counters::observe!(Budgets);
        if tokens.len() <= MAX_PATTERN_BYTES {
            out.push(IgnoreRule {
                negated,
                dir_only,
                anchored,
                tokens,
            });
        }
    }
    out
}

fn trim_unescaped_trailing_spaces(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == b' ' {
        let mut backslashes = 0usize;
        let mut i = end - 1;
        while i > 0 && bytes[i - 1] == b'\\' {
            backslashes += 1;
            i -= 1;
        }
        if backslashes % 2 == 1 {
            break;
        }
        end -= 1;
    }
    &line[..end]
}

fn compile_glob(pat: &[u8]) -> Vec<GlobToken> {
    let mut tokens = Vec::with_capacity(pat.len());
    let mut pi = 0usize;
    while pi < pat.len() {
        if pat[pi] == b'*' && pi + 1 < pat.len() && pat[pi + 1] == b'*' {
            let mut next_pi = pi + 2;
            while next_pi < pat.len() && pat[next_pi] == b'*' {
                next_pi += 1;
            }
            if next_pi < pat.len() && pat[next_pi] == b'/' {
                if !matches!(
                    tokens.last(),
                    Some(GlobToken::GlobStarSlash | GlobToken::GlobStar)
                ) {
                    tokens.push(GlobToken::GlobStarSlash);
                }
                pi = next_pi + 1;
            } else {
                if !matches!(tokens.last(), Some(GlobToken::GlobStar)) {
                    tokens.push(GlobToken::GlobStar);
                }
                pi = next_pi;
            }
            continue;
        }
        match pat[pi] {
            b'*' => {
                if !matches!(tokens.last(), Some(GlobToken::Star | GlobToken::GlobStar)) {
                    tokens.push(GlobToken::Star);
                }
                pi += 1;
            }
            b'?' => {
                tokens.push(GlobToken::AnyNonSlash);
                pi += 1;
            }
            b'[' => {
                if let Some((token, after)) = parse_char_class(&pat[pi + 1..]) {
                    tokens.push(token);
                    pi = pi + 1 + after;
                } else {
                    push_literal_unit(&mut tokens, &pat[pi..=pi]);
                    pi += 1;
                }
            }
            b'\\' if pi + 1 < pat.len() => {
                let unit_len = next_unit_len(&pat[pi + 1..]);
                push_literal_unit(&mut tokens, &pat[pi + 1..pi + 1 + unit_len]);
                pi += 1 + unit_len;
            }
            _ => {
                let unit_len = next_unit_len(&pat[pi..]);
                push_literal_unit(&mut tokens, &pat[pi..pi + unit_len]);
                pi += unit_len;
            }
        }
    }
    tokens
}

fn push_literal_unit(tokens: &mut Vec<GlobToken>, slice: &[u8]) {
    let mut bytes = [0u8; 4];
    let len = slice.len();
    bytes[..len].copy_from_slice(slice);
    tokens.push(GlobToken::Literal { bytes, len });
}

fn parse_char_class(class_pat: &[u8]) -> Option<(GlobToken, usize)> {
    let mut idx = 0usize;
    let negated = if idx < class_pat.len() && (class_pat[idx] == b'!' || class_pat[idx] == b'^') {
        idx += 1;
        true
    } else {
        false
    };
    let mut ranges = Vec::new();
    let mut first = true;
    while idx < class_pat.len() {
        if class_pat[idx] == b']' && !first {
            return Some((GlobToken::CharClass { negated, ranges }, idx + 1));
        }
        first = false;
        let start = if class_pat[idx] == b'\\' && idx + 1 < class_pat.len() {
            idx += 1;
            class_pat[idx]
        } else {
            class_pat[idx]
        };
        if idx + 2 < class_pat.len() && class_pat[idx + 1] == b'-' && class_pat[idx + 2] != b']' {
            idx += 2;
            let end = if class_pat[idx] == b'\\' && idx + 1 < class_pat.len() {
                idx += 1;
                class_pat[idx]
            } else {
                class_pat[idx]
            };
            ranges.push((start, end));
        } else {
            ranges.push((start, start));
        }
        idx += 1;
    }
    None
}

fn next_unit_len(bytes: &[u8]) -> usize {
    let first = bytes[0];
    if first < 0x80 {
        return 1;
    }
    let expected = if (first & 0xE0) == 0xC0 {
        2
    } else if (first & 0xF0) == 0xE0 {
        3
    } else if (first & 0xF8) == 0xF0 {
        4
    } else {
        return 1;
    };
    if bytes.len() >= expected
        && rsi_counters::observe!(Encoding, std::str::from_utf8(&bytes[..expected])).is_ok()
    {
        expected
    } else {
        1
    }
}

#[derive(Clone, Copy)]
struct StateSet([u64; BITSET_WORDS]);

impl StateSet {
    const fn empty() -> Self {
        Self([0; BITSET_WORDS])
    }

    fn set(&mut self, index: usize) {
        self.0[index >> 6] |= 1_u64 << (index & 63);
    }

    fn contains(&self, index: usize) -> bool {
        (self.0[index >> 6] & (1_u64 << (index & 63))) != 0
    }

    fn is_empty(&self) -> bool {
        self.0.iter().all(|&w| w == 0)
    }
}

fn epsilon_close(states: &mut StateSet, tokens: &[GlobToken], at_segment_start: bool) {
    for (idx, token) in tokens.iter().enumerate() {
        if !states.contains(idx) {
            continue;
        }
        match token {
            GlobToken::Star | GlobToken::GlobStar => states.set(idx + 1),
            GlobToken::GlobStarSlash if at_segment_start => states.set(idx + 1),
            _ => {}
        }
    }
}

fn glob_match_tokens(mut tokens: &[GlobToken], mut text: &[u8]) -> bool {
    while let Some((GlobToken::Literal { bytes, len }, remaining)) = tokens.split_last() {
        let Some(prefix) = text.strip_suffix(&bytes[..*len]) else {
            return false;
        };
        text = prefix;
        tokens = remaining;
    }
    if tokens.is_empty() {
        return text.is_empty();
    }
    let mut current = StateSet::empty();
    current.set(0);
    epsilon_close(&mut current, tokens, true);

    let mut ti = 0usize;
    while ti < text.len() && !current.is_empty() {
        let unit_len = next_unit_len(&text[ti..]);
        let unit = &text[ti..ti + unit_len];
        let is_slash = unit == b"/";
        let mut next = StateSet::empty();

        for (idx, token) in tokens.iter().enumerate() {
            if !current.contains(idx) {
                continue;
            }
            match token {
                GlobToken::Literal { bytes, len } => {
                    if unit == &bytes[..*len] {
                        next.set(idx + 1);
                    }
                }
                GlobToken::AnyNonSlash => {
                    if !is_slash {
                        next.set(idx + 1);
                    }
                }
                GlobToken::CharClass { negated, ranges } => {
                    if !is_slash && unit.len() == 1 {
                        let ch = unit[0];
                        let hit = ranges.iter().any(|&(lo, hi)| lo <= ch && ch <= hi);
                        if hit != *negated {
                            next.set(idx + 1);
                        }
                    }
                }
                GlobToken::Star => {
                    if !is_slash {
                        next.set(idx);
                    }
                }
                GlobToken::GlobStar => {
                    next.set(idx);
                }
                GlobToken::GlobStarSlash => {
                    next.set(idx);
                    if is_slash {
                        next.set(idx + 1);
                    }
                }
            }
        }

        epsilon_close(&mut next, tokens, is_slash);
        current = next;
        ti += unit_len;
    }

    current.contains(tokens.len())
}

impl IgnoreRule {
    fn matches(&self, scoped_rel_path: &str, is_dir: bool) -> bool {
        rsi_counters::observe!(Verification);
        if self.dir_only && !is_dir {
            return false;
        }
        if self.anchored {
            glob_match_tokens(&self.tokens, scoped_rel_path.as_bytes())
        } else {
            let basename = match scoped_rel_path.rsplit_once('/') {
                Some((_, base)) => base.as_bytes(),
                None => scoped_rel_path.as_bytes(),
            };
            glob_match_tokens(&self.tokens, basename)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn gitignore_and_ignore_rules_handle_negation_anchoring_and_override() {
        let stack = IgnoreStack::from_texts(&[
            (
                "",
                "*.log\n!important.log\n/root-only.txt\nbuild/\ndocs/**/*.tmp\n",
            ),
            ("", "!unignored-by-rg.log\n"),
            ("nested", "*.secret\n"),
        ]);
        assert!(stack.is_ignored("debug.log", false));
        assert!(stack.is_ignored("nested/debug.log", false));
        assert!(!stack.is_ignored("important.log", false));
        assert!(!stack.is_ignored("nested/important.log", false));
        assert!(!stack.is_ignored("unignored-by-rg.log", false));
        assert!(stack.is_ignored("root-only.txt", false));
        assert!(!stack.is_ignored("nested/root-only.txt", false));
        assert!(stack.is_ignored("build", true));
        assert!(!stack.is_ignored("build", false));
        assert!(stack.is_ignored("docs/a/b/file.tmp", false));
        assert!(stack.is_ignored("docs/file.tmp", false));
        assert!(stack.is_ignored("nested/key.secret", false));
        assert!(!stack.is_ignored("key.secret", false));
    }

    #[test]
    fn literal_endings_preserve_character_and_directory_boundaries() {
        for (pattern, path, matches) in [
            ("docs/**/指南.md", "docs/指南.md", true),
            ("docs/**/指南.md", "docs/old/指南.md", true),
            ("docs/**/指南.md", "docs/old指南.md", false),
            ("?.md", "界.md", true),
            ("?.md", "世界.md", false),
            ("[ab].txt", "/.txt", false),
            (r"file\*.txt", "file*.txt", true),
            ("LICENSE", "OTHER-LICENSE", false),
        ] {
            assert_eq!(
                glob_match_tokens(&compile_glob(pattern.as_bytes()), path.as_bytes()),
                matches,
                "{pattern} {path}"
            );
        }
    }

    #[test]
    fn adversarial_multi_wildcard_glob_runs_in_linear_bitset_time() {
        let stack =
            IgnoreStack::from_texts(&[("", "a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*b\n")]);
        let candidate = "a".repeat(256);
        let started = Instant::now();
        for _ in 0..100 {
            assert!(!stack.is_ignored(&candidate, false));
        }
        assert!(
            started.elapsed().as_millis() < 100,
            "bitset glob matcher took unexpectedly long: {:?}",
            started.elapsed()
        );
    }
}
