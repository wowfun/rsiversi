//! Canonical bounded evidence for one model attempt, independent of transport framing.

use crate::{Result, SessionError};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rsi_ai_protocol::{ContentDelta, LanguageEvent, LanguageStreamValidator};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, cell::Cell, collections::BTreeMap, sync::Arc};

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
/// canonical-JSON event re-serialization.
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
/// Maximum encoded block, including its JSON string framing and separator.
pub const MODEL_ATTEMPT_CHUNK_BYTES: usize = 256 * 1024;
const RAW_CHUNK_BYTES: usize = (192 * 1024 - 4) / 4 * 3;
const STREAM_BYTES: usize = MAXIMUM_MODEL_ATTEMPT_BYTES - 4096;

fn invalid(reason: impl Into<String>) -> SessionError {
    SessionError::Invalid(format!("model attempt: {}", reason.into()))
}

#[derive(schemars::JsonSchema, Clone, Debug, PartialEq)]
#[schemars(with = "String")]
struct Chunk(Arc<[u8]>);

fn encoded_stream_len(raw_bytes: usize) -> usize {
    raw_bytes.div_ceil(3) * 4 + raw_bytes.div_ceil(RAW_CHUNK_BYTES) * 3 + 64
}

impl Serialize for Chunk {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(&base64::display::Base64Display::new(&self.0, &STANDARD))
    }
}
impl<'de> Deserialize<'de> for Chunk {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        if text.len() + 3 > MODEL_ATTEMPT_CHUNK_BYTES {
            return Err(serde::de::Error::custom(
                "model attempt block exceeds 256 KiB",
            ));
        }
        let bytes = STANDARD.decode(text).map_err(serde::de::Error::custom)?;
        if bytes.is_empty() || bytes.len() > RAW_CHUNK_BYTES {
            return Err(serde::de::Error::custom("noncanonical model attempt block"));
        }
        Ok(Self(bytes.into()))
    }
}

#[derive(schemars::JsonSchema, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StreamData {
    v: u8,
    retain_context: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scheduled_retry: Option<ScheduledModelRetry>,
    chunks: Vec<Chunk>,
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

/// Validated complete attempt. Clones share immutable encoded blocks.
#[derive(schemars::JsonSchema, Clone, Debug, PartialEq)]
#[schemars(with = "StreamData")]
pub struct ModelAttemptLog {
    data: Arc<StreamData>,
    terminal: Arc<LanguageEvent>,
}
impl Serialize for ModelAttemptLog {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        self.data.serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for ModelAttemptLog {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        Self::validate_data(StreamData::deserialize(d)?, !in_trusted_durable_decode())
            .map_err(serde::de::Error::custom)
    }
}
impl ModelAttemptLog {
    fn validate_data(data: StreamData, check_canonical_json: bool) -> Result<Self> {
        if data.v != 1 {
            return Err(invalid("unsupported version"));
        }
        let (tail, sealed) = data
            .chunks
            .split_last()
            .ok_or_else(|| invalid("empty evidence"))?;
        if sealed.iter().any(|block| block.0.len() != RAW_CHUNK_BYTES) {
            return Err(invalid("noncanonical block"));
        }
        if sealed.len() > STREAM_BYTES / RAW_CHUNK_BYTES
            || encoded_stream_len(sealed.len() * RAW_CHUNK_BYTES + tail.0.len()) > STREAM_BYTES
        {
            return Err(invalid("encoded evidence exceeds 32 MiB"));
        }
        let mut terminal = None;
        if check_canonical_json {
            let mut validator = LanguageStreamValidator::new();
            for event in Events::new(&data.chunks).checking_canonical_json() {
                let (_, event) = event?;
                validator
                    .push(&event)
                    .map_err(|error| invalid(error.to_string()))?;
                if is_terminal(&event) {
                    terminal = Some(event);
                }
            }
            validator
                .finish()
                .map_err(|error| invalid(error.to_string()))?;
        } else {
            for event in Events::new(&data.chunks) {
                let (_, event) = event?;
                if is_terminal(&event) {
                    terminal = Some(event);
                }
            }
        }
        Self::from_validated_stream(data, terminal)
    }

