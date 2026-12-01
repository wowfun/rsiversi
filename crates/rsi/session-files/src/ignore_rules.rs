//! Confined `.gitignore`, `.ignore` and `.git/info/exclude` evaluation with
//! zero-allocation stack-bitset glob matching and flat `Arc<[IgnoreLayer]>` chains.

use rsi_files_protocol::{FileKind, Files, FilesBinding, MAXIMUM_FILE_PAGE_BYTES, RelativePath};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const MAX_IGNORE_FILE_BYTES: u64 = 128 * 1024;
const MAX_RULES_PER_FILE: usize = 2048;
const MAX_PATTERN_BYTES: usize = 512;
const BITSET_WORDS: usize = (MAX_PATTERN_BYTES + 2).div_ceil(64);

pub(crate) const VCS_METADATA_DIRS: &[&str] = &[".git", ".svn", ".hg", ".bzr", ".jj", ".sl"];

pub(crate) const DEFAULT_EXCLUDED_DIRS: &[&str] = &[
    ".git",
    ".svn",
    ".hg",
    ".bzr",
    ".jj",
    ".sl",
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

#[derive(Clone, Debug)]
enum GlobToken {
    Literal {
        bytes: [u8; 4],
        len: u8,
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

#[derive(Clone, Debug)]
struct IgnoreRule {
    negated: bool,
    dir_only: bool,
    anchored: bool,
    tokens: Vec<GlobToken>,
}

#[derive(Clone, Debug)]
pub(crate) struct IgnoreLayer {
    base_rel: String,
    rules: Vec<IgnoreRule>,
}

/// Immutable flat slice of active ignore layers from workspace root to a directory.
#[derive(Clone, Debug, Default)]
pub(crate) struct IgnoreStack {
    layers: Arc<[IgnoreLayer]>,
}

impl IgnoreStack {
    pub async fn from_workspace_root(
        files: &dyn Files,
        binding: &FilesBinding,
        respect_gitignore: bool,
        cancellation: &CancellationToken,
    ) -> Self {
        if !respect_gitignore {
            return Self::default();
        }
        let mut layers = Vec::new();
        if let Ok(exclude_path) = RelativePath::new(b".git/info/exclude")
            && let Some(text) =
                read_confined_ignore_file(files, binding, exclude_path, cancellation).await
        {
            push_layer(&mut layers, String::new(), &text);
        }
        if let Ok(gitignore_path) = RelativePath::new(b".gitignore")
            && let Some(text) =
                read_confined_ignore_file(files, binding, gitignore_path, cancellation).await
        {
            push_layer(&mut layers, String::new(), &text);
        }
        if let Ok(ignore_path) = RelativePath::new(b".ignore")
            && let Some(text) =
                read_confined_ignore_file(files, binding, ignore_path, cancellation).await
        {
            push_layer(&mut layers, String::new(), &text);
        }
        Self {
            layers: layers.into(),
        }
    }

    pub async fn extend_subdir(
        &self,
        files: &dyn Files,
        binding: &FilesBinding,
        rel_dir: &RelativePath,
        rel_dir_str: &str,
        has_gitignore: bool,
        has_ignore: bool,
        respect_gitignore: bool,
        cancellation: &CancellationToken,
    ) -> Self {
        if !respect_gitignore || rel_dir_str.is_empty() || (!has_gitignore && !has_ignore) {
            return self.clone();
        }
        let mut next: Option<Vec<IgnoreLayer>> = None;
        if has_gitignore
            && let Ok(path) = rel_dir.join(b".gitignore")
            && let Some(text) = read_confined_ignore_file(files, binding, path, cancellation).await
        {
            let rules = parse_ignore_rules(&text);
            if !rules.is_empty() {
                let vec = next.get_or_insert_with(|| self.layers.to_vec());
                vec.push(IgnoreLayer {
                    base_rel: rel_dir_str.to_owned(),
                    rules,
                });
            }
        }
        if has_ignore
            && let Ok(path) = rel_dir.join(b".ignore")
            && let Some(text) = read_confined_ignore_file(files, binding, path, cancellation).await
        {
            let rules = parse_ignore_rules(&text);
            if !rules.is_empty() {
                let vec = next.get_or_insert_with(|| self.layers.to_vec());
                vec.push(IgnoreLayer {
                    base_rel: rel_dir_str.to_owned(),
                    rules,
                });
            }
        }
        match next {
            Some(vec) => Self { layers: vec.into() },
            None => self.clone(),
        }
    }

    #[cfg(test)]
    fn from_texts(entries: &[(&str, &str)]) -> Self {
        let mut layers = Vec::new();
        for (base_rel, text) in entries {
            push_layer(&mut layers, (*base_rel).to_owned(), text);
        }
        Self {
            layers: layers.into(),
        }
    }

    pub fn is_ignored(&self, rel_path: &str, is_dir: bool) -> bool {
        let mut ignored = false;
        for layer in self.layers.iter() {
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
            for rule in &layer.rules {
                if rule.matches(scoped, is_dir) {
                    ignored = !rule.negated;
                }
            }
        }
        ignored
    }
}

async fn read_confined_ignore_file(
    files: &dyn Files,
    binding: &FilesBinding,
    path: RelativePath,
    cancellation: &CancellationToken,
) -> Option<String> {
    let opened = files
        .open(binding.clone(), path, FileKind::File, cancellation.clone())
        .await
        .ok()?;
    let total = opened.length;
    if total == 0 {
        let _ = files.release(binding, &opened.token);
        return Some(String::new());
    }
    if total > MAX_IGNORE_FILE_BYTES {
        let _ = files.release(binding, &opened.token);
        return None;
    }
    let mut bytes = Vec::with_capacity(total as usize);
    let mut offset = 0_u64;
    while offset < total {
        let step = ((total - offset) as usize).min(MAXIMUM_FILE_PAGE_BYTES);
        let Ok(page) = files
            .read(
                binding.clone(),
                opened.token.clone(),
                offset,
                step,
                cancellation.clone(),
            )
            .await
        else {
            let _ = files.release(binding, &opened.token);
            return None;
        };
        let Ok(decoded) = decode_hex(&page.bytes_hex) else {
            let _ = files.release(binding, &opened.token);
            return None;
        };
        if decoded.is_empty() {
            break;
        }
        offset += decoded.len() as u64;
        bytes.extend_from_slice(&decoded);
    }
    let _ = files.release(binding, &opened.token);
    String::from_utf8(bytes).ok()
}

pub(crate) fn decode_hex(hex_str: &str) -> Result<Vec<u8>, ()> {
    if !hex_str.len().is_multiple_of(2) {
        return Err(());
    }
    let mut out = Vec::with_capacity(hex_str.len() / 2);
    let raw = hex_str.as_bytes();
    let mut idx = 0;
    while idx < raw.len() {
        let hi = hex_nibble(raw[idx])?;
        let lo = hex_nibble(raw[idx + 1])?;
        out.push((hi << 4) | lo);
        idx += 2;
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, ()> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(()),
    }
}

fn push_layer(layers: &mut Vec<IgnoreLayer>, base_rel: String, text: &str) {
    let rules = parse_ignore_rules(text);
    if !rules.is_empty() {
        layers.push(IgnoreLayer { base_rel, rules });
    }
}

fn parse_ignore_rules(text: &str) -> Vec<IgnoreRule> {
    let mut out = Vec::new();
    for raw_line in text.lines() {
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
        if rest.is_empty() || rest.len() > MAX_PATTERN_BYTES {
            continue;
        }
        let anchored = leading_slash || rest.contains('/');
        let tokens = compile_glob(rest.as_bytes());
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
    let len = slice.len().min(4);
    bytes[..len].copy_from_slice(&slice[..len]);
    tokens.push(GlobToken::Literal {
        bytes,
        len: len as u8,
    });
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
    if bytes.len() >= expected && std::str::from_utf8(&bytes[..expected]).is_ok() {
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

fn glob_match_tokens(tokens: &[GlobToken], text: &[u8]) -> bool {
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
                    if unit == &bytes[..usize::from(*len)] {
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
