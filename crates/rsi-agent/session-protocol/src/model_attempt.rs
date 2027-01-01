//! Canonical bounded evidence for one model attempt, independent of transport framing.

use crate::{BodyBudget, Result, SessionError};
use rsi_ai_protocol::{
    ContentDeltaKind as DeltaKind, LanguageAssembler, LanguageAssemblyError, LanguageEvent,
    LanguageOutput, LanguageStreamValidator, TokenUsage, json_escaped_char_len,
    json_escaped_str_len,
};
use rsi_tools_protocol::{ToolArgumentIssuer, ToolArgumentProof, ToolCall, ToolInvocation};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use smol_str::SmolStr;
use std::borrow::Cow;
use std::sync::Arc;

/// Complete encoded settlement body ceiling, including identities and terminal reserve.
pub const MAXIMUM_MODEL_ATTEMPT_BYTES: usize = 32 * 1024 * 1024;
/// Bytes kept available for terminal evidence after accepting a prefix.
pub const MODEL_ATTEMPT_TERMINAL_RESERVE: usize = 64 * 1024;
const SETTLEMENT_ENVELOPE_BYTES: usize = 4096;
const STREAM_BYTES: usize = MAXIMUM_MODEL_ATTEMPT_BYTES - SETTLEMENT_ENVELOPE_BYTES;
/// `{"v":2,"retain_context":false,"records":[]}` exact JSON byte length.
const STREAM_ENVELOPE_BASE_BYTES: usize = 43;
const EVENT_FRAME_BYTES: usize = br#"{"k":"event","t":,"e":}"#.len();
const USAGE_FRAME_BYTES: usize = 122;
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

const fn run_prefix_len(kind: DeltaKind) -> usize {
    match kind {
        DeltaKind::Text => 16,
        DeltaKind::Reasoning | DeltaKind::ToolArguments => 21,
    }
}

impl ModelStreamRecord {
    fn run(kind: DeltaKind, i: u32, t0: u64, dt: Vec<u64>, s: Vec<SmolStr>) -> Self {
        match kind {
            DeltaKind::Text => Self::Text { i, t0, dt, s },
            DeltaKind::Reasoning => Self::Reasoning { i, t0, dt, s },
            DeltaKind::ToolArguments => Self::ToolArgs { i, t0, dt, s },
        }
    }
}

impl ModelLiveRecord {
    fn run(kind: DeltaKind, i: u32, t0: u64, dt: Vec<u64>, s: Vec<SmolStr>) -> Self {
        match kind {
            DeltaKind::Text => Self::Text { i, t0, dt, s },
            DeltaKind::Reasoning => Self::Reasoning { i, t0, dt, s },
            DeltaKind::ToolArguments => Self::ToolArgs { i, t0, dt, s },
        }
    }

    fn part(kind: DeltaKind, i: u32, t: u64, s: String, more: bool) -> Self {
        match kind {
            DeltaKind::Text => Self::TextPart { i, t, s, more },
            DeltaKind::Reasoning => Self::ReasoningPart { i, t, s, more },
            DeltaKind::ToolArguments => Self::ToolArgsPart { i, t, s, more },
        }
    }
}

const fn u64_decimal_len(value: u64) -> usize {
    if value == 0 {
        1
    } else {
        (value.ilog10() + 1) as usize
    }
}

fn delta_run_json_len(kind: DeltaKind, index: u32, t0: u64, dt: &[u64], s: &[SmolStr]) -> usize {
    rsi_counters::observe!(Counting);
    let mut len = run_prefix_len(kind)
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

fn opt_u64_json_len(value: Option<u64>) -> usize {
    value.map_or(4, u64_decimal_len)
}

fn language_event_json_len(event: &LanguageEvent) -> Result<usize> {
    use rsi_ai_protocol::{ContentStart, FinishReason, ToolCallKind};
    let bytes = match event {
        LanguageEvent::ContentStarted { index, content } => {
            let content_len = match content {
                ContentStart::Text => 15,
                ContentStart::Reasoning => 20,
                ContentStart::ToolCall { id, name, kind } => {
                    let kind_len = match kind {
                        ToolCallKind::Function | ToolCallKind::Freeform => 10,
                    };
                    42 + json_escaped_str_len(id) + json_escaped_str_len(name) + kind_len
                }
            };
            46 + u64_decimal_len(u64::from(*index)) + content_len
        }
        LanguageEvent::ContentFinished { index } => 36 + u64_decimal_len(u64::from(*index)),
        LanguageEvent::Usage { usage } => {
            USAGE_FRAME_BYTES
                + u64_decimal_len(usage.input_tokens())
                + u64_decimal_len(usage.output_tokens())
                + opt_u64_json_len(usage.cache_read_tokens())
                + opt_u64_json_len(usage.cache_write_tokens())
                + opt_u64_json_len(usage.reasoning_tokens())
        }
        LanguageEvent::Finished { reason, replay } => {
            let reason_len = match reason {
                FinishReason::Stop => 6,
                FinishReason::ToolCalls | FinishReason::MaxTokens => 12,
                FinishReason::ContentFilter => 16,
                FinishReason::Cancelled => 11,
            };
            let replay_len = replay
                .as_ref()
                .map_or(4, rsi_ai_protocol::ProviderExtension::encoded_len);
            39 + reason_len + replay_len
        }
        _ => return crate::compact_json_len(event),
    };
    Ok(rsi_counters::observe!(Counting, bytes))
}

fn event_record_json_len(t: u64, event: &LanguageEvent) -> Result<usize> {
    Ok(EVENT_FRAME_BYTES + u64_decimal_len(t) + language_event_json_len(event)?)
}

/// One packed UTF-8 JSON record inside a version-2 durable or prefix model stream.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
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
        #[cfg_attr(any(test, feature = "schema"), schemars(with = "Vec<String>"))]
        s: Vec<SmolStr>,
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
        #[cfg_attr(any(test, feature = "schema"), schemars(with = "Vec<String>"))]
        s: Vec<SmolStr>,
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
        #[cfg_attr(any(test, feature = "schema"), schemars(with = "Vec<String>"))]
        s: Vec<SmolStr>,
    },
    /// One non-delta structural `LanguageEvent` and its elapsed millisecond offset.
    Event {
        /// Elapsed milliseconds of this event.
        t: u64,
        /// Normalized non-delta language event.
        e: LanguageEvent,
    },
}

// Serde's internally tagged enum decoder would buffer both arrays as
// generic values. With arbitrary-precision JSON that allocates per gap.
impl<'de> Deserialize<'de> for ModelStreamRecord {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        d.deserialize_map(StreamRecordVisitor)
    }
}

struct StreamRecordVisitor;

impl<'de> serde::de::Visitor<'de> for StreamRecordVisitor {
    type Value = ModelStreamRecord;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a packed model stream record")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(
        self,
        mut map: A,
    ) -> std::result::Result<Self::Value, A::Error> {
        use serde::de::Error;

        #[derive(Deserialize)]
        #[serde(field_identifier, rename_all = "lowercase")]
        enum Field {
            K,
            I,
            T0,
            Dt,
            S,
            T,
            E,
        }

        let mut kind = None;
        let (mut index, mut first, mut gaps, mut parts) = (None, None, None, None);
        let (mut elapsed, mut event) = (None, None);
        while let Some(key) = map.next_key()? {
            match key {
                Field::K if kind.is_none() => kind = Some(map.next_value::<SmolStr>()?),
                Field::I if index.is_none() => index = Some(map.next_value()?),
                Field::T0 if first.is_none() => first = Some(map.next_value()?),
                Field::Dt if gaps.is_none() => gaps = Some(map.next_value()?),
                Field::S if parts.is_none() => parts = Some(map.next_value()?),
                Field::T if elapsed.is_none() => elapsed = Some(map.next_value()?),
                Field::E if event.is_none() => event = Some(map.next_value()?),
                _ => return Err(A::Error::custom("duplicate model stream field")),
            }
        }
        match (kind.as_deref(), index, first, gaps, parts, elapsed, event) {
            (Some("event"), None, None, None, None, Some(t), Some(e)) => {
                Ok(ModelStreamRecord::Event { t, e })
            }
            (Some(kind), Some(i), Some(t0), dt, Some(s), None, None) => {
                let kind = match kind {
                    "text" => DeltaKind::Text,
                    "reasoning" => DeltaKind::Reasoning,
                    "tool_args" => DeltaKind::ToolArguments,
                    _ => return Err(A::Error::custom("unknown model delta kind")),
                };
                Ok(ModelStreamRecord::run(
                    kind,
                    i,
                    t0,
                    dt.unwrap_or_default(),
                    s,
                ))
            }
            _ => Err(A::Error::custom("invalid model stream fields")),
        }
    }
}

type DeltaRun<'a> = (DeltaKind, u32, u64, &'a [u64], &'a [SmolStr]);

impl ModelStreamRecord {
    fn delta_parts(&self) -> Option<DeltaRun<'_>> {
        match self {
            Self::Text { i, t0, dt, s } => Some((DeltaKind::Text, *i, *t0, dt, s)),
            Self::Reasoning { i, t0, dt, s } => Some((DeltaKind::Reasoning, *i, *t0, dt, s)),
            Self::ToolArgs { i, t0, dt, s } => Some((DeltaKind::ToolArguments, *i, *t0, dt, s)),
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
                Ok(delta_run_json_len(DeltaKind::ToolArguments, *i, *t0, dt, s))
            }
            Self::Event { t, e } => event_record_json_len(*t, e),
        }
    }
}

