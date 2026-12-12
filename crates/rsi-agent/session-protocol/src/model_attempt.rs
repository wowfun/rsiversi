//! Canonical bounded evidence for one model attempt, independent of transport framing.

use crate::{Result, SessionError};
use rsi_ai_protocol::{ContentDelta, LanguageEvent, LanguageStreamValidator, TokenUsage};
use serde::{Deserialize, Serialize};
use std::{cell::Cell, collections::BTreeMap, io, sync::Arc};

thread_local! {
    static TRUSTED_DURABLE_DECODE: Cell<bool> = const { Cell::new(false) };
}

struct DurableDecodeGuard(bool);

impl Drop for DurableDecodeGuard {
    fn drop(&mut self) {
        TRUSTED_DURABLE_DECODE.with(|flag| flag.set(self.0));
    }
}

/// Runs `f` with trusted durable-store decoding active on the current thread so
/// already-validated persisted [`ModelAttemptLog`] records skip redundant
/// grammar re-validation on read.
pub fn with_trusted_durable_decode<R>(f: impl FnOnce() -> R) -> R {
    let previous = TRUSTED_DURABLE_DECODE.with(|flag| flag.replace(true));
    let _guard = DurableDecodeGuard(previous);
    f()
}

fn in_trusted_durable_decode() -> bool {
    TRUSTED_DURABLE_DECODE.with(Cell::get)
}

/// Complete encoded settlement body ceiling, including identities and terminal reserve.
pub const MAXIMUM_MODEL_ATTEMPT_BYTES: usize = 32 * 1024 * 1024;
/// Bytes kept available for terminal evidence after accepting a prefix.
pub const MODEL_ATTEMPT_TERMINAL_RESERVE: usize = 64 * 1024;
const STREAM_BYTES: usize = MAXIMUM_MODEL_ATTEMPT_BYTES - 4096;
/// `{"v":2,"retain_context":false,"records":[]}` exact JSON byte length.
const STREAM_ENVELOPE_BASE_BYTES: usize = 43;
/// Seal active in-process delta runs at 32 KiB JSON or 256 fragments so `prefix()` shares `Arc`s.
const MAX_OPEN_RUN_BYTES: usize = 32 * 1024;
const MAX_OPEN_RUN_FRAGMENTS: usize = 256;
/// Maximum JSON bytes of `records` packed into one `ModelLivePage` (leaving 64 KiB below 256 KiB).
const MAX_LIVE_PAGE_RECORD_BYTES: usize = 192 * 1024;
/// Maximum escaped JSON bytes of a single delta fragment before splitting into `*Part` records.
const MAX_LIVE_FRAGMENT_JSON_BYTES: usize = 160 * 1024;

fn invalid(reason: impl Into<String>) -> SessionError {
    SessionError::Invalid(format!("model attempt: {}", reason.into()))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DeltaKind {
    Text,
    Reasoning,
    ToolArgs,
}

impl DeltaKind {
    const fn run_prefix_len(self) -> usize {
        match self {
            // `{"k":"text","i":`
            Self::Text => 16,
            // `{"k":"reasoning","i":` or `{"k":"tool_args","i":`
            Self::Reasoning | Self::ToolArgs => 21,
        }
    }

    const fn part_prefix_len(self) -> usize {
        match self {
            // `{"k":"text_part","i":`
            Self::Text => 21,
            // `{"k":"reasoning_part","i":` or `{"k":"tool_args_part","i":`
            Self::Reasoning | Self::ToolArgs => 26,
        }
    }

    fn into_delta(self, text: String) -> ContentDelta {
        match self {
            Self::Text => ContentDelta::Text(text),
            Self::Reasoning => ContentDelta::Reasoning(text),
            Self::ToolArgs => ContentDelta::ToolArguments(text),
        }
    }

    fn into_stream_record(
        self,
        i: u32,
        t0: u64,
        dt: Vec<u64>,
        s: Vec<String>,
    ) -> ModelStreamRecord {
        match self {
            Self::Text => ModelStreamRecord::Text { i, t0, dt, s },
            Self::Reasoning => ModelStreamRecord::Reasoning { i, t0, dt, s },
            Self::ToolArgs => ModelStreamRecord::ToolArgs { i, t0, dt, s },
        }
    }

    fn into_live_record(self, i: u32, t0: u64, dt: Vec<u64>, s: Vec<String>) -> ModelLiveRecord {
        match self {
            Self::Text => ModelLiveRecord::Text { i, t0, dt, s },
            Self::Reasoning => ModelLiveRecord::Reasoning { i, t0, dt, s },
            Self::ToolArgs => ModelLiveRecord::ToolArgs { i, t0, dt, s },
        }
    }

    fn into_live_part(self, i: u32, t: u64, s: String, more: bool) -> ModelLiveRecord {
        match self {
            Self::Text => ModelLiveRecord::TextPart { i, t, s, more },
            Self::Reasoning => ModelLiveRecord::ReasoningPart { i, t, s, more },
            Self::ToolArgs => ModelLiveRecord::ToolArgsPart { i, t, s, more },
        }
    }
}

struct CountingWriter(usize);

impl io::Write for CountingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_add(buf.len())
            .ok_or_else(|| io::Error::other("json length overflow"))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn compact_json_len<T: Serialize>(value: &T) -> Result<usize> {
    let mut counter = CountingWriter(0);
    serde_json::to_writer(&mut counter, value).map_err(|error| invalid(error.to_string()))?;
    Ok(counter.0)
}

const fn u64_decimal_len(value: u64) -> usize {
    if value == 0 {
        1
    } else {
        (value.ilog10() + 1) as usize
    }
}

/// Exact byte length of `serde_json::to_string(text)` without allocating.
fn json_escaped_str_len(text: &str) -> usize {
    let mut len = 2; // opening and closing quotes
    for byte in text.bytes() {
        len += match byte {
            b'"' | b'\\' | b'\x08' | b'\x0c' | b'\n' | b'\r' | b'\t' => 2,
            0x00..=0x1f => 6,
            _ => 1,
        };
    }
    len
}

const fn char_json_len(ch: char) -> usize {
    match ch {
        '"' | '\\' | '\x08' | '\x0c' | '\n' | '\r' | '\t' => 2,
        '\x00'..='\x1f' => 6,
        _ => ch.len_utf8(),
    }
}

fn delta_run_json_len(kind: DeltaKind, index: u32, t0: u64, dt: &[u64], s: &[String]) -> usize {
    let mut len = kind.run_prefix_len()
        + u64_decimal_len(u64::from(index))
        + 6 // `,"t0":`
        + u64_decimal_len(t0);
    if !dt.is_empty() {
        len += 7 + 1 + dt.len().saturating_sub(1); // `,"dt":[` + commas + `]`
        for &gap in dt {
            len += u64_decimal_len(gap);
        }
    }
    len += 6 + 2 + s.len().saturating_sub(1); // `,"s":[` + commas + `]}`
    for frag in s {
        len += json_escaped_str_len(frag);
    }
    len
}

fn live_part_json_len(kind: DeltaKind, index: u32, t: u64, text: &str, more: bool) -> usize {
    kind.part_prefix_len()
        + u64_decimal_len(u64::from(index))
        + 5 // `,"t":`
        + u64_decimal_len(t)
        + 5 // `,"s":`
        + json_escaped_str_len(text)
        + 8 // `,"more":`
        + if more { 4 } else { 5 }
        + 1 // `}`
}

fn event_record_json_len(t: u64, event: &LanguageEvent) -> Result<usize> {
    // `{"k":"event","t":` (17) + t + `,"e":` (5) + event + `}` (1)
    Ok(17 + u64_decimal_len(t) + 5 + compact_json_len(event)? + 1)
}

/// One packed UTF-8 JSON record inside a version-2 durable or prefix model stream.
#[derive(schemars::JsonSchema, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case", deny_unknown_fields)]
pub enum ModelStreamRecord {
    /// Consecutive text deltas for one content block index.
    Text {
        /// Content block index.
        i: u32,
        /// Elapsed milliseconds of the first fragment in `s`.
        t0: u64,
        /// Elapsed millisecond gaps for `s[1..]`; omitted when `s.len() == 1`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        dt: Vec<u64>,
        /// Non-empty ordered UTF-8 text fragments preserving exact stream boundaries.
        s: Vec<String>,
    },
    /// Consecutive reasoning deltas for one content block index.
    Reasoning {
        /// Content block index.
        i: u32,
        /// Elapsed milliseconds of the first fragment in `s`.
        t0: u64,
        /// Elapsed millisecond gaps for `s[1..]`; omitted when `s.len() == 1`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        dt: Vec<u64>,
        /// Non-empty ordered UTF-8 reasoning fragments preserving exact stream boundaries.
        s: Vec<String>,
    },
    /// Consecutive tool-argument deltas for one content block index.
    ToolArgs {
        /// Content block index.
        i: u32,
        /// Elapsed milliseconds of the first fragment in `s`.
        t0: u64,
        /// Elapsed millisecond gaps for `s[1..]`; omitted when `s.len() == 1`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        dt: Vec<u64>,
        /// Non-empty ordered UTF-8 argument fragments preserving exact stream boundaries.
        s: Vec<String>,
    },
    /// One non-delta structural `LanguageEvent` and its elapsed millisecond offset.
    Event {
        /// Elapsed milliseconds of this event.
        t: u64,
        /// Normalized non-delta language event.
        e: LanguageEvent,
    },
}

impl ModelStreamRecord {
    fn delta_parts(&self) -> Option<(DeltaKind, u32, u64, &[u64], &[String])> {
        match self {
            Self::Text { i, t0, dt, s } => Some((DeltaKind::Text, *i, *t0, dt, s)),
            Self::Reasoning { i, t0, dt, s } => Some((DeltaKind::Reasoning, *i, *t0, dt, s)),
            Self::ToolArgs { i, t0, dt, s } => Some((DeltaKind::ToolArgs, *i, *t0, dt, s)),
            Self::Event { .. } => None,
        }
    }

    fn delta_key(&self) -> Option<(DeltaKind, u32)> {
        match self {
            Self::Text { i, .. } => Some((DeltaKind::Text, *i)),
            Self::Reasoning { i, .. } => Some((DeltaKind::Reasoning, *i)),
            Self::ToolArgs { i, .. } => Some((DeltaKind::ToolArgs, *i)),
            Self::Event { .. } => None,
        }
    }

    fn event_count(&self) -> usize {
        match self {
            Self::Text { s, .. } | Self::Reasoning { s, .. } | Self::ToolArgs { s, .. } => s.len(),
            Self::Event { .. } => 1,
        }
    }

    fn json_len(&self) -> Result<usize> {
        match self {
            Self::Text { i, t0, dt, s } => Ok(delta_run_json_len(DeltaKind::Text, *i, *t0, dt, s)),
            Self::Reasoning { i, t0, dt, s } => {
                Ok(delta_run_json_len(DeltaKind::Reasoning, *i, *t0, dt, s))
            }
            Self::ToolArgs { i, t0, dt, s } => {
                Ok(delta_run_json_len(DeltaKind::ToolArgs, *i, *t0, dt, s))
            }
            Self::Event { t, e } => event_record_json_len(*t, e),
        }
    }

    fn to_live_record(&self) -> ModelLiveRecord {
        match self {
            Self::Text { i, t0, dt, s } => ModelLiveRecord::Text {
                i: *i,
                t0: *t0,
                dt: dt.clone(),
                s: s.clone(),
            },
            Self::Reasoning { i, t0, dt, s } => ModelLiveRecord::Reasoning {
                i: *i,
                t0: *t0,
                dt: dt.clone(),
                s: s.clone(),
            },
            Self::ToolArgs { i, t0, dt, s } => ModelLiveRecord::ToolArgs {
                i: *i,
                t0: *t0,
                dt: dt.clone(),
                s: s.clone(),
            },
            Self::Event { t, e } => ModelLiveRecord::Event {
                t: *t,
                e: e.clone(),
            },
        }
    }
}

/// One typed UTF-8 JSON record carried inline inside a live `ModelLivePage`.
#[derive(schemars::JsonSchema, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case", deny_unknown_fields)]
pub enum ModelLiveRecord {
    /// Complete consecutive text deltas for one content block index.
    Text {
        /// Content block index.
        i: u32,
        /// Elapsed milliseconds of the first fragment in `s`.
        t0: u64,
        /// Elapsed millisecond gaps for `s[1..]`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        dt: Vec<u64>,
        /// Non-empty ordered UTF-8 text fragments.
        s: Vec<String>,
    },
    /// Complete consecutive reasoning deltas for one content block index.
    Reasoning {
        /// Content block index.
        i: u32,
        /// Elapsed milliseconds of the first fragment in `s`.
        t0: u64,
        /// Elapsed millisecond gaps for `s[1..]`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        dt: Vec<u64>,
        /// Non-empty ordered UTF-8 reasoning fragments.
        s: Vec<String>,
    },
    /// Complete consecutive tool-argument deltas for one content block index.
    ToolArgs {
        /// Content block index.
        i: u32,
        /// Elapsed milliseconds of the first fragment in `s`.
        t0: u64,
        /// Elapsed millisecond gaps for `s[1..]`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        dt: Vec<u64>,
        /// Non-empty ordered UTF-8 argument fragments.
        s: Vec<String>,
    },
    /// One UTF-8 piece of a single oversized text delta split across live pages.
    TextPart {
        /// Content block index.
        i: u32,
        /// Elapsed milliseconds of the original fragment.
        t: u64,
        /// UTF-8 slice of the original fragment.
        s: String,
        /// True until the final piece of the original fragment.
        more: bool,
    },
    /// One UTF-8 piece of a single oversized reasoning delta split across live pages.
    ReasoningPart {
        /// Content block index.
        i: u32,
        /// Elapsed milliseconds of the original fragment.
        t: u64,
        /// UTF-8 slice of the original fragment.
        s: String,
        /// True until the final piece of the original fragment.
        more: bool,
    },
    /// One UTF-8 piece of a single oversized tool-argument delta split across live pages.
    ToolArgsPart {
        /// Content block index.
        i: u32,
        /// Elapsed milliseconds of the original fragment.
        t: u64,
        /// UTF-8 slice of the original fragment.
        s: String,
        /// True until the final piece of the original fragment.
        more: bool,
    },
    /// One non-delta structural `LanguageEvent` and its elapsed millisecond offset.
    Event {
        /// Elapsed milliseconds of this event.
        t: u64,
        /// Normalized non-delta language event.
        e: LanguageEvent,
    },
}

#[derive(schemars::JsonSchema, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StreamData {
    v: u8,
    retain_context: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scheduled_retry: Option<ScheduledModelRetry>,
    records: Vec<ModelStreamRecord>,
}

