use std::fmt::Write as _;

pub(crate) fn display_safe(text: &str) -> bool {
    !text
        .chars()
        .any(|c| (c <= '\u{1f}' && !matches!(c, '\t' | '\n' | '\r')) || c == '\u{7f}')
}

/// Linear prefix/suffix matching avoids quadratic diff work on adversarial files.
/// A complete replacement hunk is omitted as a unit if it cannot fit.
pub fn unified_diff(
    path: &str,
    before: Option<&[u8]>,
    after: Option<&[u8]>,
    maximum: usize,
) -> Option<String> {
    let old = std::str::from_utf8(before.unwrap_or_default()).ok()?;
    let new = std::str::from_utf8(after.unwrap_or_default()).ok()?;
    if !display_safe(old) || !display_safe(new) || !display_safe(path) {
        return None;
    }
    let mut prefix = 0;
    for (a, b) in old.split_inclusive('\n').zip(new.split_inclusive('\n')) {
        if a != b {
            break;
        }
        prefix += a.len();
    }
    let mut suffix = 0;
    for (a, b) in old[prefix..]
        .split_inclusive('\n')
        .rev()
        .zip(new[prefix..].split_inclusive('\n').rev())
    {
        if a != b {
            break;
        }
        suffix += a.len();
    }
    let leading = old[..prefix]
        .split_inclusive('\n')
        .rev()
        .take(3)
        .map(str::len)
        .sum::<usize>();
    let trailing = old[old.len() - suffix..]
        .split_inclusive('\n')
        .take(3)
        .map(str::len)
        .sum::<usize>();
    let start = prefix - leading;
    let old_end = old.len() - suffix;
    let new_end = new.len() - suffix;
    let old_count = old[start..old_end + trailing].split_inclusive('\n').count();
    let new_count = new[start..new_end + trailing].split_inclusive('\n').count();
    let line = old[..start].split_inclusive('\n').count() + 1;
    // Check raw bytes before allocating output. Encoded metadata/escaping is checked by the caller.
    let size = (old_end - prefix)
        + (new_end - prefix)
        + leading
        + trailing
        + old_count
        + new_count
        + 128
        + path.len() * 2;
    if size > maximum {
        return None;
    }
    let mut out = String::with_capacity(size);
    writeln!(
        out,
        "--- {}\n+++ {}",
        if before.is_some() { path } else { "/dev/null" },
        if after.is_some() { path } else { "/dev/null" }
    )
    .ok()?;
    writeln!(
        out,
        "@@ -{},{old_count} +{},{new_count} @@",
        if old_count == 0 { line - 1 } else { line },
        if new_count == 0 { line - 1 } else { line }
    )
    .ok()?;
    for (mark, text) in [
        (' ', &old[start..prefix]),
        ('-', &old[prefix..old_end]),
        ('+', &new[prefix..new_end]),
        (' ', &old[old_end..old_end + trailing]),
    ] {
        for line in text.split_inclusive('\n') {
            out.push(mark);
            out.push_str(line);
            if !line.ends_with('\n') {
                out.push_str("\n\\ No newline at end of file\n");
            }
            if out.len() > maximum {
                return None;
            }
        }
    }
    Some(out)
}