/// One typed UTF-8 JSON record carried inline inside a live `ModelLivePage`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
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
        #[cfg_attr(any(test, feature = "schema"), schemars(with = "Vec<String>"))]
        s: Vec<SmolStr>,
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
        #[cfg_attr(any(test, feature = "schema"), schemars(with = "Vec<String>"))]
        s: Vec<SmolStr>,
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
        #[cfg_attr(any(test, feature = "schema"), schemars(with = "Vec<String>"))]
        s: Vec<SmolStr>,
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
    /// One UTF-8 piece of an oversized structural event's compact JSON.
    EventPart {
        /// Original elapsed time in milliseconds.
        t: u64,
        /// A nonempty slice of the serialized event.
        s: String,
        /// True until the last piece of this event.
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

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct StreamData {
    v: u8,
    retain_context: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scheduled_retry: Option<ScheduledModelRetry>,
    records: Vec<ModelStreamRecord>,
}

/// Decision made by the executor before waiting for a provider retry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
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
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[cfg_attr(any(test, feature = "schema"), schemars(with = "StreamData"))]
pub struct ModelAttemptLog(Arc<SettledStream>);

#[derive(Debug)]
struct SettledStream {
    data: StreamData,
    events: u64,
    live_prefix_bytes: usize,
    issuer: Option<ToolArgumentIssuer>,
}

impl SettledStream {
    fn position(&self, count: u64) -> (usize, usize) {
        // Only a partially delivered live prefix needs translating to the
        // coalesced records. The usual handoff is near the terminal event.
        if count == 0 {
            return (0, 0);
        }
        let mut index = self.data.records.len();
        let mut start = self.events;
        while start > count {
            index -= 1;
            start -= self.data.records[index].event_count() as u64;
        }
        let offset = usize::try_from(count - start).expect("offset within a settled record");
        (index, offset)
    }
}

impl PartialEq for SettledStream {
    fn eq(&self, other: &Self) -> bool {
        self.data == other.data
    }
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
        rsi_counters::observe!(Verification);
        Self::validate_data(StreamData::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

/// A complete Tool proposal in a settled model response.
#[derive(Debug)]
pub struct RequestedToolCall<'a> {
    id: &'a str,
    name: &'a str,
    kind: rsi_ai_protocol::ToolCallKind,
    input: CallInput<'a>,
    issuer: Option<&'a ToolArgumentIssuer>,
    block: u32,
}

#[derive(Debug)]
enum CallInput<'a> {
    Run(&'a [SmolStr], usize),
    Interleaved(String),
}

impl<'a> RequestedToolCall<'a> {
    /// Provider's call identity.
    #[must_use]
    pub fn id(&self) -> &'a str {
        self.id
    }

    /// Tool name from the opening event.
    #[must_use]
    pub fn name(&self) -> &'a str {
        self.name
    }

    /// Argument syntax.
    #[must_use]
    pub fn kind(&self) -> rsi_ai_protocol::ToolCallKind {
        self.kind
    }

    /// Exact argument text in order, excluding sibling blocks.
    pub fn argument_parts(&self) -> impl Iterator<Item = &str> {
        let (run, joined): (&[SmolStr], _) = match &self.input {
            CallInput::Run(run, _) => (run, None),
            CallInput::Interleaved(text) => (&[], Some(text.as_str())),
        };
        run.iter().map(SmolStr::as_str).chain(joined)
    }

    /// Borrows contiguous input. Only a packed run of multiple fragments needs joining.
    #[must_use]
    pub fn arguments(&self) -> Cow<'_, str> {
        match &self.input {
            CallInput::Run([one], _) => Cow::Borrowed(one.as_str()),
            CallInput::Run(run, bytes) => {
                let mut text = String::with_capacity(*bytes);
                text.extend(run.iter().map(SmolStr::as_str));
                Cow::Owned(text)
            }
            CallInput::Interleaved(text) => Cow::Borrowed(text),
        }
    }

    /// Only a locally sealed execution has an issuer. A proof cannot be used to issue a call.
    #[must_use]
    pub fn live_proof(&self) -> Option<ToolArgumentProof> {
        self.issuer.map(|issuer| issuer.proof(self.block))
    }

    /// Admits exactly the proposed arguments. No caller can replace the input under its binding.
    pub fn into_invocation(self, effect: &str) -> rsi_tools_protocol::Result<ToolInvocation> {
        let id = self.id.to_owned();
        let name = self.name.to_owned();
        let mut invocation = match self.kind {
            rsi_ai_protocol::ToolCallKind::Function => {
                ToolInvocation::from_json(effect, id, name, &self.arguments())?
            }
            rsi_ai_protocol::ToolCallKind::Freeform => ToolInvocation::new(
                effect,
                ToolCall {
                    id,
                    name,
                    arguments: serde_json::Value::String(match self.input {
                        CallInput::Interleaved(text) => text,
                        CallInput::Run(..) => self.arguments().into_owned(),
                    })
                    .try_into()?,
                },
            )?,
        };
        if let Some(issuer) = self.issuer {
            issuer.bind(self.block, &mut invocation);
        }
        Ok(invocation)
    }

    fn append_arguments(&mut self, run: &'a [SmolStr]) -> Result<()> {
        use rsi_tools_protocol::MAXIMUM_TOOL_JSON_BYTES;

        let bytes = if let [one] = run {
            one.len()
        } else {
            rsi_counters::observe!(Counting, run.iter().map(SmolStr::len).sum())
        };
        let prior = match &self.input {
            CallInput::Run(_, size) => *size,
            CallInput::Interleaved(text) => text.len(),
        };
        let actual = prior + bytes;
        if rsi_counters::observe!(Budgets, actual > MAXIMUM_TOOL_JSON_BYTES) {
            return Err(SessionError::TooLarge {
                kind: "model Tool arguments",
                actual,
                maximum: MAXIMUM_TOOL_JSON_BYTES,
            });
        }
        match &mut self.input {
            CallInput::Run([], _) => self.input = CallInput::Run(run, bytes),
            CallInput::Run(first, _) => {
                let mut text = String::with_capacity(actual);
                text.extend(first.iter().chain(run).map(SmolStr::as_str));
                self.input = CallInput::Interleaved(text);
            }
            CallInput::Interleaved(text) => {
                if let [one] = run {
                    text.push_str(one);
                } else {
                    text.reserve(bytes);
                    text.extend(run.iter().map(SmolStr::as_str));
                }
            }
        }
        Ok(())
    }
}

impl ModelAttemptLog {
    fn validate_data(data: StreamData) -> Result<Self> {
        if data.v != 2 {
            return Err(invalid("unsupported version"));
        }
        let mut validator = LanguageStreamValidator::new();
        let mut elapsed = 0_u64;
        let mut event_total = 0_u64;
        let mut previous_delta = None;

        for record in &data.records {
            if let ModelStreamRecord::Event { t, e } = record {
                if matches!(e, LanguageEvent::ContentDelta { .. }) {
                    return Err(invalid("content delta must use a packed delta run"));
                }
                if *t < elapsed {
                    return Err(invalid("clock moved backwards"));
                }
                elapsed = *t;
                validator
                    .push(e)
                    .map_err(|error| invalid(error.to_string()))?;
                previous_delta = None;
            } else if let Some((kind, index, t0, dt, s)) = record.delta_parts() {
                if previous_delta == Some((kind, index)) {
                    return Err(invalid("noncanonical uncoalesced delta run"));
                }
                if s.len() != dt.len() + 1 {
                    return Err(invalid("malformed delta run"));
                }
                if t0 < elapsed {
                    return Err(invalid("clock moved backwards"));
                }
                elapsed = dt
                    .iter()
                    .try_fold(t0, |t, gap| t.checked_add(*gap))
                    .ok_or_else(|| invalid("clock overflow"))?;
                validator
                    .push_deltas(index, kind, s)
                    .map_err(|error| invalid(error.to_string()))?;
                previous_delta = Some((kind, index));
            }
            event_total += record.event_count() as u64;
        }
        Self::check_encoded_size(&data, event_total, validator.assembled_bytes())?;
        Self::from_validated_stream(data, event_total, 0, false)
    }

    pub(super) fn body_budget(&self) -> BodyBudget {
        // Sealing can merge runs, so this only sizes the scratch buffer.
        // Keep the ordinary growth path for small attempts and replay.
        let prefix = self.0.live_prefix_bytes;
        BodyBudget {
            maximum: MAXIMUM_MODEL_ATTEMPT_BYTES,
            reserve: if prefix >= SETTLEMENT_ENVELOPE_BYTES {
                prefix + SETTLEMENT_ENVELOPE_BYTES
            } else {
                0
            },
        }
    }

    fn check_encoded_size(data: &StreamData, events: u64, assembled_bytes: usize) -> Result<()> {
        if let Some(ModelStreamRecord::Event {
            e: LanguageEvent::Finished { replay, .. },
            ..
        }) = data.records.last()
        {
            // Usage has the largest fixed frame (comma, timestamp and five u64s).
            // Further fragments add two commas, two quotes and one u64 gap each.
            // JSON escapes expand each admitted UTF-8 byte to at most six bytes.
            const FRAME: u64 = (1 + EVENT_FRAME_BYTES + USAGE_FRAME_BYTES + 6 * 20) as u64;
            let records = data.records.len() as u64;
            let upper = STREAM_ENVELOPE_BASE_BYTES as u64
                + FRAME * records
                + 24 * (events - records)
                + 6 * assembled_bytes as u64
                + replay
                    .as_ref()
                    .map_or(0, rsi_ai_protocol::ProviderExtension::encoded_len)
                    as u64;
            if rsi_counters::observe!(Budgets, upper <= STREAM_BYTES as u64) {
                return Ok(());
            }
        }
        // Size near-limit evidence and failures exactly. Retry metadata fits the
        // settlement envelope reserve and errors are outside the assembled output.
        let mut encoded = STREAM_ENVELOPE_BASE_BYTES - usize::from(data.retain_context);
        for (i, record) in data.records.iter().enumerate() {
            encoded += usize::from(i != 0) + record.json_len()?;
            if rsi_counters::observe!(Budgets, encoded > STREAM_BYTES) {
                return Err(invalid("encoded evidence exceeds 32 MiB"));
            }
        }
        Ok(())
    }