/// Decision made by the executor before waiting for a provider retry.
#[derive(schemars::JsonSchema, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduledModelRetry {
    /// Identity reserved for the next attempt, even if the wait is cancelled.
    pub effect_id: crate::EffectId,
    /// One-based retry number within this request's frozen policy.
    pub number: u8,
    /// Selected wait, including any admitted Retry-After value.
    pub delay_ms: u64,
}

/// Validated complete attempt. Clones share immutable packed records.
#[derive(schemars::JsonSchema, Clone, Debug, PartialEq)]
#[schemars(with = "StreamData")]
pub struct ModelAttemptLog(Arc<IndexedStream>);

#[derive(Debug, PartialEq)]
struct IndexedStream {
    data: StreamData,
    starts: Vec<u64>,
}

impl Serialize for ModelAttemptLog {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        self.0.data.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ModelAttemptLog {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        Self::validate_data(StreamData::deserialize(d)?, !in_trusted_durable_decode())
            .map_err(serde::de::Error::custom)
    }
}

impl ModelAttemptLog {
    fn validate_data(data: StreamData, check_grammar: bool) -> Result<Self> {
        if data.v != 2 {
            return Err(invalid("unsupported version"));
        }
        if data.records.is_empty() {
            return Err(invalid("empty evidence"));
        }
        let mut encoded = STREAM_ENVELOPE_BASE_BYTES - usize::from(data.retain_context)
            + match &data.scheduled_retry {
                // `,"scheduled_retry":` (19)
                Some(retry) => 19 + compact_json_len(retry)?,
                None => 0,
            };
        let mut starts = Vec::with_capacity(data.records.len());
        let mut validator = check_grammar.then(LanguageStreamValidator::new);
        let mut terminal = false;
        let mut elapsed = 0_u64;
        let mut event_total = 0_u64;
        let mut previous_delta_key: Option<(DeltaKind, u32)> = None;

        for (record_idx, record) in data.records.iter().enumerate() {
            if record_idx > 0 {
                encoded = encoded
                    .checked_add(1)
                    .ok_or_else(|| invalid("size overflow"))?;
            }
            let record_len = record.json_len()?;
            encoded = encoded
                .checked_add(record_len)
                .ok_or_else(|| invalid("size overflow"))?;
            if encoded > STREAM_BYTES {
                return Err(invalid("encoded evidence exceeds 32 MiB"));
            }
            starts.push(event_total);

            if let Some((kind, index, t0, dt, s)) = record.delta_parts() {
                if previous_delta_key == Some((kind, index)) {
                    return Err(invalid("noncanonical uncoalesced delta run"));
                }
                if s.is_empty() || dt.len() != s.len() - 1 {
                    return Err(invalid("malformed delta run"));
                }
                if terminal || t0 < elapsed {
                    return Err(invalid("event follows terminal or clock moved backwards"));
                }
                elapsed = t0;
                for (frag_idx, frag) in s.iter().enumerate() {
                    if frag_idx > 0 {
                        elapsed = elapsed
                            .checked_add(dt[frag_idx - 1])
                            .ok_or_else(|| invalid("clock overflow"))?;
                    }
                    if let Some(validator) = validator.as_mut() {
                        let event = LanguageEvent::ContentDelta {
                            index,
                            delta: kind.into_delta(frag.clone()),
                        };
                        validator
                            .push(&event)
                            .map_err(|error| invalid(error.to_string()))?;
                    }
                }
                event_total = event_total
                    .checked_add(s.len() as u64)
                    .ok_or_else(|| invalid("event count overflow"))?;
                previous_delta_key = Some((kind, index));
            } else if let ModelStreamRecord::Event { t, e } = record {
                if matches!(e, LanguageEvent::ContentDelta { .. }) {
                    return Err(invalid("content delta must use a packed delta run"));
                }
                if terminal || *t < elapsed {
                    return Err(invalid("event follows terminal or clock moved backwards"));
                }
                elapsed = *t;
                if let Some(validator) = validator.as_mut() {
                    validator
                        .push(e)
                        .map_err(|error| invalid(error.to_string()))?;
                }
                terminal = is_terminal(e);
                event_total = event_total
                    .checked_add(1)
                    .ok_or_else(|| invalid("event count overflow"))?;
                previous_delta_key = None;
            }
        }
        if let Some(validator) = validator {
            validator
                .finish()
                .map_err(|error| invalid(error.to_string()))?;
        }
        Self::from_validated_stream(data, starts)
    }