    /// Extracts visible assistant text and reasoning in ascending content-block
    /// index order in one pass without intermediate Base64 or JSON re-encoding.
    pub fn extract_visible_text_and_reasoning(&self) -> Result<(String, String)> {
        enum BlockKind {
            Text,
            Reasoning,
        }
        let mut blocks: BTreeMap<u32, (BlockKind, String)> = BTreeMap::new();
        for event in Events::new(&self.data.chunks) {
            let (_, event) = event?;
            match event {
                LanguageEvent::ContentStarted { index, content } => match content {
                    rsi_ai_protocol::ContentStart::Text => {
                        blocks.insert(index, (BlockKind::Text, String::new()));
                    }
                    rsi_ai_protocol::ContentStart::Reasoning => {
                        blocks.insert(index, (BlockKind::Reasoning, String::new()));
                    }
                    rsi_ai_protocol::ContentStart::ToolCall { .. } => {}
                },
                LanguageEvent::ContentDelta { index, delta } => match delta {
                    ContentDelta::Text(chunk) => {
                        blocks
                            .entry(index)
                            .or_insert_with(|| (BlockKind::Text, String::new()))
                            .1
                            .push_str(&chunk);
                    }
                    ContentDelta::Reasoning(chunk) => {
                        blocks
                            .entry(index)
                            .or_insert_with(|| (BlockKind::Reasoning, String::new()))
                            .1
                            .push_str(&chunk);
                    }
                    ContentDelta::ToolArguments(_) => {}
                },
                _ => {}
            }
        }
        let mut text = String::new();
        let mut reasoning = String::new();
        for (_, (kind, content)) in blocks {
            match kind {
                BlockKind::Text => text.push_str(&content),
                BlockKind::Reasoning => reasoning.push_str(&content),
            }
        }
        Ok((text, reasoning))
    }

    fn from_validated_stream(data: StreamData, terminal: Option<LanguageEvent>) -> Result<Self> {
        let terminal = terminal.ok_or_else(|| invalid("missing terminal event"))?;
        if let Some(retry) = &data.scheduled_retry
            && (data.retain_context
                || !matches!(terminal, LanguageEvent::Failed { .. })
                || !(1..=16).contains(&retry.number)
                || retry.delay_ms > 60_000)
        {
            return Err(invalid("invalid scheduled retry for this settlement"));
        }
        Ok(Self {
            data: Arc::new(data),
            terminal: Arc::new(terminal),
        })
    }

    /// Iterates the lossless normalized events without expanding the whole log.
    pub fn events(&self) -> impl Iterator<Item = Result<(u64, LanguageEvent)>> + '_ {
        Events::new(&self.data.chunks)
    }

    /// Resumes without rescanning previously delivered original events.
    pub fn events_after<'a>(
        &'a self,
        cursor: &'a mut ModelEventCursor,
    ) -> impl Iterator<Item = Result<(u64, LanguageEvent)>> + 'a {
        events_after(&self.data.chunks, cursor)
    }

    /// The exact final event, cached at validation without a second persisted copy.
    pub fn terminal(&self) -> &LanguageEvent {
        &self.terminal
    }

    /// Whether safe partial content enters subsequent model requests.
    pub fn retain_context(&self) -> bool {
        self.data.retain_context
    }

    /// Retry scheduled at settlement, regardless of whether a later attempt ran.
    pub fn scheduled_retry(&self) -> Option<&ScheduledModelRetry> {
        self.data.scheduled_retry.as_ref()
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
    raw_offset: usize,
    elapsed: u64,
    count: u64,
}
impl ModelEventCursor {
    /// Original events already consumed.
    pub fn event_count(&self) -> u64 {
        self.count
    }
}
fn events_after<'a>(
    chunks: &'a [Chunk],
    cursor: &'a mut ModelEventCursor,
) -> impl Iterator<Item = Result<(u64, LanguageEvent)>> + 'a {
    let mut events = Events::at(chunks, cursor);
    std::iter::from_fn(move || {
        let next = events.next()?;
        if next.is_ok() {
            events.advance(cursor);
        }
        Some(next)
    })
}

