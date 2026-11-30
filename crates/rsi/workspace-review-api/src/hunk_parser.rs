//! Bounded cross-page Unified Diff hunk parser with a 256 KiB single-line ceiling.

use crate::{ApiError, Result};
use serde::{Deserialize, Serialize};

/// Maximum UTF-8 bytes buffered for one incomplete diff line across 64 KiB pages.
pub const MAXIMUM_DIFF_LINE_BYTES: usize = 256 * 1024;

/// Parsed Unified Diff `@@ -a,b +c,d @@` hunk coordinates.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HunkHeader {
    /// Original file 1-based starting line (0 for newly added files).
    pub old_start: u64,
    /// Original file line span.
    pub old_lines: u64,
    /// Updated file 1-based starting line (0 for deleted files).
    pub new_start: u64,
    /// Updated file line span.
    pub new_lines: u64,
    /// Optional trailing context heading after the closing `@@`.
    pub section: String,
}

/// Safe truncation summary when a single diff line exceeds [`MAXIMUM_DIFF_LINE_BYTES`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HunkTruncation {
    /// One line exceeded 256 KiB without a newline across pages.
    LineTooLong {
        /// Total UTF-8 bytes observed in the oversized line before newline or EOF.
        observed_bytes: u64,
        /// Retained prefix bytes (`<= MAXIMUM_DIFF_LINE_BYTES`).
        retained_bytes: usize,
    },
}

/// Classification of a single Unified Diff line inside a hunk.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffLineKind {
    /// Unchanged context line (` `).
    Context,
    /// Added line (`+`).
    Addition,
    /// Removed line (`-`).
    Deletion,
    /// `\ No newline at end of file` note (`\`).
    NoNewlineMeta,
}

/// One parsed line within an active Unified Diff hunk.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiffLine {
    /// Line role.
    pub kind: DiffLineKind,
    /// 1-based old file line number when applicable.
    pub old_line: Option<u64>,
    /// 1-based new file line number when applicable.
    pub new_line: Option<u64>,
    /// Line content without its leading Unified Diff prefix (` `, `+`, `-`) or trailing `\r\n`.
    pub content: String,
    /// Present when this line exceeded [`MAXIMUM_DIFF_LINE_BYTES`] and was safely truncated.
    pub truncation: Option<HunkTruncation>,
}

/// Incremental Unified Diff item emitted as pages arrive.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum DiffStreamEvent {
    /// Patch header line before or between hunks (`diff --git`, `index`, `---`, `+++`).
    Header {
        /// Header line text.
        line: String,
    },
    /// Start of a new `@@ ... @@` hunk.
    HunkStart {
        /// Parsed coordinates and optional section heading.
        header: HunkHeader,
    },
    /// Complete or safely truncated diff line inside the current hunk.
    Line {
        /// Line details and coordinates.
        line: DiffLine,
    },
}

#[derive(Clone, Copy, Debug)]
struct ActiveHunk {
    next_old: u64,
    next_new: u64,
}

/// Stateful cross-page Unified Diff parser retaining at most [`MAXIMUM_DIFF_LINE_BYTES`].
#[derive(Clone, Debug, Default)]
pub struct StreamingDiffParser {
    expected_offset: usize,
    finished: bool,
    active_hunk: Option<ActiveHunk>,
    pending_line: String,
    oversized_observed_bytes: Option<u64>,
}

impl StreamingDiffParser {
    /// Creates a new parser positioned at byte offset zero.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Expected byte offset for the next [`Self::feed_page`] call, or final byte count after EOF.
    #[must_use]
    pub const fn expected_offset(&self) -> usize {
        self.expected_offset
    }

    /// Current buffered incomplete-line byte length (always `<= MAXIMUM_DIFF_LINE_BYTES`).
    #[must_use]
    pub const fn buffered_line_bytes(&self) -> usize {
        self.pending_line.len()
    }

    /// Feeds one validated diff page (`offset`, `next_offset`, `has_more`, `text`) and returns
    /// all diff items completed by this page.
    pub fn feed_page(
        &mut self,
        offset: usize,
        next_offset: usize,
        has_more: bool,
        text: &str,
    ) -> Result<Vec<DiffStreamEvent>> {
        if self.finished {
            return Err(ApiError::Invalid(
                "diff parser already reached terminal page".into(),
            ));
        }
        if offset != self.expected_offset
            || next_offset < offset
            || next_offset - offset != text.len()
            || (has_more && text.is_empty())
        {
            return Err(ApiError::Invalid("diff page cursor mismatch".into()));
        }
        self.expected_offset = next_offset;

        let mut events = Vec::new();
        let mut cursor = 0usize;
        let bytes = text.as_bytes();
        while cursor < bytes.len() {
            if let Some(rel_nl) = bytes[cursor..].iter().position(|&b| b == b'\n') {
                let segment = &text[cursor..cursor + rel_nl];
                self.append_segment(segment);
                self.flush_line(&mut events);
                cursor += rel_nl + 1;
            } else {
                self.append_segment(&text[cursor..]);
                break;
            }
        }

        if !has_more {
            self.finished = true;
            if !self.pending_line.is_empty() || self.oversized_observed_bytes.is_some() {
                self.flush_line(&mut events);
            }
        }
        Ok(events)
    }

