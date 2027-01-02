//! Per-session concatenated checksummed Zstandard `.log.zst` streams, `.ckpt.zst`
//! checkpoints, rollback/crash intent reconciliation, and compressed `SessionIndex`
//! projections.

mod records;
#[cfg(test)]
pub(super) use records::PARSED;

use std::borrow::Cow;

use super::catalog_records::is_default;
#[cfg(not(windows))]
use super::filesystem;
use super::session_index_pages::{
    PageBounds, PagedIndexCache, SessionIndexPage, decode_index_page,
};
use super::{
    AgentControlRecord, AgentMessage, Connection, MAXIMUM_SESSION_FACT_BYTES,
    MAXIMUM_STORE_CONTROL_PAGE_BYTES, Path, PathBuf, Result, SessionFact, SessionFactBody,
    SessionId, StepId, StoreError, TurnId, cas, fs, io_error, params, sql_error,
};
use records::{FACT_LINE_OVERHEAD, FrameRecord, Selection, frame_records, frame_records_after};
pub(super) use records::{LogRecord, claim_line};
use rsi_agent_session_protocol::{
    AgentControlRecordBody, AgentMessageContent, EffectId, InputMessageSource,
    MessageDiscardReason, MessageTarget, ModelAttemptLog, ModelEventPurpose, QueueSlot,
};
use rsi_files_native_fs::{Directory, DirectoryCreationError, EntryKind, FileStamp, file_stamp};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::sync::Arc;

/// Target uncompressed byte threshold at which active tail records coalesce into a sealed `.log.zst` frame.
pub(super) const SESSION_LOG_SEAL_BYTES: usize = 512 * 1024;
/// Individual records at or above this size are isolated into their own dedicated `.log.zst` frame
/// so byte-admitted window/suffix reads never decompress an unadmitted large payload.
pub(super) const SESSION_LOG_ISOLATE_RECORD_BYTES: usize = 36 * 1024;

/// Maximum compressed `sessions.session_index` or `session_index_pages.page_blob` size (`2 MiB`).
pub(super) const MAXIMUM_SESSION_INDEX_BLOB_BYTES: usize = 2 * 1024 * 1024;
/// Maximum uncompressed `SessionIndex` or `SessionIndexPage` JSON size (`16 MiB`).
pub(super) const MAXIMUM_SESSION_INDEX_RAW_BYTES: usize = 16 * 1024 * 1024;
/// Maximum compressed `sessions.tail_frame` blob size (`512 KiB`; raw tail is `<= 512 KiB`).
pub(super) const MAXIMUM_TAIL_FRAME_BLOB_BYTES: usize = 512 * 1024;
/// An isolated record must fit one maximum Fact plus its framing.
const MAXIMUM_SEGMENT_RAW_BYTES: usize = MAXIMUM_SESSION_FACT_BYTES + 64 * 1024;
/// Maximum `.intent` file payload bytes inside `sessions/staging`.
const MAXIMUM_INTENT_FILE_BYTES: usize = 4096;
/// Session tails sealed together per transaction and filesystem sync.
const SEAL_BATCH_LIMIT: usize = 4096;
/// Shared newline-delimited staging manifest for multi-session log extensions.
const BATCH_INTENT_FILE_NAME: &str = "batch.intent";
const INTENT_TEMP_FILE_NAME: &str = "intent.tmp";
/// Maximum `batch.intent` file payload bytes (`4096` Session IDs + newline delimiters).
const MAXIMUM_BATCH_INTENT_FILE_BYTES: usize =
    SEAL_BATCH_LIMIT * (rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES + 1);
/// Maximum worker threads used for OS filesystem journal group-commit during batch sealing.
const PARALLEL_SYNC_WORKERS: usize = 16;
/// Bounded LRU capacity for cross-segment claimed-message control frames during canonical Fact replay.
const STREAM_FACTS_CONTROL_LRU_SEGMENTS: usize = 4;
const STREAM_FACTS_CONTROL_LRU_BYTES: usize = 4 * 1024 * 1024;

pub(super) const MODEL_EFFECT_INTENT: u8 = 1;
pub(super) const MODEL_EFFECT_STARTED: u8 = 2;
pub(super) const MODEL_EFFECT_SETTLED: u8 = 4;

pub(super) fn model_effect_bit(stage: rsi_agent_session_protocol::LanguageAttemptStage<'_>) -> u8 {
    use rsi_agent_session_protocol::LanguageAttemptStage;
    match stage {
        LanguageAttemptStage::Prepared(..) => MODEL_EFFECT_INTENT,
        LanguageAttemptStage::Started => MODEL_EFFECT_STARTED,
        LanguageAttemptStage::Settled(..) => MODEL_EFFECT_SETTLED,
    }
}

/// Compact per-Fact index entry: `(logical_bytes, turn_ord_or_max, acceptance_control_seq)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct FactEntryMeta(
    pub rsi_agent_session_protocol::SessionFactLength,
    pub u32,
    pub u64,
);

impl FactEntryMeta {
    pub const NO_TURN: u32 = u32::MAX;

    pub const fn logical_bytes(self) -> usize {
        self.0.get() as usize
    }

    pub const fn turn_ord(self) -> Option<usize> {
        if self.1 == Self::NO_TURN {
            None
        } else {
            Some(self.1 as usize)
        }
    }

    pub const fn acceptance_control_seq(self) -> Option<u64> {
        if self.2 == 0 { None } else { Some(self.2) }
    }
}

/// Compact per-control index entry: `(fact_seq, encoded_bytes)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ControlEntryMeta(pub u64, pub u32);

impl ControlEntryMeta {
    pub const fn fact_seq(self) -> u64 {
        self.0
    }

    pub const fn encoded_bytes(self) -> usize {
        self.1 as usize
    }
}

/// Metadata for one sealed Zstandard frame inside `<sha256>.log.zst`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct LogSegmentMeta {
    pub byte_offset: u64,
    pub byte_len: u32,
    pub raw_len: u32,
    pub first_fact_seq: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub facts: Vec<FactEntryMeta>,
    pub first_control_seq: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub controls: Vec<ControlEntryMeta>,
}

/// Metadata for the unsealed crash-safe `sessions.tail_frame` staging frame.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct TailMeta {
    pub raw_len: u32,
    pub first_fact_seq: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub facts: Vec<FactEntryMeta>,
    pub first_control_seq: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub controls: Vec<ControlEntryMeta>,
}

impl TailMeta {
    pub fn is_empty(&self) -> bool {
        self.raw_len == 0 && self.facts.is_empty() && self.controls.is_empty()
    }
}

// Both counters advance monotonically through an interleaved frame.
#[derive(Clone, Copy)]
struct FrameStart {
    first_fact_seq: u64,
    first_control_seq: u64,
    facts: usize,
}

impl FrameStart {
    // Every append writes its Facts first. Its controls follow the last
    // Fact in the batch, including when that Fact is in an earlier frame.
    fn before_control(&self, seq: u64, anchor: u64) -> Result<usize> {
        rsi_counters::observe!(Verification);
        // An anchor in an earlier frame contributes no local line.
        let facts = if anchor < self.first_fact_seq {
            0
        } else {
            let index = anchor - self.first_fact_seq;
            if index >= self.facts as u64 {
                return Err(StoreError::Corrupt(
                    "control anchor outside session frame".into(),
                ));
            }
            index + 1
        };
        Ok(usize::try_from(facts + (seq - self.first_control_seq)).expect("bounded frame"))
    }
}

struct FrameIndex<'a> {
    start: FrameStart,
    controls: &'a [ControlEntryMeta],
}

impl FrameIndex<'_> {
    // Claims need not consume controls in acceptance order. Seek far enough
    // back for the earliest reference and retain controls through the latest.
    fn fact_span(&self, group: &[FactPosition]) -> Result<(usize, u64)> {
        let first_fact = group[0].seq;
        let facts = usize::try_from(first_fact - self.start.first_fact_seq).expect("bounded frame");
        if self.controls.is_empty() {
            return Ok((facts, 0));
        }
        let earlier = self
            .controls
            .partition_point(|meta| meta.fact_seq() < first_fact);
        rsi_counters::observe!(Counting);
        let (mut first, mut last) = (u64::MAX, 0);
        for item in group {
            if let Some(seq) = item.meta.acceptance_control_seq()
                && seq >= self.start.first_control_seq
            {
                first = first.min(seq);
                last = last.max(seq);
            }
        }
        if last != 0
            && let Ok(index) = usize::try_from(first - self.start.first_control_seq)
            && index < earlier
        {
            let start = self
                .start
                .before_control(first, self.controls[index].fact_seq())?;
            return Ok((start, last));
        }
        Ok((facts + earlier, last))
    }
}

/// Indexed turn boundary entry within a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct IndexedTurn {
    pub turn_id: String,
    pub accepted_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub interrupted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_control_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_effects: BTreeMap<String, u8>,
    #[serde(default, skip_serializing_if = "<[String]>::is_empty")]
    pub model_intents: Box<[String]>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub has_spilled_effects: bool,
}

fn intent_ids(stages: BTreeMap<String, u8>) -> impl Iterator<Item = String> {
    stages
        .into_iter()
        .filter_map(|(id, mask)| (mask & MODEL_EFFECT_INTENT != 0).then_some(id))
}

impl IndexedTurn {
    pub const SPILL_EFFECTS_ABOVE: usize = 2048;

    pub fn accepted(turn_id: String, accepted_seq: u64) -> Self {
        Self {
            turn_id,
            accepted_seq,
            terminal_seq: None,
            interrupted: false,
            terminal_control_seq: None,
            model_effects: BTreeMap::new(),
            model_intents: Box::default(),
            has_spilled_effects: false,
        }
    }

    pub fn finish(&mut self, seq: u64, interrupted: bool) {
        self.terminal_seq = Some(seq);
        self.interrupted = interrupted;
        if !self.has_spilled_effects && self.model_effects.len() <= Self::SPILL_EFFECTS_ABOVE {
            self.model_intents = intent_ids(std::mem::take(&mut self.model_effects)).collect();
        }
    }

    pub fn verify_effects(&self, stages: BTreeMap<String, u8>) -> Result<()> {
        let matches = if self.terminal_seq.is_some() && self.model_effects.is_empty() {
            intent_ids(stages).eq(self.model_intents.iter().map(String::as_str))
        } else {
            self.model_intents.is_empty() && stages == self.model_effects
        };
        if !matches {
            return Err(StoreError::Corrupt(
                "turn model effects index differs from canonical Fact stream".into(),
            ));
        }
        Ok(())
    }
}

/// Settled (claimed or discarded) mailbox entry retained per session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct SettledMessageEntry {
    pub message_id: String,
    pub accepted_control_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<QueueSlot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<MessageTarget>,
    pub settled_control_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discarded_reason: Option<MessageDiscardReason>,
}

impl SettledMessageEntry {
    pub fn queue_slot_id(&self) -> &str {
        self.slot
            .as_ref()
            .map_or(&self.message_id, |slot| slot.id.as_str())
    }
    pub fn target(&self) -> MessageTarget {
        self.target.unwrap_or(MessageTarget::NextTurn)
    }
}

fn initial_position() -> u64 {
    1
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "Serde borrows the field for skip_serializing_if"
)]
fn is_initial_position(value: &u64) -> bool {
    *value == initial_position()
}

/// Historical domain version metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct IndexedDomainVersion {
    #[serde(
        default = "initial_position",
        skip_serializing_if = "is_initial_position"
    )]
    pub control_seq: u64,
    #[serde(default, skip_serializing_if = "is_default")]
    pub update_index: usize,
    pub codec_version: u32,
    #[serde(
        default = "initial_position",
        skip_serializing_if = "is_initial_position"
    )]
    pub revision: u64,
    pub snapshot_bytes: usize,
}

/// Historical domain request metadata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct IndexedDomainRequest {
    pub control_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_turn_id: Option<String>,
    pub control_bytes: usize,
}

/// Standalone manual compaction Fact entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct IndexedCommandFact {
    pub command_id: String,
    pub stage: String,
    pub effect_id: String,
    pub seq: u64,
}

/// Hot per-session metadata compressed into `sessions.session_index` (with older immutable
/// slices spilled into `session_index_pages` when `page_count > 0`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct SessionIndex {
    #[serde(rename = "o")]
    pub origin_first_fact: FirstFactKind,
    #[serde(default, skip_serializing_if = "is_default")]
    pub page_count: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub page_bounds: Vec<PageBounds>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub first_turn_ord: u32,
    #[serde(default, skip_serializing_if = "is_default")]
    pub base_fact_seq: u64,
    #[serde(default, skip_serializing_if = "is_default")]
    pub base_control_seq: u64,
    #[serde(default, skip_serializing_if = "is_default")]
    pub spilled_queue_mutations: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<LogSegmentMeta>,
    #[serde(default, skip_serializing_if = "TailMeta::is_empty")]
    pub tail: TailMeta,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<IndexedTurn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conversation_intents: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compaction_intents: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settled_messages: Vec<SettledMessageEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub queue_mutations: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub domain_versions: BTreeMap<String, Vec<IndexedDomainVersion>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub domain_removals: BTreeMap<String, Vec<(u64, u32)>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domain_memberships: Vec<(u64, Vec<String>)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub domain_requests: BTreeMap<String, IndexedDomainRequest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generation_selections: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reviews: Vec<rsi_agent_session_protocol::auto_review::Badge>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub message_feedback: BTreeMap<u64, Vec<u64>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command_facts: Vec<IndexedCommandFact>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum SegmentSource {
    Paged { page_seq: usize, seg_idx: usize },
    Sealed(usize),
    Tail,
}

/// Binary-searches `segments` in `O(log S)` using monotonic `first_fact_seq + facts.len()`.
pub(super) fn locate_in_segments_fact(
    segments: &[LogSegmentMeta],
    seq: u64,
) -> Option<(FactEntryMeta, usize)> {
    let idx = segments
        .partition_point(|seg| seg.first_fact_seq.saturating_add(seg.facts.len() as u64) <= seq);
    let seg = segments.get(idx)?;
    if seg.facts.is_empty() || seq < seg.first_fact_seq {
        return None;
    }
    let offset = usize::try_from(seq - seg.first_fact_seq).ok()?;
    seg.facts.get(offset).copied().map(|meta| (meta, idx))
}

/// Binary-searches `segments` in `O(log S)` using monotonic `first_control_seq + controls.len()`.
pub(super) fn locate_in_segments_control(
    segments: &[LogSegmentMeta],
    seq: u64,
) -> Option<(ControlEntryMeta, usize)> {
    let idx = segments.partition_point(|seg| {
        seg.first_control_seq
            .saturating_add(seg.controls.len() as u64)
            <= seq
    });
    let seg = segments.get(idx)?;
    if seg.controls.is_empty() || seq < seg.first_control_seq {
        return None;
    }
    let offset = usize::try_from(seq - seg.first_control_seq).ok()?;
    seg.controls.get(offset).copied().map(|meta| (meta, idx))
}

