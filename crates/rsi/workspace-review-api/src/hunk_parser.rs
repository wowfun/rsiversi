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
    old: HunkSide,
    new: HunkSide,
}

#[derive(Clone, Copy, Debug)]
struct HunkSide {
    next: u64,
    remaining: u64,
}

impl HunkSide {
    fn take(&mut self) -> u64 {
        let number = self.next;
        self.remaining -= 1;
        self.next = number.saturating_add(1);
        number
    }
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
        let prefix_end = segment.floor_char_boundary(available);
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
                old: HunkSide {
                    next: header.old_start,
                    remaining: header.old_lines,
                },
                new: HunkSide {
                    next: header.new_start,
                    remaining: header.new_lines,
                },
            });
            out.push(DiffStreamEvent::HunkStart { header });
            return;
        }

        let coordinates =
            self.active_hunk
                .as_mut()
                .and_then(|hunk| match raw.as_bytes().first()? {
                    b'+' if hunk.new.remaining > 0 => {
                        Some((DiffLineKind::Addition, None, Some(hunk.new.take())))
                    }
                    b'-' if hunk.old.remaining > 0 => {
                        Some((DiffLineKind::Deletion, Some(hunk.old.take()), None))
                    }
                    b' ' if hunk.old.remaining > 0 && hunk.new.remaining > 0 => Some((
                        DiffLineKind::Context,
                        Some(hunk.old.take()),
                        Some(hunk.new.take()),
                    )),
                    b'\\' => Some((DiffLineKind::NoNewlineMeta, None, None)),
                    _ => None,
                });
        let Some((kind, old_line, new_line)) = coordinates else {
            self.active_hunk = None;
            out.push(DiffStreamEvent::Header { line: raw });
            return;
        };
        if kind != DiffLineKind::NoNewlineMeta {
            raw.remove(0);
        }

        out.push(DiffStreamEvent::Line {
            line: DiffLine {
                kind,
                old_line,
                new_line,
                content: raw,
                truncation,
            },
        });
    }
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
    fn parses_unified_hunks_split_inside_the_header() {
        let patch = concat!(
            "diff --git a/src/main.rs b/src/main.rs\n",
            "--- a/src/main.rs\n",
            "+++ b/src/main.rs\n",
            "@@ -10,2 +10,3 @@ fn main()\n",
            " let x = 1;\n",
            "-let y = 2;\n",
            "+let y = 3;\n",
            "+let z = 4;\n",
        );
        let split = patch.find(" +10,3").unwrap();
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
                    && header.old_lines == 2
                    && header.new_start == 10
                    && header.new_lines == 3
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
    fn header_like_body_lines_and_the_next_file_keep_their_roles() {
        let patch = concat!(
            "@@ -4 +9 @@\r\n--- removed\r\n+++ added\r\n",
            "\\ No newline at end of file\r\n",
            "--- a/next\n+++ b/next\n@@ -0,0 +1 @@\n+last"
        );
        for split in 1..patch.len() {
            let mut parser = StreamingDiffParser::new();
            let mut events = parser.feed_page(0, split, true, &patch[..split]).unwrap();
            events.extend(
                parser
                    .feed_page(split, patch.len(), false, &patch[split..])
                    .unwrap(),
            );
            assert!(matches!(&events[1], DiffStreamEvent::Line {line}
                if line.kind == DiffLineKind::Deletion && line.old_line == Some(4) && line.content == "-- removed"));
            assert!(matches!(&events[2], DiffStreamEvent::Line {line}
                if line.kind == DiffLineKind::Addition && line.new_line == Some(9) && line.content == "++ added"));
            assert!(matches!(&events[3], DiffStreamEvent::Line {line}
                if line.kind == DiffLineKind::NoNewlineMeta && line.old_line.is_none() && line.new_line.is_none()));
            assert!(matches!(&events[4], DiffStreamEvent::Header {line} if line == "--- a/next"));
            assert!(matches!(&events[5], DiffStreamEvent::Header {line} if line == "+++ b/next"));
            assert!(
                matches!(&events[7], DiffStreamEvent::Line {line} if line.new_line == Some(1) && line.content == "last")
            );
        }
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