/// Immutable event-aligned live prefix. Encoded blocks are shared with the accumulator.
#[derive(schemars::JsonSchema, Clone, Debug, Default, PartialEq, Serialize)]
pub struct ModelAttemptPrefix {
    chunks: Vec<Chunk>,
    events: u64,
}
impl ModelAttemptPrefix {
    /// Raw compact bytes, including the current unsealed tail.
    pub fn raw_len(&self) -> usize {
        self.chunks.split_last().map_or(0, |(tail, sealed)| {
            sealed.len() * RAW_CHUNK_BYTES + tail.0.len()
        })
    }

    /// Borrows raw blocks beginning at an exact byte offset in this prefix.
    ///
    /// # Panics
    /// The offset must be within [`Self::raw_len`].
    pub fn raw_pages_after(&self, offset: usize) -> impl Iterator<Item = &[u8]> {
        assert!(offset <= self.raw_len(), "raw suffix offset exceeds prefix");
        self.chunks[offset / RAW_CHUNK_BYTES..]
            .iter()
            .enumerate()
            .filter_map(move |(i, chunk)| {
                let skip = if i == 0 { offset % RAW_CHUNK_BYTES } else { 0 };
                let bytes = &chunk.0[skip..];
                (!bytes.is_empty()).then_some(bytes)
            })
    }

    /// Number of nonempty pages required for a raw suffix.
    ///
    /// # Panics
    /// The caller must supply an offset within this prefix's [`Self::raw_len`].
    pub fn page_count_after(&self, offset: usize) -> usize {
        let length = self.raw_len();
        assert!(offset <= length, "raw suffix offset exceeds prefix");
        if offset == length {
            0
        } else {
            self.chunks.len() - offset / RAW_CHUNK_BYTES
        }
    }
    /// Original event count, used to suppress duplicate snapshot delivery.
    pub fn event_count(&self) -> u64 {
        self.events
    }
    /// Encoded storage charged to observers.
    pub fn encoded_len(&self) -> usize {
        encoded_stream_len(self.raw_len())
    }
    /// Lossless normalized events in their original order.
    pub fn events(&self) -> impl Iterator<Item = Result<(u64, LanguageEvent)>> + '_ {
        Events::new(&self.chunks)
    }
    /// Resumes at a previously delivered event boundary in this same attempt.
    pub fn events_after<'a>(
        &'a self,
        cursor: &'a mut ModelEventCursor,
    ) -> impl Iterator<Item = Result<(u64, LanguageEvent)>> + 'a {
        events_after(&self.chunks, cursor)
    }
}

/// Incremental external-prefix validation. A failed decoder must be discarded.
#[derive(Debug, Default)]
pub struct ModelPrefixDecoder {
    builder: ModelAttemptBuilder,
    cursor: ModelEventCursor,
}
impl ModelPrefixDecoder {
    /// Number of accepted raw bytes, for exact transport continuity checks.
    pub fn raw_len(&self) -> usize {
        self.builder.raw_bytes
    }

    /// Appends one canonical bounded wire page; grammar is checked at the revision boundary.
    pub fn append(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > RAW_CHUNK_BYTES {
            return Err(invalid("noncanonical prefix page"));
        }
        let total = self
            .builder
            .raw_bytes
            .checked_add(bytes.len())
            .ok_or_else(|| invalid("prefix overflow"))?;
        if encoded_stream_len(total) > STREAM_BYTES {
            return Err(invalid("prefix capacity exceeded"));
        }
        let mut remaining = bytes;
        while !remaining.is_empty() {
            let take = remaining
                .len()
                .min(RAW_CHUNK_BYTES - self.builder.pending.len());
            self.builder.pending.extend_from_slice(&remaining[..take]);
            remaining = &remaining[take..];
            if self.builder.pending.len() == RAW_CHUNK_BYTES {
                self.builder.seal();
            }
        }
        self.builder.raw_bytes = total;
        Ok(())
    }