fn next_sequence(first: u64, count: usize) -> Result<u64> {
    first
        .checked_add(count as u64)
        .ok_or_else(|| StoreError::Corrupt("session log sequence overflow".into()))
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(super) enum FirstFactKind {
    #[default]
    #[serde(rename = "0")]
    Empty,
    #[serde(rename = "1")]
    ImportedExchange,
    #[serde(rename = "2")]
    Native,
}
impl FirstFactKind {
    pub(super) fn of(fact: &SessionFact) -> Self {
        if matches!(fact.body(), SessionFactBody::ImportedExchange { .. }) {
            Self::ImportedExchange
        } else {
            Self::Native
        }
    }
}
impl SessionIndex {
    /// In the merged index only exchanges can precede both execution and standalone commands.
    pub(super) fn imported_prefix(&self, durable_seq: u64) -> u64 {
        let first = self
            .turns
            .first()
            .map(|turn| turn.accepted_seq)
            .into_iter()
            .chain(self.command_facts.first().map(|cmd| cmd.seq))
            .min();
        first.map_or(durable_seq, |seq| seq.saturating_sub(1))
    }

    /// Returns `(global_turn_ord, &IndexedTurn)` if `turn_id` resides in the hot `turns` slice.
    pub fn find_turn(&self, turn_id: &str) -> Option<(usize, &IndexedTurn)> {
        let base = self.first_turn_ord as usize;
        self.turns
            .iter()
            .enumerate()
            .rfind(|(_, entry)| entry.turn_id == turn_id)
            .map(|(local, entry)| (base + local, entry))
    }

    /// Returns `(global_turn_ord, &mut IndexedTurn)` if `turn_id` resides in the hot `turns` slice.
    pub fn find_turn_mut(&mut self, turn_id: &str) -> Option<(usize, &mut IndexedTurn)> {
        let base = self.first_turn_ord as usize;
        self.turns
            .iter_mut()
            .enumerate()
            .rfind(|(_, entry)| entry.turn_id == turn_id)
            .map(|(local, entry)| (base + local, entry))
    }

    pub fn turn_by_global_ord(&self, global_ord: usize) -> Option<&IndexedTurn> {
        let base = self.first_turn_ord as usize;
        global_ord
            .checked_sub(base)
            .and_then(|local| self.turns.get(local))
    }

    pub fn next_turn_ord(&self) -> Result<u32> {
        self.first_turn_ord
            .checked_add(
                u32::try_from(self.turns.len())
                    .map_err(|_| StoreError::Invalid("turn ordinal overflow".into()))?,
            )
            .ok_or_else(|| StoreError::Invalid("turn ordinal overflow".into()))
    }

    pub(super) fn stream_ends(&self) -> Result<(u64, u64)> {
        let mut fact = next_sequence(self.base_fact_seq, 1)?;
        let mut control = next_sequence(self.base_control_seq, 1)?;
        let mut include = |first_fact, facts, first_control, controls| {
            if first_fact != fact || first_control != control {
                return Err(StoreError::Corrupt(
                    "noncontiguous session log boundary".into(),
                ));
            }
            fact = next_sequence(fact, facts)?;
            control = next_sequence(control, controls)?;
            Ok(())
        };
        if !self.segments.is_empty() {
            rsi_counters::observe!(Counting);
        }
        for segment in &self.segments {
            include(
                segment.first_fact_seq,
                segment.facts.len(),
                segment.first_control_seq,
                segment.controls.len(),
            )?;
        }
        let tail = &self.tail;
        if !tail.is_empty() {
            include(
                tail.first_fact_seq,
                tail.facts.len(),
                tail.first_control_seq,
                tail.controls.len(),
            )?;
        }
        Ok((fact - 1, control - 1))
    }

    pub fn locate_fact(&self, seq: u64) -> Result<(FactEntryMeta, SegmentSource)> {
        if seq == 0 {
            return Err(StoreError::Corrupt("zero Fact sequence".into()));
        }
        if !self.tail.facts.is_empty() && seq >= self.tail.first_fact_seq {
            let offset = usize::try_from(seq - self.tail.first_fact_seq)
                .map_err(|_| StoreError::Corrupt("Fact tail offset overflow".into()))?;
            let meta = self
                .tail
                .facts
                .get(offset)
                .copied()
                .ok_or_else(|| StoreError::Corrupt("missing canonical Fact".into()))?;
            return Ok((meta, SegmentSource::Tail));
        }
        if let Some((meta, idx)) = locate_in_segments_fact(&self.segments, seq) {
            return Ok((meta, SegmentSource::Sealed(idx)));
        }
        Err(StoreError::Corrupt("missing canonical Fact".into()))
    }

    pub fn locate_control(&self, seq: u64) -> Result<(ControlEntryMeta, SegmentSource)> {
        if seq == 0 {
            return Err(StoreError::Corrupt("zero control sequence".into()));
        }
        if !self.tail.controls.is_empty() && seq >= self.tail.first_control_seq {
            let offset = usize::try_from(seq - self.tail.first_control_seq)
                .map_err(|_| StoreError::Corrupt("control tail offset overflow".into()))?;
            let meta = self
                .tail
                .controls
                .get(offset)
                .copied()
                .ok_or_else(|| StoreError::Corrupt("missing canonical control".into()))?;
            return Ok((meta, SegmentSource::Tail));
        }
        if let Some((meta, idx)) = locate_in_segments_control(&self.segments, seq) {
            return Ok((meta, SegmentSource::Sealed(idx)));
        }
        Err(StoreError::Corrupt("missing canonical control".into()))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum ReferencedFact<T = TurnId, S = StepId> {
    InputMessageClaimed {
        turn_id: T,
        step_id: S,
        accepted_control_seq: u64,
    },
}

#[derive(Deserialize)]
struct ClaimAcceptance<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    message: AgentMessage,
    // Flatten only the routing fields to retain JSON depth and UTF-8 checks
    // without buffering the message through the tagged enum decoder.
    #[serde(flatten)]
    _routing: serde::de::IgnoredAny,
}

/// Conservative upper bound on a valid single-frame checksummed Zstandard payload for `raw_len`.
pub(super) const fn max_zstd_frame_bytes(raw_len: usize) -> usize {
    raw_len.saturating_add(raw_len >> 7).saturating_add(512)
}

// The compact control envelope adds nine punctuation/key bytes and the watermark's digits
// to the length of the canonical, flattened AgentControlRecord.
fn control_line_overhead(fact_seq: u64) -> usize {
    10 + fact_seq.checked_ilog10().unwrap_or(0) as usize
}

pub(super) fn validate_segment_meta(seg: &LogSegmentMeta) -> Result<()> {
    let byte_len = seg.byte_len as usize;
    let raw_len = seg.raw_len as usize;
    if byte_len == 0
        || raw_len == 0
        || rsi_counters::observe!(Budgets, raw_len > MAXIMUM_SEGMENT_RAW_BYTES)
    {
        return Err(StoreError::Corrupt(
            "session log segment length out of bounds".into(),
        ));
    }
    validate_record_extents(&seg.facts, &seg.controls, raw_len)?;
    if rsi_counters::observe!(Budgets, byte_len > max_zstd_frame_bytes(raw_len)) {
        return Err(StoreError::Corrupt(
            "segment compressed byte_len exceeds Zstandard frame bound".into(),
        ));
    }
    Ok(())
}

fn validate_tail_meta(tail: &TailMeta) -> Result<()> {
    if tail.is_empty() {
        if tail.first_fact_seq != 0 || tail.first_control_seq != 0 {
            return Err(StoreError::Corrupt(
                "empty session tail has nonzero coordinates".into(),
            ));
        }
        return Ok(());
    }
    let raw_len = tail.raw_len as usize;
    if rsi_counters::observe!(Budgets, raw_len == 0 || raw_len > SESSION_LOG_SEAL_BYTES) {
        return Err(StoreError::Corrupt(
            "session tail raw_len outside the open tail bound".into(),
        ));
    }
    validate_record_extents(&tail.facts, &tail.controls, raw_len)
}

fn validate_record_extents(
    facts: &[FactEntryMeta],
    controls: &[ControlEntryMeta],
    raw_len: usize,
) -> Result<()> {
    // The index is at most 16 MiB. Even with a u32 length at every byte,
    // the full extent (including the compact envelopes) fits in u64.
    let mut minimum = 0_u64;
    let mut claim_slack = 0_u64;
    for &fact in facts {
        let len = u64::from(fact.0.get());
        if fact.acceptance_control_seq().is_some() {
            // References replace the claimed content and include two bounded IDs.
            let shortest = br#"{"k":"f","s":1,"ms":1,"d":{}}"#.len() as u64 + 1;
            minimum += shortest;
            claim_slack += len.max(2048) + FACT_LINE_OVERHEAD as u64 - shortest;
        } else {
            minimum += len + FACT_LINE_OVERHEAD as u64;
        }
    }
    // Every control contributes its full length to the bounded frame.
    const {
        assert!(SESSION_LOG_SEAL_BYTES <= MAXIMUM_STORE_CONTROL_PAGE_BYTES);
        assert!(MAXIMUM_SEGMENT_RAW_BYTES <= MAXIMUM_STORE_CONTROL_PAGE_BYTES);
    }
    for &control in controls {
        let len = control.1;
        if len == 0 {
            return Err(StoreError::Corrupt("zero indexed control length".into()));
        }
        minimum += u64::from(len) + control_line_overhead(control.fact_seq()) as u64;
    }
    if !(minimum..=minimum + claim_slack).contains(&(raw_len as u64)) {
        return Err(StoreError::Corrupt(
            "frame raw_len disagrees with indexed entry byte bounds".into(),
        ));
    }
    Ok(())
}

const SESSION_LOG_ZSTD_DICT: &[u8] = include_bytes!("session_log_dict.txt");
const SESSION_LOG_DICT_MIN_RAW_BYTES: usize = 4 * 1024;

fn encoder_dict() -> &'static zstd::dict::EncoderDictionary<'static> {
    static DICT: std::sync::OnceLock<zstd::dict::EncoderDictionary<'static>> =
        std::sync::OnceLock::new();
    DICT.get_or_init(|| zstd::dict::EncoderDictionary::copy(SESSION_LOG_ZSTD_DICT, 2))
}

fn decoder_dict() -> &'static zstd::dict::DecoderDictionary<'static> {
    static DICT: std::sync::OnceLock<zstd::dict::DecoderDictionary<'static>> =
        std::sync::OnceLock::new();
    DICT.get_or_init(|| zstd::dict::DecoderDictionary::copy(SESSION_LOG_ZSTD_DICT))
}

pub(super) const INDEX_CACHE_CAPACITY: usize = 16;

type FrameCache<T> = std::sync::OnceLock<rsi_counters::Mutex<T>>;
type EncoderPool = [FrameCache<Option<zstd::bulk::Compressor<'static>>>; 1];
type Decoder = zstd::bulk::Decompressor<'static>;
type DecoderPool = [FrameCache<Option<Decoder>>; 2];

#[derive(Default)]
struct ScanDecoders {
    plain: Option<Decoder>,
    dictionary: Option<Decoder>,
}

static PLAIN_COMPRESSORS: EncoderPool = [FrameCache::new()];
static DICT_COMPRESSORS: EncoderPool = [FrameCache::new()];
static PLAIN_DECOMPRESSORS: DecoderPool = [const { FrameCache::new() }; 2];
static DICT_DECOMPRESSORS: DecoderPool = [const { FrameCache::new() }; 2];
#[derive(Clone, Default)]
pub(super) struct DecodedIndex {
    pub index: Arc<SessionIndex>,
    pub durable_seq: u64,
    pub control_seq: u64,
}

pub(super) enum IndexAccess<'a> {
    Read,
    Write,
    Scan(&'a mut HistoryScan),
}

#[derive(Clone)]
enum CachedIndex {
    Hot(DecodedIndex),
    Page(PageBounds, Arc<SessionIndexPage>),
}

#[derive(Default)]
struct IndexCache(Vec<(Box<[u8]>, CachedIndex)>);

impl IndexCache {
    fn position(&self, blob: &[u8]) -> Option<usize> {
        // The frame already ends in a checksum. Use it to skip mismatches,
        // never to establish equality.
        self.0.iter().rposition(|(key, _)| {
            key.len() == blob.len()
                && key.last_chunk::<4>() == blob.last_chunk::<4>()
                && key.as_ref() == blob
        })
    }

    fn get(&mut self, blob: &[u8]) -> Option<&CachedIndex> {
        let slot = self.position(blob)?;
        self.0[slot..].rotate_left(1);
        Some(&self.0.last()?.1)
    }

    fn remove(&mut self, blob: &[u8]) -> Option<CachedIndex> {
        let slot = self.position(blob)?;
        Some(self.0.remove(slot).1)
    }

    fn insert(&mut self, key: Box<[u8]>, index: CachedIndex) -> Option<CachedIndex> {
        let retired = self.remove(&key).or_else(|| {
            rsi_counters::observe!(Budgets, self.0.len() == INDEX_CACHE_CAPACITY)
                .then(|| self.0.remove(0).1)
        });
        self.0.push((key, index));
        retired
    }
}

static INDEX_CACHE: FrameCache<IndexCache> = FrameCache::new();

fn index_cache() -> &'static rsi_counters::Mutex<IndexCache> {
    INDEX_CACHE.get_or_init(|| rsi_counters::Mutex::new(IndexCache::default()))
}

fn cacheable_index(blob: &[u8]) -> bool {
    !blob.is_empty() && rsi_counters::observe!(Budgets, blob.len() <= 64 * 1024)
}

fn cached_index(blob: &[u8], write: bool) -> Option<CachedIndex> {
    let mut entries = index_cache().lock().ok()?;
    if write {
        entries.remove(blob)
    } else {
        entries.get(blob).cloned()
    }
}

fn cache_index(key: Box<[u8]>, entry: CachedIndex) {
    if let Ok(mut entries) = index_cache().lock() {
        let retired = entries.insert(key, entry);
        drop(entries);
        drop(retired);
    }
}

pub(super) fn read_index_page(blob: &[u8]) -> Result<(PageBounds, Arc<SessionIndexPage>)> {
    let cacheable = cacheable_index(blob);
    if cacheable && let Some(CachedIndex::Page(bounds, page)) = cached_index(blob, false) {
        return Ok((bounds, page));
    }
    let (bounds, page) = decode_index_page(blob)?;
    let page = Arc::new(page);
    if cacheable {
        cache_index(blob.into(), CachedIndex::Page(bounds, Arc::clone(&page)));
    }
    Ok((bounds, page))
}

fn release_if_idle<T>(cache: &FrameCache<T>, empty: impl FnOnce() -> T) {
    if let Some(pool) = cache.get()
        && let Ok(mut guard) = pool.try_lock()
    {
        let idle = std::mem::replace(&mut *guard, empty());
        drop(guard);
        drop(idle);
    }
}

/// Releases the backing memory of idle codec and session-log caches.
pub fn trim_idle_caches() {
    for pool in [&PLAIN_COMPRESSORS, &DICT_COMPRESSORS]
        .into_iter()
        .flatten()
    {
        release_if_idle(pool, || None);
    }
    for pool in [&PLAIN_DECOMPRESSORS, &DICT_DECOMPRESSORS]
        .into_iter()
        .flatten()
    {
        release_if_idle(pool, || None);
    }
    release_if_idle(&INDEX_CACHE, IndexCache::default);
}

fn with_codec<T>(
    pool: &[FrameCache<Option<T>>],
    create: impl FnOnce() -> Result<T>,
    run: impl FnOnce(&mut T) -> Result<()>,
) -> Result<()> {
    use std::sync::TryLockError;
    let mut slot =
        pool.iter()
            .find_map(|cell| match cell.get_or_init(Default::default).try_lock() {
                Ok(slot) => Some(slot),
                Err(TryLockError::WouldBlock) => None,
                Err(TryLockError::Poisoned(error)) => Some(error.into_inner()),
            });
    run_codec(slot.as_deref_mut(), create, run)
}

fn run_codec<T>(
    mut slot: Option<&mut Option<T>>,
    create: impl FnOnce() -> Result<T>,
    run: impl FnOnce(&mut T) -> Result<()>,
) -> Result<()> {
    let mut codec = match slot.as_deref_mut().and_then(Option::take) {
        Some(codec) => codec,
        None => create()?,
    };
    run(&mut codec)?;
    if let Some(slot) = slot {
        *slot = Some(codec);
    }
    Ok(())
}

pub(super) fn compress_frame(raw: &[u8]) -> Result<Vec<u8>> {
    let mut frame = Vec::with_capacity(zstd::compress_bound(raw.len()));
    compress_into(raw, &mut frame)?;
    Ok(frame)
}

fn compress_into(raw: &[u8], out: &mut Vec<u8>) -> Result<()> {
    let plain = raw.len() < SESSION_LOG_DICT_MIN_RAW_BYTES;
    let pool = if plain {
        &PLAIN_COMPRESSORS
    } else {
        &DICT_COMPRESSORS
    };
    let error = |e| StoreError::Io(format!("compressing session frame: {e}"));
    with_codec(
        pool,
        || {
            let mut encoder = if plain {
                zstd::bulk::Compressor::new(1)
            } else {
                zstd::bulk::Compressor::with_prepared_dictionary(encoder_dict())
            }
            .map_err(error)?;
            encoder.include_checksum(true).map_err(error)?;
            Ok(encoder)
        },
        |encoder| {
            let position = out.len() as u64;
            let mut cursor = std::io::Cursor::new(out);
            cursor.set_position(position);
            rsi_counters::observe!(Encoding);
            encoder
                .compress_to_buffer(raw, &mut cursor)
                .map(|_| ())
                .map_err(error)
        },
    )
}

/// Callers admit raw and compressed lengths for their own record type before allocation.
pub(super) fn decompress_frame(frame: &[u8], expected_len: usize) -> Result<Vec<u8>> {
    decode_frame(frame, expected_len, 0)
}

fn decode_frame(frame: &[u8], expected_len: usize, append_len: usize) -> Result<Vec<u8>> {
    decode_frame_with(frame, expected_len, append_len, None, Vec::new())
}

fn decode_frame_with(
    frame: &[u8],
    expected_len: usize,
    append_len: usize,
    scan: Option<&mut ScanDecoders>,
    mut raw: Vec<u8>,
) -> Result<Vec<u8>> {
    decode_frame_prefix(frame, expected_len, append_len, scan, &mut raw)?;
    raw.truncate(expected_len);
    Ok(raw)
}

fn decode_frame_prefix<'a>(
    frame: &[u8],
    expected_len: usize,
    append_len: usize,
    scan: Option<&mut ScanDecoders>,
    raw: &'a mut Vec<u8>,
) -> Result<&'a [u8]> {
    let plain = expected_len < SESSION_LOG_DICT_MIN_RAW_BYTES;
    raw.try_reserve_exact((expected_len + append_len).saturating_sub(raw.len()))
        .map_err(|error| StoreError::Io(format!("allocating session frame: {error}")))?;
    let error = |e| StoreError::Corrupt(format!("invalid Zstandard session frame: {e}"));
    let create = || {
        if plain {
            Decoder::new()
        } else {
            Decoder::with_prepared_dictionary(decoder_dict())
        }
        .map_err(error)
    };
    let decode = |decoder: &mut Decoder| {
        rsi_counters::observe!(Encoding);
        let written = if raw.is_empty() {
            decoder.decompress_to_buffer(frame, &mut *raw)
        } else {
            // A larger predecessor must not expand the writable slice.
            if raw.len() < expected_len {
                raw.resize(expected_len, 0);
            }
            decoder.decompress_to_buffer(frame, &mut raw[..expected_len])
        }
        .map_err(error)?;
        if rsi_counters::observe!(Verification, written != expected_len) {
            return Err(StoreError::Corrupt(
                "Zstandard session frame decoded length differs from metadata".into(),
            ));
        }
        Ok(())
    };
    if let Some(scan) = scan {
        let slot = if plain {
            &mut scan.plain
        } else {
            &mut scan.dictionary
        };
        run_codec(Some(slot), create, decode)?;
    } else {
        let pool = if plain {
            &PLAIN_DECOMPRESSORS
        } else {
            &DICT_DECOMPRESSORS
        };
        with_codec(pool, create, decode)?;
    }
    Ok(&raw[..expected_len])
}

/// Returns the first index byte, excluding any leading catalog or page header.
pub(super) fn append_index_frame(blob: &mut Vec<u8>, header: &[u8], json: &[u8]) -> Result<usize> {
    if json.is_empty()
        || rsi_counters::observe!(Budgets, json.len() > MAXIMUM_SESSION_INDEX_RAW_BYTES)
    {
        return Err(StoreError::Invalid(
            "session index exceeds 16 MiB uncompressed byte bound".into(),
        ));
    }
    blob.reserve_exact(header.len() + 4 + zstd::compress_bound(json.len()));
    blob.extend_from_slice(header);
    let start = blob.len();
    let raw_len = u32::try_from(json.len()).expect("bounded session index");
    blob.extend_from_slice(&raw_len.to_le_bytes());
    compress_into(json, blob)?;
    if rsi_counters::observe!(
        Budgets,
        blob.len() - start > MAXIMUM_SESSION_INDEX_BLOB_BYTES
    ) {
        return Err(StoreError::Invalid(
            "session index exceeds 2 MiB compressed byte bound".into(),
        ));
    }
    Ok(start)
}

const TAIL_BLOCK: usize = 192 * 1024;

#[derive(Debug, Default)]
struct TailBuffers {
    raw: Vec<u8>,
    log: Vec<u8>,
    // End of the last complete compressed block, including the four-byte header.
    prefix_end: usize,
    // A cache hit can still contain a prefix decoded from storage.
    restored: bool,
}

impl TailBuffers {
    fn encode(&mut self, existing: usize) -> Result<()> {
        self.log.truncate(self.prefix_end);
        let start = if self.prefix_end == 0 {
            0
        } else {
            existing / TAIL_BLOCK * TAIL_BLOCK
        };
        for block in self.raw[start..].chunks(TAIL_BLOCK) {
            self.log.reserve(4 + zstd::compress_bound(block.len()));
            if self.log.is_empty() {
                self.log.extend_from_slice(&[0; 4]);
            }
            compress_into(block, &mut self.log)?;
            if block.len() == TAIL_BLOCK {
                self.prefix_end = self.log.len();
            }
        }
        let compressed = self.log.len() - 4;
        if rsi_counters::observe!(Budgets, compressed > MAXIMUM_TAIL_FRAME_BLOB_BYTES) {
            return Err(StoreError::Invalid("tail_frame exceeds byte bound".into()));
        }
        let len = u32::try_from(compressed).expect("bounded tail frame");
        self.log[..4].copy_from_slice(&len.to_le_bytes());
        Ok(())
    }
}

pub(super) fn append_log_index(blob: &mut Vec<u8>, json: &[u8]) -> Result<usize> {
    let header: &[u8] = if blob.is_empty() { &[0; 4] } else { &[] };
    append_index_frame(blob, header, json)
}

#[cfg(test)]
pub(super) fn decode_session_index(blob: &[u8]) -> Result<Arc<SessionIndex>> {
    Ok(read_session_index(blob, IndexAccess::Read)?.index)
}

pub(super) fn index_frame(blob: &[u8]) -> Result<(&[u8], usize)> {
    let (length, frame) = blob
        .split_first_chunk()
        .ok_or_else(|| StoreError::Corrupt("session_index lacks its length".into()))?;
    let raw_len = u32::from_le_bytes(*length) as usize;
    if frame.is_empty()
        || raw_len == 0
        || rsi_counters::observe!(Budgets, raw_len > MAXIMUM_SESSION_INDEX_RAW_BYTES)
        || rsi_counters::observe!(Budgets, frame.len() > max_zstd_frame_bytes(raw_len))
    {
        return Err(StoreError::Corrupt(
            "session_index frame length out of bounds".into(),
        ));
    }
    Ok((frame, raw_len))
}

// History looks up Turns only to match a projected Fact to its owner.
#[derive(Deserialize)]
struct HistoryTurn {
    turn_id: String,
    accepted_seq: u64,
}

#[derive(Default, Deserialize)]
struct HistoryIndex {
    #[serde(rename = "o")]
    origin_first_fact: FirstFactKind,
    #[serde(default)]
    page_count: u64,
    #[serde(default)]
    page_bounds: Vec<PageBounds>,
    #[serde(default)]
    first_turn_ord: u32,
    #[serde(default)]
    base_fact_seq: u64,
    #[serde(default)]
    base_control_seq: u64,
    #[serde(default)]
    segments: Vec<LogSegmentMeta>,
    #[serde(default)]
    tail: TailMeta,
    #[serde(default)]
    turns: Vec<HistoryTurn>,
}

impl From<HistoryIndex> for SessionIndex {
    fn from(history: HistoryIndex) -> Self {
        Self {
            origin_first_fact: history.origin_first_fact,
            page_count: history.page_count,
            page_bounds: history.page_bounds,
            first_turn_ord: history.first_turn_ord,
            base_fact_seq: history.base_fact_seq,
            base_control_seq: history.base_control_seq,
            segments: history.segments,
            tail: history.tail,
            turns: history
                .turns
                .into_iter()
                .map(|turn| IndexedTurn::accepted(turn.turn_id, turn.accepted_seq))
                .collect(),
            ..Self::default()
        }
    }
}

fn read_session_index(blob: &[u8], access: IndexAccess<'_>) -> Result<DecodedIndex> {
    if blob.is_empty() {
        return Ok(DecodedIndex::default());
    }
    rsi_counters::observe!(Verification);
    let (write, scan) = match access {
        IndexAccess::Read => (false, None),
        IndexAccess::Write => (true, None),
        IndexAccess::Scan(scan) => (false, Some(scan)),
    };
    let history = scan.is_some();
    let cacheable = !history && cacheable_index(blob);
    if cacheable && let Some(CachedIndex::Hot(hit)) = cached_index(blob, write) {
        return Ok(hit);
    }
    let (frame, raw_len) = index_frame(blob)?;
    let mut fresh = Vec::new();
    let (decoders, scratch) = match scan {
        Some(scan) => {
            let scratch = if raw_len <= scan.raw_tail.len() {
                &mut scan.raw_tail
            } else {
                &mut fresh
            };
            (Some(&mut scan.decoders), scratch)
        }
        None => (None, &mut fresh),
    };
    let decoded = decode_frame_prefix(frame, raw_len, 0, decoders, scratch)?;
    rsi_counters::observe!(Serialization);
    rsi_counters::observe!(Verification);
    let index: SessionIndex = if history {
        serde_json::from_slice::<HistoryIndex>(decoded).map(SessionIndex::from)
    } else {
        serde_json::from_slice(decoded)
    }
    .map_err(|error| StoreError::Corrupt(format!("invalid session_index JSON: {error}")))?;
    if index.page_bounds.len() as u64 != index.page_count {
        return Err(StoreError::Corrupt(
            "session_index page_bounds length disagrees with page_count".into(),
        ));
    }
    let (durable_seq, control_seq) = index.stream_ends()?;
    if (durable_seq == 0) != (index.origin_first_fact == FirstFactKind::Empty) {
        return Err(StoreError::Corrupt(
            "first Fact kind disagrees with the tail".into(),
        ));
    }
    validate_tail_meta(&index.tail)?;
    let index = DecodedIndex {
        durable_seq,
        control_seq,
        index: Arc::new(index),
    };
    if !write && cacheable {
        cache_index(blob.into(), CachedIndex::Hot(index.clone()));
    }
    Ok(index)
}

pub(super) fn session_digest_hex(session_id: &SessionId) -> String {
    static CACHE: std::sync::OnceLock<rsi_counters::Mutex<hashlink::LruCache<SessionId, String>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| rsi_counters::Mutex::new(hashlink::LruCache::new(256)));
    if let Ok(mut guard) = cache.lock()
        && let Some(cached) = guard.get(session_id)
    {
        return cached.clone();
    }
    let digest = hex::encode(rsi_counters::observe!(
        Hashing,
        Sha256::digest(session_id.as_str().as_bytes())
    ));
    if let Ok(mut guard) = cache.lock() {
        guard.insert(session_id.clone(), digest.clone());
    }
    digest
}

pub(super) fn session_shard_dir(root: &Path, session_id: &SessionId) -> (PathBuf, String) {
    let digest = session_digest_hex(session_id);
    let shard = &digest[..2];
    (root.join("sessions").join(shard), digest)
}

pub(super) fn session_log_path(root: &Path, session_id: &SessionId) -> PathBuf {
    let (dir, digest) = session_shard_dir(root, session_id);
    dir.join(format!("{digest}.log.zst"))
}