    fn append_segment(&mut self, segment: &str) {
        if let Some(observed) = &mut self.oversized_observed_bytes {
            *observed = observed.saturating_add(segment.len() as u64);
            return;
        }
        let available = MAXIMUM_DIFF_LINE_BYTES.saturating_sub(self.pending_line.len());
        if segment.len() <= available {
            self.pending_line.push_str(segment);
            return;
        }
        let prefix_end = floor_utf8_boundary(segment, available);
        self.pending_line.push_str(&segment[..prefix_end]);
        let total = (self.pending_line.len() - prefix_end) as u64 + segment.len() as u64;
        self.oversized_observed_bytes = Some(total);
    }

    fn flush_line(&mut self, out: &mut Vec<DiffStreamEvent>) {
        let mut raw = std::mem::take(&mut self.pending_line);
        let oversized = self.oversized_observed_bytes.take();
        if oversized.is_none() && raw.ends_with('\r') {
            raw.pop();
        }
        let truncation = oversized.map(|observed_bytes| HunkTruncation::LineTooLong {
            observed_bytes,
            retained_bytes: raw.len(),
        });

        if truncation.is_none()
            && let Some(header) = parse_hunk_header(&raw)
        {
            self.active_hunk = Some(ActiveHunk {
                next_old: header.old_start,
                next_new: header.new_start,
            });
            out.push(DiffStreamEvent::HunkStart { header });
            return;
        }

        if truncation.is_none()
            && (raw.starts_with("diff --git ")
                || raw.starts_with("index ")
                || raw.starts_with("--- ")
                || raw.starts_with("+++ ")
                || raw.starts_with("old mode ")
                || raw.starts_with("new mode ")
                || raw.starts_with("new file mode ")
                || raw.starts_with("deleted file mode ")
                || raw.starts_with("similarity index ")
                || raw.starts_with("rename from ")
                || raw.starts_with("rename to ")
                || self.active_hunk.is_none())
        {
            if raw.starts_with("diff --git ") {
                self.active_hunk = None;
            }
            out.push(DiffStreamEvent::Header { line: raw });
            return;
        }

        let Some(hunk) = &mut self.active_hunk else {
            out.push(DiffStreamEvent::Header { line: raw });
            return;
        };

        let first = raw.as_bytes().first().copied();
        let (kind, old_line, new_line, content) = match first {
            Some(b'+') => {
                let line_no = hunk.next_new;
                hunk.next_new = hunk.next_new.saturating_add(1);
                (
                    DiffLineKind::Addition,
                    None,
                    Some(line_no),
                    raw[1..].to_owned(),
                )
            }
            Some(b'-') => {
                let line_no = hunk.next_old;
                hunk.next_old = hunk.next_old.saturating_add(1);
                (
                    DiffLineKind::Deletion,
                    Some(line_no),
                    None,
                    raw[1..].to_owned(),
                )
            }
            Some(b'\\') => (DiffLineKind::NoNewlineMeta, None, None, raw),
            Some(b' ') => {
                let old_no = hunk.next_old;
                let new_no = hunk.next_new;
                hunk.next_old = hunk.next_old.saturating_add(1);
                hunk.next_new = hunk.next_new.saturating_add(1);
                (
                    DiffLineKind::Context,
                    Some(old_no),
                    Some(new_no),
                    raw[1..].to_owned(),
                )
            }
            _ => {
                let old_no = hunk.next_old;
                let new_no = hunk.next_new;
                hunk.next_old = hunk.next_old.saturating_add(1);
                hunk.next_new = hunk.next_new.saturating_add(1);
                (DiffLineKind::Context, Some(old_no), Some(new_no), raw)
            }
        };

        out.push(DiffStreamEvent::Line {
            line: DiffLine {
                kind,
                old_line,
                new_line,
                content,
                truncation,
            },
        });
    }
}