    /// Extracts visible assistant text and reasoning in ascending content-block
    /// index order in one pass directly from packed UTF-8 records.
    #[must_use]
    pub fn extract_visible_text_and_reasoning(&self) -> (String, String) {
        let mut blocks = BTreeMap::new();
        for record in &self.0.data.records {
            let (index, reasoning, fragments) = match record {
                ModelStreamRecord::Text { i, s, .. } => (*i, false, s),
                ModelStreamRecord::Reasoning { i, s, .. } => (*i, true, s),
                _ => continue,
            };
            let (_, content) = blocks
                .entry(index)
                .or_insert_with(|| (reasoning, String::new()));
            for fragment in fragments {
                content.push_str(fragment);
            }
        }
        let mut text = String::new();
        let mut reasoning = String::new();
        for (thought, content) in blocks.into_values() {
            let target = if thought { &mut reasoning } else { &mut text };
            if target.is_empty() {
                *target = content;
            } else {
                target.push_str(&content);
            }
        }
        (text, reasoning)
    }

    fn from_validated_stream(data: StreamData, starts: Vec<u64>) -> Result<Self> {
        let Some(ModelStreamRecord::Event {
            e: terminal @ (LanguageEvent::Failed { .. } | LanguageEvent::Finished { .. }),
            ..
        }) = data.records.last()
        else {
            return Err(invalid("missing terminal event"));
        };
        if let Some(retry) = &data.scheduled_retry
            && (data.retain_context
                || !matches!(terminal, LanguageEvent::Failed { .. })
                || !(1..=16).contains(&retry.number)
                || retry.delay_ms > 60_000)
        {
            return Err(invalid("invalid scheduled retry for this settlement"));
        }
        Ok(Self(Arc::new(IndexedStream { data, starts })))
    }

    /// Iterates the lossless normalized events without expanding the whole log.
    pub fn events(&self) -> impl Iterator<Item = Result<(u64, LanguageEvent)>> + '_ {
        RecordEvents::new(RecordSlice::Direct(&self.0.data.records))
    }

    /// Resumes without rescanning previously delivered original events.
    pub fn events_after<'a>(
        &'a self,
        cursor: &'a mut ModelEventCursor,
    ) -> impl Iterator<Item = Result<(u64, LanguageEvent)>> + 'a {
        events_after(
            RecordSlice::Direct(&self.0.data.records),
            &self.0.starts,
            cursor,
        )
    }

    fn end(&self) -> (u64, &LanguageEvent) {
        let Some(ModelStreamRecord::Event { t, e }) = self.0.data.records.last() else {
            unreachable!("the validated stream ends in a terminal event")
        };
        (*t, e)
    }

    /// The exact final event of the accepted attempt.
    pub fn terminal(&self) -> &LanguageEvent {
        self.end().1
    }

    /// Recorded terminal offset, excluding any subsequent retry delay.
    pub fn elapsed_ms(&self) -> u64 {
        self.end().0
    }

    /// Optional inclusive counts from the stream's single usage record.
    pub fn usage(&self) -> Option<TokenUsage> {
        self.0
            .data
            .records
            .iter()
            .rev()
            .find_map(|record| match record {
                ModelStreamRecord::Event {
                    e: LanguageEvent::Usage { usage },
                    ..
                } => Some(*usage),
                _ => None,
            })
    }

    /// Offset of the first nonempty text, reasoning or tool-argument fragment.
    pub fn first_output_ms(&self) -> Option<u64> {
        // The stream grammar admits only nonempty deltas.
        self.0
            .data
            .records
            .iter()
            .find_map(|record| record.delta_parts().map(|(_, _, start, ..)| start))
    }

    /// Whether safe partial content enters subsequent model requests.
    pub fn retain_context(&self) -> bool {
        self.0.data.retain_context
    }

    /// Retry scheduled at settlement, regardless of whether a later attempt ran.
    pub fn scheduled_retry(&self) -> Option<&ScheduledModelRetry> {
        self.0.data.scheduled_retry.as_ref()
    }

    /// Builds deterministic evidence from elapsed millisecond offsets.
    pub fn from_events(
        events: impl IntoIterator<Item = (u64, LanguageEvent)>,
        retain_context: bool,
    ) -> Result<Self> {
        let mut builder = ModelAttemptBuilder::new();
        for (elapsed, event) in events {
            builder.push(elapsed, &event)?;
        }
        builder.finish(retain_context)
    }
}

/// Local replay cursor bound by the consumer to one exact attempt.
#[derive(Clone, Debug, Default)]
pub struct ModelEventCursor {
    elapsed: u64,
    count: u64,
}

impl ModelEventCursor {
    /// Original events already consumed.
    pub fn event_count(&self) -> u64 {
        self.count
    }
}

#[derive(Clone, Copy)]
enum RecordSlice<'a> {
    Direct(&'a [ModelStreamRecord]),
    Shared(&'a [Arc<ModelStreamRecord>]),
}

impl<'a> RecordSlice<'a> {
    fn len(self) -> usize {
        match self {
            Self::Direct(slice) => slice.len(),
            Self::Shared(slice) => slice.len(),
        }
    }

    fn get(self, index: usize) -> Option<&'a ModelStreamRecord> {
        match self {
            Self::Direct(slice) => slice.get(index),
            Self::Shared(slice) => slice.get(index).map(Arc::as_ref),
        }
    }
}

struct RecordEvents<'a> {
    records: RecordSlice<'a>,
    record_idx: usize,
    frag_idx: usize,
    elapsed: u64,
    failed: bool,
}

impl<'a> RecordEvents<'a> {
    fn new(records: RecordSlice<'a>) -> Self {
        Self {
            records,
            record_idx: 0,
            frag_idx: 0,
            elapsed: 0,
            failed: false,
        }
    }

    fn at(records: RecordSlice<'a>, starts: &[u64], cursor: &ModelEventCursor) -> Self {
        if records.len() == 0 {
            return Self::new(records);
        }
        let pos = starts.partition_point(|&start| start <= cursor.count);
        if pos == 0 {
            return Self::new(records);
        }
        let record_idx = pos - 1;
        let Some(record) = records.get(record_idx) else {
            return Self {
                records,
                record_idx: records.len(),
                frag_idx: 0,
                elapsed: cursor.elapsed,
                failed: false,
            };
        };
        let offset = (cursor.count - starts[record_idx]) as usize;
        if offset >= record.event_count() {
            Self {
                records,
                record_idx: record_idx + 1,
                frag_idx: 0,
                elapsed: cursor.elapsed,
                failed: false,
            }
        } else {
            Self {
                records,
                record_idx,
                frag_idx: offset,
                elapsed: cursor.elapsed,
                failed: false,
            }
        }
    }
}

impl Iterator for RecordEvents<'_> {
    type Item = Result<(u64, LanguageEvent)>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        let record = self.records.get(self.record_idx)?;
        match record {
            ModelStreamRecord::Event { t, e } => {
                self.elapsed = *t;
                self.record_idx += 1;
                self.frag_idx = 0;
                Some(Ok((*t, e.clone())))
            }
            _ => {
                let (kind, index, t0, dt, s) = record.delta_parts()?;
                let elapsed = if self.frag_idx == 0 {
                    t0
                } else {
                    match self.elapsed.checked_add(dt[self.frag_idx - 1]) {
                        Some(next) => next,
                        None => {
                            self.failed = true;
                            return Some(Err(invalid("clock overflow")));
                        }
                    }
                };
                self.elapsed = elapsed;
                let text = s[self.frag_idx].clone();
                self.frag_idx += 1;
                if self.frag_idx >= s.len() {
                    self.record_idx += 1;
                    self.frag_idx = 0;
                }
                Some(Ok((
                    elapsed,
                    LanguageEvent::ContentDelta {
                        index,
                        delta: kind.into_delta(text),
                    },
                )))
            }
        }
    }
}

fn events_after<'a>(
    records: RecordSlice<'a>,
    starts: &[u64],
    cursor: &'a mut ModelEventCursor,
) -> impl Iterator<Item = Result<(u64, LanguageEvent)>> + 'a {
    let mut iter = RecordEvents::at(records, starts, cursor);
    std::iter::from_fn(move || {
        let next = iter.next()?;
        if let Ok((elapsed, _)) = &next {
            cursor.elapsed = *elapsed;
            cursor.count += 1;
        }
        Some(next)
    })
}