pub(super) fn session_checkpoint_path(
    root: &Path,
    session_id: &SessionId,
    generation: u64,
) -> PathBuf {
    let (dir, digest) = session_shard_dir(root, session_id);
    dir.join(format!("{digest}.{generation}.ckpt.zst"))
}

/// Ensures one private child directory exists below `parent` without following links, returning
/// `(dir, created_new)` so batched callers can coalesce parent/child directory syncs.
fn ensure_child_directory_deferred_sync(
    parent: &Directory,
    name: &str,
    label: &str,
) -> Result<(Directory, bool)> {
    let rel = Path::new(name);
    match parent.child_kind(rel) {
        Ok(EntryKind::Directory) => {
            let dir = rsi_files_native_fs::open_relative_directory_no_follow(parent, rel)
                .map_err(io_error)?;
            ensure_existing_directory_private(parent, name, &dir)?;
            Ok((dir, false))
        }
        Ok(_) => Err(StoreError::Invalid(format!("{label} is not a directory"))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match rsi_files_native_fs::create_directory_no_follow(parent, OsStr::new(name)) {
                Ok(child) => {
                    ensure_existing_directory_private(parent, name, &child)?;
                    Ok((child, true))
                }
                Err(DirectoryCreationError::NotCreated(err))
                    if err.kind() == std::io::ErrorKind::AlreadyExists =>
                {
                    let dir = rsi_files_native_fs::open_relative_directory_no_follow(parent, rel)
                        .map_err(io_error)?;
                    ensure_existing_directory_private(parent, name, &dir)?;
                    Ok((dir, false))
                }
                Err(
                    DirectoryCreationError::NotCreated(err) | DirectoryCreationError::Created(err),
                ) => Err(io_error(err)),
            }
        }
        Err(error) => Err(io_error(error)),
    }
}

/// Ensures one private child directory exists below `parent` without following links, syncing
/// both child and parent handles iff the directory was newly created (`0` fsyncs when existing).
pub(super) fn ensure_child_directory(
    parent: &Directory,
    name: &str,
    label: &str,
) -> Result<Directory> {
    let (child, created_new) = ensure_child_directory_deferred_sync(parent, name, label)?;
    if created_new {
        child.sync_all().map_err(io_error)?;
        parent.sync_all().map_err(io_error)?;
    }
    Ok(child)
}

fn ensure_existing_directory_private(
    parent: &Directory,
    name: &str,
    dir: &Directory,
) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = (parent, name);
        let meta = dir.dir_metadata().map_err(io_error)?;
        if (meta.permissions().mode() & 0o777) != 0o700 {
            dir.try_clone()
                .map_err(io_error)?
                .into_std_file()
                .set_permissions(std::fs::Permissions::from_mode(0o700))
                .map_err(io_error)?;
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        if dir.verify_private().is_err() {
            let _ = rsi_files_native_fs::set_relative_private_directory_permissions_no_follow(
                parent,
                Path::new(name),
            )
            .map_err(io_error)?;
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (parent, name, dir);
        filesystem::require_native_platform()
    }
}

fn ensure_sessions_directory(root: &Path) -> Result<Directory> {
    let root_dir =
        rsi_files_native_fs::open_absolute_directory_no_follow(root).map_err(io_error)?;
    ensure_child_directory(&root_dir, "sessions", "Sessions directory")
}

fn ensure_shard_directory(
    root: &Path,
    sessions_dir: &Directory,
    session_id: &SessionId,
) -> Result<(Directory, PathBuf, String)> {
    let digest = session_digest_hex(session_id);
    let shard = &digest[..2];
    let shard_dir = ensure_child_directory(sessions_dir, shard, "Session shard directory")?;
    let shard_path = root.join("sessions").join(shard);
    Ok((shard_dir, shard_path, digest))
}

fn open_writable_private_file(
    directory: &Directory,
    dir_path: &Path,
    name: &str,
    create: bool,
) -> Result<File> {
    #[cfg(any(unix, windows))]
    let rel = Path::new(name);
    #[cfg(any(unix, windows))]
    let created = if create {
        match rsi_files_native_fs::create_relative_private_file_no_follow(directory, rel) {
            Ok(file) => Some(file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => None,
            Err(error) => return Err(io_error(error)),
        }
    } else {
        None
    };
    #[cfg(windows)]
    {
        let _ = dir_path;
        if let Some(file) = created {
            return Ok(file);
        }
        match directory.child_kind(rel) {
            Ok(EntryKind::Link) => {
                return Err(StoreError::Invalid(
                    "Session durable file must not be a symbolic link".into(),
                ));
            }
            Ok(EntryKind::File) => {}
            Ok(_) => {
                return Err(StoreError::Invalid(
                    "Session durable file is not a regular file".into(),
                ));
            }
            Err(error) => return Err(io_error(error)),
        }
        rsi_files_native_fs::set_relative_private_file_permissions_no_follow(directory, rel)
            .map_err(io_error)?;
        let file = rsi_files_native_fs::open_relative_private_file_no_follow(directory, rel)
            .map_err(io_error)?;
        Ok(file)
    }
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags, openat};

        let file = if let Some(file) = created {
            file
        } else {
            let file = openat(
                directory,
                rel,
                OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
                Mode::empty(),
            )
            .map_err(|error| match error {
                rustix::io::Errno::LOOP => {
                    StoreError::Invalid("Session durable file must not be a symbolic link".into())
                }
                other => io_error(other.into()),
            })?;
            File::from(file)
        };
        filesystem::validate_open_file(&dir_path.join(name), &file, "Session durable file")?;
        Ok(file)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (directory, dir_path, name, create);
        filesystem::require_native_platform()?;
        unreachable!()
    }
}

// Only the writer slot may reuse a previously synced Session ID marker.
// Rollback owns cleanup while the log has an uncommitted extension.
#[derive(Default)]
pub(super) struct AppendState {
    pub active: Option<ActiveTail>,
    intent: Option<SyncedIntent>,
}

impl AppendState {
    pub(super) fn begin(&mut self) -> LogRollbackJournal<'_> {
        let mut journal = LogRollbackJournal::default();
        journal.active = self.active.take();
        journal.writer = Some(self);
        journal
    }
}

impl Drop for AppendState {
    fn drop(&mut self) {
        if let Some(intent) = self.intent.take() {
            intent.remove();
        }
    }
}

struct SyncedIntent {
    directory: Directory,
    name: Box<str>,
    parent: FileStamp,
    marker: FileStamp,
}

impl SyncedIntent {
    fn capture(directory: &Directory, name: &str, staged: FileStamp) -> Option<Self> {
        let file = open_session_file(directory, name).ok()?;
        let marker = file_stamp(&file).ok()?;
        if marker.file_id != staged.file_id {
            return None;
        }
        Some(Self {
            directory: directory.try_clone().ok()?,
            name: name.into(),
            parent: directory.stamp().ok()?,
            marker,
        })
    }

    fn open_current(&self, directory: &Directory) -> Option<File> {
        if directory.stamp().ok()? != self.parent {
            return None;
        }
        let file = open_session_file(directory, &self.name).ok()?;
        (file_stamp(&file).ok()? == self.marker).then_some(file)
    }

    fn matches(&self, directory: &Directory, payload: &[u8]) -> bool {
        if self.marker.len != payload.len() as u64 {
            return false;
        }
        let Some(mut file) = self.open_current(directory) else {
            return false;
        };
        let mut bytes = [0; rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES];
        file.read(&mut bytes)
            .is_ok_and(|count| &bytes[..count] == payload)
    }

    fn remove(self) {
        if self.open_current(&self.directory).is_some() {
            let _ = self.directory.remove_child(Path::new(self.name.as_ref()));
        }
    }
}

struct RollbackEntry {
    shard_dir: Arc<Directory>,
    shard_path: PathBuf,
    log_name: String,
    intent_name: String,
    prev_log_bytes: u64,
}

/// RAII rollback journal & crash-intent recorder for `.log.zst` extensions across writer transactions.
#[derive(Default)]
pub(super) struct LogRollbackJournal<'a> {
    pub active: Option<ActiveTail>,
    writer: Option<&'a mut AppendState>,
    pending_index: Option<(Box<[u8]>, DecodedIndex)>,
    staging_dir: Option<Directory>,
    entries: Vec<RollbackEntry>,
    has_batch_intent: bool,
}

impl LogRollbackJournal<'_> {
    fn publish_intent(&mut self, sessions: &Directory, name: &str, payload: &[u8]) -> Result<()> {
        if self.staging_dir.is_none() {
            self.staging_dir = Some(ensure_child_directory(
                sessions,
                "staging",
                "Session staging directory",
            )?);
        }
        let staging = self
            .staging_dir
            .as_ref()
            .expect("initialized staging directory");
        let mut writer = self
            .writer
            .as_deref_mut()
            .filter(|_| self.entries.is_empty());
        if let Some(state) = writer.as_deref_mut()
            && let Some(previous) = state.intent.take()
        {
            if previous.name.as_ref() != name {
                previous.remove();
            } else if previous.matches(staging, payload) {
                state.intent = Some(previous);
                return Ok(());
            }
        }
        let temp = Path::new(INTENT_TEMP_FILE_NAME);
        let mut file = rsi_files_native_fs::create_relative_private_file_no_follow(staging, temp)
            .map_err(io_error)?;
        let result = (|| {
            file.write_all(payload)?;
            file.sync_all()?;
            let staged = if writer.is_some() {
                file_stamp(&file).ok()
            } else {
                None
            };
            drop(file);
            staging.publish_child(temp, Path::new(name), EntryKind::File, true)?;
            Ok(staged)
        })();
        let staged = result.map_err(|error| {
            let _ = staging.remove_child(temp);
            io_error(error)
        })?;
        staging.sync_all().map_err(io_error)?;
        if let Some(state) = writer
            && let Some(staged) = staged
        {
            state.intent = SyncedIntent::capture(staging, name, staged);
        }
        Ok(())
    }

    // Agent commits and purges validate distinct Session IDs before writing.
    fn record_before_extend(
        &mut self,
        sessions: &Directory,
        session_id: &SessionId,
        entry: RollbackEntry,
    ) -> Result<&RollbackEntry> {
        self.publish_intent(sessions, &entry.intent_name, session_id.as_str().as_bytes())?;
        self.entries.push(entry);
        Ok(self.entries.last().expect("just recorded this Session"))
    }

    // A seal transaction supplies one row per Session primary key and its own fresh journal.
    fn record_seal_batch(
        &mut self,
        sessions: &Directory,
        writes: &[ResolvedWrite],
        shards: &BTreeMap<String, SealShard>,
    ) -> Result<()> {
        let mut payload = String::new();
        for entry in writes {
            payload.push_str(entry.write.session_id.as_str());
            payload.push('\n');
        }
        self.publish_intent(sessions, BATCH_INTENT_FILE_NAME, payload.as_bytes())?;
        self.has_batch_intent = true;
        self.entries.extend(writes.iter().map(|entry| {
            let shard = &shards[&entry.digest[..2]];
            RollbackEntry {
                shard_dir: Arc::clone(&shard.directory),
                shard_path: shard.path.clone(),
                log_name: entry.log_name.clone(),
                intent_name: String::new(),
                prev_log_bytes: entry.write.prev_log_bytes,
            }
        }));
        Ok(())
    }

    /// `SQLite` can report an error after publishing the new lengths. Once
    /// commit starts, only catalog-based recovery may trim these files.
    pub(super) fn commit<T>(&mut self, publish: impl FnOnce() -> rusqlite::Result<T>) -> Result<T> {
        let entries = std::mem::take(&mut self.entries);
        let retained = if entries.is_empty() {
            None
        } else {
            self.writer.as_mut().and_then(|state| state.intent.take())
        };
        let outcome = publish().map_err(sql_error)?;
        if let Some((key, index)) = self.pending_index.take() {
            cache_index(key, CachedIndex::Hot(index));
        }
        if let Some(state) = &mut self.writer {
            state.active = self.active.take();
            if entries.len() == 1 && retained.is_some() {
                state.intent = retained;
                return Ok(outcome);
            }
        }
        self.clear_intents(&entries);
        Ok(outcome)
    }

    fn clear_intents(&self, entries: &[RollbackEntry]) {
        if let Some(staging_dir) = &self.staging_dir {
            for entry in entries {
                if !entry.intent_name.is_empty() {
                    let _ = staging_dir.remove_child(Path::new(&entry.intent_name));
                }
            }
            if self.has_batch_intent {
                let _ = staging_dir.remove_child(Path::new(BATCH_INTENT_FILE_NAME));
            }
        }
    }
}

impl Drop for LogRollbackJournal<'_> {
    fn drop(&mut self) {
        if self.entries.is_empty() {
            return;
        }
        if let Some(state) = &mut self.writer {
            state.intent = None;
        }
        let mut restored = true;
        let mut dirs_to_sync: BTreeMap<&Path, &Directory> = BTreeMap::new();
        for entry in &self.entries {
            match restore_log(
                &entry.shard_dir,
                &entry.shard_path,
                &entry.log_name,
                entry.prev_log_bytes,
            ) {
                Ok(true) => {
                    dirs_to_sync.insert(&entry.shard_path, &entry.shard_dir);
                }
                Ok(false) => {}
                Err(_) => restored = false,
            }
        }
        for dir in dirs_to_sync.into_values() {
            restored &= dir.sync_all().is_ok();
        }
        if restored {
            self.clear_intents(&self.entries);
        }
    }
}

fn open_session_file(directory: &Directory, name: &str) -> Result<File> {
    let file = rsi_files_native_fs::open_relative_file_no_follow(directory, Path::new(name))
        .map_err(io_error)?;
    #[cfg(windows)]
    rsi_files_native_fs::verify_private_file(&file).map_err(io_error)?;
    Ok(file)
}

fn trim_log(file: &File, committed: u64) -> Result<()> {
    let current = file.metadata().map_err(io_error)?.len();
    if current < committed {
        return Err(StoreError::Corrupt(
            "session .log.zst is shorter than committed log_bytes".into(),
        ));
    }
    if current > committed {
        file.set_len(committed).map_err(io_error)?;
    }
    Ok(())
}

/// Retry the sync even when a prior restore reached the right length or
/// removed the file but failed to sync. The caller can batch directory syncs.
fn restore_log(
    shard_dir: &Directory,
    shard_path: &Path,
    log_name: &str,
    committed: u64,
) -> Result<bool> {
    let name = Path::new(log_name);
    if committed == 0 {
        return match shard_dir.child_kind(name) {
            Ok(EntryKind::File) => {
                shard_dir.remove_child(name).map_err(io_error)?;
                Ok(true)
            }
            Ok(_) => Err(StoreError::Corrupt(
                "session log entry is not a regular file".into(),
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(error) => Err(io_error(error)),
        };
    }
    let file =
        open_writable_private_file(shard_dir, shard_path, log_name, false).map_err(|error| {
            match error {
                StoreError::Io(_)
                    if shard_dir
                        .child_kind(name)
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
                {
                    StoreError::Corrupt("missing committed session .log.zst".into())
                }
                other => other,
            }
        })?;
    trim_log(&file, committed)?;
    file.sync_all().map_err(io_error)?;
    Ok(false)
}

fn reconcile_one_staged_session(
    root: &Path,
    sessions_dir: &Directory,
    connection: &Connection,
    session_id: &SessionId,
    expected_digest: &str,
) -> Result<()> {
    let committed_log_bytes =
        super::catalog_records::read_session_meta(connection, session_id.as_str())?
            .map_or(0, |meta| meta.lb);

    let shard = &expected_digest[..2];
    let shard_path = root.join("sessions").join(shard);
    let log_name = format!("{expected_digest}.log.zst");
    match rsi_files_native_fs::open_relative_directory_no_follow(sessions_dir, Path::new(shard)) {
        Ok(shard_dir) => {
            if restore_log(&shard_dir, &shard_path, &log_name, committed_log_bytes)? {
                shard_dir.sync_all().map_err(io_error)?;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if committed_log_bytes > 0 {
                return Err(StoreError::Corrupt(
                    "missing session shard directory for committed log_bytes".into(),
                ));
            }
        }
        Err(error) => return Err(io_error(error)),
    }
    Ok(())
}

fn reconcile_batch_intent(
    root: &Path,
    sessions_dir: &Directory,
    staging_dir: &Directory,
    connection: &Connection,
) -> Result<()> {
    let mut intent_file = open_session_file(staging_dir, BATCH_INTENT_FILE_NAME)?;
    let len = intent_file.metadata().map_err(io_error)?.len();
    if len == 0 || len > MAXIMUM_BATCH_INTENT_FILE_BYTES as u64 {
        return Err(StoreError::Corrupt(
            "session batch staging intent payload size out of bounds".into(),
        ));
    }
    let mut raw = String::new();
    intent_file.read_to_string(&mut raw).map_err(|error| {
        StoreError::Corrupt(format!(
            "invalid session batch staging intent UTF-8: {error}"
        ))
    })?;
    drop(intent_file);
    let body = raw.strip_suffix('\n').unwrap_or(raw.as_str());
    if body.is_empty() {
        return Err(StoreError::Corrupt(
            "empty session batch staging intent".into(),
        ));
    }
    for line in body.split('\n') {
        if line.is_empty() {
            return Err(StoreError::Corrupt(
                "empty session_id entry in batch staging intent".into(),
            ));
        }
        let session_id = SessionId::new(line.to_owned()).map_err(|error| {
            StoreError::Corrupt(format!("invalid batch staged session_id: {error}"))
        })?;
        let digest = session_digest_hex(&session_id);
        reconcile_one_staged_session(root, sessions_dir, connection, &session_id, &digest)?;
    }
    staging_dir
        .remove_child(Path::new(BATCH_INTENT_FILE_NAME))
        .map_err(io_error)
}

/// Reconciles any crash-orphaned `sessions/staging/*.intent` files against committed `sessions.log_bytes`
/// under an exclusive writer lease (`SqliteStore::open` and `SqliteStore::compact`).
pub(super) fn reconcile_staged_log_intents(root: &Path, connection: &Connection) -> Result<()> {
    let root_dir =
        rsi_files_native_fs::open_absolute_directory_no_follow(root).map_err(io_error)?;
    let sessions_dir = match rsi_files_native_fs::open_relative_directory_no_follow(
        &root_dir,
        Path::new("sessions"),
    ) {
        Ok(dir) => dir,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error(error)),
    };
    let staging_dir = match rsi_files_native_fs::open_relative_directory_no_follow(
        &sessions_dir,
        Path::new("staging"),
    ) {
        Ok(dir) => dir,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error(error)),
    };

    let mut has_temp = false;
    let mut has_batch_intent = false;
    let mut intent_names = Vec::new();
    for entry in staging_dir.entries().map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let name = entry.file_name();
        if cfg!(windows) && name == ".rsi-namespace-pin" {
            continue;
        }
        if !entry.file_type().map_err(io_error)?.is_file() {
            return Err(StoreError::Corrupt(
                "session staging directory contains a non-regular entry".into(),
            ));
        }
        let name_str = name
            .to_str()
            .ok_or_else(|| StoreError::Corrupt("session staging file name is not UTF-8".into()))?;
        if name_str == INTENT_TEMP_FILE_NAME {
            has_temp = true;
            continue;
        }
        if name_str == BATCH_INTENT_FILE_NAME {
            has_batch_intent = true;
            continue;
        }
        let Some(digest) = name_str.strip_suffix(".intent") else {
            return Err(StoreError::Corrupt(
                "unexpected file in session staging directory".into(),
            ));
        };
        cas::validate_sha256("session staging intent", digest)?;
        intent_names.push((name_str.to_owned(), digest.to_owned()));
    }
    if has_temp {
        staging_dir
            .remove_child(Path::new(INTENT_TEMP_FILE_NAME))
            .map_err(io_error)?;
    } else if !has_batch_intent && intent_names.is_empty() {
        return Ok(());
    }

    if has_batch_intent {
        reconcile_batch_intent(root, &sessions_dir, &staging_dir, connection)?;
    }

    for (intent_name, expected_digest) in &intent_names {
        let mut intent_file = open_session_file(&staging_dir, intent_name)?;
        let len = intent_file.metadata().map_err(io_error)?.len();
        if len == 0 || len > MAXIMUM_INTENT_FILE_BYTES as u64 {
            return Err(StoreError::Corrupt(
                "session log staging intent payload size out of bounds".into(),
            ));
        }
        let mut raw_id = String::new();
        intent_file.read_to_string(&mut raw_id).map_err(|error| {
            StoreError::Corrupt(format!("invalid session log staging intent UTF-8: {error}"))
        })?;
        drop(intent_file);
        let session_id = SessionId::new(raw_id)
            .map_err(|error| StoreError::Corrupt(format!("invalid staged session_id: {error}")))?;
        if session_digest_hex(&session_id) != *expected_digest {
            return Err(StoreError::Corrupt(
                "staged session log intent digest disagrees with session_id".into(),
            ));
        }
        reconcile_one_staged_session(
            root,
            &sessions_dir,
            connection,
            &session_id,
            expected_digest,
        )?;
        staging_dir
            .remove_child(Path::new(intent_name))
            .map_err(io_error)?;
    }
    staging_dir.sync_all().map_err(io_error)?;
    Ok(())
}

// One transaction moves both buffers in and out. A rollback drops the
// candidate together with the journal, without touching a separate lock.
const ACTIVE_TAIL_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug)]
pub(super) struct ActiveTail {
    session_id: SessionId,
    buffers: TailBuffers,
}

impl ActiveTail {
    fn retain(session_id: &SessionId, buffers: TailBuffers) -> Option<Self> {
        // Charge the boxed marker name and the largest SmolStr backing
        // allocation, including Arc counters, even when either slot is empty.
        const FIXED: usize = size_of::<AppendState>()
            + 64
            + ".intent".len()
            + rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES
            + 2 * size_of::<usize>();
        (!buffers.raw.is_empty()
            && buffers.log.capacity() + buffers.raw.capacity() <= ACTIVE_TAIL_BYTES - FIXED)
            .then(|| Self {
                session_id: session_id.clone(),
                buffers,
            })
    }
}