fn floor_utf8_boundary(text: &str, max_bytes: usize) -> usize {
    if max_bytes >= text.len() {
        return text.len();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

fn parse_hunk_header(line: &str) -> Option<HunkHeader> {
    let rest = line.strip_prefix("@@ -")?;
    let (coords, tail) = rest.split_once(" @@")?;
    let (old_spec, new_spec) = coords.split_once(" +")?;
    let (old_start, old_lines) = parse_range(old_spec)?;
    let (new_start, new_lines) = parse_range(new_spec)?;
    let section = tail.strip_prefix(' ').unwrap_or(tail).to_owned();
    Some(HunkHeader {
        old_start,
        old_lines,
        new_start,
        new_lines,
        section,
    })
}

fn parse_range(spec: &str) -> Option<(u64, u64)> {
    if let Some((start, count)) = spec.split_once(',') {
        Some((start.parse().ok()?, count.parse().ok()?))
    } else {
        Some((spec.parse().ok()?, 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unified_hunks_split_across_64kib_pages() {
        let patch = concat!(
            "diff --git a/src/main.rs b/src/main.rs\n",
            "--- a/src/main.rs\n",
            "+++ b/src/main.rs\n",
            "@@ -10,3 +10,4 @@ fn main()\n",
            " let x = 1;\n",
            "-let y = 2;\n",
            "+let y = 3;\n",
            "+let z = 4;\n",
        );
        let split = 52; // Right in the middle of the hunk header!
        let mut parser = StreamingDiffParser::new();
        let first = parser.feed_page(0, split, true, &patch[..split]).unwrap();
        assert_eq!(first.len(), 3);
        let second = parser
            .feed_page(split, patch.len(), false, &patch[split..])
            .unwrap();
        assert_eq!(second.len(), 5);
        assert!(matches!(
            &second[0],
            DiffStreamEvent::HunkStart { header }
                if header.old_start == 10
                    && header.old_lines == 3
                    && header.new_start == 10
                    && header.new_lines == 4
                    && header.section == "fn main()"
        ));
        assert!(matches!(
            &second[2],
            DiffStreamEvent::Line { line }
                if line.kind == DiffLineKind::Deletion
                    && line.old_line == Some(11)
                    && line.new_line.is_none()
                    && line.content == "let y = 2;"
        ));
        assert!(matches!(
            &second[3],
            DiffStreamEvent::Line { line }
                if line.kind == DiffLineKind::Addition
                    && line.old_line.is_none()
                    && line.new_line == Some(11)
                    && line.content == "let y = 3;"
        ));
    }

    #[test]
    fn caps_memory_at_256kib_and_marks_line_too_long_across_pages() {
        let mut parser = StreamingDiffParser::new();
        let header = "@@ -1,1 +1,2 @@\n+";
        let events = parser.feed_page(0, header.len(), true, header).unwrap();
        assert_eq!(events.len(), 1);

        let page = "a".repeat(64 * 1024);
        let mut offset = header.len();
        // Feed six 64 KiB pages (384 KiB without newline) -> buffer must never exceed 256 KiB!
        for _ in 0..6 {
            let next = offset + page.len();
            let out = parser.feed_page(offset, next, true, &page).unwrap();
            assert!(out.is_empty());
            assert!(parser.buffered_line_bytes() <= MAXIMUM_DIFF_LINE_BYTES);
            offset = next;
        }
        assert_eq!(parser.buffered_line_bytes(), MAXIMUM_DIFF_LINE_BYTES);

        let tail = "tail\n normal_after\n";
        let out = parser
            .feed_page(offset, offset + tail.len(), false, tail)
            .unwrap();
        assert_eq!(out.len(), 2);
        match &out[0] {
            DiffStreamEvent::Line { line } => {
                assert_eq!(line.kind, DiffLineKind::Addition);
                assert_eq!(line.new_line, Some(1));
                assert_eq!(
                    line.truncation,
                    Some(HunkTruncation::LineTooLong {
                        observed_bytes: 1 + 6 * 64 * 1024 + 4,
                        retained_bytes: MAXIMUM_DIFF_LINE_BYTES,
                    })
                );
            }
            other => panic!("expected truncated DiffLine, got {other:?}"),
        }
        match &out[1] {
            DiffStreamEvent::Line { line } => {
                assert_eq!(line.kind, DiffLineKind::Context);
                assert_eq!(line.old_line, Some(1));
                assert_eq!(line.new_line, Some(2));
                assert_eq!(line.content, "normal_after");
                assert!(line.truncation.is_none());
            }
            other => panic!("expected normal context line after recovery, got {other:?}"),
        }
    }
}