fn split_live_fragment(text: &str, max_json_bytes: usize) -> Vec<String> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut current_json = 2; // quotes
    for (idx, ch) in text.char_indices() {
        let add = char_json_len(ch);
        if idx > start && current_json + add > max_json_bytes {
            parts.push(text[start..idx].to_owned());
            start = idx;
            current_json = 2 + add;
        } else {
            current_json += add;
        }
    }
    if start < text.len() || parts.is_empty() {
        parts.push(text[start..].to_owned());
    }
    parts
}

/// Immutable event-aligned live prefix. Sealed packed records are shared via `Arc`.
#[derive(schemars::JsonSchema, Clone, Debug, Default, PartialEq, Serialize)]
pub struct ModelAttemptPrefix {
    records: Vec<Arc<ModelStreamRecord>>,
    #[serde(skip)]
    #[schemars(skip)]
    starts: Vec<u64>,
    events: u64,
    #[serde(skip)]
    #[schemars(skip)]
    records_json_bytes: usize,
}

impl ModelAttemptPrefix {
    /// Packs every event at or after `event_offset` into bounded `<= 192 KiB` JSON pages.
    ///
    /// # Panics
    /// The caller must supply an `event_offset <= self.event_count()`.
    pub fn live_pages_after(&self, event_offset: u64) -> Vec<Vec<ModelLiveRecord>> {
        assert!(
            event_offset <= self.events,
            "live suffix event offset exceeds prefix"
        );
        if event_offset == self.events {
            return Vec::new();
        }
        let pos = self.starts.partition_point(|&start| start <= event_offset);
        debug_assert!(pos > 0);
        let first_record_idx = pos - 1;
        let first_frag_offset = (event_offset - self.starts[first_record_idx]) as usize;

        let mut pages: Vec<Vec<ModelLiveRecord>> = Vec::new();
        let mut current: Vec<ModelLiveRecord> = Vec::new();
        let mut current_bytes: usize = 0;

        let flush_page = |pages: &mut Vec<Vec<ModelLiveRecord>>,
                          current: &mut Vec<ModelLiveRecord>,
                          current_bytes: &mut usize| {
            if !current.is_empty() {
                pages.push(std::mem::take(current));
                *current_bytes = 0;
            }
        };

        let push_live_record = |pages: &mut Vec<Vec<ModelLiveRecord>>,
                                current: &mut Vec<ModelLiveRecord>,
                                current_bytes: &mut usize,
                                record: ModelLiveRecord,
                                record_bytes: usize| {
            let sep = usize::from(!current.is_empty());
            if !current.is_empty()
                && *current_bytes + sep + record_bytes > MAX_LIVE_PAGE_RECORD_BYTES
            {
                flush_page(pages, current, current_bytes);
            }
            let sep = usize::from(!current.is_empty());
            current.push(record);
            *current_bytes += sep + record_bytes;
        };

        for (offset_idx, record) in self.records[first_record_idx..].iter().enumerate() {
            let start_frag = if offset_idx == 0 {
                first_frag_offset
            } else {
                0
            };
            if start_frag == 0 {
                let record_bytes = record
                    .json_len()
                    .expect("validated prefix record has bounded JSON size");
                if record_bytes <= MAX_LIVE_PAGE_RECORD_BYTES {
                    push_live_record(
                        &mut pages,
                        &mut current,
                        &mut current_bytes,
                        record.to_live_record(),
                        record_bytes,
                    );
                    continue;
                }
            }
            match record.as_ref() {
                ModelStreamRecord::Event { t, e } => {
                    let record_bytes = event_record_json_len(*t, e)
                        .expect("validated prefix event has bounded JSON size");
                    push_live_record(
                        &mut pages,
                        &mut current,
                        &mut current_bytes,
                        ModelLiveRecord::Event {
                            t: *t,
                            e: e.clone(),
                        },
                        record_bytes,
                    );
                }
                _ => {
                    let (kind, index, t0, dt, s) = record.delta_parts().expect("delta record");
                    let mut elapsed = t0;
                    for &gap in &dt[..start_frag] {
                        elapsed += gap;
                    }
                    let mut run_t0 = 0_u64;
                    let mut run_last_t = 0_u64;
                    let mut run_dt: Vec<u64> = Vec::new();
                    let mut run_s: Vec<String> = Vec::new();
                    let mut run_bytes = 0_usize;

                    let flush_run = |pages: &mut Vec<Vec<ModelLiveRecord>>,
                                     current: &mut Vec<ModelLiveRecord>,
                                     current_bytes: &mut usize,
                                     run_t0: u64,
                                     run_dt: &mut Vec<u64>,
                                     run_s: &mut Vec<String>,
                                     run_bytes: &mut usize| {
                        if !run_s.is_empty() {
                            let rec = kind.into_live_record(
                                index,
                                run_t0,
                                std::mem::take(run_dt),
                                std::mem::take(run_s),
                            );
                            let bytes = *run_bytes;
                            *run_bytes = 0;
                            push_live_record(pages, current, current_bytes, rec, bytes);
                        }
                    };

                    for frag_idx in start_frag..s.len() {
                        if frag_idx > start_frag {
                            elapsed += dt[frag_idx - 1];
                        }
                        let frag = &s[frag_idx];
                        let frag_json = json_escaped_str_len(frag);
                        if frag_json > MAX_LIVE_FRAGMENT_JSON_BYTES {
                            flush_run(
                                &mut pages,
                                &mut current,
                                &mut current_bytes,
                                run_t0,
                                &mut run_dt,
                                &mut run_s,
                                &mut run_bytes,
                            );
                            let parts = split_live_fragment(frag, MAX_LIVE_FRAGMENT_JSON_BYTES);
                            let last_part = parts.len() - 1;
                            for (part_idx, part) in parts.into_iter().enumerate() {
                                let more = part_idx < last_part;
                                let part_bytes =
                                    live_part_json_len(kind, index, elapsed, &part, more);
                                push_live_record(
                                    &mut pages,
                                    &mut current,
                                    &mut current_bytes,
                                    kind.into_live_part(index, elapsed, part, more),
                                    part_bytes,
                                );
                            }
                            continue;
                        }
                        let next_run_bytes = if run_s.is_empty() {
                            kind.run_prefix_len()
                                + u64_decimal_len(u64::from(index))
                                + 6
                                + u64_decimal_len(elapsed)
                                + 6
                                + frag_json
                                + 2
                        } else {
                            let gap = elapsed - run_last_t;
                            let dt_add = if run_dt.is_empty() {
                                8 + u64_decimal_len(gap)
                            } else {
                                1 + u64_decimal_len(gap)
                            };
                            run_bytes + dt_add + 1 + frag_json
                        };
                        let sep = usize::from(!current.is_empty());
                        if !run_s.is_empty()
                            && (current_bytes + sep + next_run_bytes > MAX_LIVE_PAGE_RECORD_BYTES)
                        {
                            flush_run(
                                &mut pages,
                                &mut current,
                                &mut current_bytes,
                                run_t0,
                                &mut run_dt,
                                &mut run_s,
                                &mut run_bytes,
                            );
                        }
                        if run_s.is_empty() {
                            let single_bytes = kind.run_prefix_len()
                                + u64_decimal_len(u64::from(index))
                                + 6
                                + u64_decimal_len(elapsed)
                                + 6
                                + frag_json
                                + 2;
                            if !current.is_empty()
                                && current_bytes + 1 + single_bytes > MAX_LIVE_PAGE_RECORD_BYTES
                            {
                                flush_page(&mut pages, &mut current, &mut current_bytes);
                            }
                            run_t0 = elapsed;
                            run_last_t = elapsed;
                            run_s.push(frag.clone());
                            run_bytes = single_bytes;
                        } else {
                            let gap = elapsed - run_last_t;
                            let dt_add = if run_dt.is_empty() {
                                8 + u64_decimal_len(gap)
                            } else {
                                1 + u64_decimal_len(gap)
                            };
                            run_dt.push(gap);
                            run_s.push(frag.clone());
                            run_last_t = elapsed;
                            run_bytes += dt_add + 1 + frag_json;
                        }
                    }
                    flush_run(
                        &mut pages,
                        &mut current,
                        &mut current_bytes,
                        run_t0,
                        &mut run_dt,
                        &mut run_s,
                        &mut run_bytes,
                    );
                }
            }
        }
        flush_page(&mut pages, &mut current, &mut current_bytes);
        pages
    }

    /// Original event count, used to anchor incremental live deltas and suppress duplicates.
    pub fn event_count(&self) -> u64 {
        self.events
    }

    /// Encoded JSON payload size charged to observers.
    pub fn encoded_len(&self) -> usize {
        STREAM_ENVELOPE_BASE_BYTES + self.records_json_bytes
    }