#[derive(Debug)]
pub(super) enum TailFrame {
    Stored(Vec<u8>),
    Active(ActiveTail),
}

#[derive(Debug)]
pub(super) struct SessionLogState {
    pub meta: super::catalog_records::SessionCatalogMeta,
    pub durable_seq: u64,
    pub control_seq: u64,
    pub index: Arc<SessionIndex>,
    pub tail_frame: Option<TailFrame>,
}

#[derive(Clone, Copy)]
pub(super) struct LogView<'a> {
    pub(super) index: &'a SessionIndex,
    pub(super) durable_seq: u64,
    pub(super) control_seq: u64,
    pub(super) inbox_paused: bool,
    log_bytes: u64,
    tail: Option<TailView<'a>>,
}

#[derive(Clone, Copy)]
enum TailView<'a> {
    Stored(&'a [u8]),
    Active(&'a [u8]),
}

impl SessionLogState {
    pub(super) fn view(&self) -> LogView<'_> {
        LogView {
            index: &self.index,
            durable_seq: self.durable_seq,
            control_seq: self.control_seq,
            inbox_paused: self.meta.inbox_paused,
            log_bytes: self.meta.lb,
            tail: self.tail_frame.as_ref().map(|frame| match frame {
                TailFrame::Stored(bytes) => TailView::Stored(bytes),
                TailFrame::Active(tail) => TailView::Active(&tail.buffers.raw),
            }),
        }
    }
}

pub(super) fn load_live_session_index(
    connection: &Connection,
    session_id: &SessionId,
) -> Result<DecodedIndex> {
    with_live_index(connection, session_id, Ok)
}

pub(super) fn with_live_index<T>(
    connection: &Connection,
    session_id: &SessionId,
    read: impl FnOnce(DecodedIndex) -> Result<T>,
) -> Result<T> {
    let mut statement = prepare_state_query(connection, true)?;
    with_state_row(&mut statement, session_id, |row| {
        let meta = super::catalog_records::BorrowedSessionMeta::from_row(row)?;
        let (index, _) = decode_log_index(
            meta.fs,
            meta.cs,
            row.get_ref(1).map_err(sql_error)?,
            IndexAccess::Read,
        )?;
        read(index)
    })?
    .ok_or_else(|| StoreError::NotFound(session_id.to_string()))
}

#[cfg(test)]
pub(super) fn load_live_session_log_state(
    connection: &Connection,
    session_id: &SessionId,
) -> Result<SessionLogState> {
    load_session_log_state_inner(connection, session_id, true)
}

pub(super) fn load_any_session_log_state(
    connection: &Connection,
    session_id: &SessionId,
) -> Result<SessionLogState> {
    load_session_log_state_inner(connection, session_id, false)
}

fn load_session_log_state_inner(
    connection: &Connection,
    session_id: &SessionId,
    require_live: bool,
) -> Result<SessionLogState> {
    let mut statement = prepare_state_query(connection, require_live)?;
    read_state_row(
        &mut statement,
        session_id,
        None,
        |_, _| Ok(()),
        IndexAccess::Read,
    )?
    .ok_or_else(|| StoreError::NotFound(session_id.to_string()))
}

pub(super) fn query_write_state(
    connection: &Connection,
    session_id: &SessionId,
    active: Option<ActiveTail>,
    check_head: impl FnOnce(u64, u64) -> Result<()>,
) -> Result<Option<SessionLogState>> {
    let mut statement = prepare_state_query(connection, false)?;
    read_state_row(
        &mut statement,
        session_id,
        active,
        check_head,
        IndexAccess::Write,
    )
}

fn prepare_state_query(
    connection: &Connection,
    require_live: bool,
) -> Result<rusqlite::CachedStatement<'_>> {
    use super::catalog_records::{MAXIMUM_LOG_BLOB_BYTES, MAXIMUM_SESSION_META_BYTES};
    use std::sync::LazyLock;

    static SQL: LazyLock<String> = LazyLock::new(|| {
        format!(
            "SELECT CASE WHEN octet_length(meta_json) <= {MAXIMUM_SESSION_META_BYTES} THEN meta_json END,
                    CASE WHEN octet_length(log_blob) <= {MAXIMUM_LOG_BLOB_BYTES} THEN log_blob END
             FROM sessions WHERE session_id = ?1"
        )
    });
    static LIVE_SQL: LazyLock<String> = LazyLock::new(|| {
        format!(
            "{} AND NOT EXISTS (SELECT 1 FROM store_records WHERE record_key = 'st:' || ?1)",
            SQL.as_str()
        )
    });
    connection
        .prepare_cached(if require_live { &LIVE_SQL } else { &SQL })
        .map_err(sql_error)
}

fn read_state_row(
    statement: &mut rusqlite::Statement<'_>,
    session_id: &SessionId,
    active: Option<ActiveTail>,
    check_head: impl FnOnce(u64, u64) -> Result<()>,
    access: IndexAccess<'_>,
) -> Result<Option<SessionLogState>> {
    with_state_row(statement, session_id, |row| {
        let meta = super::catalog_records::SessionCatalogMeta::from_row(row)?;
        check_head(meta.fs, meta.cs)?;
        decode_log_state(
            session_id,
            meta,
            row.get_ref(1).map_err(sql_error)?,
            active,
            access,
        )
    })
}

fn with_state_row<T>(
    statement: &mut rusqlite::Statement<'_>,
    session_id: &SessionId,
    read: impl FnOnce(&rusqlite::Row<'_>) -> Result<T>,
) -> Result<Option<T>> {
    rsi_counters::observe!(Budgets); // meta_json
    rsi_counters::observe!(Budgets); // log_blob
    let mut rows = statement.query([session_id.as_str()]).map_err(sql_error)?;
    rows.next().map_err(sql_error)?.map(read).transpose()
}

pub(super) fn decode_log_state(
    session_id: &SessionId,
    meta: super::catalog_records::SessionCatalogMeta,
    blob: rusqlite::types::ValueRef<'_>,
    active: Option<ActiveTail>,
    access: IndexAccess<'_>,
) -> Result<SessionLogState> {
    let (decoded, tail_slice) = decode_log_index(meta.fs, meta.cs, blob, access)?;
    let tail_frame = tail_slice.map(|frame| match active {
        Some(tail)
            if tail.session_id == *session_id
                && blob == rusqlite::types::ValueRef::Blob(&tail.buffers.log) =>
        {
            TailFrame::Active(tail)
        }
        _ => TailFrame::Stored(frame.to_vec()),
    });
    Ok(SessionLogState {
        durable_seq: decoded.durable_seq,
        control_seq: decoded.control_seq,
        meta,
        index: decoded.index,
        tail_frame,
    })
}

fn decode_log_index<'a>(
    durable_seq: u64,
    control_seq: u64,
    blob: rusqlite::types::ValueRef<'a>,
    access: IndexAccess<'_>,
) -> Result<(DecodedIndex, Option<&'a [u8]>)> {
    let log_blob = match blob {
        rusqlite::types::ValueRef::Blob(bytes) => bytes,
        rusqlite::types::ValueRef::Null => {
            return Err(StoreError::Corrupt(
                "sessions.log_blob exceeds byte bound".into(),
            ));
        }
        _ => return Err(StoreError::Corrupt("sessions.log_blob is not BLOB".into())),
    };
    let (tail_slice, index_slice) = super::catalog_records::decode_log_blob(log_blob)?;
    let decoded = read_session_index(index_slice, access)?;
    rsi_counters::observe!(Verification);
    if decoded.durable_seq != durable_seq || decoded.control_seq != control_seq {
        return Err(StoreError::Corrupt(
            "session watermarks disagree with its log index".into(),
        ));
    }
    rsi_counters::observe!(Verification);
    let tail = &decoded.index.tail;
    if tail.is_empty() != tail_slice.is_none() {
        return Err(StoreError::Corrupt(
            "session tail metadata disagrees with tail_frame".into(),
        ));
    }
    if let Some(frame) = tail_slice
        && rsi_counters::observe!(
            Budgets,
            frame.len() > max_zstd_frame_bytes(tail.raw_len as usize)
        )
    {
        return Err(StoreError::Corrupt(
            "session tail_frame compressed size out of bounds".into(),
        ));
    }
    Ok((decoded, tail_slice))
}

pub(super) fn read_header_json(connection: &Connection, session_id: &SessionId) -> Result<String> {
    let mut statement = connection
        .prepare_cached(
            "SELECT CASE WHEN octet_length(header_json) <= ?2 THEN header_json END
         FROM sessions WHERE session_id = ?1",
        )
        .map_err(sql_error)?;
    statement
        .query_row(
            params![
                session_id.as_str(),
                i64::try_from(rsi_agent_session_protocol::MAXIMUM_SESSION_HEADER_BYTES)
                    .expect("bounded session header")
            ],
            |row| {
                super::optional_text(
                    row,
                    0,
                    rsi_agent_session_protocol::MAXIMUM_SESSION_HEADER_BYTES,
                )
            },
        )
        .map_err(sql_error)?
        .ok_or_else(|| StoreError::Corrupt("session header exceeds byte bound".into()))
}

fn check_tail_records(raw: &[u8], meta: &TailMeta) -> Result<()> {
    let mut facts = 0;
    let mut controls = 0;
    for entry in frame_records(raw)? {
        let (_, record) = entry?;
        let (first, seen) = if record.fact_watermark.is_some() {
            (meta.first_control_seq, &mut controls)
        } else {
            (meta.first_fact_seq, &mut facts)
        };
        if record.line_bytes >= SESSION_LOG_ISOLATE_RECORD_BYTES
            || record.seq.checked_sub(first) != Some(*seen)
        {
            return Err(StoreError::Corrupt(
                "invalid record in open session tail".into(),
            ));
        }
        *seen += 1;
    }
    if facts != meta.facts.len() as u64 || controls != meta.controls.len() as u64 {
        return Err(StoreError::Corrupt(
            "tail_frame record count disagrees with tail metadata".into(),
        ));
    }
    Ok(())
}

pub(super) fn read_header_frame(
    connection: &Connection,
    session_id: &SessionId,
) -> Result<Vec<u8>> {
    let mut raw = read_header_json(connection, session_id)?.into_bytes();
    raw.push(b'\n');
    Ok(raw)
}

/// Pre-compressed sealed `.log.zst` frames ready to be durably written and synced to disk
/// after SQLite/index validation succeeds.
pub(super) struct PendingLogWrite {
    session_id: SessionId,
    prev_log_bytes: u64,
    frames: Vec<u8>,
}

fn preflight_log(shard_dir: &Directory, log_name: &str, committed: u64) -> Result<()> {
    match shard_dir.child_kind(Path::new(log_name)) {
        Ok(EntryKind::File) => {
            let file = open_session_file(shard_dir, log_name)?;
            if file.metadata().map_err(io_error)?.len() < committed {
                return Err(StoreError::Corrupt(
                    "session log file is shorter than its committed catalog watermark".into(),
                ));
            }
            Ok(())
        }
        Ok(_) => Err(StoreError::Corrupt(
            "session .log.zst entry is not a regular file".into(),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if committed > 0 {
                return Err(StoreError::Corrupt(
                    "missing session .log.zst for positive catalog watermark".into(),
                ));
            }
            Ok(())
        }
        Err(error) => Err(io_error(error)),
    }
}

fn sync_in_parallel<T: Sync>(items: &[T], op: impl Fn(&T) -> Result<()> + Sync) -> Result<()> {
    if items.len() <= 1 {
        return items.iter().try_for_each(op);
    }
    let mut chunks = items.chunks(items.len().div_ceil(PARALLEL_SYNC_WORKERS));
    let first = chunks.next().expect("nonempty batch");
    std::thread::scope(|scope| {
        let workers: Vec<_> = chunks
            .map(|chunk| scope.spawn(|| chunk.iter().try_for_each(&op)))
            .collect();
        first.iter().try_for_each(&op)?;
        for worker in workers {
            worker.join().expect("log sync worker panicked")?;
        }
        Ok(())
    })
}

struct SealShard {
    directory: Arc<Directory>,
    path: PathBuf,
    needs_sync: bool,
}

struct ResolvedWrite {
    write: PendingLogWrite,
    digest: String,
    log_name: String,
}

fn write_log_frames_unsynced(
    shard_dir: &Directory,
    shard_path: &Path,
    log_name: &str,
    prev_log_bytes: u64,
    frames: &[u8],
) -> Result<File> {
    let mut file =
        open_writable_private_file(shard_dir, shard_path, log_name, prev_log_bytes == 0)?;
    trim_log(&file, prev_log_bytes)?;
    file.seek(SeekFrom::Start(prev_log_bytes))
        .map_err(io_error)?;
    file.write_all(frames).map_err(io_error)?;
    Ok(file)
}

fn flush_pending_writes_batched(
    writes: Vec<PendingLogWrite>,
    root: &Path,
    journal: &mut LogRollbackJournal<'_>,
) -> Result<()> {
    if writes.len() == 1 {
        return writes
            .into_iter()
            .next()
            .expect("single write")
            .flush_to_disk(root, journal);
    }

    let sessions_dir = ensure_sessions_directory(root)?;
    let mut shards = BTreeMap::new();
    let mut any_new_shard = false;
    let mut resolved = Vec::with_capacity(writes.len());
    for write in writes {
        let digest = session_digest_hex(&write.session_id);
        let prefix = &digest[..2];
        let shard = match shards.entry(prefix.to_owned()) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let (directory, created) = ensure_child_directory_deferred_sync(
                    &sessions_dir,
                    prefix,
                    "Session shard directory",
                )?;
                any_new_shard |= created;
                entry.insert(SealShard {
                    directory: Arc::new(directory),
                    path: root.join("sessions").join(prefix),
                    needs_sync: created,
                })
            }
        };
        let log_name = format!("{digest}.log.zst");
        preflight_log(&shard.directory, &log_name, write.prev_log_bytes)?;
        // A new file cannot have a positive committed watermark.
        shard.needs_sync |= write.prev_log_bytes == 0;
        resolved.push(ResolvedWrite {
            write,
            digest,
            log_name,
        });
    }

    journal.record_seal_batch(&sessions_dir, &resolved, &shards)?;
    sync_in_parallel(&resolved, |entry| {
        let shard = &shards[&entry.digest[..2]];
        let file = write_log_frames_unsynced(
            &shard.directory,
            &shard.path,
            &entry.log_name,
            entry.write.prev_log_bytes,
            &entry.write.frames,
        )?;
        file.sync_all().map_err(io_error)
    })?;
    let touched: Vec<_> = shards.into_values().filter(|s| s.needs_sync).collect();
    sync_in_parallel(&touched, |shard| {
        shard.directory.sync_all().map_err(io_error)
    })?;
    if any_new_shard {
        sessions_dir.sync_all().map_err(io_error)?;
    }
    Ok(())
}

impl PendingLogWrite {
    pub(super) fn flush_to_disk(
        self,
        root: &Path,
        journal: &mut LogRollbackJournal<'_>,
    ) -> Result<()> {
        let sessions_dir = ensure_sessions_directory(root)?;
        let (shard_dir, shard_path, digest) =
            ensure_shard_directory(root, &sessions_dir, &self.session_id)?;
        let log_name = format!("{digest}.log.zst");
        preflight_log(&shard_dir, &log_name, self.prev_log_bytes)?;
        let entry = journal.record_before_extend(
            &sessions_dir,
            &self.session_id,
            RollbackEntry {
                shard_dir: Arc::new(shard_dir),
                shard_path,
                log_name,
                intent_name: format!("{digest}.intent"),
                prev_log_bytes: self.prev_log_bytes,
            },
        )?;
        let file = write_log_frames_unsynced(
            &entry.shard_dir,
            &entry.shard_path,
            &entry.log_name,
            entry.prev_log_bytes,
            &self.frames,
        )?;
        if entry.prev_log_bytes == 0 {
            file.sync_all().map_err(io_error)?;
            entry.shard_dir.sync_all().map_err(io_error)?;
        } else {
            file.sync_data().map_err(io_error)?;
        }
        Ok(())
    }
}

fn append_sealed_frame(frames: &mut Vec<u8>, raw: &[u8]) -> Result<u32> {
    let start = frames.len();
    frames.reserve(zstd::compress_bound(raw.len()));
    compress_into(raw, frames)?;
    Ok(u32::try_from(frames.len() - start).expect("bounded session frame"))
}

/// Record count, appended bytes and whether the current frame must seal.
fn frame_prefix(existing: usize, records: &[LogRecord<'_>]) -> (usize, usize, bool) {
    let mut added = 0;
    for (i, record) in records.iter().enumerate() {
        let len = record.line_len();
        if len >= SESSION_LOG_ISOLATE_RECORD_BYTES
            || existing + added + len >= SESSION_LOG_SEAL_BYTES
        {
            // Seal a preceding prefix first. Otherwise isolate this record.
            return if existing == 0 && i == 0 {
                (1, len, true)
            } else {
                (i, added, true)
            };
        }
        added += len;
    }
    (records.len(), added, false)
}

/// Appends new canonical Fact/control records to a session's staged tail and prepares any sealed
/// `.log.zst` frames in memory so SQLite/index bounds can be checked before touching disk.
fn append_records_to_state(
    connection: &Connection,
    session_id: &SessionId,
    state: &mut SessionLogState,
    records: Vec<LogRecord<'_>>,
    force_seal: bool,
) -> Result<(Option<PendingLogWrite>, TailBuffers)> {
    let index = Arc::make_mut(&mut state.index);
    let mut open = TailBuffers::default();
    if state.durable_seq == 0 {
        if let Some(kind) = records.iter().find_map(|row| match row {
            LogRecord::Fact(fact, _) => Some(FirstFactKind::of(fact)),
            LogRecord::Claim(..) => Some(FirstFactKind::Native),
            LogRecord::Control(..) => None,
        }) {
            index.origin_first_fact = kind;
        }
    }
    let mut next_fact = state.durable_seq + 1;
    let mut next_control = state.control_seq + 1;
    let mut records = records.into_iter();
    let prev_log_bytes = state.meta.lb;
    let mut frames = Vec::new();
    let mut scratch = Vec::new();
    while state.tail_frame.is_some() || records.len() != 0 {
        let mut meta = std::mem::take(&mut index.tail);
        let existing = meta.raw_len as usize;
        let (count, added, full) = frame_prefix(existing, records.as_slice());
        let seal = force_seal || full;
        let mut tail = if let Some(frame) = state.tail_frame.take() {
            let buffers = match frame {
                TailFrame::Stored(bytes) => TailBuffers {
                    raw: decode_frame(&bytes, existing, added)?,
                    restored: true,
                    ..TailBuffers::default()
                },
                TailFrame::Active(mut tail) => {
                    tail.buffers.raw.reserve(added);
                    tail.buffers
                }
            };
            if seal && buffers.restored {
                check_tail_records(&buffers.raw, &meta)?;
            }
            buffers
        } else {
            meta.first_fact_seq = next_fact;
            meta.first_control_seq = next_control;
            // Reuse raw storage only between seals. A large frame must not
            // displace the next small open tail from the active writer.
            let mut raw = if seal {
                std::mem::take(&mut scratch)
            } else {
                Vec::new()
            };
            raw.reserve(added);
            TailBuffers {
                raw,
                ..TailBuffers::default()
            }
        };
        for record in records.by_ref().take(count) {
            record.append_to(&mut tail.raw, &mut meta)?;
        }
        next_fact = next_sequence(meta.first_fact_seq, meta.facts.len())?;
        next_control = next_sequence(meta.first_control_seq, meta.controls.len())?;
        meta.raw_len = u32::try_from(tail.raw.len()).expect("bounded session frame");
        if !seal {
            index.tail = meta;
            tail.encode(existing)?;
            open = tail;
            break;
        }
        if state.meta.lb == 0 {
            let header = read_header_frame(connection, session_id)?;
            state.meta.lb = u64::from(append_sealed_frame(&mut frames, &header)?);
        }
        let byte_offset = state.meta.lb;
        let byte_len = append_sealed_frame(&mut frames, &tail.raw)?;
        state.meta.lb = byte_offset
            .checked_add(u64::from(byte_len))
            .ok_or_else(|| StoreError::Invalid("session log size overflow".into()))?;
        index.segments.push(LogSegmentMeta {
            byte_offset,
            byte_len,
            raw_len: meta.raw_len,
            first_fact_seq: meta.first_fact_seq,
            facts: meta.facts,
            first_control_seq: meta.first_control_seq,
            controls: meta.controls,
        });
        scratch = tail.raw;
        scratch.clear();
    }
    state.durable_seq = next_fact - 1;
    state.control_seq = next_control - 1;
    let pending = (!frames.is_empty()).then(|| PendingLogWrite {
        session_id: session_id.clone(),
        prev_log_bytes,
        frames,
    });
    Ok((pending, open))
}

pub(super) fn stage_session_log(
    tx: &Connection,
    session_id: &SessionId,
    mut state: SessionLogState,
    records: Vec<LogRecord<'_>>,
    journal: Option<&mut LogRollbackJournal<'_>>,
    activity: u64,
) -> Result<Option<PendingLogWrite>> {
    let (pending, mut open) =
        append_records_to_state(tx, session_id, &mut state, records, journal.is_none())?;
    let start = super::session_index_pages::append_session_index(
        tx,
        session_id,
        Arc::make_mut(&mut state.index),
        &mut open.log,
        &mut open.raw,
    )?;
    let log = &open.log;
    let meta = state.meta.encode()?;
    // Naming last_activity_ms in SET rewrites the activity indexes even if unchanged.
    if activity == 0 {
        tx.prepare_cached(
            "UPDATE sessions SET meta_json = ?2, log_blob = ?3 WHERE session_id = ?1",
        )
        .map_err(sql_error)?
        .execute(params![session_id.as_str(), meta, log])
        .map_err(sql_error)?;
    } else {
        let timestamp = super::sqlite_u64("activity timestamp", activity)?;
        tx.prepare_cached(
            "UPDATE sessions SET meta_json = ?2, log_blob = ?3,
                         last_activity_ms = max(last_activity_ms, ?4) WHERE session_id = ?1",
        )
        .map_err(sql_error)?
        .execute(params![session_id.as_str(), meta, log, timestamp])
        .map_err(sql_error)?;
    }
    if let Some(journal) = journal {
        let key = &log[start..];
        journal.pending_index = cacheable_index(key).then(|| {
            (
                key.into(),
                DecodedIndex {
                    index: state.index,
                    durable_seq: state.durable_seq,
                    control_seq: state.control_seq,
                },
            )
        });
        journal.active = ActiveTail::retain(session_id, open);
    }
    Ok(pending)
}

fn prepare_seal_one_session_in_tx(
    tx: &Connection,
    session_id: &SessionId,
) -> Result<Option<PendingLogWrite>> {
    let Some(state) = query_write_state(tx, session_id, None, |_, _| Ok(()))? else {
        return Ok(None);
    };
    if state.tail_frame.is_none() {
        return Ok(None);
    }
    stage_session_log(tx, session_id, state, Vec::new(), None, 0)
}

pub(super) fn seal_open_tail_in_tx(
    tx: &Connection,
    root: &Path,
    session_id: &SessionId,
    journal: &mut LogRollbackJournal<'_>,
) -> Result<()> {
    if let Some(write) = prepare_seal_one_session_in_tx(tx, session_id)? {
        write.flush_to_disk(root, journal)?;
    }
    Ok(())
}

/// Seals every session's unsealed `tail_frame` into its `.log.zst` file in bounded keyset batches
/// before compaction, coalescing staging intents and syncing files/shards concurrently.
pub(super) fn seal_all_open_tails(connection: &mut Connection, root: &Path) -> Result<usize> {
    seal_all_open_tails_with_limit(connection, root, SEAL_BATCH_LIMIT)
}

pub(super) fn seal_all_open_tails_with_limit(
    connection: &mut Connection,
    root: &Path,
    batch_limit: usize,
) -> Result<usize> {
    let mut total_sealed = 0_usize;
    let mut after = String::new();
    let max_id = i64::try_from(rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES)
        .expect("identifier bound fits SQLite INTEGER");
    let limit =
        i64::try_from(batch_limit.clamp(1, SEAL_BATCH_LIMIT)).expect("bounded seal batch limit");
    loop {
        let batch_ids: Vec<SessionId> = {
            let mut stmt = connection
                .prepare(
                    "SELECT CASE WHEN length(CAST(session_id AS BLOB)) <= ?2 THEN session_id END
                     FROM sessions
                     WHERE octet_length(log_blob) >= 4
                       AND substr(log_blob, 1, 4) != X'00000000'
                       AND session_id > ?1
                     ORDER BY session_id
                     LIMIT ?3",
                )
                .map_err(sql_error)?;
            let mut rows = stmt
                .query(params![after.as_str(), max_id, limit])
                .map_err(sql_error)?;
            let mut out = Vec::new();
            while let Some(row) = rows.next().map_err(sql_error)? {
                let raw = row
                    .get::<_, Option<String>>(0)
                    .map_err(sql_error)?
                    .ok_or_else(|| {
                        StoreError::Corrupt("session_id exceeds identifier byte bound".into())
                    })?;
                out.push(
                    SessionId::new(raw).map_err(|error| StoreError::Corrupt(error.to_string()))?,
                );
            }
            out
        };
        let Some(last) = batch_ids.last() else {
            break;
        };
        last.as_str().clone_into(&mut after);
        let mut journal = LogRollbackJournal::default();
        let tx = crate::begin_write(connection)?;
        let mut pending_writes = Vec::with_capacity(batch_ids.len());
        for session_id in &batch_ids {
            if let Some(mut write) = prepare_seal_one_session_in_tx(&tx, session_id)? {
                // Only the compressed bytes need to survive across the batch.
                write.frames.shrink_to_fit();
                pending_writes.push(write);
            }
        }
        let batch_sealed = pending_writes.len();
        if batch_sealed > 0 {
            flush_pending_writes_batched(pending_writes, root, &mut journal)?;
            journal.commit(|| tx.commit())?;
            total_sealed += batch_sealed;
        }
    }
    Ok(total_sealed)
}

pub(super) struct WindowReader<'a> {
    statement: rusqlite::CachedStatement<'a>,
    facts: FactReader<'a>,
}

