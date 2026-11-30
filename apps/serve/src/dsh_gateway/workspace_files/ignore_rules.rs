//! Self-contained `.gitignore` / `.ignore` / `.git/info/exclude` rule evaluation for workspace
//! search and completion, shared across Local and Remote SSH (`Files`) traversal.

use std::{
    io::Read as _,
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX_IGNORE_FILE_BYTES: u64 = 128 * 1024;
const MAX_RULES_PER_FILE: usize = 2048;
const MAX_PATTERN_BYTES: usize = 512;

pub(super) const VCS_METADATA_DIRS: &[&str] = &[".git", ".svn", ".hg", ".bzr", ".jj", ".sl"];

#[derive(Clone, Debug)]
struct IgnoreRule {
    negated: bool,
    dir_only: bool,
    anchored: bool,
    pattern: Vec<u8>,
}

#[derive(Clone, Debug)]
struct IgnoreLayer {
    /// Prefix to prepend to workspace-relative paths when this layer comes from an ancestor above
    /// the workspace root (empty for workspace root and descendants).
    ancestor_prefix: String,
    /// Workspace-relative directory where this ignore file lives (empty for workspace root or
    /// ancestor layers).
    base_rel: String,
    rules: Vec<IgnoreRule>,
}

#[derive(Debug)]
pub(super) struct IgnoreChain {
    parent: Option<Arc<Self>>,
    layer: IgnoreLayer,
}

impl IgnoreChain {
    pub fn from_local_root(root: &Path, respect_gitignore: bool) -> Option<Arc<Self>> {
        if !respect_gitignore {
            return None;
        }
        let mut chain: Option<Arc<Self>> = None;

        // 1. Global gitignore ($XDG_CONFIG_HOME/git/ignore or ~/.config/git/ignore)
        if let Some(global_path) = global_gitignore_path()
            && let Some(text) = read_regular_ignore_file(&global_path)
        {
            chain = push_layer(chain, String::new(), String::new(), &text);
        }

        // 2. Ancestor .gitignore files up to the nearest .git boundary + .git/info/exclude
        let canonical_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let mut ancestors: Vec<&Path> = Vec::new();
        let mut git_root: Option<&Path> = None;
        let mut cursor: Option<&Path> = Some(canonical_root.as_path());
        while let Some(dir) = cursor {
            if dir != canonical_root.as_path() {
                ancestors.push(dir);
            }
            if dir.join(".git").exists() {
                git_root = Some(dir);
                break;
            }
            cursor = dir.parent().filter(|p| *p != dir);
        }
        if let Some(g_root) = git_root {
            let exclude_path = g_root.join(".git").join("info").join("exclude");
            if let Some(text) = read_regular_ignore_file(&exclude_path)
                && let Ok(rel) = canonical_root.strip_prefix(g_root)
            {
                let prefix = slash_segments(rel);
                chain = push_layer(chain, prefix, String::new(), &text);
            }
        }
        for anc in ancestors.into_iter().rev() {
            if let Some(text) = read_regular_ignore_file(&anc.join(".gitignore"))
                && let Ok(rel) = canonical_root.strip_prefix(anc)
            {
                let prefix = slash_segments(rel);
                chain = push_layer(chain, prefix, String::new(), &text);
            }
            if let Some(text) = read_regular_ignore_file(&anc.join(".ignore"))
                && let Ok(rel) = canonical_root.strip_prefix(anc)
            {
                let prefix = slash_segments(rel);
                chain = push_layer(chain, prefix, String::new(), &text);
            }
        }

        // 3. Workspace root .gitignore then .ignore (.ignore overrides .gitignore)
        Self::extend_local_dir(chain, &canonical_root, "", true)
    }

    pub fn extend_local_dir(
        mut chain: Option<Arc<Self>>,
        abs_dir: &Path,
        rel_dir: &str,
        respect_gitignore: bool,
    ) -> Option<Arc<Self>> {
        if !respect_gitignore {
            return chain;
        }
        if let Some(text) = read_regular_ignore_file(&abs_dir.join(".gitignore")) {
            chain = push_layer(chain, String::new(), rel_dir.to_owned(), &text);
        }
        if let Some(text) = read_regular_ignore_file(&abs_dir.join(".ignore")) {
            chain = push_layer(chain, String::new(), rel_dir.to_owned(), &text);
        }
        chain
    }

    pub fn extend_with_texts(
        mut chain: Option<Arc<Self>>,
        rel_dir: &str,
        gitignore_text: Option<&str>,
        ignore_text: Option<&str>,
    ) -> Option<Arc<Self>> {
        if let Some(text) = gitignore_text {
            chain = push_layer(chain, String::new(), rel_dir.to_owned(), text);
        }
        if let Some(text) = ignore_text {
            chain = push_layer(chain, String::new(), rel_dir.to_owned(), text);
        }
        chain
    }

    pub fn is_ignored(chain: Option<&Arc<Self>>, rel_path: &str, is_dir: bool) -> bool {
        let Some(head) = chain else {
            return false;
        };
        let mut layers = Vec::new();
        let mut cur = Some(head.as_ref());
        while let Some(node) = cur {
            layers.push(&node.layer);
            cur = node.parent.as_deref();
        }
        let mut ignored = false;
        for layer in layers.into_iter().rev() {
            let scoped_buf;
            let scoped: &str = if !layer.ancestor_prefix.is_empty() {
                scoped_buf = format!("{}/{rel_path}", layer.ancestor_prefix);
                &scoped_buf
            } else if layer.base_rel.is_empty() {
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

fn push_layer(
    parent: Option<Arc<IgnoreChain>>,
    ancestor_prefix: String,
    base_rel: String,
    text: &str,
) -> Option<Arc<IgnoreChain>> {
    let rules = parse_ignore_rules(text);
    if rules.is_empty() {
        return parent;
    }
    Some(Arc::new(IgnoreChain {
        parent,
        layer: IgnoreLayer {
            ancestor_prefix,
            base_rel,
            rules,
        },
    }))
}

fn parse_ignore_rules(text: &str) -> Vec<IgnoreRule> {
    let mut out = Vec::new();
    for raw_line in text.lines() {
        if out.len() >= MAX_RULES_PER_FILE {
            break;
        }
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let trimmed = trim_unescaped_trailing_spaces(line);
        if trimmed.is_empty() {
            continue;
        }
        let (negated, rest) = if let Some(after_bang) = trimmed.strip_prefix('!') {
            (true, after_bang)
        } else if trimmed.starts_with(r"\!") {
            (false, &trimmed[1..])
        } else if trimmed.starts_with(r"\#") {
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
        out.push(IgnoreRule {
            negated,
            dir_only,
            anchored,
            pattern: rest.as_bytes().to_vec(),
        });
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
            // Trailing space is escaped (`\ `); keep it and remove the escape backslash during match.
            break;
        }
        end -= 1;
    }
    &line[..end]
}

impl IgnoreRule {
    fn matches(&self, scoped_rel_path: &str, is_dir: bool) -> bool {
        if self.dir_only && !is_dir {
            return false;
        }
        let path_bytes = scoped_rel_path.as_bytes();
        if self.anchored {
            glob_match(&self.pattern, path_bytes)
        } else {
            let basename = match scoped_rel_path.rsplit_once('/') {
                Some((_, base)) => base.as_bytes(),
                None => path_bytes,
            };
            glob_match(&self.pattern, basename)
        }
    }
}

fn glob_match(pat: &[u8], text: &[u8]) -> bool {
    glob_match_inner(pat, 0, text, 0)
}

fn glob_match_inner(pat: &[u8], mut pi: usize, text: &[u8], mut ti: usize) -> bool {
    while pi < pat.len() {
        // Handle `**` globstar patterns (`**/`, `/**`, standalone `**`)
        if pat[pi] == b'*' && pi + 1 < pat.len() && pat[pi + 1] == b'*' {
            let mut next_pi = pi + 2;
            while next_pi < pat.len() && pat[next_pi] == b'*' {
                next_pi += 1;
            }
            if next_pi == pat.len() {
                return true;
            }
            if pat[next_pi] == b'/' {
                // `**/rest`: match zero segments (`rest` at `ti`) OR skip past any `/` from `ti`.
                let after_slash = next_pi + 1;
                if glob_match_inner(pat, after_slash, text, ti) {
                    return true;
                }
                let mut scan = ti;
                while scan < text.len() {
                    if text[scan] == b'/' && glob_match_inner(pat, after_slash, text, scan + 1) {
                        return true;
                    }
                    scan += 1;
                }
                return false;
            }
            // Non-slash after `**`: treat like multi-segment wildcard.
            for scan in ti..=text.len() {
                if glob_match_inner(pat, next_pi, text, scan) {
                    return true;
                }
            }
            return false;
        }

        match pat[pi] {
            b'*' => {
                pi += 1;
                let mut scan = ti;
                loop {
                    if glob_match_inner(pat, pi, text, scan) {
                        return true;
                    }
                    if scan >= text.len() || text[scan] == b'/' {
                        return false;
                    }
                    scan += 1;
                }
            }
            b'?' => {
                if ti >= text.len() || text[ti] == b'/' {
                    return false;
                }
                let ch_len = utf8_char_len(text[ti]).min(text.len() - ti);
                pi += 1;
                ti += ch_len;
            }
            b'[' => {
                if ti >= text.len() || text[ti] == b'/' {
                    return false;
                }
                if let Some((matched, after_bracket)) = match_char_class(&pat[pi + 1..], text[ti]) {
                    if !matched {
                        return false;
                    }
                    pi = pi + 1 + after_bracket;
                    ti += 1;
                } else {
                    if text[ti] != b'[' {
                        return false;
                    }
                    pi += 1;
                    ti += 1;
                }
            }
            b'\\' => {
                pi += 1;
                if pi >= pat.len() || ti >= text.len() || pat[pi] != text[ti] {
                    return false;
                }
                pi += 1;
                ti += 1;
            }
            lit => {
                if ti >= text.len() || text[ti] != lit {
                    return false;
                }
                pi += 1;
                ti += 1;
            }
        }
    }
    ti == text.len()
}

fn utf8_char_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if (first & 0xE0) == 0xC0 {
        2
    } else if (first & 0xF0) == 0xE0 {
        3
    } else {
        4
    }
}

fn match_char_class(class_pat: &[u8], ch: u8) -> Option<(bool, usize)> {
    let mut idx = 0usize;
    let negated = if idx < class_pat.len() && (class_pat[idx] == b'!' || class_pat[idx] == b'^') {
        idx += 1;
        true
    } else {
        false
    };
    let mut hit = false;
    let mut first = true;
    while idx < class_pat.len() {
        if class_pat[idx] == b']' && !first {
            return Some((if negated { !hit } else { hit }, idx + 1));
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
            if start <= ch && ch <= end {
                hit = true;
            }
        } else if ch == start {
            hit = true;
        }
        idx += 1;
    }
    None
}

fn global_gitignore_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("git").join("ignore"));
    }
    dirs::home_dir().map(|h| h.join(".config").join("git").join("ignore"))
}

fn read_regular_ignore_file(path: &Path) -> Option<String> {
    let sym = std::fs::symlink_metadata(path).ok()?;
    if sym.file_type().is_symlink() || !sym.is_file() || sym.len() > MAX_IGNORE_FILE_BYTES {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::with_capacity(sym.len() as usize);
    file.take(MAX_IGNORE_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_IGNORE_FILE_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn slash_segments(rel: &Path) -> String {
    rel.components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gitignore_and_ignore_rules_handle_negation_anchoring_and_override() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".gitignore"),
            "*.log\n!important.log\n/root-only.txt\nbuild/\ndocs/**/*.tmp\n",
        )
        .unwrap();
        std::fs::write(dir.path().join(".ignore"), "!unignored-by-rg.log\n").unwrap();

        let chain = IgnoreChain::from_local_root(dir.path(), true);
        assert!(IgnoreChain::is_ignored(chain.as_ref(), "debug.log", false));
        assert!(IgnoreChain::is_ignored(chain.as_ref(), "nested/debug.log", false));
        assert!(!IgnoreChain::is_ignored(chain.as_ref(), "important.log", false));
        assert!(!IgnoreChain::is_ignored(chain.as_ref(), "nested/important.log", false));
        assert!(!IgnoreChain::is_ignored(chain.as_ref(), "unignored-by-rg.log", false));
        assert!(IgnoreChain::is_ignored(chain.as_ref(), "root-only.txt", false));
        assert!(!IgnoreChain::is_ignored(chain.as_ref(), "nested/root-only.txt", false));
        assert!(IgnoreChain::is_ignored(chain.as_ref(), "build", true));
        assert!(!IgnoreChain::is_ignored(chain.as_ref(), "build", false));
        assert!(IgnoreChain::is_ignored(chain.as_ref(), "docs/a/b/file.tmp", false));
        assert!(IgnoreChain::is_ignored(chain.as_ref(), "docs/file.tmp", false));
    }
}