    /// Checks only the new event suffix, then shares the complete validated prefix.
    pub fn prefix(&mut self, expected_events: u64) -> Result<ModelAttemptPrefix> {
        let mut prefix = self.builder.prefix();
        let mut events = Events::at(&prefix.chunks, &self.cursor).checking_canonical_json();
        while let Some(item) = events.next() {
            self.builder
                .validator
                .push(&item?.1)
                .map_err(|error| invalid(error.to_string()))?;
            events.advance(&mut self.cursor);
        }
        if self.cursor.event_count() != expected_events {
            return Err(invalid("prefix event count differs"));
        }
        prefix.events = expected_events;
        Ok(prefix)
    }
}

/// An admitted attempt's compact accumulator. Capacity refusal leaves the accepted prefix intact.
#[derive(Debug, Default)]
pub struct ModelAttemptBuilder {
    chunks: Vec<Chunk>,
    pending: Vec<u8>,
    raw_bytes: usize,
    elapsed_ms: u64,
    terminal: Option<LanguageEvent>,
    validator: LanguageStreamValidator,
    events: u64,
}
impl ModelAttemptBuilder {
    /// Starts an empty admitted attempt.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends exactly one original event and its clock offset.
    pub fn push(&mut self, elapsed_ms: u64, event: &LanguageEvent) -> Result<()> {
        if self.terminal.is_some() || elapsed_ms < self.elapsed_ms {
            return Err(invalid("event follows terminal or clock moved backwards"));
        }
        // Two u64 varints, one u32 varint and one tag.
        let mut header = [0; 26];
        let mut header_len = 0;
        let mut put = |byte| {
            header[header_len] = byte;
            header_len += 1;
        };
        put_varint(elapsed_ms - self.elapsed_ms, &mut put);
        let value: std::borrow::Cow<'_, [u8]> = match event {
            LanguageEvent::ContentDelta { index, delta } => {
                let (tag, value) = match delta {
                    ContentDelta::Text(text) => (1, text),
                    ContentDelta::Reasoning(text) => (2, text),
                    ContentDelta::ToolArguments(text) => (3, text),
                };
                put(tag);
                put_varint(u64::from(*index), &mut put);
                std::borrow::Cow::Borrowed(value.as_bytes())
            }
            event => {
                // Limit structured fields before allocating their encoded JSON.
                event
                    .validate()
                    .map_err(|error| invalid(error.to_string()))?;
                put(0);
                std::borrow::Cow::Owned(
                    serde_json::to_vec(event).map_err(|error| invalid(error.to_string()))?,
                )
            }
        };
        put_varint(value.len() as u64, put);
        let header = &header[..header_len];
        let raw_bytes = self
            .raw_bytes
            .checked_add(header.len())
            .and_then(|bytes| bytes.checked_add(value.len()))
            .ok_or_else(|| invalid("size overflow"))?;
        let encoded = encoded_stream_len(raw_bytes);
        let maximum = STREAM_BYTES
            - if is_terminal(event) {
                0
            } else {
                MODEL_ATTEMPT_TERMINAL_RESERVE
            };
        if encoded > maximum {
            return Err(SessionError::TooLarge {
                kind: "model_output.capacity",
                maximum,
                actual: encoded,
            });
        }
        self.validator
            .push(event)
            .map_err(|error| invalid(error.to_string()))?;
        for mut remaining in [header, value.as_ref()] {
            while !remaining.is_empty() {
                let take = remaining.len().min(RAW_CHUNK_BYTES - self.pending.len());
                self.pending.extend_from_slice(&remaining[..take]);
                remaining = &remaining[take..];
                if self.pending.len() == RAW_CHUNK_BYTES {
                    self.seal();
                }
            }
        }
        self.raw_bytes = raw_bytes;
        self.elapsed_ms = elapsed_ms;
        if is_terminal(event) {
            self.terminal = Some(event.clone());
        }
        self.events += 1;
        Ok(())
    }

    /// Takes a stable prefix while sharing every sealed block.
    pub fn prefix(&self) -> ModelAttemptPrefix {
        let mut chunks = self.chunks.clone();
        if !self.pending.is_empty() {
            chunks.push(Chunk(Arc::from(self.pending.as_slice())));
        }
        ModelAttemptPrefix {
            chunks,
            events: self.events,
        }
    }

    fn seal(&mut self) {
        self.chunks.push(Chunk(Arc::from(self.pending.as_slice())));
        self.pending.clear();
    }

    /// Seals an incrementally validated stream for durable publication.
    pub fn finish(self, retain_context: bool) -> Result<ModelAttemptLog> {
        self.finish_with_retry(retain_context, None)
    }

    /// Seals the terminal event and the executor's retry decision atomically.
    pub fn finish_with_retry(
        mut self,
        retain_context: bool,
        scheduled_retry: Option<ScheduledModelRetry>,
    ) -> Result<ModelAttemptLog> {
        if !self.pending.is_empty() {
            self.seal();
        }
        ModelAttemptLog::from_validated_stream(
            StreamData {
                v: 1,
                retain_context,
                scheduled_retry,
                chunks: self.chunks,
            },
            self.terminal,
        )
    }
}