pub(super) struct FactReader<'a> {
    root: &'a Path,
    pub(super) connection: &'a Connection,
    scan: Option<HistoryScan>,
}

#[derive(Default)]
pub(super) struct HistoryScan {
    decoders: ScanDecoders,
    raw_tail: Vec<u8>,
    tail_controls: Vec<std::ops::Range<usize>>,
}

impl<'a> FactReader<'a> {
    pub(super) fn new(root: &'a Path, connection: &'a Connection) -> Self {
        Self {
            root,
            connection,
            scan: None,
        }
    }
}

/// The selecting statement stays on its row through nested read-only lookups.
/// Its implicit `SQLite` read transaction ends when the row cursor drops.
pub(super) fn with_live_log<T>(
    root: &Path,
    connection: &Connection,
    id: &SessionId,
    read: impl FnOnce(&mut FactReader<'_>, LogView<'_>) -> Result<T>,
) -> Result<T> {
    WindowReader::new(root, connection, 1)?.with_live(id, || {}, read)
}

impl<'a> WindowReader<'a> {
    pub(super) fn new(root: &'a Path, connection: &'a Connection, count: usize) -> Result<Self> {
        Ok(Self {
            statement: prepare_state_query(connection, true)?,
            facts: FactReader {
                root,
                connection,
                scan: (count > 1).then(HistoryScan::default),
            },
        })
    }

    pub(super) fn with_live<T>(
        &mut self,
        id: &SessionId,
        on_snapshot: impl FnOnce(),
        read: impl FnOnce(&mut FactReader<'a>, LogView<'_>) -> Result<T>,
    ) -> Result<T> {
        with_state_row(&mut self.statement, id, |row| {
            on_snapshot();
            let meta = super::catalog_records::BorrowedSessionMeta::from_row(row)?;
            let access = match &mut self.facts.scan {
                Some(scan) => IndexAccess::Scan(scan),
                None => IndexAccess::Read,
            };
            let (decoded, tail) =
                decode_log_index(meta.fs, meta.cs, row.get_ref(1).map_err(sql_error)?, access)?;
            read(
                &mut self.facts,
                LogView {
                    index: &decoded.index,
                    durable_seq: decoded.durable_seq,
                    control_seq: decoded.control_seq,
                    inbox_paused: meta.inbox_paused,
                    log_bytes: meta.lb,
                    tail: tail.map(TailView::Stored),
                },
            )
        })?
        .ok_or_else(|| StoreError::NotFound(id.to_string()))
    }
}

fn read_decompressed_segment<'a, 'i>(
    reader: &mut FactReader<'_>,
    session_id: &SessionId,
    state: LogView<'a>,
    cache: &'i mut PagedIndexCache,
    source: SegmentSource,
    log_file: &mut Option<(File, u64)>,
) -> Result<(Cow<'a, [u8]>, FrameIndex<'i>)>
where
    'a: 'i,
{
    let segments = match source {
        SegmentSource::Tail => {
            let tail = &state.index.tail;
            let frame = state
                .tail
                .ok_or_else(|| StoreError::Corrupt("missing session tail_frame blob".into()))?;
            let raw = match frame {
                TailView::Stored(bytes) => {
                    let (decoders, scratch) = match reader.scan.as_mut() {
                        Some(scan) => {
                            (Some(&mut scan.decoders), std::mem::take(&mut scan.raw_tail))
                        }
                        None => (None, Vec::new()),
                    };
                    Cow::Owned(decode_frame_with(
                        bytes,
                        tail.raw_len as usize,
                        0,
                        decoders,
                        scratch,
                    )?)
                }
                TailView::Active(bytes) => Cow::Borrowed(bytes),
            };
            return Ok((
                raw,
                FrameIndex {
                    start: FrameStart {
                        first_fact_seq: tail.first_fact_seq,
                        first_control_seq: tail.first_control_seq,
                        facts: tail.facts.len(),
                    },
                    controls: &tail.controls,
                },
            ));
        }
        SegmentSource::Sealed(idx) => state.index.segments.get(idx),
        SegmentSource::Paged { page_seq, seg_idx } => cache
            .get_or_load_page_by_seq(
                reader.connection,
                session_id,
                &state.index.page_bounds,
                page_seq,
            )?
            .segments
            .get(seg_idx),
    };
    let seg =
        segments.ok_or_else(|| StoreError::Corrupt("missing sealed segment metadata".into()))?;
    let raw = read_sealed_segment_bytes(reader.root, session_id, state.log_bytes, seg, log_file)?;
    Ok((
        Cow::Owned(raw),
        FrameIndex {
            start: FrameStart {
                first_fact_seq: seg.first_fact_seq,
                first_control_seq: seg.first_control_seq,
                facts: seg.facts.len(),
            },
            controls: &seg.controls,
        },
    ))
}

fn read_sealed_segment_bytes(
    root: &Path,
    session_id: &SessionId,
    committed_log_bytes: u64,
    seg: &LogSegmentMeta,
    log_file: &mut Option<(File, u64)>,
) -> Result<Vec<u8>> {
    validate_segment_meta(seg)?;
    let end_offset = seg
        .byte_offset
        .checked_add(u64::from(seg.byte_len))
        .ok_or_else(|| StoreError::Corrupt("segment byte offset overflow".into()))?;
    if seg.byte_offset == 0 || end_offset > committed_log_bytes {
        return Err(StoreError::Corrupt(
            "segment byte range exceeds committed log_bytes watermark".into(),
        ));
    }
    // The handle and cursor belong to this snapshot. Publish the next
    // position only after the full segment has been read.
    let (mut file, position) = if let Some(open) = log_file.take() {
        open
    } else {
        let path = session_log_path(root, session_id);
        let (file, metadata) = cas::open_cas_file(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                StoreError::Corrupt("missing session .log.zst file".into())
            } else if error.kind() == std::io::ErrorKind::InvalidData {
                StoreError::Corrupt(error.to_string())
            } else {
                io_error(error)
            }
        })?;
        if metadata.len() < committed_log_bytes {
            return Err(StoreError::Corrupt(
                "session .log.zst file is shorter than committed log_bytes".into(),
            ));
        }
        (file, 0)
    };
    if position != seg.byte_offset {
        file.seek(SeekFrom::Start(seg.byte_offset))
            .map_err(io_error)?;
    }
    let mut compressed = vec![0_u8; seg.byte_len as usize];
    file.read_exact(&mut compressed).map_err(|error| {
        if error.kind() == std::io::ErrorKind::UnexpectedEof {
            StoreError::Corrupt("truncated session .log.zst segment".into())
        } else {
            io_error(error)
        }
    })?;
    *log_file = Some((file, end_offset));
    decompress_frame(&compressed, seg.raw_len as usize)
}

#[derive(Default)]
struct FrameControls {
    first_seq: u64,
    lines: Vec<std::ops::Range<usize>>,
    complete: bool,
}

impl FrameControls {
    fn push_control(&mut self, seq: u64, value: std::ops::Range<usize>) -> Result<()> {
        if self.lines.is_empty() {
            self.first_seq = seq;
        }
        if seq.checked_sub(self.first_seq) != Some(self.lines.len() as u64) {
            return Err(StoreError::Corrupt(
                "non-contiguous controls in session frame".into(),
            ));
        }
        self.lines.push(value);
        Ok(())
    }

    fn scan(raw: &[u8]) -> Result<Self> {
        let mut controls = Self::default();
        controls.finish(raw, 0, None)?;
        Ok(controls)
    }

    // Inline capture already covers the prefix through offset. A later
    // acceptance only needs the remaining controls through the last claim.
    fn finish(&mut self, raw: &[u8], offset: usize, through: Option<u64>) -> Result<()> {
        for entry in frame_records_after(&raw[offset..], 0, Selection::Controls)? {
            let (end, record) = entry?;
            if record.fact_watermark.is_some() {
                let body_end = offset + end - 2; // closing envelope brace and LF
                self.push_control(record.seq, body_end - record.body.len()..body_end)?;
                if through == Some(record.seq) {
                    break;
                }
            }
        }
        self.complete = true;
        Ok(())
    }

    fn get(&self, seq: u64) -> Option<&std::ops::Range<usize>> {
        seq.checked_sub(self.first_seq)
            .and_then(|index| usize::try_from(index).ok())
            .and_then(|index| self.lines.get(index))
    }

    fn require(&self, seq: u64) -> Result<&std::ops::Range<usize>> {
        self.get(seq)
            .ok_or_else(|| StoreError::Corrupt("missing control in frame".into()))
    }

    fn record_inline(&mut self, end: usize, record: FrameRecord<'_>) -> Result<()> {
        if !self.complete {
            let body_end = end - 2; // closing envelope brace and LF
            self.push_control(record.seq, body_end - record.body.len()..body_end)?;
        }
        Ok(())
    }

    fn body<'a>(
        &mut self,
        raw: &'a [u8],
        seq: u64,
        offset: usize,
        through: Option<u64>,
    ) -> Result<&'a [u8]> {
        let range = if let Some(range) = self.get(seq) {
            range
        } else {
            if !self.complete {
                self.finish(raw, offset, through)?;
            }
            self.require(seq)?
        };
        Ok(&raw[range.clone()])
    }

    fn acceptance<'a>(&mut self, raw: &'a [u8], seq: u64, offset: usize) -> Result<&'a [u8]> {
        let body = self.body(raw, seq, offset, None)?;
        if rsi_counters::observe!(Budgets, body.len() > MAXIMUM_SESSION_FACT_BYTES) {
            return Err(StoreError::Corrupt(
                "claim acceptance control exceeds byte bound".into(),
            ));
        }
        Ok(body)
    }

    fn allocated_bytes(&self) -> usize {
        self.lines.capacity() * size_of::<std::ops::Range<usize>>()
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static FACT_BODY_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static ADMITTED_CONTROL_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ADMITTED_OBSERVER: std::cell::RefCell<Option<std::sync::Arc<std::sync::atomic::AtomicU64>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) struct AdmittedControlObserver(Option<std::sync::Arc<std::sync::atomic::AtomicU64>>);
#[cfg(test)]
impl AdmittedControlObserver {
    pub(super) fn enter(counter: std::sync::Arc<std::sync::atomic::AtomicU64>) -> Self {
        Self(ADMITTED_OBSERVER.with(|scope| scope.replace(Some(counter))))
    }
}
#[cfg(test)]
impl Drop for AdmittedControlObserver {
    fn drop(&mut self) {
        ADMITTED_OBSERVER.with(|scope| scope.replace(self.0.take()));
    }
}

fn decode_body<'a, T: Deserialize<'a>>(body: &'a [u8]) -> Result<T> {
    rsi_counters::observe!(Verification);
    rsi_counters::observe!(Serialization);
    serde_json::from_slice(body).map_err(|error| invalid_body(&error))
}

fn invalid_body(error: &serde_json::Error) -> StoreError {
    StoreError::Corrupt(format!("invalid session record body: {error}"))
}

fn decode_control(record: FrameRecord<'_>, meta: ControlEntryMeta) -> Result<AgentControlRecord> {
    if record.fact_watermark != Some(meta.fact_seq())
        || record.line_bytes != meta.encoded_bytes() + control_line_overhead(meta.fact_seq())
    {
        return Err(StoreError::Corrupt(
            "control frame disagrees with index metadata".into(),
        ));
    }
    AgentControlRecord::from_durable_parts(
        record.seq,
        record.ms,
        AgentControlRecordBody::from_indexed_json(record.body)
            .map_err(|error| invalid_body(&error))?,
        meta.encoded_bytes(),
    )
    .map_err(|error| StoreError::Corrupt(error.to_string()))
}

type Claim = (InputMessageSource, Vec<AgentMessageContent>);

fn decode_claim(body: &[u8]) -> Result<Claim> {
    let acceptance: ClaimAcceptance<'_> = decode_body(body)?;
    if acceptance.kind != "message_accepted" {
        return Err(StoreError::Corrupt("expected message acceptance".into()));
    }
    Ok(acceptance.message.into_claimed_parts())
}

struct ClaimPrefix<'a> {
    turn: &'a [u8],
    step: &'a [u8],
    rest: &'a [u8],
}