    /// Borrows the original admitted stream in record order, including its terminal event.
    #[must_use]
    pub fn records(&self) -> &[ModelStreamRecord] {
        &self.0.data.records
    }

    /// Includes unfinished calls whose arguments are inadmissible for execution.
    #[must_use]
    pub fn has_tool_start(&self) -> bool {
        self.records().iter().any(|record| {
            matches!(
                record,
                ModelStreamRecord::Event {
                    e: LanguageEvent::ContentStarted {
                        content: rsi_ai_protocol::ContentStart::ToolCall { .. },
                        ..
                    },
                    ..
                }
            )
        })
    }

    /// Projects requested calls in source order. Interrupted attempts yield no calls.
    pub fn tool_calls(&self) -> Result<impl ExactSizeIterator<Item = RequestedToolCall<'_>>> {
        use rsi_ai_protocol::ContentStart;
        let mut calls = SmallVec::<[_; 2]>::new();
        if !matches!(
            self.terminal(),
            LanguageEvent::Finished {
                reason: rsi_ai_protocol::FinishReason::ToolCalls,
                ..
            }
        ) {
            return Ok(calls.into_iter());
        }
        // Admission bounds the block index and routes arguments only to open calls.
        let mut positions = [0; rsi_ai_protocol::MAX_CONTENT_BLOCKS];
        for record in self.records() {
            match record {
                ModelStreamRecord::Event {
                    e:
                        LanguageEvent::ContentStarted {
                            index,
                            content: ContentStart::ToolCall { id, name, kind },
                        },
                    ..
                } => {
                    positions[*index as usize] = calls.len();
                    calls.push(RequestedToolCall {
                        id,
                        name,
                        kind: *kind,
                        input: CallInput::Run(&[], 0),
                        issuer: self.0.issuer.as_ref(),
                        block: *index,
                    });
                }
                ModelStreamRecord::ToolArgs { i, s, .. } => {
                    calls[positions[*i as usize]].append_arguments(s)?;
                }
                _ => {}
            }
        }
        Ok(calls.into_iter())
    }

    /// Restores semantic output without materializing individual delta events.
    pub fn assemble(&self) -> std::result::Result<LanguageOutput, LanguageAssemblyError> {
        let mut assembler = LanguageAssembler::new();
        for record in self.records() {
            if let ModelStreamRecord::Event { e, .. } = record {
                assembler.push(e)?;
            } else if let Some((kind, index, _, _, s)) = record.delta_parts() {
                assembler.push_deltas(index, kind, s)?;
            }
        }
        assembler.finish()
    }

    /// Extracts the complete visible answer and reasoning in content-block order.
    #[must_use]
    pub fn extract_visible_text_and_reasoning(&self) -> (String, String) {
        let (text, reasoning, _) = self.visible_text_prefixes(usize::MAX, true);
        (text, reasoning)
    }

    /// Reads up to `maximum` UTF-8 bytes per requested field and reports any truncation.
    #[must_use]
    pub fn visible_text_prefixes(
        &self,
        maximum: usize,
        include_reasoning: bool,
    ) -> (String, String, bool) {
        let runs = self.records().iter().filter_map(|record| match record {
            ModelStreamRecord::Text { i, s, .. } => Some((*i, false, s.as_slice())),
            ModelStreamRecord::Reasoning { i, s, .. } if include_reasoning => {
                Some((*i, true, s.as_slice()))
            }
            _ => None,
        });
        let mut text = String::new();
        let mut reasoning = String::new();
        let mut text_more = false;
        let mut reasoning_more = false;
        let append = |(_, thought, parts): (u32, bool, &[SmolStr])| {
            let (field, more) = if thought {
                (&mut reasoning, &mut reasoning_more)
            } else {
                (&mut text, &mut text_more)
            };
            if *more {
                return;
            }
            for part in parts {
                let left = maximum - field.len();
                if part.len() > left {
                    field.push_str(&part[..part.floor_char_boundary(left)]);
                    *more = true;
                    break;
                }
                field.push_str(part);
            }
        };
        if runs.clone().is_sorted_by_key(|run| run.0) {
            runs.for_each(append);
        } else {
            let mut ordered: Vec<_> = runs.collect();
            ordered.sort_by_key(|run| run.0);
            ordered.into_iter().for_each(append);
        }
        (text, reasoning, text_more || reasoning_more)
    }

    fn from_validated_stream(
        data: StreamData,
        events: u64,
        live_prefix_bytes: usize,
        for_execution: bool,
    ) -> Result<Self> {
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
        let issuer = (for_execution
            && matches!(
                terminal,
                LanguageEvent::Finished {
                    reason: rsi_ai_protocol::FinishReason::ToolCalls,
                    ..
                }
            ))
        .then(ToolArgumentIssuer::default);
        Ok(Self(Arc::new(SettledStream {
            data,
            events,
            live_prefix_bytes,
            issuer,
        })))
    }

    /// Iterates the lossless normalized events without expanding the whole log.
    pub fn events(&self) -> impl Iterator<Item = Result<(u64, LanguageEvent)>> + '_ {
        RecordEvents::new(RecordSlice::Direct(&self.0))
    }

    /// Resumes without rescanning previously delivered original events.
    pub fn events_after<'a>(
        &'a self,
        cursor: &'a mut ModelEventCursor,
    ) -> impl Iterator<Item = Result<(u64, LanguageEvent)>> + 'a {
        events_after(RecordSlice::Direct(&self.0), cursor)
    }

    fn end(&self) -> (u64, &LanguageEvent) {
        let Some(ModelStreamRecord::Event { t, e }) = self.0.data.records.last() else {
            unreachable!("the validated stream ends in a terminal event")
        };
        (*t, e)
    }

    /// Original event count, including the terminal event.
    pub fn event_count(&self) -> u64 {
        self.0.events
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
            builder.push(elapsed, event)?;
        }
        builder.finish(retain_context)
    }
}

/// Local replay cursor bound by the consumer to one exact attempt.
#[derive(Clone, Debug, Default)]
pub struct ModelEventCursor {
    elapsed: u64,
    count: u64,
    settled: Option<(usize, usize)>,
}

impl ModelEventCursor {
    /// Original events already consumed.
    pub fn event_count(&self) -> u64 {
        self.count
    }
}