    /// Lossless normalized events in their original order.
    pub fn events(&self) -> impl Iterator<Item = Result<(u64, LanguageEvent)>> + '_ {
        RecordEvents::new(RecordSlice::Shared(&self.records))
    }

    /// Resumes at a previously delivered event boundary in this same attempt.
    pub fn events_after<'a>(
        &'a self,
        cursor: &'a mut ModelEventCursor,
    ) -> impl Iterator<Item = Result<(u64, LanguageEvent)>> + 'a {
        events_after(RecordSlice::Shared(&self.records), &self.starts, cursor)
    }
}

/// Incremental external-prefix validation. A failed decoder must be discarded.
#[derive(Debug, Default)]
pub struct ModelPrefixDecoder {
    builder: ModelAttemptBuilder,
    partial: Option<(DeltaKind, u32, u64, String)>,
    failed: bool,
}

impl ModelPrefixDecoder {
    /// Number of accepted original normalized events, for exact transport continuity checks.
    pub fn event_count(&self) -> u64 {
        self.builder.events
    }

    /// Appends one bounded live JSON page; validates stream grammar incrementally.
    pub fn append(&mut self, records: &[ModelLiveRecord], max_encoded_bytes: usize) -> Result<()> {
        if self.failed {
            return Err(invalid("decoder previously failed"));
        }
        let result = self.append_inner(records, max_encoded_bytes);
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    fn append_inner(
        &mut self,
        records: &[ModelLiveRecord],
        max_encoded_bytes: usize,
    ) -> Result<()> {
        for record in records {
            match record {
                ModelLiveRecord::TextPart { i, t, s, more } => {
                    self.append_part(DeltaKind::Text, *i, *t, s, *more, max_encoded_bytes)?;
                }
                ModelLiveRecord::ReasoningPart { i, t, s, more } => {
                    self.append_part(DeltaKind::Reasoning, *i, *t, s, *more, max_encoded_bytes)?;
                }
                ModelLiveRecord::ToolArgsPart { i, t, s, more } => {
                    self.append_part(DeltaKind::ToolArgs, *i, *t, s, *more, max_encoded_bytes)?;
                }
                ModelLiveRecord::Text { i, t0, dt, s } => {
                    self.append_run(DeltaKind::Text, *i, *t0, dt, s, max_encoded_bytes)?;
                }
                ModelLiveRecord::Reasoning { i, t0, dt, s } => {
                    self.append_run(DeltaKind::Reasoning, *i, *t0, dt, s, max_encoded_bytes)?;
                }
                ModelLiveRecord::ToolArgs { i, t0, dt, s } => {
                    self.append_run(DeltaKind::ToolArgs, *i, *t0, dt, s, max_encoded_bytes)?;
                }
                ModelLiveRecord::Event { t, e } => {
                    if self.partial.is_some() {
                        return Err(invalid("unterminated delta part before event"));
                    }
                    if matches!(e, LanguageEvent::ContentDelta { .. }) {
                        return Err(invalid("content delta must use a packed delta run"));
                    }
                    self.push_bounded(*t, e, max_encoded_bytes)?;
                }
            }
        }
        Ok(())
    }

    fn append_part(
        &mut self,
        kind: DeltaKind,
        index: u32,
        t: u64,
        slice: &str,
        more: bool,
        max_encoded_bytes: usize,
    ) -> Result<()> {
        if slice.is_empty() {
            return Err(invalid("empty delta part"));
        }
        let buf = match &mut self.partial {
            Some((cur_kind, cur_index, cur_t, buf)) => {
                if (*cur_kind, *cur_index, *cur_t) != (kind, index, t) {
                    return Err(invalid("mismatched delta part continuation"));
                }
                buf
            }
            slot @ None => {
                *slot = Some((kind, index, t, String::new()));
                &mut slot.as_mut().expect("just inserted").3
            }
        };
        if buf.len().saturating_add(slice.len()) > STREAM_BYTES
            || self
                .builder
                .encoded_len()
                .saturating_add(buf.len())
                .saturating_add(slice.len())
                > max_encoded_bytes
        {
            return Err(invalid("prefix capacity exceeded"));
        }
        buf.push_str(slice);
        if !more {
            let (kind, index, t, full) = self.partial.take().expect("active partial");
            let event = LanguageEvent::ContentDelta {
                index,
                delta: kind.into_delta(full),
            };
            self.push_bounded(t, &event, max_encoded_bytes)?;
        }
        Ok(())
    }

    fn append_run(
        &mut self,
        kind: DeltaKind,
        index: u32,
        t0: u64,
        dt: &[u64],
        s: &[String],
        max_encoded_bytes: usize,
    ) -> Result<()> {
        if self.partial.is_some() {
            return Err(invalid("unterminated delta part before delta run"));
        }
        if s.is_empty() || dt.len() != s.len() - 1 {
            return Err(invalid("malformed live delta run"));
        }
        let mut elapsed = t0;
        for (frag_idx, frag) in s.iter().enumerate() {
            if frag_idx > 0 {
                elapsed = elapsed
                    .checked_add(dt[frag_idx - 1])
                    .ok_or_else(|| invalid("clock overflow"))?;
            }
            let event = LanguageEvent::ContentDelta {
                index,
                delta: kind.into_delta(frag.clone()),
            };
            self.push_bounded(elapsed, &event, max_encoded_bytes)?;
        }
        Ok(())
    }

    fn push_bounded(
        &mut self,
        elapsed_ms: u64,
        event: &LanguageEvent,
        max_encoded_bytes: usize,
    ) -> Result<()> {
        self.builder.push(elapsed_ms, event)?;
        if self.builder.encoded_len() > max_encoded_bytes {
            return Err(invalid("prefix capacity exceeded"));
        }
        Ok(())
    }

    /// Verifies complete fragment reassembly and exact event count, then shares the prefix.
    pub fn prefix(&mut self, expected_events: u64) -> Result<ModelAttemptPrefix> {
        if self.failed {
            return Err(invalid("decoder previously failed"));
        }
        if self.partial.is_some() {
            self.failed = true;
            return Err(invalid("unterminated delta part at snapshot boundary"));
        }
        if self.builder.events != expected_events {
            self.failed = true;
            return Err(invalid("prefix event count differs"));
        }
        Ok(self.builder.prefix())
    }
}

#[derive(Debug)]
struct OpenDeltaRun {
    kind: DeltaKind,
    index: u32,
    start_event: u64,
    t0: u64,
    last_t: u64,
    dt: Vec<u64>,
    s: Vec<String>,
    json_bytes: usize,
}

impl OpenDeltaRun {
    fn to_record(&self) -> ModelStreamRecord {
        self.kind
            .into_stream_record(self.index, self.t0, self.dt.clone(), self.s.clone())
    }

    fn into_record(self) -> ModelStreamRecord {
        self.kind
            .into_stream_record(self.index, self.t0, self.dt, self.s)
    }
}

/// An admitted attempt's compact accumulator. Capacity refusal leaves the accepted prefix intact.
#[derive(Debug, Default)]
pub struct ModelAttemptBuilder {
    sealed: Vec<Arc<ModelStreamRecord>>,
    sealed_starts: Vec<u64>,
    sealed_json_bytes: usize,
    open: Option<OpenDeltaRun>,
    elapsed_ms: u64,
    validator: LanguageStreamValidator,
    events: u64,
}

impl ModelAttemptBuilder {
    /// Starts an empty admitted attempt.
    pub fn new() -> Self {
        Self::default()
    }

    fn current_records_json_bytes(&self) -> usize {
        match &self.open {
            Some(open) => {
                self.sealed_json_bytes + usize::from(!self.sealed.is_empty()) + open.json_bytes
            }
            None => self.sealed_json_bytes,
        }
    }

    fn encoded_len(&self) -> usize {
        STREAM_ENVELOPE_BASE_BYTES + self.current_records_json_bytes()
    }