fn claim_prefix(body: &[u8]) -> Option<ClaimPrefix<'_>> {
    fn identifier(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
        use rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES;
        let prefix = rsi_counters::observe!(
            Budgets,
            bytes
                .get(..=MAXIMUM_AGENT_IDENTIFIER_BYTES)
                .unwrap_or(bytes)
        );
        let end = memchr::memchr2(b'"', b'\\', prefix)?;
        if end == 0 {
            return None;
        }
        Some((&bytes[..end], bytes[end..].strip_prefix(b"\"")?))
    }
    rsi_counters::observe!(Serialization);
    let (turn, rest) =
        identifier(body.strip_prefix(br#"{"type":"input_message_claimed","turn_id":""#)?)?;
    let (step, rest) = identifier(rest.strip_prefix(br#","step_id":""#)?)?;
    Some(ClaimPrefix { turn, step, rest })
}

fn is_inline_context(body: &[u8]) -> bool {
    claim_prefix(body)
        .and_then(|prefix| prefix.rest.strip_prefix(br#","source":{"type":""#))
        .is_some_and(|source| {
            source.starts_with(br#"runtime_context"},"content":["#)
                || source.starts_with(br#"plugin_context","contribution_id":""#)
        })
}

fn parse_fast_referenced_claim(body: &[u8]) -> Option<(TurnId, StepId, u64)> {
    // Outside the two bounded IDs the fixed keys and a 20-digit u64 take under 128 bytes.
    const {
        assert!(
            2 * rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES + 128
                <= MAXIMUM_SESSION_FACT_BYTES
        );
    };
    rsi_counters::observe!(Verification);
    let ClaimPrefix {
        turn: turn_raw,
        step: step_raw,
        rest,
    } = claim_prefix(body)?;
    let digits = rest
        .strip_prefix(br#","accepted_control_seq":"#)?
        .strip_suffix(b"}")?;
    let seq = records::decimal(digits)?;
    let turn_id =
        TurnId::new(rsi_counters::observe!(Encoding, std::str::from_utf8(turn_raw)).ok()?).ok()?;
    let step_id =
        StepId::new(rsi_counters::observe!(Encoding, std::str::from_utf8(step_raw)).ok()?).ok()?;
    Some((turn_id, step_id, seq))
}

fn decode_direct_fact(body: &[u8]) -> Result<SessionFactBody> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Settlement {
        #[serde(rename = "type")]
        _tag: serde::de::IgnoredAny,
        turn_id: TurnId,
        effect_id: EffectId,
        attempt: ModelAttemptLog,
        purpose: ModelEventPurpose,
    }

    // Dispatch the writer's leading tag before Serde can buffer every model
    // fragment and timing gap in the internally tagged Fact enum.
    if !body.starts_with(br#"{"type":"model_attempt_settled""#) {
        return SessionFactBody::from_indexed_json(body).map_err(|error| invalid_body(&error));
    }

    let body: Settlement = decode_body(body)?;
    Ok(SessionFactBody::ModelAttemptSettled {
        turn_id: body.turn_id,
        effect_id: body.effect_id,
        attempt: body.attempt,
        purpose: body.purpose,
    })
}

fn decode_logical_fact(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    cache: &mut PagedIndexCache,
    meta: FactEntryMeta,
    record: FrameRecord<'_>,
    claim: Option<(u64, Claim)>,
) -> Result<SessionFact> {
    #[cfg(test)]
    FACT_BODY_DECODES.set(FACT_BODY_DECODES.get() + 1);

    // Both indexed selection and canonical replay have admitted the logical length.
    let length = meta.logical_bytes();
    let body = if let Some((expected_acceptance, (source, content))) = claim {
        let (turn_id, step_id, accepted_control_seq) =
            if let Some(parsed) = parse_fast_referenced_claim(record.body) {
                parsed
            } else {
                if rsi_counters::observe!(Budgets, record.body.len() > MAXIMUM_SESSION_FACT_BYTES) {
                    return Err(StoreError::Corrupt(
                        "session Fact exceeds byte bound".into(),
                    ));
                }
                let ReferencedFact::InputMessageClaimed {
                    turn_id,
                    step_id,
                    accepted_control_seq,
                }: ReferencedFact = decode_body(record.body)?;
                (turn_id, step_id, accepted_control_seq)
            };
        if accepted_control_seq != expected_acceptance {
            return Err(StoreError::Corrupt(
                "claim acceptance coordinate differs".into(),
            ));
        }
        let body = SessionFactBody::InputMessageClaimed {
            turn_id,
            step_id,
            source,
            content,
        };
        let expected = record.expected_claim_bytes(length)?;
        if !body
            .matches_claim_body_len(expected)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?
        {
            return Err(StoreError::Corrupt(
                "indexed Fact differs from its stored projection".into(),
            ));
        }
        body
    } else {
        record.check_direct_length(length)?;
        decode_direct_fact(record.body)?
    };
    if !cache.fact_turn_matches(
        connection,
        session_id,
        index,
        meta.turn_ord(),
        body.turn_id(),
    )? {
        return Err(StoreError::Corrupt(
            "indexed Fact differs from its stored projection".into(),
        ));
    }
    SessionFact::from_durable_parts(record.seq, record.ms, body, meta.0)
        .map_err(|error| StoreError::Corrupt(error.to_string()))
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum FactReadMode {
    All,
    Review,
    ConversationOnly,
    Outline,
    HistoryReferenceOnly,
}

impl FactReadMode {
    fn includes(self, body: &[u8]) -> bool {
        if self == Self::All {
            return true;
        }
        let Some(tag) = body
            .trim_ascii_start()
            .strip_prefix(br#"{"type":""#)
            .and_then(|bytes| memchr::memchr(b'"', bytes).map(|end| &bytes[..end]))
        else {
            return true;
        };
        match tag {
            b"turn_accepted" | b"imported_exchange" | b"model_attempt_settled" => true,
            b"input_message_claimed" => {
                matches!(self, Self::ConversationOnly | Self::Review) || !is_inline_context(body)
            }
            b"tool_result" => matches!(self, Self::ConversationOnly | Self::HistoryReferenceOnly),
            b"image_requested" => self == Self::HistoryReferenceOnly,
            b"message_turn_accepted"
            | b"model_intent"
            | b"model_started"
            | b"tool_intent"
            | b"tool_rejected"
            | b"tool_started"
            | b"turn_terminal" => self == Self::ConversationOnly,
            b"context_compaction_installed"
            | b"plugin_context_compacted"
            | b"manual_compaction" => matches!(self, Self::ConversationOnly | Self::Review),
            b"step_inputs_prepared" => {
                self == Self::ConversationOnly
                    && memchr::memmem::find(body, br#""message":"#).is_some()
            }
            b"step_ended" => {
                self == Self::ConversationOnly
                    && body
                        .trim_ascii_end()
                        .ends_with(br#""outcome":{"status":"max_tokens"}}"#)
            }
            b"step_prepared" => {
                self == Self::ConversationOnly
                    && !body.trim_ascii_end().ends_with(br#""prompt":null}"#)
            }
            _ => false,
        }
    }
}

pub(super) struct FactPosition {
    pub(super) seq: u64,
    pub(super) meta: FactEntryMeta,
    pub(super) source: SegmentSource,
}

#[derive(Default)]
struct FactFrames {
    file: Option<(File, u64)>,
    cached: BTreeMap<SegmentSource, (Vec<u8>, FrameControls)>,
}

impl FactFrames {
    fn cross_frame_claims(
        &mut self,
        reader: &mut FactReader<'_>,
        session_id: &SessionId,
        state: LogView<'_>,
        cache: &mut PagedIndexCache,
        positions: &[FactPosition],
    ) -> Result<BTreeMap<u64, Claim>> {
        let mut needed_acceptances = Vec::new();
        for &FactPosition { meta, source, .. } in positions {
            if let Some(acc_seq) = meta.acceptance_control_seq() {
                let (ctrl_meta, ctrl_source) =
                    cache.locate_control(reader.connection, session_id, state.index, acc_seq)?;
                if rsi_counters::observe!(
                    Budgets,
                    ctrl_meta.encoded_bytes() > MAXIMUM_SESSION_FACT_BYTES
                ) {
                    return Err(StoreError::Corrupt(
                        "claim acceptance control exceeds byte bound".into(),
                    ));
                }
                if ctrl_source != source {
                    needed_acceptances.push((ctrl_source, acc_seq));
                }
            }
        }

        let mut claims = BTreeMap::new();
        needed_acceptances.sort_unstable_by_key(|&(source, _)| source);
        for group in needed_acceptances.chunk_by(|a, b| a.0 == b.0) {
            let source = group[0].0;
            let (raw, mut controls, _) = self.take(reader, session_id, state, cache, source)?;
            for &(_, seq) in group {
                let text = controls.acceptance(&raw, seq, 0)?;
                claims.insert(seq, decode_claim(text)?);
            }
            if positions
                .binary_search_by_key(&source, |p| p.source)
                .is_ok()
            {
                self.cached.insert(source, (raw, controls));
            }
        }
        Ok(claims)
    }

    fn take<'i>(
        &mut self,
        reader: &mut FactReader<'_>,
        session_id: &SessionId,
        state: LogView<'i>,
        cache: &'i mut PagedIndexCache,
        source: SegmentSource,
    ) -> Result<(Vec<u8>, FrameControls, Option<FrameIndex<'i>>)> {
        if let Some((raw, controls)) = self.cached.remove(&source) {
            return Ok((raw, controls, None));
        }
        let (raw, index) =
            read_decompressed_segment(reader, session_id, state, cache, source, &mut self.file)?;
        let mut controls = FrameControls::default();
        if source == SegmentSource::Tail
            && let Some(scan) = &mut reader.scan
        {
            controls.lines = std::mem::take(&mut scan.tail_controls);
        }
        Ok((raw.into_owned(), controls, Some(index)))
    }
}

/// Materializes an ordered slice of pre-admitted Fact sequences, decompressing each touched
/// segment at most once across paged and hot `SessionIndex` slices.
pub(super) fn read_facts_admitted(
    reader: &mut FactReader<'_>,
    session_id: &SessionId,
    state: LogView<'_>,
    cache: &mut PagedIndexCache,
    seqs: impl IntoIterator<Item = u64>,
) -> Result<Vec<SessionFact>> {
    let seqs = seqs.into_iter();
    let mut positions = Vec::with_capacity(seqs.size_hint().0);
    for seq in seqs {
        let (meta, source) = cache.locate_fact(reader.connection, session_id, state.index, seq)?;
        positions.push(FactPosition { seq, meta, source });
    }
    read_fact_positions(
        reader,
        session_id,
        state,
        cache,
        &positions,
        FactReadMode::All,
    )
}

pub(super) fn read_fact_positions(
    reader: &mut FactReader<'_>,
    session_id: &SessionId,
    state: LogView<'_>,
    cache: &mut PagedIndexCache,
    positions: &[FactPosition],
    mode: FactReadMode,
) -> Result<Vec<SessionFact>> {
    let connection = reader.connection;
    let mut frames = FactFrames::default();
    if positions.is_empty() {
        return Ok(Vec::new());
    }
    let tail = &state.index.tail;
    let mut claims = if tail.first_fact_seq == 1 && tail.first_control_seq == 1 {
        BTreeMap::new()
    } else {
        frames.cross_frame_claims(reader, session_id, state, cache, positions)?
    };

    let mut out = Vec::with_capacity(match mode {
        FactReadMode::All => positions.len(),
        FactReadMode::ConversationOnly | FactReadMode::Review => positions.len() / 2,
        FactReadMode::HistoryReferenceOnly | FactReadMode::Outline => {
            (positions.len() / 2).min(2 * state.index.turns.len())
        }
    });
    for group in positions.chunk_by(|a, b| a.source == b.source) {
        let (raw, mut controls, index) =
            frames.take(reader, session_id, state, cache, group[0].source)?;
        let mut wanted = group.iter().peekable();
        // Cross-frame acceptance reads have already captured their controls.
        let (skip, last) = match index {
            Some(index) => index.fact_span(group)?,
            None => (0, 0),
        };
        let selection = Selection::FactsWithControlsThrough(last);
        for entry in frame_records_after(&raw, skip, selection)? {
            let (end, record) = entry?;
            if record.fact_watermark.is_some() {
                controls.record_inline(end, record)?;
                continue;
            }
            let Some(position) = wanted.next_if(|p| p.seq == record.seq) else {
                continue;
            };
            let meta = position.meta;
            let claim = if let Some(seq) = meta.acceptance_control_seq() {
                let claim = if let Some(claim) = claims.remove(&seq) {
                    claim
                } else if group[0].source == SegmentSource::Tail {
                    // The admitted tail bounds every control and its indexed length.
                    const { assert!(SESSION_LOG_SEAL_BYTES <= MAXIMUM_SESSION_FACT_BYTES) };
                    if seq < tail.first_control_seq || seq > state.control_seq {
                        return Err(StoreError::Corrupt("missing canonical control".into()));
                    }
                    decode_claim(controls.body(&raw, seq, end, Some(last))?)?
                } else {
                    decode_claim(controls.acceptance(&raw, seq, end)?)?
                };
                Some((seq, claim))
            } else {
                None
            };
            if claim.is_some() || mode.includes(record.body) {
                out.push(decode_logical_fact(
                    connection,
                    session_id,
                    state.index,
                    cache,
                    meta,
                    record,
                    claim,
                )?);
            } else {
                record.check_direct_length(meta.logical_bytes())?;
            }
            if wanted.len() == 0 {
                break;
            }
        }
        if wanted.next().is_some() {
            return Err(StoreError::Corrupt(
                "indexed Fact missing from segment frame".into(),
            ));
        }
        if group[0].source == SegmentSource::Tail
            && let Some(scan) = &mut reader.scan
        {
            scan.raw_tail = raw;
            controls.lines.clear();
            scan.tail_controls = controls.lines;
        }
    }
    Ok(out)
}

#[cfg(test)]
pub(super) fn read_fact_at(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    seq: u64,
) -> Result<SessionFact> {
    let state = load_any_session_log_state(connection, session_id)?;
    let mut cache = PagedIndexCache::default();
    let mut facts = read_facts_admitted(
        &mut FactReader::new(root, connection),
        session_id,
        state.view(),
        &mut cache,
        [seq],
    )?;
    facts
        .pop()
        .ok_or_else(|| StoreError::Corrupt("absent canonical Fact".into()))
}

fn decode_admitted_control(
    record: FrameRecord<'_>,
    meta: ControlEntryMeta,
) -> Result<AgentControlRecord> {
    let decoded = decode_control(record, meta)?;
    #[cfg(test)]
    {
        ADMITTED_CONTROL_DECODES.set(ADMITTED_CONTROL_DECODES.get() + 1);
        ADMITTED_OBSERVER.with(|scope| {
            if let Some(counter) = &*scope.borrow() {
                counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        });
    }
    Ok(decoded)
}

pub(super) struct ControlPosition {
    pub(super) seq: u64,
    pub(super) meta: ControlEntryMeta,
    source: SegmentSource,
}

struct ControlFrame {
    source: SegmentSource,
    owned: Option<Vec<u8>>,
    start: FrameStart,
    offsets: Vec<usize>,
}

/// One Session and one snapshot. Appending control indexes does not change
/// the published frames until the writer finishes staging the suffix.
pub(super) struct ControlReader<'a> {
    root: &'a Path,
    pub(super) connection: &'a Connection,
    pub(super) session_id: &'a SessionId,
    pub(super) pages: PagedIndexCache,
    file: Option<(File, u64)>,
    frame: Option<ControlFrame>,
    #[cfg(test)]
    pub(super) loads: usize,
}

impl<'a> ControlReader<'a> {
    pub(super) fn new(
        root: &'a Path,
        connection: &'a Connection,
        session_id: &'a SessionId,
    ) -> Self {
        Self {
            root,
            connection,
            session_id,
            pages: PagedIndexCache::default(),
            file: None,
            frame: None,
            #[cfg(test)]
            loads: 0,
        }
    }

    pub(super) fn read(
        &mut self,
        state: LogView<'_>,
        seq: u64,
        maximum: usize,
    ) -> Result<AgentControlRecord> {
        let position = self.locate(state, seq, maximum)?;
        self.read_at(state, &position)
    }

    pub(super) fn locate(
        &mut self,
        state: LogView<'_>,
        seq: u64,
        maximum: usize,
    ) -> Result<ControlPosition> {
        let (meta, source) =
            self.pages
                .locate_control(self.connection, self.session_id, state.index, seq)?;
        if meta.encoded_bytes() == 0 || meta.encoded_bytes() > maximum {
            return Err(StoreError::Corrupt(format!(
                "Agent control exceeds {maximum} encoded bytes"
            )));
        }
        Ok(ControlPosition { seq, meta, source })
    }

    fn load_frame<'s: 'i, 'i>(
        &'i mut self,
        state: LogView<'s>,
        source: SegmentSource,
    ) -> Result<(Cow<'s, [u8]>, FrameIndex<'i>)> {
        let raw = read_decompressed_segment(
            &mut FactReader::new(self.root, self.connection),
            self.session_id,
            state,
            &mut self.pages,
            source,
            &mut self.file,
        )?;
        #[cfg(test)]
        {
            self.loads += 1;
        }
        Ok(raw)
    }

    /// The page is already ordered. Scan each frame directly, without
    /// building the random-access offsets used by point reads.
    pub(super) fn read_page(
        &mut self,
        state: LogView<'_>,
        admitted: &[ControlPosition],
    ) -> Result<(Vec<AgentControlRecord>, Vec<u64>)> {
        let mut records = Vec::with_capacity(admitted.len());
        let mut fact_cursors = Vec::with_capacity(admitted.len());
        for group in admitted.chunk_by(|a, b| a.source == b.source) {
            let (raw, index) = self.load_frame(state, group[0].source)?;
            let mut selected = group.iter().peekable();
            let first = &group[0];
            let skip = index
                .start
                .before_control(first.seq, first.meta.fact_seq())?;
            for entry in frame_records_after(&raw, skip, Selection::Controls)? {
                let (_, record) = entry?;
                if let Some(anchor) = record.fact_watermark
                    && let Some(position) = selected.next_if(|p| p.seq == record.seq)
                {
                    records.push(decode_admitted_control(record, position.meta)?);
                    fact_cursors.push(anchor);
                    if selected.len() == 0 {
                        break;
                    }
                }
            }
            if selected.next().is_some() {
                return Err(StoreError::Corrupt("missing control in frame".into()));
            }
        }
        Ok((records, fact_cursors))
    }

    pub(super) fn read_at(
        &mut self,
        state: LogView<'_>,
        position: &ControlPosition,
    ) -> Result<AgentControlRecord> {
        let &ControlPosition { seq, meta, source } = position;
        let repeat = self
            .frame
            .as_ref()
            .is_some_and(|frame| frame.source == source);
        if !repeat {
            self.frame = None;
            let (raw, index) = self.load_frame(state, source)?;
            self.frame = Some(ControlFrame {
                source,
                owned: match raw {
                    Cow::Owned(bytes) => Some(bytes),
                    Cow::Borrowed(_) => None,
                },
                start: index.start,
                offsets: Vec::new(),
            });
        }
        let frame = self.frame.as_mut().expect("frame loaded");
        let raw = match (&frame.owned, state.tail) {
            (Some(bytes), _) => bytes.as_slice(),
            (None, Some(TailView::Active(tail))) => tail,
            _ => unreachable!("only the active tail can supply borrowed controls"),
        };
        let skip = frame.start.before_control(seq, meta.fact_seq())?;
        let record = records::record_at(raw, skip, repeat.then_some(&mut frame.offsets))?;
        if record.seq != seq {
            return Err(StoreError::Corrupt(
                "control sequence differs from frame".into(),
            ));
        }
        decode_admitted_control(record, meta)
    }
}

/// Replays controls from the merged index, decompressing each contributing segment once.
pub(super) fn stream_merged_controls(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    mut visit: impl FnMut(AgentControlRecord, u64) -> Result<()>,
) -> Result<()> {
    let mut log_file: Option<(File, u64)> = None;
    let mut cache = PagedIndexCache::default();

    let tail = &state.index.tail;
    let segments = state
        .index
        .segments
        .iter()
        .enumerate()
        .map(|(idx, seg)| {
            (
                SegmentSource::Sealed(idx),
                seg.first_control_seq,
                &seg.controls,
            )
        })
        .chain(std::iter::once((
            SegmentSource::Tail,
            tail.first_control_seq,
            &tail.controls,
        )));
    for (source, first_seq, metas) in segments {
        if metas.is_empty() {
            continue;
        }
        let (raw, _) = read_decompressed_segment(
            &mut FactReader::new(root, connection),
            session_id,
            state.view(),
            &mut cache,
            source,
            &mut log_file,
        )?;
        decode_streamed_control_frame(&raw, first_seq, metas, &mut visit)?;
    }
    Ok(())
}

fn decode_streamed_control_frame(
    raw: &[u8],
    first_seq: u64,
    metas: &[ControlEntryMeta],
    visit: &mut impl FnMut(AgentControlRecord, u64) -> Result<()>,
) -> Result<()> {
    let mut cursor = 0_usize;
    for entry in frame_records(raw)? {
        let (_, record) = entry?;
        if let Some(fact_seq) = record.fact_watermark {
            let meta = *metas.get(cursor).ok_or_else(|| {
                StoreError::Corrupt("extra control record in segment frame".into())
            })?;
            if record.seq != first_seq + cursor as u64 {
                return Err(StoreError::Corrupt(
                    "control stream coordinates disagree with segment metadata".into(),
                ));
            }
            cursor += 1;
            let parsed = decode_control(record, meta)?;
            visit(parsed, fact_seq)?;
        }
    }
    if cursor != metas.len() {
        return Err(StoreError::Corrupt(
            "missing control record in segment frame".into(),
        ));
    }
    Ok(())
}

#[derive(Default)]
struct ControlSegmentLru {
    entries: VecDeque<(SegmentSource, Vec<u8>, FrameControls)>,
    total_bytes: usize,
}

impl ControlSegmentLru {
    #[allow(clippy::too_many_arguments)]
    fn acceptance(
        &mut self,
        root: &Path,
        connection: &Connection,
        session_id: &SessionId,
        state: &SessionLogState,
        cache: &mut PagedIndexCache,
        source: SegmentSource,
        seq: u64,
        log_file: &mut Option<(File, u64)>,
    ) -> Result<&[u8]> {
        if let Some(pos) = self.entries.iter().position(|(src, ..)| *src == source) {
            let item = self.entries.remove(pos).expect("present entry");
            self.entries.push_back(item);
        } else {
            let (raw, _) = read_decompressed_segment(
                &mut FactReader::new(root, connection),
                session_id,
                state.view(),
                cache,
                source,
                log_file,
            )?;
            let controls = FrameControls::scan(&raw)?;
            let len = raw.len() + controls.allocated_bytes();
            while !self.entries.is_empty()
                && (self.entries.len() >= STREAM_FACTS_CONTROL_LRU_SEGMENTS
                    || self.total_bytes + len > STREAM_FACTS_CONTROL_LRU_BYTES)
            {
                if let Some((_, evicted, offsets)) = self.entries.pop_front() {
                    self.total_bytes -= evicted.len() + offsets.allocated_bytes();
                }
            }
            self.total_bytes += len;
            self.entries.push_back((source, raw.into_owned(), controls));
        }
        let (_, raw, controls) = self.entries.back_mut().expect("frame loaded");
        controls.acceptance(raw, seq, 0)
    }
}

/// Replays logical Facts from the merged index in sequence order, resolving
/// referenced mailbox claims on demand via same-frame borrowing or a bounded `<= 4` segment /
/// `<= 4 MiB` control-segment LRU.
pub(super) fn stream_merged_facts(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    mut visit: impl FnMut(SessionFact, Option<usize>) -> Result<()>,
) -> Result<()> {
    let mut log_file: Option<(File, u64)> = None;
    let mut cache = PagedIndexCache::default();
    let mut ctrl_lru = ControlSegmentLru::default();

    let tail = &state.index.tail;
    let segments = state
        .index
        .segments
        .iter()
        .enumerate()
        .map(|(idx, seg)| (SegmentSource::Sealed(idx), seg.first_fact_seq, &seg.facts))
        .chain(std::iter::once((
            SegmentSource::Tail,
            tail.first_fact_seq,
            &tail.facts,
        )));
    for (source, first_seq, metas) in segments {
        if metas.is_empty() {
            continue;
        }
        let (raw, _) = read_decompressed_segment(
            &mut FactReader::new(root, connection),
            session_id,
            state.view(),
            &mut cache,
            source,
            &mut log_file,
        )?;
        decode_streamed_fact_frame(
            root,
            connection,
            session_id,
            state,
            &mut cache,
            &mut ctrl_lru,
            &mut log_file,
            source,
            &raw,
            first_seq,
            metas,
            &mut visit,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn decode_streamed_fact_frame(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    cache: &mut PagedIndexCache,
    ctrl_lru: &mut ControlSegmentLru,
    log_file: &mut Option<(File, u64)>,
    source: SegmentSource,
    raw: &[u8],
    first_seq: u64,
    metas: &[FactEntryMeta],
    visit: &mut impl FnMut(SessionFact, Option<usize>) -> Result<()>,
) -> Result<()> {
    let mut controls = FrameControls::default();
    let mut cursor = 0_usize;
    for entry in frame_records(raw)? {
        let (end, record) = entry?;
        if record.fact_watermark.is_some() {
            controls.record_inline(end, record)?;
        } else {
            let seq = record.seq;
            let meta = *metas
                .get(cursor)
                .ok_or_else(|| StoreError::Corrupt("extra Fact record in segment frame".into()))?;
            let expected_seq = first_seq + cursor as u64;
            cursor += 1;
            if seq != expected_seq {
                return Err(StoreError::Corrupt(
                    "indexed Fact sequence differs from its durable row".into(),
                ));
            }
            let claim = if let Some(acc_seq) = meta.acceptance_control_seq() {
                let (ctrl_meta, ctrl_source) =
                    cache.locate_control(connection, session_id, &state.index, acc_seq)?;
                if rsi_counters::observe!(
                    Budgets,
                    ctrl_meta.encoded_bytes() > MAXIMUM_SESSION_FACT_BYTES
                ) {
                    return Err(StoreError::Corrupt(
                        "claim acceptance control exceeds byte bound".into(),
                    ));
                }
                let body = if ctrl_source == source {
                    controls.acceptance(raw, acc_seq, end)?
                } else {
                    ctrl_lru.acceptance(
                        root,
                        connection,
                        session_id,
                        state,
                        cache,
                        ctrl_source,
                        acc_seq,
                        log_file,
                    )?
                };
                Some((acc_seq, decode_claim(body)?))
            } else {
                None
            };
            let fact = decode_logical_fact(
                connection,
                session_id,
                &state.index,
                cache,
                meta,
                record,
                claim,
            )?;
            visit(fact, meta.turn_ord())?;
        }
    }
    if cursor != metas.len() {
        return Err(StoreError::Corrupt(
            "missing Fact record in segment frame".into(),
        ));
    }
    Ok(())
}

/// Verifies `<sha256>.log.zst` Frame 0 header, segment bounds, and exact byte watermark during
/// read-only offline/cold audit (`all_segments` includes any merged `session_index_pages`).
pub(super) fn verify_session_log_file(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    log_bytes: u64,
    all_segments: &[LogSegmentMeta],
) -> Result<()> {
    let path = session_log_path(root, session_id);
    if log_bytes == 0 {
        if !all_segments.is_empty() {
            return Err(StoreError::Corrupt(
                "session has sealed segments with zero log_bytes watermark".into(),
            ));
        }
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Ok(_) => {
                return Err(StoreError::Corrupt(
                    "unexpected session .log.zst file when log_bytes is zero".into(),
                ));
            }
            Err(error) => return Err(io_error(error)),
        }
    }
    let first_seg = all_segments
        .first()
        .ok_or_else(|| StoreError::Corrupt("positive log_bytes has no sealed segments".into()))?;
    let expected_raw = read_header_frame(connection, session_id)?;
    let frame0_len = usize::try_from(first_seg.byte_offset)
        .ok()
        .filter(|&len| len > 0 && len <= max_zstd_frame_bytes(expected_raw.len()))
        .ok_or_else(|| StoreError::Corrupt("Frame 0 byte offset out of bounds".into()))?;

    let mut expected_offset = first_seg.byte_offset;
    for seg in all_segments {
        validate_segment_meta(seg)?;
        if seg.byte_offset != expected_offset {
            return Err(StoreError::Corrupt(
                "noncontiguous segment byte offsets in session_index".into(),
            ));
        }
        expected_offset = expected_offset
            .checked_add(u64::from(seg.byte_len))
            .ok_or_else(|| StoreError::Corrupt("segment byte offset overflow".into()))?;
    }
    if expected_offset != log_bytes {
        return Err(StoreError::Corrupt(
            "final segment end offset differs from log_bytes".into(),
        ));
    }

    let (mut file, metadata) = cas::open_cas_file(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            StoreError::Corrupt("missing session .log.zst file".into())
        } else if error.kind() == std::io::ErrorKind::InvalidData {
            StoreError::Corrupt(error.to_string())
        } else {
            io_error(error)
        }
    })?;
    if metadata.len() != log_bytes {
        return Err(StoreError::Corrupt(
            "session .log.zst length differs from committed log_bytes watermark".into(),
        ));
    }
    let mut frame0 = vec![0_u8; frame0_len];
    file.read_exact(&mut frame0).map_err(io_error)?;
    let decoded_raw = decompress_frame(&frame0, expected_raw.len())?;
    if decoded_raw != expected_raw {
        return Err(StoreError::Corrupt(
            "session .log.zst Frame 0 differs from catalog SessionHeader".into(),
        ));
    }
    Ok(())
}

/// Writes `<sha256>.<generation>.ckpt.zst` as a single checksummed Zstandard frame (or raw when
/// incompressible), syncing both the file and its shard directory before catalog publication.
pub(super) fn write_checkpoint_file(
    root: &Path,
    session_id: &SessionId,
    generation: u64,
    raw: &[u8],
) -> Result<(u32, Option<u32>)> {
    let (shard_dir, shard_path, digest) =
        ensure_shard_directory(root, &ensure_sessions_directory(root)?, session_id)?;
    let name = format!("{digest}.{generation}.ckpt.zst");
    let compressed = compress_frame(raw)?;
    let (body, uncompressed_len) = if compressed.len() < raw.len() {
        (
            compressed.as_slice(),
            Some(u32::try_from(raw.len()).expect("bounded checkpoint")),
        )
    } else {
        (raw, None)
    };
    let encoded_len = u32::try_from(body.len()).expect("bounded checkpoint");
    let mut file = open_writable_private_file(&shard_dir, &shard_path, &name, true)?;
    file.set_len(0).map_err(io_error)?;
    file.seek(SeekFrom::Start(0)).map_err(io_error)?;
    file.write_all(body).map_err(io_error)?;
    file.sync_all().map_err(io_error)?;
    shard_dir.sync_all().map_err(io_error)?;
    Ok((encoded_len, uncompressed_len))
}

/// Reads and verifies `<sha256>.<generation>.ckpt.zst` under an already-admitted `ByteReservation`.
pub(super) fn read_checkpoint_file(
    root: &Path,
    session_id: &SessionId,
    checkpoint: &super::catalog_records::CatalogCheckpointMeta,
    reservation: rsi_api_protocol::ByteReservation,
) -> Result<rsi_api_protocol::RetainedBytes> {
    let path = session_checkpoint_path(root, session_id, checkpoint.generation);
    let (mut file, metadata) = cas::open_cas_file(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            StoreError::Corrupt("missing session checkpoint file".into())
        } else if error.kind() == std::io::ErrorKind::InvalidData {
            StoreError::Corrupt(error.to_string())
        } else {
            io_error(error)
        }
    })?;
    if metadata.len() != u64::from(checkpoint.enc) {
        return Err(StoreError::Corrupt(
            "checkpoint file size differs from catalog metadata".into(),
        ));
    }
    let mut bytes = vec![0_u8; checkpoint.enc as usize];
    file.read_exact(&mut bytes).map_err(io_error)?;
    if let Some(raw_len) = checkpoint.raw {
        let decoded = decompress_frame(&bytes, raw_len as usize)?;
        reservation
            .retain_vec(decoded)
            .map_err(StoreError::read_admission)
    } else {
        reservation
            .retain_vec(bytes)
            .map_err(StoreError::read_admission)
    }
}

pub(super) fn remove_checkpoint_file_best_effort(
    root: &Path,
    session_id: &SessionId,
    generation: u64,
) {
    if generation == 0 {
        return;
    }
    let (shard_dir, digest) = session_shard_dir(root, session_id);
    let name = format!("{digest}.{generation}.ckpt.zst");
    if let Ok(directory) = rsi_files_native_fs::open_absolute_directory_no_follow(&shard_dir) {
        let _ = directory.remove_child(Path::new(&name));
        let _ = directory.sync_all();
    }
}

/// Strictly unlinks one retired regular `.log.zst` or `.ckpt.zst` file via a no-follow directory
/// handle and syncs the shard directory (`NotFound` is idempotent `Ok(())`; non-regular entries
/// return an error so the reclamation row stays pending).
pub(super) fn reclaim_session_file(
    root: &Path,
    session_id: &SessionId,
    generation: u64,
) -> Result<()> {
    let (shard_path, digest) = session_shard_dir(root, session_id);
    let file_name = match generation {
        0 => format!("{digest}.log.zst"),
        checkpoint => format!("{digest}.{checkpoint}.ckpt.zst"),
    };
    let shard_dir = match rsi_files_native_fs::open_absolute_directory_no_follow(&shard_path) {
        Ok(dir) => dir,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error(error)),
    };
    let rel = Path::new(&file_name);
    match shard_dir.child_kind(rel) {
        Ok(EntryKind::File) => {
            shard_dir.remove_child(rel).map_err(io_error)?;
            shard_dir.sync_all().map_err(io_error)?;
            Ok(())
        }
        Ok(_) => Err(StoreError::Corrupt(format!(
            "pending file reclamation target `{file_name}` is not a regular file"
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            shard_dir.sync_all().map_err(io_error)?;
            Ok(())
        }
        Err(error) => Err(io_error(error)),
    }
}

pub(super) fn pending_reclamations(
    connection: &Connection,
    operation: Option<&str>,
) -> Result<Vec<(SessionId, u64)>> {
    const MAX_KEY: usize = 3 + rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES + 1 + 16;
    let op_match = operation.unwrap_or("");
    let mut statement = connection
        .prepare_cached(
            "SELECT CASE WHEN octet_length(record_key) <= ?4 THEN record_key END
             FROM store_records
             WHERE record_key >= ?1 AND record_key < ?2 AND payload = ?3
             ORDER BY record_key",
        )
        .map_err(sql_error)?;
    let mut rows = statement
        .query(params![
            super::catalog_records::FR_PREFIX,
            super::catalog_records::FR_END,
            op_match,
            i64::try_from(MAX_KEY).expect("identifier bound fits SQLite INTEGER"),
        ])
        .map_err(sql_error)?;
    let mut pending = Vec::new();
    while let Some(row) = rows.next().map_err(sql_error)? {
        let raw_key = super::text::borrowed_text(row, 0, MAX_KEY).map_err(sql_error)?;
        let (session_str, generation) = super::catalog_records::parse_fr_key(raw_key)?;
        let meta = super::catalog_records::read_session_meta(connection, session_str)?;
        if generation == 0 && (operation.is_none() || meta.is_some())
            || meta
                .and_then(|m| m.ck)
                .is_some_and(|ck| generation >= ck.generation)
        {
            return Err(StoreError::Corrupt("pending file is not retired".into()));
        }
        let session =
            SessionId::new(session_str).map_err(|error| StoreError::Corrupt(error.to_string()))?;
        pending.push((session, generation));
    }
    Ok(pending)
}

/// The exclusive writer lease prevents another owner from queuing work between selection and deletion.
pub(super) fn drain_null_operation_reclamations(
    connection: &Connection,
    root: &Path,
) -> Result<usize> {
    let pending = pending_reclamations(connection, None)?;
    if pending.is_empty() {
        return Ok(0);
    }
    for (session, generation) in pending {
        reclaim_session_file(root, &session, generation)?;
    }
    connection
        .execute(
            "DELETE FROM store_records WHERE record_key >= ?1 AND record_key < ?2 AND payload = ''",
            params![
                super::catalog_records::FR_PREFIX,
                super::catalog_records::FR_END,
            ],
        )
        .map_err(sql_error)
}

#[cfg(test)]
mod frame_tests {
    #[test]
    fn first_fact_kind_is_required_for_both_history_and_live_indexes() {
        for raw in [
            r#"{}"#,
            r#"{"o":"1"}"#,
            r#"{"o":"0","base_fact_seq":1}"#,
            r#"{"o":"unknown"}"#,
        ] {
            let mut frame = vec![];
            append_index_frame(&mut frame, &[], raw.as_bytes()).unwrap();
            assert!(matches!(
                read_session_index(&frame, IndexAccess::Read),
                Err(StoreError::Corrupt(_))
            ));
            assert!(matches!(
                read_session_index(&frame, IndexAccess::Scan(&mut HistoryScan::default())),
                Err(StoreError::Corrupt(_))
            ));
        }
    }

    use super::*;

    #[test]
    fn selected_settlements_preserve_fact_and_attempt_admission() {
        let json = concat!(
            r#"{"type":"model_attempt_settled","turn_id":"turn","effect_id":"effect","#,
            r#""attempt":{"v":2,"retain_context":true,"records":["#,
            r#"{"k":"event","t":1,"e":{"type":"content_started","index":0,"content":{"type":"text"}}},"#,
            r#"{"i":0,"t0":2,"dt":[1],"s":["α","β"],"k":"text"},"#,
            r#"{"k":"event","t":3,"e":{"type":"content_finished","index":0}},"#,
            r#"{"k":"event","t":4,"e":{"type":"finished","reason":"stop","replay":null}}]},"#,
            r#""purpose":"conversation"}"#
        );
        let expected: SessionFactBody = serde_json::from_str(json).unwrap();
        let writer = serde_json::to_vec(&expected).unwrap();
        assert_eq!(decode_direct_fact(&writer).unwrap(), expected);
        assert_eq!(decode_direct_fact(json.as_bytes()).unwrap(), expected);
        let reordered = json.replace(
            r#""type":"model_attempt_settled","turn_id":"turn""#,
            r#""turn_id":"turn","type":"model_attempt_settled""#,
        );
        assert_eq!(decode_direct_fact(reordered.as_bytes()).unwrap(), expected);
        for invalid in [
            json.replace(r#""turn_id""#, r#""other""#),
            json.replace(
                r#""turn_id""#,
                r#""type":"model_attempt_settled","turn_id""#,
            ),
            json.replace(r#""effect_id""#, r#""extra":null,"effect_id""#),
            json.replace("conversation", "unknown"),
            json.replace("[1]", "[]"),
            json.replace("[1]", "[4]"),
            json.replace("content_finished", "unknown"),
            format!("{json}[]"),
        ] {
            assert!(serde_json::from_str::<SessionFactBody>(&invalid).is_err());
            assert!(
                matches!(
                    decode_direct_fact(invalid.as_bytes()),
                    Err(StoreError::Corrupt(_))
                ),
                "{invalid}"
            );
        }
    }

    #[test]
    fn claim_projection_requires_an_acceptance_object_and_checks_skipped_json() {
        use rsi_agent_session_protocol::{
            AgentControlRecordBody, AgentMessageSource, MessageDelivery, MessageId, MessageOptions,
        };
        let message = AgentMessage {
            message_id: MessageId::new("msg").unwrap(),
            source: AgentMessageSource::Human { attribution: None },
            content: vec![AgentMessageContent::Text {
                text: "hello".into(),
            }],
            options: MessageOptions::default(),
        };
        let body = AgentControlRecordBody::MessageAccepted {
            message: message.clone(),
            delivery: MessageDelivery::NextTurn,
            bound_turn_id: None,
            root_session_id: SessionId::new("root-id").unwrap(),
            target: MessageTarget::NextTurn,
            wake_required: true,
        };
        let mut canonical = serde_json::to_vec(&body).unwrap();
        assert_eq!(
            decode_claim(&canonical).unwrap(),
            message.clone().into_claimed_parts()
        );

        let start = memchr::memmem::find(&canonical, b"root-id").unwrap();
        canonical[start] = 0xff;
        assert!(decode_claim(&canonical).is_err());
        let mut wrong = serde_json::to_value(body).unwrap();
        wrong["type"] = "message_discarded".into();
        assert!(decode_claim(&serde_json::to_vec(&wrong).unwrap()).is_err());

        let positional = serde_json::to_vec(&("message_accepted", message)).unwrap();
        assert!(serde_json::from_slice::<AgentControlRecordBody>(&positional).is_err());
        assert!(decode_claim(&positional).is_err());
    }

    #[test]
    fn conversation_keeps_authored_step_inputs_and_token_limits() {
        use rsi_agent_session_protocol::StepOutcome;
        let conversation = FactReadMode::ConversationOnly;
        assert!(conversation.includes(br#"{"type":"step_inputs_prepared","decision":{"messages":[{"kind":"added","message":{}}]}}"#));
        assert!(!conversation.includes(br#"{"type":"step_inputs_prepared","decision":{"messages":[{"kind":"claimed","claim":{}}]}}"#));
        let step = |outcome| {
            serde_json::to_vec(&SessionFactBody::StepEnded {
                turn_id: TurnId::new("turn").unwrap(),
                step_id: StepId::new("step").unwrap(),
                outcome,
            })
            .unwrap()
        };
        let limit = step(StepOutcome::MaxTokens);
        assert!(conversation.includes(&limit));
        assert!(!conversation.includes(&step(StepOutcome::Completed)));
        assert!(!FactReadMode::HistoryReferenceOnly.includes(&limit));
    }

    #[test]
    fn review_keeps_all_compaction_boundaries_and_only_transcript_content() {
        for tag in [
            "turn_accepted",
            "imported_exchange",
            "input_message_claimed",
            "model_attempt_settled",
            "context_compaction_installed",
            "plugin_context_compacted",
            "manual_compaction",
        ] {
            assert!(
                FactReadMode::Review.includes(format!(r#"{{"type":"{tag}"}}"#).as_bytes()),
                "{tag}"
            );
        }
        for tag in [
            "model_intent",
            "tool_result",
            "tool_intent",
            "tool_rejected",
            "step_started",
        ] {
            assert!(
                !FactReadMode::Review.includes(format!(r#"{{"type":"{tag}"}}"#).as_bytes()),
                "{tag}"
            );
        }
    }

    #[test]
    fn context_claim_selection_requires_an_exact_source_prefix() {
        let claim = |turn: &str, source: &str| {
            format!(
                r#"{{"type":"input_message_claimed","turn_id":"{turn}","step_id":"s","source":{source},"content":[]}}"#
            )
        };
        let runtime = r#"{"type":"runtime_context"}"#;
        let plugin = r#"{"type":"plugin_context","contribution_id":"example"}"#;
        let human = r#"{"type":"human","message_id":"m","attribution":{"id":"via","source":{"type":"runtime_context"}}}"#;
        let maximum = rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES;
        for mode in [FactReadMode::HistoryReferenceOnly, FactReadMode::Outline] {
            for source in [runtime, plugin] {
                let body = claim(&"t".repeat(maximum), source);
                assert!(!mode.includes(body.as_bytes()));
                assert!(FactReadMode::ConversationOnly.includes(body.as_bytes()));
                assert!(FactReadMode::All.includes(body.as_bytes()));
            }
            for body in [
                claim("t", human),
                claim("t", r#"{"type":"runtime_context_extra"}"#),
                claim("t", r#"{"type":"plugin_context","other":"no"}"#),
                claim(r"t\u0061", plugin),
                claim(&"t".repeat(maximum + 1), runtime),
                claim("t", runtime).replace(r#","step_id":"#, r#", "step_id":"#),
            ] {
                assert!(mode.includes(body.as_bytes()), "{body}");
            }
        }
    }

    #[test]
    fn index_cache_returns_evictions_and_requires_an_exact_match() {
        let mut entries = IndexCache::default();
        let key = |n: usize| format!("head{n:03}tail").into_bytes().into_boxed_slice();
        let page = |n: usize| CachedIndex::Page((n as u64, 0, 0, 0), Arc::default());
        for n in 0..INDEX_CACHE_CAPACITY {
            assert!(entries.insert(key(n), page(n)).is_none());
        }
        assert!(entries.get(key(999).as_ref()).is_none());
        assert!(matches!(
            entries.get(key(0).as_ref()),
            Some(CachedIndex::Page((0, ..), _))
        ));
        let retired = entries.insert(key(999), page(999));
        assert!(matches!(retired, Some(CachedIndex::Page((1, ..), _))));
        let replaced = entries.insert(key(0), CachedIndex::Hot(DecodedIndex::default()));
        assert!(matches!(replaced, Some(CachedIndex::Page((0, ..), _))));
        assert!(matches!(
            entries.remove(key(0).as_ref()),
            Some(CachedIndex::Hot(_))
        ));
        assert!(entries.get(key(0).as_ref()).is_none());
        assert!(entries.get(key(2).as_ref()).is_some());
    }

    #[test]
    fn active_tail_cache_charges_capacity_across_both_buffers() {
        let id = SessionId::new("budget").unwrap();
        let mut raw = Vec::with_capacity(ACTIVE_TAIL_BYTES / 2);
        raw.push(1);
        assert!(
            ActiveTail::retain(
                &id,
                TailBuffers {
                    log: Vec::with_capacity(ACTIVE_TAIL_BYTES / 2),
                    raw,
                    ..TailBuffers::default()
                }
            )
            .is_none()
        );
        assert!(ActiveTail::retain(&id, TailBuffers::default()).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn existing_log_update_cannot_switch_to_a_replacement_shard() {
        let root = tempfile::tempdir().unwrap();
        let shard = root.path().join("shard");
        std::fs::create_dir(&shard).unwrap();
        let retained =
            rsi_files_native_fs::open_absolute_directory_no_follow(&shard.canonicalize().unwrap())
                .unwrap();
        let name = "session.log.zst";
        assert!(write_log_frames_unsynced(&retained, &shard, name, 16, &[]).is_err());
        assert!(!shard.join(name).exists());
        let mut file = open_writable_private_file(&retained, &shard, name, true).unwrap();
        file.write_all(b"original").unwrap();
        drop(file);
        let reopened = open_writable_private_file(&retained, &shard, name, true).unwrap();
        assert_eq!(reopened.metadata().unwrap().len(), 8);
        drop(reopened);

        std::os::unix::fs::symlink(name, shard.join("link")).unwrap();
        for create in [true, false] {
            assert!(matches!(
                open_writable_private_file(&retained, &shard, "link", create),
                Err(StoreError::Invalid(_))
            ));
        }

        std::fs::rename(&shard, root.path().join("old")).unwrap();
        std::fs::create_dir(&shard).unwrap();
        std::fs::write(shard.join(name), b"replacement").unwrap();
        for create in [true, false] {
            assert!(matches!(
                open_writable_private_file(&retained, &shard, name, create),
                Err(StoreError::Corrupt(_))
            ));
        }
    }

    fn encode_tail(raw: &[u8]) -> Result<Vec<u8>> {
        let mut buffers = TailBuffers {
            raw: raw.to_vec(),
            ..TailBuffers::default()
        };
        buffers.encode(0)?;
        Ok(buffers.log)
    }

    #[test]
    fn catalog_frames_match_standalone_encoding_across_the_dictionary_threshold() {
        let threshold = SESSION_LOG_DICT_MIN_RAW_BYTES;
        for (tail, index) in [
            (0, 4),
            (8, threshold),
            (threshold - 1, threshold),
            (threshold, threshold - 1),
        ] {
            let raw = vec![b't'; tail];
            let json = vec![b'i'; index];
            let mut log = if tail == 0 {
                Vec::new()
            } else {
                encode_tail(&raw).unwrap()
            };
            append_log_index(&mut log, &json).unwrap();
            let (frame, hot) = crate::catalog_records::decode_log_blob(&log).unwrap();
            assert_eq!(
                frame,
                (tail != 0)
                    .then(|| compress_frame(&raw).unwrap())
                    .as_deref()
            );
            assert_eq!(hot[..4], u32::try_from(index).unwrap().to_le_bytes());
            assert_eq!(hot[4..], compress_frame(&json).unwrap());
        }
    }

    #[test]
    fn sealing_and_indexing_use_the_same_checksummed_frame() {
        let mut raw = Vec::new();
        for n in 0..512 {
            writeln!(
                raw,
                "turn-{} claimed message {}, control {n}",
                n / 3,
                n % 37
            )
            .unwrap();
        }
        let raw = raw.as_slice();
        let mut sealed = vec![1, 2, 3];
        let written = append_sealed_frame(&mut sealed, raw).unwrap();
        let mut index = Vec::new();
        append_index_frame(&mut index, &[], raw).unwrap();
        let (encoded, length) = index_frame(&index).unwrap();
        assert_eq!(length, raw.len());
        assert_eq!(written as usize, encoded.len());
        assert_eq!(&sealed[3..], encoded);
        assert_eq!(decompress_frame(encoded, length).unwrap(), raw);
        *sealed.last_mut().unwrap() ^= 1;
        assert!(decompress_frame(&sealed[3..], length).is_err());
    }

    #[test]
    fn prepared_log_reads_reuse_independent_column_limits() {
        use crate::catalog_records::{
            MAXIMUM_LOG_BLOB_BYTES as LOG, MAXIMUM_SESSION_META_BYTES as META,
        };
        use rusqlite::types::Type::{Blob, Null, Text};

        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(&format!(
            "CREATE TABLE sessions(session_id TEXT PRIMARY KEY, meta_json TEXT, log_blob BLOB);
             CREATE TABLE store_records(record_key TEXT);
             INSERT INTO sessions VALUES
                ('exact', printf('%*s', {META}, ''), zeroblob({LOG})),
                ('meta', printf('%*s', {META} + 1, ''), X''),
                ('log', 'ok', zeroblob({LOG} + 1));"
        ))
        .unwrap();
        for live in [false, true] {
            let mut statement = prepare_state_query(&db, live).unwrap();
            assert_eq!(statement.parameter_count(), 1);
            for (id, types) in [
                ("exact", [Text, Blob]),
                ("meta", [Null, Blob]),
                ("log", [Text, Null]),
            ] {
                let row = with_state_row(&mut statement, &SessionId::new(id).unwrap(), |row| {
                    Ok([0, 1].map(|i| row.get_ref_unwrap(i).data_type()))
                })
                .unwrap();
                assert_eq!(row, Some(types));
            }
        }
    }

    #[test]
    fn catalog_split_admits_exact_limits_and_rejects_overflow_in_either_component() {
        use crate::catalog_records::{MAXIMUM_LOG_BLOB_BYTES, decode_log_blob};

        let mut log = vec![0; MAXIMUM_LOG_BLOB_BYTES];
        let size = u32::try_from(MAXIMUM_TAIL_FRAME_BLOB_BYTES).unwrap();
        log[..4].copy_from_slice(&size.to_le_bytes());
        let (tail, index) = decode_log_blob(&log).unwrap();
        assert_eq!(tail.unwrap().len(), MAXIMUM_TAIL_FRAME_BLOB_BYTES);
        assert_eq!(index.len(), MAXIMUM_SESSION_INDEX_BLOB_BYTES);
        for length in [size + 1, size - 1, u32::MAX] {
            log[..4].copy_from_slice(&length.to_le_bytes());
            assert!(matches!(decode_log_blob(&log), Err(StoreError::Corrupt(_))));
        }
        log[..4].copy_from_slice(&size.to_le_bytes());
        for truncated in [
            &log[..3],
            &log[..4],
            &log[..4 + MAXIMUM_TAIL_FRAME_BLOB_BYTES - 1],
        ] {
            assert!(matches!(
                decode_log_blob(truncated),
                Err(StoreError::Corrupt(_))
            ));
        }
        assert_eq!(decode_log_blob(&[]).unwrap(), (None, &[][..]));
    }

    #[test]
    fn hot_and_paged_indexes_bound_both_frame_lengths_before_decoding() {
        for (raw, stored) in [
            (0, 1),
            (1, 0),
            (1, max_zstd_frame_bytes(1) + 1),
            (MAXIMUM_SESSION_INDEX_RAW_BYTES + 1, 1),
        ] {
            let mut frame = u32::try_from(raw).unwrap().to_le_bytes().to_vec();
            frame.resize(4 + stored, 0);
            assert!(matches!(index_frame(&frame), Err(StoreError::Corrupt(_))));
        }
    }

    #[test]
    fn each_frame_keeps_its_own_size_limit_inside_a_shared_blob() {
        let mut bytes = vec![0; MAXIMUM_SESSION_INDEX_BLOB_BYTES];
        let mut x = 17_u32;
        for chunk in bytes.chunks_exact_mut(4) {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            chunk.copy_from_slice(&x.to_le_bytes());
        }
        assert!(matches!(
            encode_tail(&bytes[..MAXIMUM_TAIL_FRAME_BLOB_BYTES - 1]),
            Err(StoreError::Invalid(_))
        ));
        let mut log = encode_tail(b"prefix").unwrap();
        assert!(matches!(
            append_log_index(&mut log, &bytes),
            Err(StoreError::Invalid(_))
        ));
        assert!(matches!(
            append_log_index(
                &mut Vec::new(),
                &vec![0; MAXIMUM_SESSION_INDEX_RAW_BYTES + 1]
            ),
            Err(StoreError::Invalid(_))
        ));
    }

    #[test]
    fn a_batch_seals_at_the_tail_limit_or_the_first_isolated_record() {
        let row =
            |len| LogRecord::Claim(FactEntryMeta(1_u32.try_into().unwrap(), 0, 0), vec![0; len]);
        let rows = [row(3), row(5)];
        assert_eq!(
            frame_prefix(SESSION_LOG_SEAL_BYTES - 9, &rows),
            (2, 8, false)
        );
        assert_eq!(
            frame_prefix(SESSION_LOG_SEAL_BYTES - 8, &rows),
            (1, 3, true)
        );
        let large = SESSION_LOG_ISOLATE_RECORD_BYTES;
        assert_eq!(frame_prefix(0, &[row(large - 1)]), (1, large - 1, false));
        assert_eq!(frame_prefix(0, &[row(1), row(large), row(2)]), (1, 1, true));
        assert_eq!(frame_prefix(0, &[row(large)]), (1, large, true));
        assert_eq!(frame_prefix(1, &[row(large)]), (0, 0, true));
    }

    #[test]
    fn open_tail_reuses_full_blocks_across_plain_and_dictionary_suffixes() {
        let mut tail = TailBuffers::default();
        for size in [
            TAIL_BLOCK - 1,
            TAIL_BLOCK,
            TAIL_BLOCK + 1,
            TAIL_BLOCK + SESSION_LOG_DICT_MIN_RAW_BYTES,
            2 * TAIL_BLOCK,
            2 * TAIL_BLOCK + 3,
            SESSION_LOG_SEAL_BYTES - 1,
        ] {
            let existing = tail.raw.len();
            let retained = tail.log[..tail.prefix_end].to_vec();
            tail.raw.resize(size, b'x');
            tail.encode(existing).unwrap();
            if !retained.is_empty() {
                assert!(tail.log[4..].starts_with(&retained[4..]));
            }
            let compressed = &tail.log[4..];
            assert_eq!(decompress_frame(compressed, size).unwrap(), tail.raw);
            let full = size / TAIL_BLOCK;
            let expected = if full == 0 {
                0
            } else {
                4 + full * compress_frame(&tail.raw[..TAIL_BLOCK]).unwrap().len()
            };
            assert_eq!(tail.prefix_end, expected);
            append_log_index(&mut tail.log, b"{}").unwrap();
        }
    }

    #[test]
    fn history_scan_projects_stream_positions_without_polluting_full_reads() {
        let mut frame = Vec::new();
        append_index_frame(
            &mut frame,
            &[],
            br#"{
                "o":"2", "page_count":1, "page_bounds":[[1,2,1,1]],
                "first_turn_ord":1, "base_fact_seq":2, "base_control_seq":1,
                "turns":[
                    {"turn_id":"new","accepted_seq":3,"model_effects":{"pending":1}},
                    {"turn_id":"done","accepted_seq":4,"terminal_seq":5,"model_intents":["prior"]}
                ],
                "tail":{"raw_len":512,"first_fact_seq":3,"facts":[[128,1,1],[128,2,0],[128,2,0]],"first_control_seq":2},
                "domain_versions":{"sample":[{"codec_version":1,"snapshot_bytes":8}]},
                "queue_mutations":{"message":1}
            }"#,
        )
        .unwrap();
        let scan =
            read_session_index(&frame, IndexAccess::Scan(&mut HistoryScan::default())).unwrap();
        assert_eq!((scan.durable_seq, scan.control_seq), (5, 1));
        assert_eq!(scan.index.page_bounds, [(1, 2, 1, 1)]);
        let open = scan.index.turn_by_global_ord(1).unwrap();
        assert_eq!(open.turn_id, "new");
        assert_eq!(open.accepted_seq, 3);
        assert!(open.model_effects.is_empty());
        let done = scan.index.turn_by_global_ord(2).unwrap();
        assert_eq!(done.turn_id, "done");
        assert_eq!(done.accepted_seq, 4);
        assert!(done.model_intents.is_empty());
        assert!(scan.index.domain_versions.is_empty());
        assert!(scan.index.queue_mutations.is_empty());

        let full = decode_session_index(&frame).unwrap();
        assert_eq!(full.domain_versions["sample"][0].snapshot_bytes, 8);
        assert_eq!(full.queue_mutations["message"], 1);
        assert_eq!(full.tail, scan.index.tail);
        assert_eq!(full.turns[0].model_effects["pending"], 1);
        assert_eq!(full.turns[1].terminal_seq, Some(5));
        assert_eq!(&*full.turns[1].model_intents, &["prior"]);
    }

    #[test]
    fn scan_index_uses_only_its_declared_prefix_of_the_previous_tail() {
        let mut scan = HistoryScan {
            raw_tail: vec![b'x'; 16],
            ..Default::default()
        };
        let mut frame = Vec::new();
        append_index_frame(&mut frame, &[], br#"{"o":"0"}"#).unwrap();
        read_session_index(&frame, IndexAccess::Scan(&mut scan)).unwrap();
        assert_eq!(scan.raw_tail, br#"{"o":"0"}xxxxxxx"#);
        frame[..4].copy_from_slice(&1_u32.to_le_bytes());
        assert!(matches!(
            read_session_index(&frame, IndexAccess::Scan(&mut scan)),
            Err(StoreError::Corrupt(_))
        ));
        let mut bigger = Vec::new();
        append_index_frame(&mut bigger, &[], br#"{"o":"2","base_fact_seq":1}"#).unwrap();
        let index = read_session_index(&bigger, IndexAccess::Scan(&mut scan)).unwrap();
        assert_eq!(index.durable_seq, 1);
        assert_eq!(scan.raw_tail.len(), 16);
    }

    #[test]
    fn a_damaged_frame_does_not_poison_the_next_scan_row() {
        let mut scan = ScanDecoders::default();
        for size in [128, SESSION_LOG_DICT_MIN_RAW_BYTES] {
            let raw = vec![b'x'; size];
            let frame = compress_frame(&raw).unwrap();
            let scratch = vec![b'y'; size * 2];
            let original = scratch.as_ptr();
            let decoded = decode_frame_with(&frame, size, 0, Some(&mut scan), scratch).unwrap();
            assert_eq!(original, decoded.as_ptr());
            assert_eq!(decoded, raw);
            let longer = compress_frame(&vec![b'z'; size + 1]).unwrap();
            assert!(matches!(
                decode_frame_with(&longer, size, 0, Some(&mut scan), decoded),
                Err(StoreError::Corrupt(_))
            ));
            let mut damaged = frame.clone();
            *damaged.last_mut().unwrap() ^= 1;
            assert!(matches!(
                decode_frame_with(&damaged, size, 0, Some(&mut scan), Vec::new()),
                Err(StoreError::Corrupt(_))
            ));
            let failed = if size < SESSION_LOG_DICT_MIN_RAW_BYTES {
                &scan.plain
            } else {
                &scan.dictionary
            };
            assert!(failed.is_none());
            assert_eq!(
                decode_frame_with(&frame, size, 0, Some(&mut scan), Vec::new()).unwrap(),
                raw
            );
        }
        assert!(scan.plain.is_some() && scan.dictionary.is_some());
    }

    #[test]
    fn tail_append_uses_committed_length_before_the_batch() {
        for size in [
            128,
            SESSION_LOG_DICT_MIN_RAW_BYTES - 1,
            SESSION_LOG_DICT_MIN_RAW_BYTES,
            32768,
        ] {
            let raw = vec![b'x'; size];
            let frame = compress_frame(&raw).unwrap();
            let mut decoded = decode_frame(&frame, size, 512).unwrap();
            assert_eq!(decoded, raw);
            let start = decoded.as_ptr();
            decoded.extend_from_slice(&[b'y'; 512]);
            assert_eq!(decoded.as_ptr(), start);
            let sealed = compress_frame(&decoded).unwrap();
            assert_eq!(decompress_frame(&sealed, decoded.len()).unwrap(), decoded);
            assert!(matches!(
                decode_frame(&frame, size - 1, 512),
                Err(StoreError::Corrupt(_))
            ));
            assert!(matches!(
                decode_frame(&frame, size + 1, 512),
                Err(StoreError::Corrupt(_))
            ));
            let mut broken = frame;
            *broken.last_mut().unwrap() ^= 1;
            assert!(matches!(
                decode_frame(&broken, size, 512),
                Err(StoreError::Corrupt(_))
            ));
        }
    }

    fn controls(records: &[(u64, &str)]) -> Vec<u8> {
        let mut raw = Vec::new();
        for &(seq, json) in records {
            writeln!(raw, r#"{{"k":"c","s":{seq},"fs":1,"ms":1,"d":{json}}}"#).unwrap();
        }
        raw
    }

    #[test]
    fn sealing_rejects_a_different_record_order_count_or_isolated_line() {
        let mut meta = TailMeta {
            first_fact_seq: 2,
            first_control_seq: 31,
            controls: vec![ControlEntryMeta(1, 4); 2],
            ..Default::default()
        };
        let raw = controls(&[(31, "null"), (32, "true")]);
        check_tail_records(&raw, &meta).unwrap();
        for invalid in [
            controls(&[(32, "true"), (31, "null")]),
            controls(&[(31, "null")]),
            controls(&[(31, "null"), (32, "true"), (33, "null")]),
            controls(&[
                (31, &"1".repeat(SESSION_LOG_ISOLATE_RECORD_BYTES)),
                (32, "true"),
            ]),
        ] {
            assert!(matches!(
                check_tail_records(&invalid, &meta),
                Err(StoreError::Corrupt(_))
            ));
        }
        meta.facts
            .push(FactEntryMeta(4_u32.try_into().unwrap(), 0, 0));
        assert!(matches!(
            check_tail_records(&raw, &meta),
            Err(StoreError::Corrupt(_))
        ));
    }

    #[test]
    fn resolves_out_of_order_claims_against_the_same_frame() {
        let raw = controls(&[(31, r#"{"first":1}"#), (32, r#"{"second":2}"#)]);
        let mut frame = FrameControls::default();
        assert_eq!(frame.acceptance(&raw, 32, 0).unwrap(), br#"{"second":2}"#);
        assert_eq!(frame.acceptance(&raw, 31, 0).unwrap(), br#"{"first":1}"#);
        assert!(frame.acceptance(&raw, 30, 0).is_err());
        assert!(frame.acceptance(&raw, u64::MAX, 0).is_err());
        // A later control must not disturb the inline prefix already captured.
        let mut inline = FrameControls::default();
        for entry in frame_records(&raw).unwrap() {
            let (end, record) = entry.unwrap();
            if record.seq == 31 {
                inline.record_inline(end, record).unwrap();
                assert!(!inline.complete);
                assert_eq!(inline.acceptance(&raw, 31, end).unwrap(), br#"{"first":1}"#);
                assert!(!inline.complete);
                assert_eq!(
                    inline.acceptance(&raw, 32, end).unwrap(),
                    br#"{"second":2}"#
                );
                assert!(inline.complete);
                assert_eq!(inline.acceptance(&raw, 31, end).unwrap(), br#"{"first":1}"#);
            }
        }
        for invalid in [32, 34] {
            let raw = controls(&[(32, "{}"), (invalid, "{}")]);
            assert!(matches!(
                FrameControls::scan(&raw),
                Err(StoreError::Corrupt(_))
            ));
        }
    }

    #[test]
    fn referenced_claim_coordinates_use_the_frame_decimal_grammar() {
        let raw = |seq: &str| {
            format!(
                r#"{{"type":"input_message_claimed","turn_id":"t:1","step_id":"s-2","accepted_control_seq":{seq}}}"#
            )
        };
        let valid = raw(&u64::MAX.to_string());
        let (_, _, sequence) = parse_fast_referenced_claim(valid.as_bytes()).unwrap();
        assert_eq!(sequence, u64::MAX);
        for seq in ["", "00", "012", "-1", "1.0", "18446744073709551616"] {
            assert!(
                parse_fast_referenced_claim(raw(seq).as_bytes()).is_none(),
                "{seq}"
            );
        }
        let escaped = valid.replace("t:1", r"t\u003a1");
        assert!(parse_fast_referenced_claim(escaped.as_bytes()).is_none());
        let ReferencedFact::InputMessageClaimed { turn_id, .. }: ReferencedFact =
            decode_body(escaped.as_bytes()).unwrap();
        assert_eq!(turn_id.as_str(), "t:1");
    }

    #[test]
    fn nonzero_controls_must_fit_the_admitted_frame() {
        for limit in [SESSION_LOG_SEAL_BYTES, MAXIMUM_SEGMENT_RAW_BYTES] {
            let raw = u32::try_from(limit).unwrap();
            let available =
                raw - u32::try_from(control_line_overhead(0) + control_line_overhead(10)).unwrap();
            let check = |raw_len, first, second| {
                let controls = vec![ControlEntryMeta(0, first), ControlEntryMeta(10, second)];
                if limit == SESSION_LOG_SEAL_BYTES {
                    validate_tail_meta(&TailMeta {
                        raw_len,
                        controls,
                        ..Default::default()
                    })
                } else {
                    validate_segment_meta(&LogSegmentMeta {
                        byte_offset: 1,
                        byte_len: 1,
                        raw_len,
                        first_fact_seq: 1,
                        facts: Vec::new(),
                        first_control_seq: 1,
                        controls,
                    })
                }
            };
            let first = available / 2;
            let second = available - first;
            check(raw, first, second).unwrap();
            assert!(check(raw, 0, available).is_err());
            assert!(check(raw, first, second - 1).is_err());
            assert!(check(raw, first, second + 1).is_err());
            assert!(check(raw + 1, first, second + 1).is_err());
            assert!(check(raw, u32::MAX, 1).is_err());
        }
    }

    #[test]
    fn fact_tuple_admits_only_bounded_nonzero_logical_lengths() {
        for length in [1, MAXIMUM_SESSION_FACT_BYTES] {
            let raw = format!("[{length},3,17]");
            let meta = serde_json::from_str::<FactEntryMeta>(&raw).unwrap();
            assert_eq!(meta.logical_bytes(), length);
            assert_eq!(meta.turn_ord(), Some(3));
            assert_eq!(meta.acceptance_control_seq(), Some(17));
            assert_eq!(serde_json::to_string(&meta).unwrap(), raw);
        }
        for length in [0, MAXIMUM_SESSION_FACT_BYTES + 1] {
            let raw = format!("[{length},3,17]");
            assert!(serde_json::from_str::<FactEntryMeta>(&raw).is_err());
        }
    }

    #[test]
    fn reclamation_skips_busy_pools_and_releases_idle_capacity() {
        let cache = FrameCache::new();
        release_if_idle(&cache, Vec::new);
        assert!(cache.get().is_none());
        let pool = cache.get_or_init(|| rsi_counters::Mutex::new(vec![1_u8, 2, 3]));
        let busy = pool.lock().unwrap();
        release_if_idle(&cache, Vec::new);
        assert_eq!(*busy, [1, 2, 3]);
        drop(busy);
        release_if_idle(&cache, Vec::new);
        assert_eq!(pool.lock().unwrap().capacity(), 0);
    }

    #[test]
    fn codecs_skip_busy_slots_and_discard_failed_or_overflow_instances() {
        let slots = [FrameCache::new(), FrameCache::new()];
        let first = slots[0].get_or_init(|| rsi_counters::Mutex::new(Some(1_u8)));
        let active = first.lock().unwrap();
        with_codec(
            &slots,
            || Ok(2),
            |second| {
                assert_eq!(*second, 2);
                for slot in &slots {
                    release_if_idle(slot, || None);
                }
                with_codec(
                    &slots,
                    || Ok(3),
                    |temporary| {
                        assert_eq!(*temporary, 3);
                        Ok(())
                    },
                )
            },
        )
        .unwrap();
        let second = slots[1].get().unwrap();
        assert_eq!(*active, Some(1));
        assert_eq!(*second.lock().unwrap(), Some(2));
        let failure = with_codec(
            &slots,
            || panic!("second slot must be reused"),
            |_| Err(StoreError::Corrupt("bad frame".into())),
        );
        assert!(failure.is_err());
        assert!(second.lock().unwrap().is_none());
        with_codec(&slots, || Ok(4), |_| Ok(())).unwrap();
        assert_eq!(*second.lock().unwrap(), Some(4));
        drop(active);
        release_if_idle(&slots[0], || None);
        assert!(first.lock().unwrap().is_none());
    }

    #[test]
    fn trim_idle_caches_preserves_round_trip() {
        for size in [1024, 8192] {
            let payload = vec![42; size];
            let compressed = compress_frame(&payload).unwrap();
            assert_eq!(decompress_frame(&compressed, size).unwrap(), payload);
            trim_idle_caches();
            assert_eq!(decompress_frame(&compressed, size).unwrap(), payload);
        }
    }
}