#[derive(Clone, Copy)]
enum RecordSlice<'a> {
    Direct(&'a SettledStream),
    Shared(&'a ModelAttemptPrefix),
}

impl<'a> RecordSlice<'a> {
    fn get(self, index: usize) -> Option<&'a ModelStreamRecord> {
        match self {
            Self::Direct(stream) => stream.data.records.get(index),
            Self::Shared(prefix) => prefix.records.get(index).map(|sealed| &sealed.record),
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

    fn at(records: RecordSlice<'a>, cursor: &ModelEventCursor) -> Self {
        let (record_idx, frag_idx) = match records {
            RecordSlice::Direct(stream) => cursor
                .settled
                .unwrap_or_else(|| stream.position(cursor.count)),
            RecordSlice::Shared(prefix) => prefix.position(cursor.count),
        };
        Self {
            records,
            record_idx,
            frag_idx,
            elapsed: cursor.elapsed,
            failed: false,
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
        if let ModelStreamRecord::Event { t, e } = record {
            self.elapsed = *t;
            self.record_idx += 1;
            return Some(Ok((*t, e.clone())));
        }
        let (kind, index, t0, dt, s) = record.delta_parts()?;
        self.elapsed = if self.frag_idx == 0 {
            t0
        } else {
            let Some(next) = self.elapsed.checked_add(dt[self.frag_idx - 1]) else {
                self.failed = true;
                return Some(Err(invalid("clock overflow")));
            };
            next
        };
        let delta = kind.delta(s[self.frag_idx].as_str().to_owned());
        self.frag_idx += 1;
        if self.frag_idx == s.len() {
            self.record_idx += 1;
            self.frag_idx = 0;
        }
        Some(Ok((
            self.elapsed,
            LanguageEvent::ContentDelta { index, delta },
        )))
    }
}

fn events_after<'a>(
    records: RecordSlice<'a>,
    cursor: &'a mut ModelEventCursor,
) -> impl Iterator<Item = Result<(u64, LanguageEvent)>> + 'a {
    let mut iter = RecordEvents::at(records, cursor);
    std::iter::from_fn(move || {
        let next = iter.next()?;
        if let Ok((elapsed, _)) = &next {
            cursor.elapsed = *elapsed;
            cursor.count += 1;
            cursor.settled = matches!(records, RecordSlice::Direct(_))
                .then_some((iter.record_idx, iter.frag_idx));
        }
        Some(next)
    })
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(transparent)]
struct PrefixRecord {
    #[serde(skip)]
    start_event: u64,
    #[serde(skip)]
    end_ms: u64,
    #[serde(skip)]
    json_bytes: usize,
    record: ModelStreamRecord,
}

impl PrefixRecord {
    fn into_durable(
        self: Arc<Self>,
        rest: &mut std::vec::IntoIter<Arc<Self>>,
    ) -> ModelStreamRecord {
        use ModelStreamRecord::{Reasoning, Text, ToolArgs};

        let Some((kind, index, t0, _, first)) = self.record.delta_parts() else {
            return Arc::unwrap_or_clone(self).record;
        };
        // Size the durable run from chunk headers before consuming its fragment arrays.
        let mut len = first.len();
        let mut more = 0;
        for next in rest.as_slice() {
            let Some((k, i, _, _, parts)) = next.record.delta_parts() else {
                break;
            };
            if (k, i) != (kind, index) {
                break;
            }
            len += parts.len();
            more += 1;
        }
        if more == 0 {
            return Arc::unwrap_or_clone(self).record;
        }

        let mut dt = Vec::new();
        let mut text = Vec::new();
        let mut previous = t0;
        for chunk in std::iter::once(self).chain(rest.take(more)) {
            let source = Arc::try_unwrap(chunk);
            let part = source.as_ref().unwrap_or_else(|shared| shared);
            let (_, _, start, gaps, fragments) = part.record.delta_parts().expect("grouped run");
            if !text.is_empty() {
                dt.push(start - previous);
            }
            previous = part.end_ms;
            if let Ok(PrefixRecord {
                record:
                    Text { s, dt: times, .. }
                    | Reasoning { s, dt: times, .. }
                    | ToolArgs { s, dt: times, .. },
                ..
            }) = source
            {
                if text.is_empty() {
                    dt = times;
                    text = s;
                    dt.reserve_exact(len - text.len());
                    text.reserve_exact(len - text.len());
                } else {
                    dt.extend(times);
                    text.extend(s);
                }
            } else {
                if text.is_empty() {
                    dt.reserve_exact(len - 1);
                    text.reserve_exact(len);
                }
                dt.extend_from_slice(gaps);
                text.extend_from_slice(fragments);
            }
        }
        ModelStreamRecord::run(kind, index, t0, dt, text)
    }
}

#[derive(Default)]
struct LivePages {
    pages: Vec<Vec<ModelLiveRecord>>,
    used: usize,
}

impl LivePages {
    fn push(&mut self, record: ModelLiveRecord, bytes: usize) {
        if self.pages.is_empty()
            || rsi_counters::observe!(Budgets, self.used + 1 + bytes > MAX_LIVE_PAGE_RECORD_BYTES)
        {
            self.pages.push(Vec::new());
            self.used = 2; // JSON array delimiters
        }
        let page = self.pages.last_mut().expect("page just opened");
        self.used += usize::from(!page.is_empty()) + bytes;
        page.push(record);
    }

    fn parts(&mut self, text: &str, make: impl Fn(String, bool) -> ModelLiveRecord) {
        // The longest header has a 10-digit block index and 20-digit time.
        const HEADER: usize = 96;
        rsi_counters::observe!(Budgets);
        let mut start = 0;
        let mut bytes = 0;
        for (i, ch) in text.char_indices() {
            let width = json_escaped_char_len(ch);
            if bytes + width > MAX_LIVE_FRAGMENT_JSON_BYTES {
                self.push(make(text[start..i].into(), true), HEADER + bytes);
                start = i;
                bytes = 0;
            }
            bytes += width;
        }
        self.push(make(text[start..].into(), false), HEADER + bytes);
    }

    fn append(&mut self, sealed: &PrefixRecord, offset: usize) {
        let whole_fits =
            rsi_counters::observe!(Budgets, sealed.json_bytes + 2 <= MAX_LIVE_PAGE_RECORD_BYTES);
        if let ModelStreamRecord::Event { t, e } = &sealed.record {
            if whole_fits {
                self.push(
                    ModelLiveRecord::Event {
                        t: *t,
                        e: e.clone(),
                    },
                    sealed.json_bytes,
                );
            } else {
                rsi_counters::observe!(Serialization);
                let json = serde_json::to_string(e).expect("event already measured as JSON");
                self.parts(&json, |s, more| ModelLiveRecord::EventPart {
                    t: *t,
                    s,
                    more,
                });
            }
            return;
        }
        let (kind, index, t0, dt, s) = sealed.record.delta_parts().expect("delta run");
        // A run is sealed as soon as it reaches 32 KiB. Only its last fragment
        // can make it too large for a page.
        let end = s.len() - usize::from(!whole_fits);
        if offset < end {
            let start = t0 + dt[..offset].iter().sum::<u64>();
            let gaps = &dt[offset..end - 1];
            let fragments = &s[offset..end];
            let bytes = if offset == 0 && whole_fits {
                sealed.json_bytes
            } else {
                delta_run_json_len(kind, index, start, gaps, fragments)
            };
            self.push(
                ModelLiveRecord::run(kind, index, start, gaps.to_vec(), fragments.to_vec()),
                bytes,
            );
        }
        if !whole_fits {
            self.parts(&s[end], |part, more| {
                ModelLiveRecord::part(kind, index, sealed.end_ms, part, more)
            });
        }
    }
}

/// Immutable event-aligned live prefix. Sealed packed records are shared via `Arc`.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct ModelAttemptPrefix {
    records: Vec<Arc<PrefixRecord>>,
    events: u64,
    #[serde(skip)]
    #[cfg_attr(any(test, feature = "schema"), schemars(skip))]
    records_json_bytes: usize,
}

impl ModelAttemptPrefix {
    fn position(&self, count: u64) -> (usize, usize) {
        if count >= self.events {
            return (self.records.len(), 0);
        }
        let index = self.records.partition_point(|r| r.start_event <= count) - 1;
        let offset = usize::try_from(count - self.records[index].start_event)
            .expect("offset within a sealed record");
        (index, offset)
    }

    /// Packs every event at or after `event_offset` into bounded `<= 192 KiB` JSON pages.
    ///
    /// # Panics
    /// The caller must supply an `event_offset <= self.event_count()`.
    pub fn live_pages_after(&self, event_offset: u64) -> Vec<Vec<ModelLiveRecord>> {
        assert!(
            event_offset <= self.events,
            "live suffix event offset exceeds prefix"
        );
        let (first, offset) = self.position(event_offset);
        let mut pages = LivePages::default();
        for (i, record) in self.records[first..].iter().enumerate() {
            pages.append(record, if i == 0 { offset } else { 0 });
        }
        pages.pages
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
        RecordEvents::new(RecordSlice::Shared(self))
    }

    /// Resumes at a previously delivered event boundary in this same attempt.
    pub fn events_after<'a>(
        &'a self,
        cursor: &'a mut ModelEventCursor,
    ) -> impl Iterator<Item = Result<(u64, LanguageEvent)>> + 'a {
        events_after(RecordSlice::Shared(self), cursor)
    }
}

#[derive(Debug)]
struct PartialRecord {
    delta: Option<(DeltaKind, u32)>,
    t: u64,
    text: String,
}

/// Incremental external-prefix validation. A failed decoder must be discarded.
#[derive(Debug, Default)]
pub struct ModelPrefixDecoder {
    builder: ModelAttemptBuilder,
    partial: Option<PartialRecord>,
    failed: bool,
}

impl ModelPrefixDecoder {
    /// Number of accepted original normalized events, for exact transport continuity checks.
    pub fn event_count(&self) -> u64 {
        self.builder.events
    }

    /// Appends one bounded live JSON page; validates stream grammar incrementally.
    pub fn append(
        &mut self,
        records: Vec<ModelLiveRecord>,
        max_encoded_bytes: usize,
    ) -> Result<()> {
        if self.failed {
            return Err(invalid("decoder previously failed"));
        }
        self.failed = true;
        for record in records {
            match record {
                ModelLiveRecord::EventPart { t, s, more } => {
                    self.append_part(None, t, s, more, max_encoded_bytes)?;
                }
                ModelLiveRecord::TextPart { i, t, s, more } => {
                    self.append_part(Some((DeltaKind::Text, i)), t, s, more, max_encoded_bytes)?;
                }
                ModelLiveRecord::ReasoningPart { i, t, s, more } => {
                    self.append_part(
                        Some((DeltaKind::Reasoning, i)),
                        t,
                        s,
                        more,
                        max_encoded_bytes,
                    )?;
                }
                ModelLiveRecord::ToolArgsPart { i, t, s, more } => {
                    self.append_part(
                        Some((DeltaKind::ToolArguments, i)),
                        t,
                        s,
                        more,
                        max_encoded_bytes,
                    )?;
                }
                _ if self.partial.is_some() => {
                    return Err(invalid("unterminated part before next record"));
                }
                ModelLiveRecord::Text { i, t0, dt, s } => {
                    self.append_run(DeltaKind::Text, i, t0, &dt, s)?;
                }
                ModelLiveRecord::Reasoning { i, t0, dt, s } => {
                    self.append_run(DeltaKind::Reasoning, i, t0, &dt, s)?;
                }
                ModelLiveRecord::ToolArgs { i, t0, dt, s } => {
                    self.append_run(DeltaKind::ToolArguments, i, t0, &dt, s)?;
                }
                ModelLiveRecord::Event { t, e } => self.append_event(t, e)?,
            }
            if self.builder.encoded_len() > max_encoded_bytes {
                return Err(invalid("prefix capacity exceeded"));
            }
        }
        self.failed = false;
        Ok(())
    }

    fn append_event(&mut self, t: u64, event: LanguageEvent) -> Result<()> {
        if matches!(event, LanguageEvent::ContentDelta { .. }) {
            return Err(invalid("content delta must use a packed delta run"));
        }
        self.builder.push(t, event)
    }