    /// Appends exactly one original event and its clock offset.
    pub fn push(&mut self, elapsed_ms: u64, event: &LanguageEvent) -> Result<()> {
        if elapsed_ms < self.elapsed_ms {
            return Err(invalid("clock moved backwards"));
        }
        let maximum = STREAM_BYTES
            - if is_terminal(event) {
                0
            } else {
                MODEL_ATTEMPT_TERMINAL_RESERVE
            };

        match event {
            LanguageEvent::ContentDelta { index, delta } => {
                let (kind, text) = match delta {
                    ContentDelta::Text(text) => (DeltaKind::Text, text),
                    ContentDelta::Reasoning(text) => (DeltaKind::Reasoning, text),
                    ContentDelta::ToolArguments(text) => (DeltaKind::ToolArgs, text),
                };
                let frag_json = json_escaped_str_len(text);
                let extends_open = self.open.as_ref().is_some_and(|open| {
                    open.kind == kind
                        && open.index == *index
                        && open.json_bytes < MAX_OPEN_RUN_BYTES
                        && open.s.len() < MAX_OPEN_RUN_FRAGMENTS
                });
                let next_records_bytes = if extends_open {
                    let open = self.open.as_ref().expect("checked");
                    let gap = elapsed_ms - open.last_t;
                    let dt_add = if open.dt.is_empty() {
                        8 + u64_decimal_len(gap)
                    } else {
                        1 + u64_decimal_len(gap)
                    };
                    self.current_records_json_bytes()
                        .checked_add(dt_add)
                        .and_then(|n| n.checked_add(1))
                        .and_then(|n| n.checked_add(frag_json))
                        .ok_or_else(|| invalid("size overflow"))?
                } else {
                    let new_run_bytes = kind.run_prefix_len()
                        + u64_decimal_len(u64::from(*index))
                        + 6
                        + u64_decimal_len(elapsed_ms)
                        + 6
                        + frag_json
                        + 2;
                    let has_existing = !self.sealed.is_empty() || self.open.is_some();
                    self.current_records_json_bytes()
                        .checked_add(usize::from(has_existing))
                        .and_then(|n| n.checked_add(new_run_bytes))
                        .ok_or_else(|| invalid("size overflow"))?
                };
                let next_encoded = STREAM_ENVELOPE_BASE_BYTES
                    .checked_add(next_records_bytes)
                    .ok_or_else(|| invalid("size overflow"))?;
                if next_encoded > maximum {
                    return Err(SessionError::TooLarge {
                        kind: "model_output.capacity",
                        maximum,
                        actual: next_encoded,
                    });
                }
                self.validator
                    .push(event)
                    .map_err(|error| invalid(error.to_string()))?;

                if extends_open {
                    let open = self.open.as_mut().expect("checked");
                    let gap = elapsed_ms - open.last_t;
                    let dt_add = if open.dt.is_empty() {
                        8 + u64_decimal_len(gap)
                    } else {
                        1 + u64_decimal_len(gap)
                    };
                    open.dt.push(gap);
                    open.s.push(text.clone());
                    open.last_t = elapsed_ms;
                    open.json_bytes += dt_add + 1 + frag_json;
                    if open.json_bytes >= MAX_OPEN_RUN_BYTES
                        || open.s.len() >= MAX_OPEN_RUN_FRAGMENTS
                    {
                        self.seal_open();
                    }
                } else {
                    self.seal_open();
                    let run_bytes = kind.run_prefix_len()
                        + u64_decimal_len(u64::from(*index))
                        + 6
                        + u64_decimal_len(elapsed_ms)
                        + 6
                        + frag_json
                        + 2;
                    self.open = Some(OpenDeltaRun {
                        kind,
                        index: *index,
                        start_event: self.events,
                        t0: elapsed_ms,
                        last_t: elapsed_ms,
                        dt: Vec::new(),
                        s: vec![text.clone()],
                        json_bytes: run_bytes,
                    });
                    if run_bytes >= MAX_OPEN_RUN_BYTES {
                        self.seal_open();
                    }
                }
            }
            event => {
                // Bound structured fields before computing their compact JSON length.
                event
                    .validate()
                    .map_err(|error| invalid(error.to_string()))?;
                let record_bytes = event_record_json_len(elapsed_ms, event)?;
                let has_existing = !self.sealed.is_empty() || self.open.is_some();
                let next_records_bytes = self
                    .current_records_json_bytes()
                    .checked_add(usize::from(has_existing))
                    .and_then(|n| n.checked_add(record_bytes))
                    .ok_or_else(|| invalid("size overflow"))?;
                let next_encoded = STREAM_ENVELOPE_BASE_BYTES
                    .checked_add(next_records_bytes)
                    .ok_or_else(|| invalid("size overflow"))?;
                if next_encoded > maximum {
                    return Err(SessionError::TooLarge {
                        kind: "model_output.capacity",
                        maximum,
                        actual: next_encoded,
                    });
                }
                self.validator
                    .push(event)
                    .map_err(|error| invalid(error.to_string()))?;
                self.seal_open();
                let sep = usize::from(!self.sealed.is_empty());
                self.sealed.push(Arc::new(ModelStreamRecord::Event {
                    t: elapsed_ms,
                    e: event.clone(),
                }));
                self.sealed_starts.push(self.events);
                self.sealed_json_bytes += sep + record_bytes;
            }
        }
        self.elapsed_ms = elapsed_ms;
        self.events += 1;
        Ok(())
    }

    fn seal_open(&mut self) {
        let Some(open) = self.open.take() else {
            return;
        };
        let sep = usize::from(!self.sealed.is_empty());
        let bytes = open.json_bytes;
        let start = open.start_event;
        self.sealed.push(Arc::new(open.into_record()));
        self.sealed_starts.push(start);
        self.sealed_json_bytes += sep + bytes;
    }

    /// Takes a stable prefix while sharing every sealed record via `Arc`.
    pub fn prefix(&self) -> ModelAttemptPrefix {
        let mut records = Vec::with_capacity(self.sealed.len() + usize::from(self.open.is_some()));
        records.extend(self.sealed.iter().cloned());
        let mut starts =
            Vec::with_capacity(self.sealed_starts.len() + usize::from(self.open.is_some()));
        starts.extend_from_slice(&self.sealed_starts);
        if let Some(open) = &self.open {
            records.push(Arc::new(open.to_record()));
            starts.push(open.start_event);
        }
        ModelAttemptPrefix {
            records,
            starts,
            events: self.events,
            records_json_bytes: self.current_records_json_bytes(),
        }
    }

    /// Seals an incrementally validated stream for durable publication.
    pub fn finish(self, retain_context: bool) -> Result<ModelAttemptLog> {
        self.finish_with_retry(retain_context, None)
    }