fn is_terminal(event: &LanguageEvent) -> bool {
    matches!(
        event,
        LanguageEvent::Finished { .. } | LanguageEvent::Failed { .. }
    )
}
fn put_varint(mut value: u64, mut put: impl FnMut(u8)) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        put(byte | if value == 0 { 0 } else { 0x80 });
        if value == 0 {
            break;
        }
    }
}

struct Events<'a> {
    chunks: std::slice::Iter<'a, Chunk>,
    decoded: &'a [u8],
    offset: usize,
    elapsed: u64,
    failed: bool,
    raw_offset: usize,
    initial_skip: usize,
    check_canonical_json: bool,
}
impl<'a> Events<'a> {
    fn new(chunks: &'a [Chunk]) -> Self {
        Self {
            chunks: chunks.iter(),
            decoded: &[],
            offset: 0,
            elapsed: 0,
            failed: false,
            raw_offset: 0,
            initial_skip: 0,
            check_canonical_json: false,
        }
    }
    fn checking_canonical_json(mut self) -> Self {
        self.check_canonical_json = true;
        self
    }
    fn at(chunks: &'a [Chunk], cursor: &ModelEventCursor) -> Self {
        let mut reader = Self::new(
            chunks
                .get(cursor.raw_offset / RAW_CHUNK_BYTES..)
                .unwrap_or_default(),
        );
        reader.raw_offset = cursor.raw_offset;
        reader.elapsed = cursor.elapsed;
        reader.initial_skip = cursor.raw_offset % RAW_CHUNK_BYTES;
        reader
    }
    fn advance(&self, cursor: &mut ModelEventCursor) {
        cursor.raw_offset = self.raw_offset;
        cursor.elapsed = self.elapsed;
        cursor.count += 1;
    }
    fn available(&mut self) -> Result<bool> {
        if self.offset == self.decoded.len() {
            let Some(chunk) = self.chunks.next() else {
                return Ok(false);
            };
            let skip = std::mem::take(&mut self.initial_skip);
            self.decoded = chunk
                .0
                .get(skip..)
                .ok_or_else(|| invalid("invalid block offset"))?;
            self.offset = 0;
            return Ok(!self.decoded.is_empty());
        }
        Ok(true)
    }
    fn byte(&mut self) -> Result<Option<u8>> {
        if !self.available()? {
            return Ok(None);
        }
        let byte = self.decoded[self.offset];
        self.offset += 1;
        self.raw_offset += 1;
        Ok(Some(byte))
    }
    fn required_byte(&mut self) -> Result<u8> {
        self.byte()?.ok_or_else(|| invalid("truncated record"))
    }
    fn take_bytes(&mut self, maximum: usize) -> Result<&'a [u8]> {
        if !self.available()? && maximum != 0 {
            return Err(invalid("truncated record"));
        }
        let end = (self.offset + maximum).min(self.decoded.len());
        let bytes = &self.decoded[self.offset..end];
        self.offset = end;
        self.raw_offset += bytes.len();
        Ok(bytes)
    }
    fn varint(&mut self, first: Option<u8>) -> Result<u64> {
        let mut byte = match first {
            Some(byte) => byte,
            None => self.required_byte()?,
        };
        let mut value = 0_u64;
        for shift in (0..70).step_by(7) {
            if shift == 63 && byte > 1 {
                return Err(invalid("integer overflow"));
            }
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                if shift != 0 && byte == 0 {
                    return Err(invalid("noncanonical integer"));
                }
                return Ok(value);
            }
            byte = self.required_byte()?;
        }
        Err(invalid("invalid integer"))
    }
    fn record(&mut self, first: u8) -> Result<(u64, LanguageEvent)> {
        let delta = self.varint(Some(first))?;
        self.elapsed = self
            .elapsed
            .checked_add(delta)
            .ok_or_else(|| invalid("clock overflow"))?;
        let tag = self.required_byte()?;
        let index = if tag == 0 {
            0
        } else {
            u32::try_from(self.varint(None)?).map_err(|_| invalid("index overflow"))?
        };
        let length = usize::try_from(self.varint(None)?).map_err(|_| invalid("length overflow"))?;
        if length > STREAM_BYTES {
            return Err(invalid("record too large"));
        }
        let first = self.take_bytes(length)?;
        let data = if first.len() == length {
            Cow::Borrowed(first)
        } else {
            let mut data = Vec::with_capacity(length);
            data.extend_from_slice(first);
            while data.len() < length {
                data.extend_from_slice(self.take_bytes(length - data.len())?);
            }
            Cow::Owned(data)
        };
        let event = if tag == 0 {
            let event: LanguageEvent =
                serde_json::from_slice(&data).map_err(|error| invalid(error.to_string()))?;
            if self.check_canonical_json
                && (matches!(event, LanguageEvent::ContentDelta { .. })
                    || serde_json::to_vec(&event)
                        .map_err(|error| invalid(error.to_string()))?
                        .as_slice()
                        != data.as_ref())
            {
                return Err(invalid("noncanonical event"));
            }
            event
        } else {
            let text =
                String::from_utf8(data.into_owned()).map_err(|_| invalid("invalid UTF-8"))?;
            let delta = match tag {
                1 => ContentDelta::Text(text),
                2 => ContentDelta::Reasoning(text),
                3 => ContentDelta::ToolArguments(text),
                _ => return Err(invalid("unknown event tag")),
            };
            LanguageEvent::ContentDelta { index, delta }
        };
        Ok((self.elapsed, event))
    }
}
impl Iterator for Events<'_> {
    type Item = Result<(u64, LanguageEvent)>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        let result = match self.byte() {
            Ok(None) => return None,
            Ok(Some(first)) => self.record(first),
            Err(error) => Err(error),
        };
        self.failed = result.is_err();
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_ai_protocol::{ContentStart, FinishReason};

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
        for page in first.raw_pages_after(0) {
            decoder.append(page).unwrap();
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

        // Independent wire input: dt=1, reasoning delta, text block 0, one byte.
        let wrong = [1, 2, 0, 1, b'x'];
        decoder.append(&wrong).unwrap();
        assert!(
            decoder
                .prefix(2)
                .unwrap_err()
                .to_string()
                .contains("block type")
        );
        assert!(decoder.prefix(2).is_err());
        let mut raw = first.raw_pages_after(0).next().unwrap().to_vec();
        raw.extend(wrong);
        let durable = serde_json::json!({
            "v": 1, "retain_context": true, "chunks": [STANDARD.encode(raw)]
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
        assert_eq!(prefix.page_count_after(0), 1);
        assert_eq!(prefix.page_count_after(prefix.raw_len()), 0);
        assert_eq!(prefix.raw_pages_after(prefix.raw_len()).count(), 0);
        assert!(
            std::panic::catch_unwind(|| prefix.page_count_after(prefix.raw_len() + 1)).is_err()
        );
        assert!(
            std::panic::catch_unwind(|| prefix.raw_pages_after(prefix.raw_len() + 1).count())
                .is_err()
        );
    }

    #[test]
    fn suffix_pages_match_raw_bytes_at_unaligned_offsets_and_across_a_seal() {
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
                    delta: ContentDelta::Text("界🦀".repeat(RAW_CHUNK_BYTES / 7 + 20)),
                },
            )
            .unwrap();
        let prefix = builder.prefix();
        let raw: Vec<_> = prefix.raw_pages_after(0).flatten().copied().collect();
        assert_eq!(prefix.raw_len(), raw.len());
        for offset in (0..4)
            .chain(RAW_CHUNK_BYTES - 4..=RAW_CHUNK_BYTES + 4)
            .chain(raw.len() - 4..=raw.len())
        {
            let pages: Vec<_> = prefix.raw_pages_after(offset).collect();
            assert_eq!(pages.len(), prefix.page_count_after(offset));
            let decoded: Vec<_> = pages.into_iter().flatten().copied().collect();
            assert_eq!(decoded, raw[offset..]);
        }
    }

    #[test]
    fn durable_decoder_rejects_oversized_final_chunk_and_invalid_index() {
        let log = ModelAttemptLog::from_events(
            [
                (
                    0,
                    LanguageEvent::ContentStarted {
                        index: 0,
                        content: ContentStart::Text,
                    },
                ),
                (
                    1,
                    LanguageEvent::ContentDelta {
                        index: 0,
                        delta: ContentDelta::Text("x".repeat(RAW_CHUNK_BYTES)),
                    },
                ),
                (2, LanguageEvent::ContentFinished { index: 0 }),
                (
                    3,
                    LanguageEvent::Finished {
                        reason: FinishReason::Stop,
                        replay: None,
                    },
                ),
            ],
            true,
        )
        .unwrap();
        let bytes: Vec<_> = log
            .data
            .chunks
            .iter()
            .flat_map(|chunk| chunk.0.iter().copied())
            .collect();
        assert!(bytes.len() > RAW_CHUNK_BYTES);
        let mut wire = serde_json::to_value(&log).unwrap();
        wire["chunks"] = serde_json::json!([STANDARD.encode(bytes)]);
        assert!(serde_json::from_value::<ModelAttemptLog>(wire).is_err());

        let mut bytes = Vec::new();
        for event in [
            LanguageEvent::ContentStarted {
                index: 65_536,
                content: ContentStart::Text,
            },
            LanguageEvent::Finished {
                reason: FinishReason::MaxTokens,
                replay: None,
            },
        ] {
            let payload = serde_json::to_vec(&event).unwrap();
            bytes.extend([0, 0]);
            put_varint(payload.len() as u64, |byte| bytes.push(byte));
            bytes.extend(payload);
        }
        assert!(
            serde_json::from_value::<ModelAttemptLog>(serde_json::json!({
                "v": 1, "retain_context": true, "chunks": [STANDARD.encode(bytes)]
            }))
            .is_err()
        );
    }

    #[test]
    fn durable_and_live_admission_reject_noncanonical_structural_json() {
        let terminal = LanguageEvent::Finished {
            reason: FinishReason::Stop,
            replay: None,
        };
        let mut payload = serde_json::to_vec(&terminal).unwrap();
        payload.push(b' ');
        let mut raw = vec![0, 0];
        put_varint(payload.len() as u64, |byte| raw.push(byte));
        raw.extend(payload);
        let wire =
            serde_json::json!({"v": 1, "retain_context": true, "chunks": [STANDARD.encode(&raw)]});
        assert!(
            serde_json::from_value::<ModelAttemptLog>(wire)
                .unwrap_err()
                .to_string()
                .contains("noncanonical event")
        );
        let mut decoder = ModelPrefixDecoder::default();
        decoder.append(&raw).unwrap();
        assert!(
            decoder
                .prefix(1)
                .unwrap_err()
                .to_string()
                .contains("noncanonical event")
        );
    }

    #[test]
    fn durable_and_prefix_decoders_reject_noncanonical_base64() {
        for text_length in 1..=3 {
            let log = ModelAttemptLog::from_events(
                [
                    (
                        0,
                        LanguageEvent::ContentStarted {
                            index: 0,
                            content: ContentStart::Text,
                        },
                    ),
                    (
                        1,
                        LanguageEvent::ContentDelta {
                            index: 0,
                            delta: ContentDelta::Text("x".repeat(text_length)),
                        },
                    ),
                    (2, LanguageEvent::ContentFinished { index: 0 }),
                    (
                        3,
                        LanguageEvent::Finished {
                            reason: FinishReason::Stop,
                            replay: None,
                        },
                    ),
                ],
                true,
            )
            .unwrap();
            let wire = serde_json::to_value(&log).unwrap();
            let canonical = wire["chunks"][0].as_str().unwrap();
            let mut malformed = vec![format!("{canonical}="), format!("{canonical}\n")];
            if canonical.ends_with('=') {
                malformed.push(canonical.trim_end_matches('=').into());
                let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
                let mut bits = canonical.as_bytes().to_vec();
                let last = bits.iter().rposition(|byte| *byte != b'=').unwrap();
                let value = alphabet
                    .iter()
                    .position(|byte| *byte == bits[last])
                    .unwrap();
                bits[last] = alphabet[value | 1];
                malformed.push(String::from_utf8(bits).unwrap());
            }
            for encoded in malformed {
                let mut invalid = wire.clone();
                invalid["chunks"][0] = encoded.clone().into();
                assert!(serde_json::from_value::<ModelAttemptLog>(invalid).is_err());
            }
            let mut decoder = ModelPrefixDecoder::default();
            decoder
                .append(&STANDARD.decode(canonical).unwrap())
                .unwrap();
            assert_eq!(
                decoder
                    .prefix(4)
                    .unwrap()
                    .events()
                    .collect::<Result<Vec<_>>>()
                    .unwrap(),
                log.events().collect::<Result<Vec<_>>>().unwrap()
            );
            assert_eq!(
                serde_json::from_value::<ModelAttemptLog>(wire).unwrap(),
                log
            );
        }
    }

    #[test]
    fn durable_decoder_rejects_empty_and_short_interior_blocks() {
        let log = ModelAttemptLog::from_events(
            [(
                0,
                LanguageEvent::Finished {
                    reason: FinishReason::MaxTokens,
                    replay: None,
                },
            )],
            false,
        )
        .unwrap();
        let wire = serde_json::to_value(&log).unwrap();
        let encoded = wire["chunks"][0].as_str().unwrap();
        let raw = STANDARD.decode(encoded).unwrap();
        for chunks in [
            vec![String::new()],
            vec![String::new(), encoded.into()],
            vec![encoded.into(), String::new()],
            vec![STANDARD.encode(&raw[..3]), STANDARD.encode(&raw[3..])],
        ] {
            let mut invalid = wire.clone();
            invalid["chunks"] = serde_json::json!(chunks);
            assert!(serde_json::from_value::<ModelAttemptLog>(invalid).is_err());
        }
    }

    #[test]
    fn payload_crossing_multiple_chunks_preserves_unicode_and_cursor() {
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
            delta: ContentDelta::Text("界🦀".repeat(RAW_CHUNK_BYTES * 3 / 7 + 1)),
        };
        builder.push(127, &event).unwrap();
        let prefix = builder.prefix();
        assert!(prefix.chunks.len() > 3);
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
    fn prefix_cursor_resumes_across_tail_growth_and_chunk_sealing() {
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
        let error = rsi_ai_protocol::AiError::new(
            rsi_ai_protocol::ErrorKind::OutputValidation,
            rsi_ai_protocol::ErrorPhase::Assemble,
            rsi_ai_protocol::DispatchStatus::Dispatched,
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