    fn append_part(
        &mut self,
        delta: Option<(DeltaKind, u32)>,
        t: u64,
        slice: String,
        more: bool,
        max_encoded_bytes: usize,
    ) -> Result<()> {
        if slice.is_empty() {
            return Err(invalid("empty live part"));
        }
        let received = self.partial.as_ref().map_or(0, |part| part.text.len()) + slice.len();
        if rsi_counters::observe!(
            Budgets,
            self.builder.encoded_len() + received > max_encoded_bytes.min(STREAM_BYTES)
        ) {
            return Err(invalid("prefix capacity exceeded"));
        }
        let text = if let Some(mut pending) = self.partial.take() {
            if (pending.delta, pending.t) != (delta, t) {
                return Err(invalid("mismatched part continuation"));
            }
            pending.text.push_str(&slice);
            pending.text
        } else {
            slice
        };
        if more {
            self.partial = Some(PartialRecord { delta, t, text });
            Ok(())
        } else if let Some((kind, index)) = delta {
            self.builder.push_delta(t, index, kind, text)
        } else {
            rsi_counters::observe!(Serialization);
            let event = serde_json::from_str(&text)
                .map_err(|_| invalid("invalid structural event JSON"))?;
            self.append_event(t, event)
        }
    }

    fn append_run(
        &mut self,
        kind: DeltaKind,
        index: u32,
        t0: u64,
        dt: &[u64],
        s: Vec<SmolStr>,
    ) -> Result<()> {
        if s.len() != dt.len() + 1 {
            return Err(invalid("malformed live delta run"));
        }
        let mut elapsed = t0;
        for (frag, gap) in s
            .into_iter()
            .zip(std::iter::once(0).chain(dt.iter().copied()))
        {
            elapsed = elapsed
                .checked_add(gap)
                .ok_or_else(|| invalid("clock overflow"))?;
            self.builder.push_delta(elapsed, index, kind, frag)?;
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
            return Err(invalid("unterminated live part at snapshot boundary"));
        }
        if self.builder.events != expected_events {
            self.failed = true;
            return Err(invalid("prefix event count differs"));
        }
        Ok(self.builder.prefix())
    }
}

#[derive(Clone, Debug)]
struct OpenDeltaRun {
    kind: DeltaKind,
    index: u32,
    start_event: u64,
    t0: u64,
    dt: Vec<u64>,
    s: Vec<SmolStr>,
    json_bytes: usize,
}

impl OpenDeltaRun {
    fn seal(self, end_ms: u64) -> Arc<PrefixRecord> {
        Arc::new(PrefixRecord {
            start_event: self.start_event,
            json_bytes: self.json_bytes,
            end_ms,
            record: ModelStreamRecord::run(self.kind, self.index, self.t0, self.dt, self.s),
        })
    }
}

/// An admitted attempt's compact accumulator. Capacity refusal leaves the accepted prefix intact.
#[derive(Debug, Default)]
pub struct ModelAttemptBuilder {
    sealed: Vec<Arc<PrefixRecord>>,
    records_json_bytes: usize,
    open: Option<OpenDeltaRun>,
    elapsed_ms: u64,
    validator: LanguageStreamValidator,
    events: u64,
}

fn check_capacity(actual: usize, maximum: usize) -> Result<()> {
    if rsi_counters::observe!(Budgets, actual > maximum) {
        return Err(SessionError::TooLarge {
            kind: "model_output.capacity",
            maximum,
            actual,
        });
    }
    Ok(())
}

impl ModelAttemptBuilder {
    /// Starts an empty admitted attempt.
    pub fn new() -> Self {
        Self::default()
    }

    fn encoded_len(&self) -> usize {
        STREAM_ENVELOPE_BASE_BYTES + self.records_json_bytes
    }

    /// The [validator's admitted byte position](LanguageStreamValidator::assembled_bytes).
    #[must_use]
    pub const fn assembled_bytes(&self) -> usize {
        self.validator.assembled_bytes()
    }

    /// Appends exactly one original event and its clock offset.
    pub fn push(&mut self, elapsed_ms: u64, event: LanguageEvent) -> Result<()> {
        if let LanguageEvent::ContentDelta { index, delta } = event {
            let (kind, text) = delta.into_parts();
            return self.push_delta(elapsed_ms, index, kind, text);
        }
        self.gap(elapsed_ms)?;
        let encoded = self.encoded_len();
        let separator = usize::from(self.events != 0);
        let bytes = event_record_json_len(elapsed_ms, &event)?;
        let reserve = if is_terminal(&event) {
            0
        } else {
            MODEL_ATTEMPT_TERMINAL_RESERVE
        };
        check_capacity(encoded + separator + bytes, STREAM_BYTES - reserve)?;
        self.validator
            .push(&event)
            .map_err(|error| invalid(error.to_string()))?;
        self.seal_open();
        self.sealed.push(Arc::new(PrefixRecord {
            start_event: self.events,
            end_ms: elapsed_ms,
            json_bytes: bytes,
            record: ModelStreamRecord::Event {
                t: elapsed_ms,
                e: event,
            },
        }));
        self.records_json_bytes += separator + bytes;
        self.elapsed_ms = elapsed_ms;
        self.events += 1;
        Ok(())
    }

    fn gap(&self, elapsed_ms: u64) -> Result<u64> {
        elapsed_ms
            .checked_sub(self.elapsed_ms)
            .ok_or_else(|| invalid("clock moved backwards"))
    }

    fn push_delta(
        &mut self,
        elapsed_ms: u64,
        index: u32,
        kind: DeltaKind,
        text: impl std::ops::Deref<Target = str> + Into<SmolStr>,
    ) -> Result<()> {
        let gap = self.gap(elapsed_ms)?;
        let encoded = self.encoded_len();
        let separator = usize::from(self.events != 0);
        let fragment = rsi_counters::observe!(Counting, json_escaped_str_len(&text));
        let open = self
            .open
            .as_mut()
            .filter(|r| r.kind == kind && r.index == index);
        let added = if let Some(run) = &open {
            // The first gap introduces the dt array. Later gaps add a comma.
            (if run.dt.is_empty() { 8 } else { 1 }) + u64_decimal_len(gap) + 1 + fragment
        } else {
            separator
                + run_prefix_len(kind)
                + u64_decimal_len(u64::from(index))
                + 6
                + u64_decimal_len(elapsed_ms)
                + 8
                + fragment
        };
        check_capacity(
            encoded + added,
            STREAM_BYTES - MODEL_ATTEMPT_TERMINAL_RESERVE,
        )?;
        self.validator
            .push_deltas(index, kind, std::slice::from_ref(&text))
            .map_err(|error| invalid(error.to_string()))?;
        if let Some(run) = open {
            run.dt.push(gap);
            run.s.push(text.into());
            run.json_bytes += added;
        } else {
            self.seal_open();
            self.open = Some(OpenDeltaRun {
                kind,
                index,
                start_event: self.events,
                t0: elapsed_ms,
                dt: Vec::new(),
                s: vec![text.into()],
                json_bytes: added - separator,
            });
        }
        self.records_json_bytes += added;

        self.elapsed_ms = elapsed_ms;
        self.events += 1;
        if self.open.as_ref().is_some_and(|run| {
            rsi_counters::observe!(Budgets, run.json_bytes >= MAX_OPEN_RUN_BYTES)
                || rsi_counters::observe!(Budgets, run.s.len() == MAX_OPEN_RUN_FRAGMENTS)
        }) {
            self.seal_open();
        }
        Ok(())
    }

    /// Borrows the terminal once one has been admitted.
    #[must_use]
    pub fn terminal(&self) -> Option<&LanguageEvent> {
        match &self.sealed.last()?.record {
            ModelStreamRecord::Event { e, .. } if is_terminal(e) => Some(e),
            _ => None,
        }
    }

    fn seal_open(&mut self) {
        if let Some(open) = self.open.take() {
            self.sealed.push(open.seal(self.elapsed_ms));
        }
    }

    /// Takes a stable prefix while sharing every sealed record via Arc.
    pub fn prefix(&self) -> ModelAttemptPrefix {
        let mut records = Vec::with_capacity(self.sealed.len() + usize::from(self.open.is_some()));
        records.extend_from_slice(&self.sealed);
        if let Some(open) = &self.open {
            records.push(open.clone().seal(self.elapsed_ms));
        }
        ModelAttemptPrefix {
            records,
            events: self.events,
            records_json_bytes: self.records_json_bytes,
        }
    }

    /// Seals an incrementally validated stream for durable publication.
    pub fn finish(self, retain_context: bool) -> Result<ModelAttemptLog> {
        self.finish_with_retry(retain_context, None)
    }

    /// Seals a response for execution. The private issuer never leaves this settlement.
    pub fn finish_for_execution(
        self,
        retain_context: bool,
        scheduled_retry: Option<ScheduledModelRetry>,
    ) -> Result<ModelAttemptLog> {
        self.seal(retain_context, scheduled_retry, true)
    }

    /// Seals the terminal event and retry decision without live execution authority.
    pub fn finish_with_retry(
        self,
        retain_context: bool,
        scheduled_retry: Option<ScheduledModelRetry>,
    ) -> Result<ModelAttemptLog> {
        self.seal(retain_context, scheduled_retry, false)
    }