    /// Seals the terminal event and the executor's retry decision atomically,
    /// coalescing adjacent same-`(kind, index)` delta runs for compact durable storage.
    pub fn finish_with_retry(
        mut self,
        retain_context: bool,
        scheduled_retry: Option<ScheduledModelRetry>,
    ) -> Result<ModelAttemptLog> {
        self.seal_open();
        let mut coalesced: Vec<ModelStreamRecord> = Vec::with_capacity(self.sealed.len());
        let mut starts: Vec<u64> = Vec::with_capacity(self.sealed.len());
        let mut last_elapsed = 0_u64;
        let mut event_total = 0_u64;

        for arc_rec in self.sealed {
            let rec = Arc::unwrap_or_clone(arc_rec);
            let rec_events = rec.event_count() as u64;
            let merged = match (coalesced.last_mut(), &rec) {
                (Some(prev), next)
                    if prev.delta_key().is_some() && prev.delta_key() == next.delta_key() =>
                {
                    true
                }
                _ => false,
            };
            if merged {
                let prev = coalesced.last_mut().expect("checked");
                match (prev, rec) {
                    (
                        ModelStreamRecord::Text {
                            dt: p_dt, s: p_s, ..
                        },
                        ModelStreamRecord::Text {
                            t0: n_t0,
                            dt: mut n_dt,
                            s: mut n_s,
                            ..
                        },
                    )
                    | (
                        ModelStreamRecord::Reasoning {
                            dt: p_dt, s: p_s, ..
                        },
                        ModelStreamRecord::Reasoning {
                            t0: n_t0,
                            dt: mut n_dt,
                            s: mut n_s,
                            ..
                        },
                    )
                    | (
                        ModelStreamRecord::ToolArgs {
                            dt: p_dt, s: p_s, ..
                        },
                        ModelStreamRecord::ToolArgs {
                            t0: n_t0,
                            dt: mut n_dt,
                            s: mut n_s,
                            ..
                        },
                    ) => {
                        let join_gap = n_t0 - last_elapsed;
                        last_elapsed = n_t0 + n_dt.iter().copied().sum::<u64>();
                        p_dt.push(join_gap);
                        p_dt.append(&mut n_dt);
                        p_s.append(&mut n_s);
                    }
                    _ => unreachable!("matching delta kinds"),
                }
            } else {
                last_elapsed = match &rec {
                    ModelStreamRecord::Event { t, .. } => *t,
                    _ => {
                        let (_, _, t0, dt, _) = rec.delta_parts().expect("delta record");
                        t0 + dt.iter().copied().sum::<u64>()
                    }
                };
                starts.push(event_total);
                coalesced.push(rec);
            }
            event_total += rec_events;
        }
        ModelAttemptLog::from_validated_stream(
            StreamData {
                v: 2,
                retain_context,
                scheduled_retry,
                records: coalesced,
            },
            starts,
        )
    }
}

fn is_terminal(event: &LanguageEvent) -> bool {
    matches!(
        event,
        LanguageEvent::Finished { .. } | LanguageEvent::Failed { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_ai_protocol::{
        AiError, ContentStart, DispatchStatus, ErrorKind, ErrorPhase, FinishReason,
    };

    #[test]
    fn json_escaped_str_len_and_record_len_match_serde_json_exactly() {
        let samples = [
            "",
            "hello",
            "\"quoted\\path\"\n\r\t\x08\x0c",
            "\x00\x01\x1f",
            "界🦀こんにちは世界",
            "line1\n\x07\x1b[31mred\x1b[0m",
        ];
        for sample in samples {
            assert_eq!(
                json_escaped_str_len(sample),
                serde_json::to_string(sample).unwrap().len(),
                "sample={sample:?}"
            );
        }
        let records = [
            ModelStreamRecord::Text {
                i: 0,
                t0: 0,
                dt: vec![],
                s: vec!["a".into()],
            },
            ModelStreamRecord::Reasoning {
                i: 12,
                t0: 100,
                dt: vec![0, 5, 1024],
                s: vec!["x".into(), "\"y\"".into(), "\x01".into(), "界🦀".into()],
            },
            ModelStreamRecord::ToolArgs {
                i: 3,
                t0: 7,
                dt: vec![1],
                s: vec!["{\"a\":".into(), "1}".into()],
            },
            ModelStreamRecord::Event {
                t: 99,
                e: LanguageEvent::ContentFinished { index: 0 },
            },
        ];
        for record in &records {
            assert_eq!(
                record.json_len().unwrap(),
                serde_json::to_vec(record).unwrap().len()
            );
        }
        let data = StreamData {
            v: 2,
            retain_context: false,
            scheduled_retry: None,
            records: records.to_vec(),
        };
        let mut builder = ModelAttemptBuilder::new();
        builder
            .push(
                0,
                &LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        builder
            .push(
                10,
                &LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Text("hello\n\"界\"".into()),
                },
            )
            .unwrap();
        builder
            .push(
                15,
                &LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Text("\x00🦀".into()),
                },
            )
            .unwrap();
        builder
            .push(20, &LanguageEvent::ContentFinished { index: 0 })
            .unwrap();
        builder
            .push(
                25,
                &LanguageEvent::Finished {
                    reason: FinishReason::Stop,
                    replay: None,
                },
            )
            .unwrap();
        let expected_prefix_len = builder.encoded_len();
        let log = builder.finish(false).unwrap();
        assert_eq!(serde_json::to_vec(&log).unwrap().len(), expected_prefix_len);
        assert!(serde_json::to_vec(&data).unwrap().len() > STREAM_ENVELOPE_BASE_BYTES);
    }

    #[test]
    fn prefix_and_durable_admission_reject_the_same_block_type_violation() {
        let mut builder = ModelAttemptBuilder::new();
        builder
            .push(
                0,
                &LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        let mut decoder = ModelPrefixDecoder::default();
        let first = builder.prefix();
        for page in first.live_pages_after(0) {
            decoder.append(&page, MAXIMUM_MODEL_ATTEMPT_BYTES).unwrap();
        }
        assert_eq!(decoder.prefix(1).unwrap().events().count(), 1);
        let mismatch = LanguageEvent::ContentDelta {
            index: 0,
            delta: ContentDelta::Reasoning("x".into()),
        };
        assert!(
            builder
                .push(1, &mismatch)
                .unwrap_err()
                .to_string()
                .contains("block type")
        );
        assert_eq!(builder.prefix(), first);

        let wrong = ModelLiveRecord::Reasoning {
            i: 0,
            t0: 1,
            dt: vec![],
            s: vec!["x".into()],
        };
        assert!(
            decoder
                .append(&[wrong], MAXIMUM_MODEL_ATTEMPT_BYTES)
                .unwrap_err()
                .to_string()
                .contains("block type")
        );
        assert!(decoder.prefix(2).is_err());

        let durable = serde_json::json!({
            "v": 2,
            "retain_context": true,
            "records": [
                {"k": "event", "t": 0, "e": {"type": "content_started", "index": 0, "content": {"type": "text"}}},
                {"k": "reasoning", "i": 0, "t0": 1, "s": ["x"]},
                {"k": "event", "t": 2, "e": {"type": "finished", "reason": "stop", "replay": null}}
            ]
        });
        assert!(
            serde_json::from_value::<ModelAttemptLog>(durable)
                .unwrap_err()
                .to_string()
                .contains("block type")
        );
    }

    #[test]
    fn suffix_page_boundaries_are_checked_before_indexing() {
        let mut builder = ModelAttemptBuilder::new();
        builder
            .push(
                0,
                &LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        let prefix = builder.prefix();
        assert_eq!(prefix.live_pages_after(0).len(), 1);
        assert!(prefix.live_pages_after(prefix.event_count()).is_empty());
        assert!(
            std::panic::catch_unwind(|| prefix.live_pages_after(prefix.event_count() + 1)).is_err()
        );
    }

    #[test]
    fn oversized_fragment_splits_across_live_pages_and_reassembles_identically() {
        let mut builder = ModelAttemptBuilder::new();
        builder
            .push(
                0,
                &LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        let big = "界🦀".repeat(MAX_LIVE_PAGE_RECORD_BYTES * 3 / 7 + 1);
        let event = LanguageEvent::ContentDelta {
            index: 0,
            delta: ContentDelta::Text(big),
        };
        builder.push(127, &event).unwrap();
        let prefix = builder.prefix();
        let pages = prefix.live_pages_after(0);
        assert!(pages.len() > 3);
        let mut decoder = ModelPrefixDecoder::default();
        for page in &pages {
            assert!(serde_json::to_vec(page).unwrap().len() <= MAX_LIVE_PAGE_RECORD_BYTES + 128);
            decoder
                .append(page, MAXIMUM_MODEL_ATTEMPT_BYTES + 4096)
                .unwrap();
        }
        assert_eq!(decoder.prefix(2).unwrap(), prefix);

        // Unterminated part fails closed at snapshot boundary.
        let mut partial = ModelPrefixDecoder::default();
        partial
            .append(&pages[0], MAXIMUM_MODEL_ATTEMPT_BYTES + 4096)
            .unwrap();
        if pages[0]
            .iter()
            .any(|r| matches!(r, ModelLiveRecord::TextPart { more: true, .. }))
        {
            assert!(partial.prefix(2).is_err());
        }
    }

    #[test]
    fn durable_decoder_rejects_uncoalesced_runs_delta_events_and_invalid_version() {
        let uncoalesced = serde_json::json!({
            "v": 2,
            "retain_context": true,
            "records": [
                {"k": "event", "t": 0, "e": {"type": "content_started", "index": 0, "content": {"type": "text"}}},
                {"k": "text", "i": 0, "t0": 1, "s": ["a"]},
                {"k": "text", "i": 0, "t0": 2, "s": ["b"]},
                {"k": "event", "t": 3, "e": {"type": "content_finished", "index": 0}},
                {"k": "event", "t": 4, "e": {"type": "finished", "reason": "stop", "replay": null}}
            ]
        });
        assert!(serde_json::from_value::<ModelAttemptLog>(uncoalesced).is_err());

        let delta_in_event = serde_json::json!({
            "v": 2,
            "retain_context": true,
            "records": [
                {"k": "event", "t": 0, "e": {"type": "content_started", "index": 0, "content": {"type": "text"}}},
                {"k": "event", "t": 1, "e": {"type": "content_delta", "index": 0, "delta": {"type": "text", "value": "a"}}},
                {"k": "event", "t": 2, "e": {"type": "finished", "reason": "stop", "replay": null}}
            ]
        });
        assert!(serde_json::from_value::<ModelAttemptLog>(delta_in_event).is_err());

        let old_v1 = serde_json::json!({
            "v": 1,
            "retain_context": true,
            "records": [
                {"k": "event", "t": 0, "e": {"type": "finished", "reason": "stop", "replay": null}}
            ]
        });
        assert!(serde_json::from_value::<ModelAttemptLog>(old_v1).is_err());

        let bad_index = serde_json::json!({
            "v": 2,
            "retain_context": true,
            "records": [
                {"k": "event", "t": 0, "e": {"type": "content_started", "index": 65536, "content": {"type": "text"}}},
                {"k": "event", "t": 1, "e": {"type": "finished", "reason": "max_tokens", "replay": null}}
            ]
        });
        assert!(serde_json::from_value::<ModelAttemptLog>(bad_index).is_err());
    }

    #[test]
    fn payload_crossing_multiple_pages_preserves_unicode_and_cursor() {
        let mut builder = ModelAttemptBuilder::new();
        builder
            .push(
                0,
                &LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        let mut cursor = ModelEventCursor::default();
        assert_eq!(builder.prefix().events_after(&mut cursor).count(), 1);
        let event = LanguageEvent::ContentDelta {
            index: 0,
            delta: ContentDelta::Text("界🦀".repeat(MAX_LIVE_PAGE_RECORD_BYTES * 3 / 7 + 1)),
        };
        builder.push(127, &event).unwrap();
        let prefix = builder.prefix();
        assert!(prefix.live_pages_after(0).len() > 3);
        assert_eq!(
            prefix
                .events_after(&mut cursor)
                .collect::<Result<Vec<_>>>()
                .unwrap(),
            vec![(127, event)]
        );
        assert_eq!(prefix.events_after(&mut cursor).count(), 0);
        builder
            .push(128, &LanguageEvent::ContentFinished { index: 0 })
            .unwrap();
        builder
            .push(
                16_384,
                &LanguageEvent::Finished {
                    reason: FinishReason::Stop,
                    replay: None,
                },
            )
            .unwrap();
        let log = builder.finish(true).unwrap();
        let decoded: ModelAttemptLog =
            serde_json::from_slice(&serde_json::to_vec(&log).unwrap()).unwrap();
        assert_eq!(decoded, log);
        assert_eq!(
            decoded
                .events_after(&mut cursor)
                .collect::<Result<Vec<_>>>()
                .unwrap()
                .iter()
                .map(|(at, _)| *at)
                .collect::<Vec<_>>(),
            vec![128, 16_384]
        );
        assert_eq!(cursor.event_count(), 4);
    }

    #[test]
    fn prefix_cursor_resumes_across_tail_growth_sealing_and_durable_coalescing() {
        let mut builder = ModelAttemptBuilder::new();
        builder
            .push(
                0,
                &LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        let mut cursor = ModelEventCursor::default();
        assert_eq!(builder.prefix().events_after(&mut cursor).count(), 1);
        for batch in 0..50 {
            for offset in 0..1000 {
                builder
                    .push(
                        batch * 1000 + offset,
                        &LanguageEvent::ContentDelta {
                            index: 0,
                            delta: ContentDelta::Text("界🙂".into()),
                        },
                    )
                    .unwrap();
            }
            let prefix = builder.prefix();
            let values = prefix
                .events_after(&mut cursor)
                .collect::<Result<Vec<_>>>()
                .unwrap();
            assert_eq!(values.len(), 1000);
            assert_eq!(values[0].0, batch * 1000);
            assert_eq!(values[999].0, batch * 1000 + 999);
            assert_eq!(prefix.events_after(&mut cursor).count(), 0);
        }
        builder
            .push(50_000, &LanguageEvent::ContentFinished { index: 0 })
            .unwrap();
        builder
            .push(
                50_001,
                &LanguageEvent::Finished {
                    reason: FinishReason::Stop,
                    replay: None,
                },
            )
            .unwrap();
        let log = builder.finish(true).unwrap();
        // Adjacent runs coalesced into a single Text record plus 3 structural events.
        assert_eq!(log.0.data.records.len(), 4);
        assert_eq!(
            log.events_after(&mut cursor)
                .collect::<Result<Vec<_>>>()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(cursor.event_count(), 50_003);
    }

    #[test]
    fn incomplete_terminals_keep_open_text_and_tool_arguments_as_evidence() {
        for reason in [FinishReason::MaxTokens, FinishReason::Cancelled] {
            let mut builder = ModelAttemptBuilder::new();
            builder
                .push(
                    0,
                    &LanguageEvent::ContentStarted {
                        index: 0,
                        content: ContentStart::Text,
                    },
                )
                .unwrap();
            builder
                .push(
                    1,
                    &LanguageEvent::ContentDelta {
                        index: 0,
                        delta: ContentDelta::Text("partial".into()),
                    },
                )
                .unwrap();
            builder
                .push(
                    2,
                    &LanguageEvent::Finished {
                        reason,
                        replay: None,
                    },
                )
                .unwrap();
            let log = builder.finish(true).unwrap();
            assert_eq!(log.events().count(), 3);
        }
    }

    #[test]
    fn corpus_equivalence_covers_cancel_failed_retry_tool_calls_and_extraction() {
        // 1. Tool calls + reasoning + text roundtrip and extraction.
        let tool_events = vec![
            (
                0,
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Reasoning,
                },
            ),
            (
                5,
                LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Reasoning("plan ".into()),
                },
            ),
            (
                9,
                LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Reasoning("step".into()),
                },
            ),
            (10, LanguageEvent::ContentFinished { index: 0 }),
            (
                11,
                LanguageEvent::ContentStarted {
                    index: 1,
                    content: ContentStart::Text,
                },
            ),
            (
                15,
                LanguageEvent::ContentDelta {
                    index: 1,
                    delta: ContentDelta::Text("Running tool.".into()),
                },
            ),
            (16, LanguageEvent::ContentFinished { index: 1 }),
            (
                20,
                LanguageEvent::ContentStarted {
                    index: 2,
                    content: ContentStart::ToolCall {
                        id: "call_1".into(),
                        name: "read_file".into(),
                        kind: rsi_ai_protocol::ToolCallKind::Function,
                    },
                },
            ),
            (
                22,
                LanguageEvent::ContentDelta {
                    index: 2,
                    delta: ContentDelta::ToolArguments("{\"path\":".into()),
                },
            ),
            (
                25,
                LanguageEvent::ContentDelta {
                    index: 2,
                    delta: ContentDelta::ToolArguments("\"README.md\"}".into()),
                },
            ),
            (30, LanguageEvent::ContentFinished { index: 2 }),
            (
                35,
                LanguageEvent::Finished {
                    reason: FinishReason::ToolCalls,
                    replay: None,
                },
            ),
        ];
        let log = ModelAttemptLog::from_events(tool_events.clone(), true).unwrap();
        assert_eq!(
            log.extract_visible_text_and_reasoning(),
            ("Running tool.".into(), "plan step".into())
        );
        let wire = serde_json::to_vec(&log).unwrap();
        let decoded: ModelAttemptLog = serde_json::from_slice(&wire).unwrap();
        let trusted: ModelAttemptLog =
            with_trusted_durable_decode(|| serde_json::from_slice(&wire).unwrap());
        assert_eq!(decoded, log);
        assert_eq!(trusted, log);
        assert_eq!(trusted.first_output_ms(), Some(5));
        assert_eq!(trusted.elapsed_ms(), 35);
        assert_eq!(trusted.usage(), None);
        assert_eq!(
            decoded.events().collect::<Result<Vec<_>>>().unwrap(),
            tool_events
        );

        // 2. Failed attempt with scheduled retry.
        let mut retry_builder = ModelAttemptBuilder::new();
        let usage = TokenUsage::new(400, 0, Some(240), None, None).unwrap();
        retry_builder
            .push(10, &LanguageEvent::Usage { usage })
            .unwrap();
        let err = AiError::new(
            ErrorKind::RateLimited,
            ErrorPhase::Stream,
            DispatchStatus::Dispatched,
            "provider.rate_limit",
        )
        .unwrap();
        retry_builder
            .push(
                12,
                &LanguageEvent::Failed {
                    error: err,
                    replay: None,
                },
            )
            .unwrap();
        let retry = ScheduledModelRetry {
            effect_id: crate::EffectId::new("attempt-2").unwrap(),
            number: 1,
            delay_ms: 500,
        };
        let retry_log = retry_builder
            .finish_with_retry(false, Some(retry.clone()))
            .unwrap();
        let retry_decoded: ModelAttemptLog =
            serde_json::from_slice(&serde_json::to_vec(&retry_log).unwrap()).unwrap();
        assert_eq!(retry_decoded.first_output_ms(), None);
        assert_eq!(retry_decoded.elapsed_ms(), 12);
        assert_eq!(retry_decoded.usage(), Some(usage));
        assert_eq!(retry_decoded.scheduled_retry(), Some(&retry));
        assert!(!retry_decoded.retain_context());
    }

    #[test]
    fn million_fragments_roundtrip_with_unicode_and_exact_clock_offsets() {
        let mut builder = ModelAttemptBuilder::new();
        builder
            .push(
                0,
                &LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        for ordinal in 0..1_048_577 {
            builder
                .push(
                    ordinal,
                    &LanguageEvent::ContentDelta {
                        index: 0,
                        delta: ContentDelta::Text("界".into()),
                    },
                )
                .unwrap();
        }
        builder
            .push(1_048_577, &LanguageEvent::ContentFinished { index: 0 })
            .unwrap();
        builder
            .push(
                u64::MAX,
                &LanguageEvent::Finished {
                    reason: FinishReason::Stop,
                    replay: None,
                },
            )
            .unwrap();
        let log = builder.finish(true).unwrap();
        let bytes = serde_json::to_vec(&log).unwrap();
        assert!(bytes.len() < 12 * 1024 * 1024);
        let decoded: ModelAttemptLog = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded, log);
        let mut events = decoded.events();
        assert_eq!(events.next().unwrap().unwrap().0, 0);
        for ordinal in 0..1_048_577 {
            assert_eq!(
                events.next().unwrap().unwrap(),
                (
                    ordinal,
                    LanguageEvent::ContentDelta {
                        index: 0,
                        delta: ContentDelta::Text("界".into())
                    }
                )
            );
        }
        assert_eq!(events.next().unwrap().unwrap().0, 1_048_577);
        assert_eq!(events.next().unwrap().unwrap().0, u64::MAX);
        assert!(events.next().is_none());
    }

    #[test]
    fn capacity_refusal_keeps_prefix_and_terminal_reserve() {
        let mut builder = ModelAttemptBuilder::new();
        builder
            .push(
                0,
                &LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        let delta = LanguageEvent::ContentDelta {
            index: 0,
            delta: ContentDelta::Text("x".repeat(128 * 1024)),
        };
        let mut accepted = 0;
        while builder.push(1, &delta).is_ok() {
            accepted += 1;
        }
        let error = AiError::new(
            ErrorKind::OutputValidation,
            ErrorPhase::Assemble,
            DispatchStatus::Dispatched,
            "model_output.capacity",
        )
        .unwrap();
        builder
            .push(
                2,
                &LanguageEvent::Failed {
                    error,
                    replay: None,
                },
            )
            .unwrap();
        let log = builder.finish(true).unwrap();
        assert_eq!(log.events().count(), accepted + 2);
        assert!(serde_json::to_vec(&log).unwrap().len() < MAXIMUM_MODEL_ATTEMPT_BYTES);
    }
}