    fn seal(
        mut self,
        retain_context: bool,
        scheduled_retry: Option<ScheduledModelRetry>,
        for_execution: bool,
    ) -> Result<ModelAttemptLog> {
        self.seal_open();
        let live_prefix_bytes = self.encoded_len();
        let mut coalesced = Vec::new();
        let mut sealed = self.sealed.into_iter();
        while let Some(first) = sealed.next() {
            coalesced.push(first.into_durable(&mut sealed));
        }
        ModelAttemptLog::from_validated_stream(
            StreamData {
                v: 2,
                retain_context,
                scheduled_retry,
                records: coalesced,
            },
            self.events,
            live_prefix_bytes,
            for_execution,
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
        AiError, ContentDelta, ContentStart, DispatchStatus, ErrorKind, ErrorPhase, FinishReason,
    };

    #[test]
    fn packed_records_accept_reordered_fields_and_only_complete_variant_shapes() {
        for json in [
            r#"{"s":["a","界"],"dt":[18446744073709551615],"i":0,"t0":0,"k":"te\u0078t"}"#,
            r#"{"i":1,"s":["\n"],"k":"reasoning","t0":2}"#,
            r#"{"k":"tool_args","dt":[],"s":["{}"],"t0":7,"i":3}"#,
            r#"{"e":{"type":"content_finished","index":0},"t":1,"k":"event"}"#,
        ] {
            let record: ModelStreamRecord = serde_json::from_str(json).unwrap();
            let live: ModelLiveRecord = serde_json::from_str(json).unwrap();
            assert_eq!(
                serde_json::to_vec(&record).unwrap(),
                serde_json::to_vec(&live).unwrap()
            );
        }
        for invalid in [
            r#"["text",0,0,[],["a"]]"#,
            r#"{"i":0,"t0":0,"s":["a"]}"#,
            r#"{"k":"text","t0":0,"s":["a"]}"#,
            r#"{"k":"text","i":0,"t0":0,"s":["a"],"t":0}"#,
            r#"{"k":"text","i":0,"t0":0,"s":["a"],"x":null}"#,
            r#"{"k":"text","i":0,"t0":0,"s":["a"],"dt":null}"#,
            r#"{"k":"text","i":0,"t0":0,"s":["a"],"dt":[],"dt":[]}"#,
            r#"{"k":"text","i":0,"t0":0,"s":["a"],"k":"text"}"#,
            r#"{"k":"text","i":0,"t0":0,"s":["a","b"],"dt":[-1]}"#,
            r#"{"k":"tool_args_part","i":0,"t0":0,"s":["a"]}"#,
            r#"{"k":"event","i":0,"t0":0,"s":["a"]}"#,
            r#"{"e":{"type":"content_finished","index":0},"t":1,"k":"event","dt":[]}"#,
        ] {
            assert!(
                serde_json::from_str::<ModelStreamRecord>(invalid).is_err(),
                "{invalid}"
            );
        }
    }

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
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        builder
            .push(
                10,
                LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Text("hello\n\"界\"".into()),
                },
            )
            .unwrap();
        builder
            .push(
                15,
                LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Text("\x00🦀".into()),
                },
            )
            .unwrap();
        builder
            .push(20, LanguageEvent::ContentFinished { index: 0 })
            .unwrap();
        builder
            .push(
                25,
                LanguageEvent::Finished {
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
    fn growing_live_runs_keep_small_text_inline_and_share_long_fragments() {
        let mut builder = ModelAttemptBuilder::new();
        builder
            .push(
                0,
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        let opening = builder.prefix();
        let long = "界🦀".repeat(100);
        let delta = |text| LanguageEvent::ContentDelta {
            index: 0,
            delta: ContentDelta::Text(text),
        };
        builder.push(1, delta("界".into())).unwrap();
        builder.push(2, delta(long.clone())).unwrap();
        let first = builder.prefix();
        builder.push(5, delta("!".into())).unwrap();
        let second = builder.prefix();

        let (_, _, _, gaps, earlier) = first.records[1].record.delta_parts().unwrap();
        assert_eq!(gaps, &[1]);
        assert_eq!(earlier, &["界", long.as_str()]);
        assert!(!earlier[0].is_heap_allocated());
        let (_, _, _, gaps, later) = second.records[1].record.delta_parts().unwrap();
        assert_eq!(gaps, &[1, 3]);
        assert_eq!(later, &["界", long.as_str(), "!"]);
        assert_eq!(earlier[1].as_ptr(), later[1].as_ptr());

        let page = second.live_pages_after(1).pop().unwrap();
        let ModelLiveRecord::Text { s, .. } = &page[0] else {
            panic!("expected packed text")
        };
        assert_eq!(s[1].as_ptr(), earlier[1].as_ptr());
        let mut decoder = ModelPrefixDecoder::default();
        decoder
            .append(
                opening.live_pages_after(0).pop().unwrap(),
                opening.encoded_len(),
            )
            .unwrap();
        decoder.append(page, second.encoded_len()).unwrap();
        let restored = decoder.prefix(4).unwrap();
        assert_eq!(restored, second);
        assert_eq!(
            restored.records[1].record.delta_parts().unwrap().4[1].as_ptr(),
            earlier[1].as_ptr()
        );
    }

    #[test]
    fn prefix_and_durable_admission_reject_the_same_block_type_violation() {
        let mut builder = ModelAttemptBuilder::new();
        builder
            .push(
                0,
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        let mut decoder = ModelPrefixDecoder::default();
        let first = builder.prefix();
        for page in first.live_pages_after(0) {
            decoder.append(page, MAXIMUM_MODEL_ATTEMPT_BYTES).unwrap();
        }
        assert_eq!(decoder.prefix(1).unwrap().events().count(), 1);
        let mismatch = LanguageEvent::ContentDelta {
            index: 0,
            delta: ContentDelta::Reasoning("x".into()),
        };
        assert!(
            builder
                .push(1, mismatch)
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
                .append(vec![wrong], MAXIMUM_MODEL_ATTEMPT_BYTES)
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

    fn call(index: u32, id: &str) -> LanguageEvent {
        LanguageEvent::ContentStarted {
            index,
            content: ContentStart::ToolCall {
                id: id.into(),
                name: "read".into(),
                kind: rsi_ai_protocol::ToolCallKind::Function,
            },
        }
    }

    fn arguments(index: u32, text: &str) -> LanguageEvent {
        LanguageEvent::ContentDelta {
            index,
            delta: ContentDelta::ToolArguments(text.into()),
        }
    }

    #[test]
    fn tool_calls_follow_start_order_and_only_complete_attempts_authorize_projection() {
        for reason in [
            FinishReason::ToolCalls,
            FinishReason::Cancelled,
            FinishReason::MaxTokens,
        ] {
            let events = [
                call(0, "z"),
                arguments(0, "{"),
                LanguageEvent::ContentStarted {
                    index: 1,
                    content: ContentStart::Text,
                },
                call(2, "a"),
                arguments(2, "{}"),
                LanguageEvent::ContentFinished { index: 2 },
                arguments(0, r#""x":"#),
                arguments(0, r#""水""#),
                LanguageEvent::ContentFinished { index: 1 },
                arguments(0, " "),
                arguments(0, "}"),
                LanguageEvent::ContentFinished { index: 0 },
                LanguageEvent::Finished {
                    reason: reason.clone(),
                    replay: None,
                },
            ];
            let log =
                ModelAttemptLog::from_events(events.into_iter().map(|e| (1, e)), true).unwrap();
            let mut calls = log.tool_calls().unwrap();
            if reason == FinishReason::ToolCalls {
                assert_eq!(calls.len(), 2);
                let first = calls.next().unwrap();
                assert_eq!(first.id, "z");
                let joined = first.arguments();
                assert_eq!(joined, r#"{"x":"水" }"#);
                assert!(matches!(joined, Cow::Borrowed(_)));
                assert_eq!(first.argument_parts().count(), 1);
                let single = calls.next().unwrap();
                assert_eq!(single.id, "a");
                assert!(matches!(single.arguments(), Cow::Borrowed("{}")));
                assert_eq!(single.name, "read");
            } else {
                assert_eq!(calls.len(), 0);
            }
        }
    }

    #[test]
    fn one_run_stays_borrowed_and_interleaved_freeform_moves_into_the_call() {
        let events = [
            LanguageEvent::ContentStarted {
                index: 0,
                content: ContentStart::ToolCall {
                    id: "p".into(),
                    name: "edit".into(),
                    kind: rsi_ai_protocol::ToolCallKind::Freeform,
                },
            },
            arguments(0, "add "),
            call(1, "c"),
            arguments(1, "{"),
            arguments(1, "}"),
            LanguageEvent::ContentFinished { index: 1 },
            arguments(0, "水\n"),
            LanguageEvent::ContentFinished { index: 0 },
            LanguageEvent::Finished {
                reason: FinishReason::ToolCalls,
                replay: None,
            },
        ];
        let log = ModelAttemptLog::from_events(events.into_iter().map(|e| (1, e)), true).unwrap();
        let mut calls = log.tool_calls().unwrap();
        let patch = calls.next().unwrap();
        let Cow::Borrowed(input) = patch.arguments() else {
            panic!("inspection copied the joined input");
        };
        let original = input.as_ptr();
        let call = patch.into_invocation("effect").unwrap().into_call();
        let text = call.arguments.as_str().unwrap();
        assert_eq!(text, "add 水\n");
        assert_eq!(text.as_ptr(), original);
        let packed = calls.next().unwrap();
        assert!(packed.argument_parts().eq(["{", "}"]));
        assert_eq!(packed.arguments(), "{}");
        let call = packed.into_invocation("effect").unwrap().into_call();
        assert_eq!(*call.arguments, serde_json::json!({}));
    }

    #[test]
    fn tool_arguments_bound_each_call_in_bytes_across_packed_runs_after_replay() {
        use rsi_tools_protocol::MAXIMUM_TOOL_JSON_BYTES as LIMIT;

        let prefix = "a".repeat(LIMIT - 4);
        for (last, overflow) in [("!", false), ("é", true)] {
            let events = [
                call(0, "other"),
                call(1, "large"),
                arguments(1, &prefix),
                arguments(0, "{}"),
                arguments(1, "界"),
                arguments(1, last),
                LanguageEvent::ContentFinished { index: 0 },
                LanguageEvent::ContentFinished { index: 1 },
                LanguageEvent::Finished {
                    reason: FinishReason::ToolCalls,
                    replay: None,
                },
            ];
            let original =
                ModelAttemptLog::from_events(events.into_iter().map(|e| (1, e)), true).unwrap();
            let log: ModelAttemptLog =
                serde_json::from_slice(&serde_json::to_vec(&original).unwrap()).unwrap();
            if overflow {
                assert!(matches!(log.tool_calls(), Err(SessionError::TooLarge {
                    kind: "model Tool arguments", actual, maximum: LIMIT,
                }) if actual == LIMIT + 1));
            } else {
                let mut calls = log.tool_calls().unwrap();
                assert_eq!(calls.next().unwrap().arguments(), "{}");
                let last = calls.next().unwrap();
                let joined = last.arguments();
                assert_eq!(joined.len(), LIMIT);
                assert!(joined.ends_with("界!"));
            }
        }
    }

    #[test]
    fn suffix_inside_a_run_keeps_exact_clocks_before_a_large_escaped_fragment() {
        let mut builder = ModelAttemptBuilder::new();
        builder
            .push(
                0,
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        let mut decoder = ModelPrefixDecoder::default();
        for (elapsed, text) in [
            (1, "a".into()),
            (127, "b".into()),
            (129, "汉".into()),
            (40_000, "\x01🦀".repeat(62_000)),
        ] {
            builder
                .push(
                    elapsed,
                    LanguageEvent::ContentDelta {
                        index: 0,
                        delta: ContentDelta::Text(text),
                    },
                )
                .unwrap();
            if elapsed == 1 {
                let prefix = builder.prefix();
                for page in prefix.live_pages_after(0) {
                    decoder.append(page, prefix.encoded_len()).unwrap();
                }
            }
        }
        let prefix = builder.prefix();
        let pages = prefix.live_pages_after(2);
        assert!(pages.len() > 2);
        for page in pages {
            assert!(serde_json::to_vec(&page).unwrap().len() <= MAX_LIVE_PAGE_RECORD_BYTES);
            decoder.append(page, prefix.encoded_len()).unwrap();
        }
        assert_eq!(decoder.prefix(5).unwrap(), prefix);
        let mut cursor = ModelEventCursor::default();
        let _ = prefix.events_after(&mut cursor).take(2).count();
        let times = decoder
            .prefix(5)
            .unwrap()
            .events_after(&mut cursor)
            .map(|item| item.unwrap().0)
            .collect::<Vec<_>>();
        assert_eq!(times, [127, 129, 40_000]);
    }

    #[test]
    fn structural_pieces_cannot_change_identity_or_hide_packed_deltas() {
        let part = |t, s: &str, more| ModelLiveRecord::EventPart {
            t,
            s: s.into(),
            more,
        };
        let initial = part(0, r#"{"type":"content_"#, true);
        let mut pending = ModelPrefixDecoder::default();
        pending.append(vec![initial.clone()], 4096).unwrap();
        assert_eq!(pending.event_count(), 0);
        assert!(pending.prefix(0).is_err());
        for next in [
            part(
                0,
                r#"delta","index":0,"delta":{"type":"text","value":"x"}}"#,
                false,
            ),
            part(1, r#"started","index":0,"content":{"type":"text"}}"#, false),
            ModelLiveRecord::TextPart {
                i: 0,
                t: 0,
                s: "x".into(),
                more: false,
            },
            part(0, "", false),
        ] {
            let mut decoder = ModelPrefixDecoder::default();
            decoder.append(vec![initial.clone()], 4096).unwrap();
            assert!(decoder.append(vec![next], 4096).is_err());
            assert!(decoder.append(vec![], 4096).is_err());
        }
    }

    #[test]
    fn suffix_page_boundaries_are_checked_before_indexing() {
        let mut builder = ModelAttemptBuilder::new();
        builder
            .push(
                0,
                LanguageEvent::ContentStarted {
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
                LanguageEvent::ContentStarted {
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
        builder.push(127, event).unwrap();
        let prefix = builder.prefix();
        let pages = prefix.live_pages_after(0);
        assert!(pages.len() > 3);
        let mut decoder = ModelPrefixDecoder::default();
        for page in &pages {
            assert!(serde_json::to_vec(page).unwrap().len() <= MAX_LIVE_PAGE_RECORD_BYTES + 128);
            decoder
                .append(page.clone(), MAXIMUM_MODEL_ATTEMPT_BYTES + 4096)
                .unwrap();
        }
        assert_eq!(decoder.prefix(2).unwrap(), prefix);

        // Unterminated part fails closed at snapshot boundary.
        let mut partial = ModelPrefixDecoder::default();
        partial
            .append(pages[0].clone(), MAXIMUM_MODEL_ATTEMPT_BYTES + 4096)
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
                LanguageEvent::ContentStarted {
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
        builder.push(127, event.clone()).unwrap();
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
            .push(128, LanguageEvent::ContentFinished { index: 0 })
            .unwrap();
        builder
            .push(
                16_384,
                LanguageEvent::Finished {
                    reason: FinishReason::Stop,
                    replay: None,
                },
            )
            .unwrap();
        let recorded_bytes = builder.encoded_len();
        let log = builder.finish(true).unwrap();
        assert_eq!(
            log.body_budget().reserve,
            recorded_bytes + SETTLEMENT_ENVELOPE_BYTES
        );
        let decoded: ModelAttemptLog =
            serde_json::from_slice(&serde_json::to_vec(&log).unwrap()).unwrap();
        assert_eq!(decoded.body_budget().reserve, 0);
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
    fn settlement_joins_shared_and_owned_runs_only_within_one_block() {
        let mut builder = ModelAttemptBuilder::new();
        for index in 0..2 {
            builder
                .push(
                    0,
                    LanguageEvent::ContentStarted {
                        index,
                        content: ContentStart::Text,
                    },
                )
                .unwrap();
        }
        let delta = |index, text| LanguageEvent::ContentDelta {
            index,
            delta: ContentDelta::Text(text),
        };
        let wide = "x".repeat(MAX_OPEN_RUN_BYTES);
        builder.push(3, delta(0, wide.clone())).unwrap();
        builder.push(7, delta(0, wide.clone())).unwrap();
        let live = builder.prefix();
        builder.push(11, delta(0, "界".into())).unwrap();
        builder.push(11, delta(0, "🙂".into())).unwrap();
        builder.push(16, delta(1, "separate".into())).unwrap();
        builder.push(19, delta(0, "again".into())).unwrap();
        builder
            .push(
                21,
                LanguageEvent::Finished {
                    reason: FinishReason::MaxTokens,
                    replay: None,
                },
            )
            .unwrap();

        let log = builder.finish(false).unwrap();
        assert_eq!(log.event_count(), 9);
        let expected: Vec<_> = log.events().map(Result::unwrap).collect();
        for delivered in 0..=usize::try_from(live.event_count()).unwrap() {
            let mut cursor = ModelEventCursor::default();
            let seen = live
                .events_after(&mut cursor)
                .take(delivered)
                .map(Result::unwrap)
                .collect::<Vec<_>>();
            assert_eq!(seen, expected[..delivered]);
            for event in &expected[delivered..] {
                let mut fork = cursor.clone();
                let count = cursor.event_count();
                assert_eq!(
                    &log.events_after(&mut cursor).next().unwrap().unwrap(),
                    event
                );
                assert_eq!(cursor.event_count(), count + 1);
                assert_eq!(fork.event_count(), count);
                assert_eq!(&log.events_after(&mut fork).next().unwrap().unwrap(), event);
            }
            assert!(log.events_after(&mut cursor).next().is_none());
            assert_eq!(cursor.event_count(), log.event_count());
        }
        let (_, index, t0, gaps, parts) = log.0.data.records[2].delta_parts().unwrap();
        assert_eq!((index, t0, gaps), (0, 3, [4, 4, 0].as_slice()));
        assert_eq!(parts, [wide.as_str(), wide.as_str(), "界", "🙂"]);
        for (record, part) in live.records[2..].iter().zip(parts) {
            let held = record.record.delta_parts().unwrap().4;
            assert_eq!(held.len(), 1);
            assert_eq!(held[0].as_ptr(), part.as_ptr());
        }
    }

    #[test]
    fn prefix_cursor_resumes_across_tail_growth_sealing_and_durable_coalescing() {
        let mut builder = ModelAttemptBuilder::new();
        builder
            .push(
                0,
                LanguageEvent::ContentStarted {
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
                        LanguageEvent::ContentDelta {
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
            .push(50_000, LanguageEvent::ContentFinished { index: 0 })
            .unwrap();
        builder
            .push(
                50_001,
                LanguageEvent::Finished {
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
                    LanguageEvent::ContentStarted {
                        index: 0,
                        content: ContentStart::Text,
                    },
                )
                .unwrap();
            builder
                .push(
                    1,
                    LanguageEvent::ContentDelta {
                        index: 0,
                        delta: ContentDelta::Text("partial".into()),
                    },
                )
                .unwrap();
            builder
                .push(
                    2,
                    LanguageEvent::Finished {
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
    fn packed_tool_calls_round_trip_without_exposing_arguments_as_text() {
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
        assert_eq!(decoded, log);
        let mut assembled = LanguageAssembler::new();
        for (_, event) in &tool_events {
            assembled.push(event).unwrap();
        }
        assert_eq!(decoded.assemble().unwrap(), assembled.finish().unwrap());
        assert_eq!(decoded.first_output_ms(), Some(5));
        assert_eq!(decoded.elapsed_ms(), 35);
        assert_eq!(decoded.usage(), None);
        assert_eq!(
            decoded.events().collect::<Result<Vec<_>>>().unwrap(),
            tool_events
        );
    }

    #[test]
    fn bounded_prefix_uses_block_order_for_interleaved_output() {
        use rsi_ai_protocol::FinishReason;
        let mut builder = ModelAttemptBuilder::new();
        for index in 0..2 {
            builder
                .push(
                    index.into(),
                    LanguageEvent::ContentStarted {
                        index,
                        content: ContentStart::Text,
                    },
                )
                .unwrap();
        }
        for (index, part) in [(1, "last"), (0, "界"), (1, "part"), (0, "a")] {
            builder
                .push(
                    2,
                    LanguageEvent::ContentDelta {
                        index,
                        delta: ContentDelta::Text(part.into()),
                    },
                )
                .unwrap();
        }
        for index in 0..2 {
            builder
                .push(3, LanguageEvent::ContentFinished { index })
                .unwrap();
        }
        builder
            .push(
                4,
                LanguageEvent::Finished {
                    reason: FinishReason::Stop,
                    replay: None,
                },
            )
            .unwrap();
        let attempt = builder.finish(true).unwrap();
        assert_eq!(
            attempt.extract_visible_text_and_reasoning().0,
            "界alastpart"
        );
        let (answer, _, more) = attempt.visible_text_prefixes(5, false);
        assert_eq!(answer, "界al");
        assert!(more);
    }

    #[test]
    fn durable_attempt_lengths_cannot_come_from_the_sender() {
        let mut body = serde_json::json!({
            "v": 2, "retain_context": true,
            "records": [{"k": "event", "t": 0, "e": {
                "type": "finished", "reason": "max_tokens",
                "replay": {"namespace": "fixture", "version": 1, "value": {"x": 1}}
            }}]
        });
        serde_json::from_value::<ModelAttemptLog>(body.clone()).unwrap();
        for name in ["assembled_bytes", "live_prefix_bytes"] {
            body[name] = 0.into();
            assert!(serde_json::from_value::<ModelAttemptLog>(body.clone()).is_err());
            body.as_object_mut().unwrap().remove(name);
        }
        body["records"][0]["e"]["replay"]["encoded_len"] = 0.into();
        assert!(serde_json::from_value::<ModelAttemptLog>(body).is_err());
    }

    #[test]
    fn escaped_fragments_and_replay_observe_the_exact_durable_stream_boundary() {
        let mut data = StreamData {
            v: 2,
            retain_context: true,
            scheduled_retry: None,
            records: vec![
                ModelStreamRecord::Event {
                    t: 0,
                    e: LanguageEvent::ContentStarted {
                        index: 0,
                        content: ContentStart::Text,
                    },
                },
                ModelStreamRecord::Text {
                    i: 0,
                    t0: 0,
                    dt: vec![u64::MAX],
                    s: vec![SmolStr::default(), "a".into()],
                },
                ModelStreamRecord::Event {
                    t: u64::MAX,
                    e: LanguageEvent::ContentFinished { index: 0 },
                },
                ModelStreamRecord::Event {
                    t: u64::MAX,
                    e: LanguageEvent::Finished {
                        reason: FinishReason::Stop,
                        replay: Some(
                            rsi_ai_protocol::ProviderExtension::new(
                                "fixture.replay",
                                1,
                                serde_json::json!({"x":"a".repeat(4096)}),
                            )
                            .unwrap(),
                        ),
                    },
                },
            ],
        };
        let remaining = STREAM_BYTES - serde_json::to_vec(&data).unwrap().len();
        let ModelStreamRecord::Text { s, .. } = &mut data.records[1] else {
            unreachable!()
        };
        s[0] = ("\0".repeat(remaining / 6) + &"x".repeat(remaining % 6)).into();
        let mut bytes = serde_json::to_vec(&data).unwrap();
        assert_eq!(bytes.len(), STREAM_BYTES);
        let attempt: ModelAttemptLog = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(attempt.elapsed_ms(), u64::MAX);
        let fragment = bytes.iter().position(|b| *b == b'\\').unwrap();
        bytes.insert(fragment, b'x');
        let rejected = serde_json::from_slice::<ModelAttemptLog>(&bytes);
        assert!(
            matches!(rejected, Err(err) if err.to_string().contains("encoded evidence exceeds"))
        );
    }

    #[test]
    fn scheduled_retry_round_trips_when_the_failed_terminal_fills_the_stream() {
        use crate::{
            EffectId, MAXIMUM_AGENT_IDENTIFIER_BYTES, ModelEventPurpose, SessionFact,
            SessionFactBody, TurnId,
        };
        let mut builder = ModelAttemptBuilder::new();
        builder
            .push(
                0,
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        let failed = LanguageEvent::Failed {
            error: AiError::new(
                ErrorKind::RateLimited,
                ErrorPhase::Stream,
                DispatchStatus::Dispatched,
                "provider.rate_limit",
            )
            .unwrap(),
            replay: Some(
                rsi_ai_protocol::ProviderExtension::new(
                    "replay",
                    1,
                    serde_json::Value::String("r".repeat(MODEL_ATTEMPT_TERMINAL_RESERVE)),
                )
                .unwrap(),
            ),
        };
        // Fill the last run exactly, including both commas and the terminal.
        let fixed = builder.encoded_len()
            + 2
            + delta_run_json_len(DeltaKind::Text, 0, 0, &[], &[SmolStr::default()])
            + event_record_json_len(0, &failed).unwrap();
        builder
            .push(
                0,
                LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Text("x".repeat(STREAM_BYTES - fixed)),
                },
            )
            .unwrap();
        // A second timestamp digit would exceed the event budget by one.
        assert!(builder.push(10, failed.clone()).is_err());
        builder.push(0, failed).unwrap();
        assert_eq!(builder.encoded_len(), STREAM_BYTES);
        let retry = ScheduledModelRetry {
            effect_id: EffectId::new("n".repeat(MAXIMUM_AGENT_IDENTIFIER_BYTES)).unwrap(),
            number: 16,
            delay_ms: 60_000,
        };
        let attempt = builder.finish_with_retry(false, Some(retry)).unwrap();
        let fact = SessionFact::new(
            u64::MAX,
            u64::MAX,
            SessionFactBody::ModelAttemptSettled {
                turn_id: TurnId::new("t".repeat(MAXIMUM_AGENT_IDENTIFIER_BYTES)).unwrap(),
                effect_id: EffectId::new("e".repeat(MAXIMUM_AGENT_IDENTIFIER_BYTES)).unwrap(),
                attempt,
                purpose: ModelEventPurpose::ContextCompaction,
            },
        )
        .unwrap();
        let encoded = fact.encoded_body().unwrap();
        assert!(encoded.len() <= MAXIMUM_MODEL_ATTEMPT_BYTES);
        let reopened: SessionFactBody = serde_json::from_slice(encoded).unwrap();
        assert!(
            reopened.eq(fact.body()),
            "the full settlement changed on replay"
        );
    }

    #[test]
    fn failed_attempt_round_trip_preserves_usage_and_scheduled_retry() {
        let mut retry_builder = ModelAttemptBuilder::new();
        let usage = TokenUsage::new(400, 0, Some(240), None, None).unwrap();
        retry_builder
            .push(10, LanguageEvent::Usage { usage })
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
                LanguageEvent::Failed {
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
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        for ordinal in 0..1_048_577 {
            builder
                .push(
                    ordinal,
                    LanguageEvent::ContentDelta {
                        index: 0,
                        delta: ContentDelta::Text("界".into()),
                    },
                )
                .unwrap();
        }
        builder
            .push(1_048_577, LanguageEvent::ContentFinished { index: 0 })
            .unwrap();
        builder
            .push(
                u64::MAX,
                LanguageEvent::Finished {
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
                LanguageEvent::ContentStarted {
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
        while builder.push(1, delta.clone()).is_ok() {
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
                LanguageEvent::Failed {
                    error,
                    replay: None,
                },
            )
            .unwrap();
        let log = builder.finish(true).unwrap();
        assert_eq!(log.events().count(), accepted + 2);
        assert!(serde_json::to_vec(&log).unwrap().len() < MAXIMUM_MODEL_ATTEMPT_BYTES);
    }

    #[test]
    fn arithmetic_language_event_json_len_matches_serde_json() {
        use rsi_ai_protocol::ToolCallKind;

        let cases = [
            LanguageEvent::ContentStarted {
                index: 0,
                content: ContentStart::Text,
            },
            LanguageEvent::ContentStarted {
                index: 42,
                content: ContentStart::Reasoning,
            },
            LanguageEvent::ContentStarted {
                index: 999,
                content: ContentStart::ToolCall {
                    id: "call_abc_123".into(),
                    name: "shell_exec".into(),
                    kind: ToolCallKind::Function,
                },
            },
            LanguageEvent::ContentStarted {
                index: 7,
                content: ContentStart::ToolCall {
                    id: "id\"with\\escapes\n".into(),
                    name: "tool_1".into(),
                    kind: ToolCallKind::Freeform,
                },
            },
            LanguageEvent::ContentFinished { index: 0 },
            LanguageEvent::ContentFinished { index: u32::MAX },
            LanguageEvent::Usage {
                usage: TokenUsage::new(120, 45, Some(10), None, Some(0)).unwrap(),
            },
            LanguageEvent::Finished {
                reason: FinishReason::Stop,
                replay: None,
            },
            LanguageEvent::Finished {
                reason: FinishReason::ToolCalls,
                replay: None,
            },
            LanguageEvent::Finished {
                reason: FinishReason::MaxTokens,
                replay: None,
            },
            LanguageEvent::Finished {
                reason: FinishReason::ContentFilter,
                replay: None,
            },
            LanguageEvent::Finished {
                reason: FinishReason::Cancelled,
                replay: None,
            },
        ];
        for (i, event) in cases.into_iter().enumerate() {
            let t = (i as u64) * 137;
            let expected_event = serde_json::to_string(&event).unwrap().len();
            assert_eq!(language_event_json_len(&event).unwrap(), expected_event);
            let record = ModelStreamRecord::Event {
                t,
                e: event.clone(),
            };
            let expected_record = serde_json::to_string(&record).unwrap().len();
            assert_eq!(record.json_len().unwrap(), expected_record);
        }
    }
}
