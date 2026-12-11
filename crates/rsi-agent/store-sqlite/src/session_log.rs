//! Per-session concatenated checksummed Zstandard `.log.zst` streams, `.ckpt.zst`
//! checkpoints, rollback/crash intent reconciliation, and compressed `SessionIndex`
//! projections.

mod records;

#[cfg(not(windows))]
use super::filesystem;
use super::session_index_pages::PagedIndexCache;
use super::{
    AgentControlRecord, AgentMessage, Connection, MAXIMUM_CONTEXT_CHECKPOINT_BYTES,
    MAXIMUM_SESSION_FACT_BYTES, MAXIMUM_STORE_CONTROL_PAGE_BYTES, Path, PathBuf, Result,
    SessionFact, SessionFactBody, SessionId, StepId, StoreError, TurnId, cas, fs, io_error, params,
    sql_error,
};
use records::{FrameRecord, iter_frame_records};
pub(super) use records::{RawLogRecord, fact_line};
use rsi_agent_session_protocol::{MessageDiscardReason, MessageTarget};
use rsi_agent_store_protocol::StoreProgramHead;
use rsi_files_native_fs::{Directory, DirectoryCreationError, EntryKind};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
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
/// Maximum uncompressed size of any single sealed segment (`32 MiB`).
// An oversized record is sealed alone, so one maximum Fact plus framing must fit.
const MAXIMUM_SEGMENT_RAW_BYTES: usize = MAXIMUM_SESSION_FACT_BYTES + 64 * 1024;
/// Maximum `.intent` file payload bytes inside `sessions/staging`.
const MAXIMUM_INTENT_FILE_BYTES: usize = 4096;
/// Multi-session tail-seal batch size (`LIMIT 4096` per SQLite commit + group-committed sync).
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

const fn is_zero_u64(val: &u64) -> bool {
    *val == 0
}

const fn is_zero_u32(val: &u32) -> bool {
    *val == 0
}

const fn is_false(val: &bool) -> bool {
    !*val
}

pub(super) fn model_effect_bit(body: &SessionFactBody) -> Option<(u8, &str)> {
    match body {
        SessionFactBody::ModelIntent { effect_id, .. } => {
            Some((MODEL_EFFECT_INTENT, effect_id.as_str()))
        }
        SessionFactBody::ModelStarted { effect_id, .. } => {
            Some((MODEL_EFFECT_STARTED, effect_id.as_str()))
        }
        SessionFactBody::ModelAttemptSettled { effect_id, .. } => {
            Some((MODEL_EFFECT_SETTLED, effect_id.as_str()))
        }
        _ => None,
    }
}

/// Compact per-Fact index entry: `(logical_bytes, turn_ord_or_max, acceptance_control_seq)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct FactEntryMeta(pub u32, pub u32, pub u64);

impl FactEntryMeta {
    pub const NO_TURN: u32 = u32::MAX;

    pub const fn logical_bytes(self) -> usize {
        self.0 as usize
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

/// Indexed turn boundary entry within a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct IndexedTurn {
    pub turn_id: String,
    pub accepted_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_control_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_effects: BTreeMap<String, u8>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_spilled_effects: bool,
}

/// Settled (claimed or discarded) mailbox entry retained per session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "SettledMessageEntryWire", into = "SettledMessageEntryWire")]
pub(super) struct SettledMessageEntry {
    pub message_id: String,
    pub accepted_control_seq: u64,
    pub accepted_timestamp_ms: u64,
    pub delivery: String,
    pub bound_turn_id: Option<String>,
    pub queue_slot_id: String,
    pub queue_timestamp_ms: u64,
    pub queue_control_seq: u64,
    pub root_session_id: String,
    pub message_source: String,
    pub has_turn_options: bool,
    pub target: MessageTarget,
    pub settled_control_seq: u64,
    pub discarded_reason: Option<MessageDiscardReason>,
}

fn is_default_delivery(value: &Option<String>) -> bool {
    value.is_none()
}

#[derive(Serialize, Deserialize)]
struct SettledMessageEntryWire {
    message_id: String,
    accepted_control_seq: u64,
    accepted_timestamp_ms: u64,
    #[serde(default, skip_serializing_if = "is_default_delivery")]
    delivery: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bound_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    queue_slot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    queue_timestamp_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    queue_control_seq: Option<u64>,
    root_session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message_source: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    has_turn_options: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<MessageTarget>,
    settled_control_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    discarded_reason: Option<MessageDiscardReason>,
}

impl From<SettledMessageEntry> for SettledMessageEntryWire {
    fn from(entry: SettledMessageEntry) -> Self {
        let queue_slot_id = (entry.queue_slot_id != entry.message_id).then_some(entry.queue_slot_id);
        let queue_timestamp_ms =
            (entry.queue_timestamp_ms != entry.accepted_timestamp_ms).then_some(entry.queue_timestamp_ms);
        let queue_control_seq =
            (entry.queue_control_seq != entry.accepted_control_seq).then_some(entry.queue_control_seq);
        let delivery = (entry.delivery != "next_turn").then_some(entry.delivery);
        let message_source = (entry.message_source != "human").then_some(entry.message_source);
        let target = (entry.target != MessageTarget::NextTurn).then_some(entry.target);
        Self {
            message_id: entry.message_id,
            accepted_control_seq: entry.accepted_control_seq,
            accepted_timestamp_ms: entry.accepted_timestamp_ms,
            delivery,
            bound_turn_id: entry.bound_turn_id,
            queue_slot_id,
            queue_timestamp_ms,
            queue_control_seq,
            root_session_id: entry.root_session_id,
            message_source,
            has_turn_options: entry.has_turn_options,
            target,
            settled_control_seq: entry.settled_control_seq,
            discarded_reason: entry.discarded_reason,
        }
    }
}

impl From<SettledMessageEntryWire> for SettledMessageEntry {
    fn from(wire: SettledMessageEntryWire) -> Self {
        let queue_slot_id = wire.queue_slot_id.unwrap_or_else(|| wire.message_id.clone());
        let queue_timestamp_ms = wire.queue_timestamp_ms.unwrap_or(wire.accepted_timestamp_ms);
        let queue_control_seq = wire.queue_control_seq.unwrap_or(wire.accepted_control_seq);
        Self {
            message_id: wire.message_id,
            accepted_control_seq: wire.accepted_control_seq,
            accepted_timestamp_ms: wire.accepted_timestamp_ms,
            delivery: wire.delivery.unwrap_or_else(|| "next_turn".to_owned()),
            bound_turn_id: wire.bound_turn_id,
            queue_slot_id,
            queue_timestamp_ms,
            queue_control_seq,
            root_session_id: wire.root_session_id,
            message_source: wire.message_source.unwrap_or_else(|| "human".to_owned()),
            has_turn_options: wire.has_turn_options,
            target: wire.target.unwrap_or(MessageTarget::NextTurn),
            settled_control_seq: wire.settled_control_seq,
            discarded_reason: wire.discarded_reason,
        }
    }
}

/// Historical domain version metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct IndexedDomainVersion {
    pub control_seq: u64,
    pub update_index: usize,
    pub codec_version: u32,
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

/// Per-session ProgramRun history entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct IndexedProgramRun {
    pub head: StoreProgramHead,
    pub records: Vec<(u64, u64)>,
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
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub page_count: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub page_bounds: Vec<(u64, u64, u64, u64)>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub first_turn_ord: u32,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub base_fact_seq: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub base_control_seq: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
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
    pub program_runs: Vec<IndexedProgramRun>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub activation_controls: BTreeMap<String, Vec<u64>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub message_feedback: BTreeMap<u64, Vec<u64>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command_facts: Vec<IndexedCommandFact>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum SegmentSource {
    Paged { page_seq: u64, seg_idx: usize },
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

impl SessionIndex {
    /// Returns `(global_turn_ord, &IndexedTurn)` if `turn_id` resides in the hot `turns` slice.
    pub fn find_turn(&self, turn_id: &str) -> Option<(usize, &IndexedTurn)> {
        let base = self.first_turn_ord as usize;
        self.turns
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.turn_id == turn_id)
            .map(|(local, entry)| (base + local, entry))
    }

    /// Returns `(global_turn_ord, &mut IndexedTurn)` if `turn_id` resides in the hot `turns` slice.
    pub fn find_turn_mut(&mut self, turn_id: &str) -> Option<(usize, &mut IndexedTurn)> {
        let base = self.first_turn_ord as usize;
        self.turns
            .iter_mut()
            .enumerate()
            .find(|(_, entry)| entry.turn_id == turn_id)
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

    pub fn fact_count(&self) -> Result<u64> {
        let mut expected = self
            .base_fact_seq
            .checked_add(1)
            .ok_or_else(|| StoreError::Corrupt("Fact base sequence overflow".into()))?;
        for seg in &self.segments {
            if seg.first_fact_seq != expected {
                return Err(StoreError::Corrupt(
                    "noncontiguous Fact segment boundary".into(),
                ));
            }
            expected = expected
                .checked_add(seg.facts.len() as u64)
                .ok_or_else(|| StoreError::Corrupt("Fact segment count overflow".into()))?;
        }
        if !self.tail.is_empty() {
            if self.tail.first_fact_seq != expected {
                return Err(StoreError::Corrupt(
                    "noncontiguous Fact tail boundary".into(),
                ));
            }
            expected = expected
                .checked_add(self.tail.facts.len() as u64)
                .ok_or_else(|| StoreError::Corrupt("Fact tail count overflow".into()))?;
        } else if self.tail.first_fact_seq != 0 {
            return Err(StoreError::Corrupt(
                "empty Fact tail has nonzero start sequence".into(),
            ));
        }
        Ok(expected - 1)
    }

    pub fn control_count(&self) -> Result<u64> {
        let mut expected = self
            .base_control_seq
            .checked_add(1)
            .ok_or_else(|| StoreError::Corrupt("control base sequence overflow".into()))?;
        for seg in &self.segments {
            if seg.first_control_seq != expected {
                return Err(StoreError::Corrupt(
                    "noncontiguous control segment boundary".into(),
                ));
            }
            expected = expected
                .checked_add(seg.controls.len() as u64)
                .ok_or_else(|| StoreError::Corrupt("control segment count overflow".into()))?;
        }
        if !self.tail.is_empty() {
            if self.tail.first_control_seq != expected {
                return Err(StoreError::Corrupt(
                    "noncontiguous control tail boundary".into(),
                ));
            }
            expected = expected
                .checked_add(self.tail.controls.len() as u64)
                .ok_or_else(|| StoreError::Corrupt("control tail count overflow".into()))?;
        } else if self.tail.first_control_seq != 0 {
            return Err(StoreError::Corrupt(
                "empty control tail has nonzero start sequence".into(),
            ));
        }
        Ok(expected - 1)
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
#[serde(tag = "type", rename_all = "snake_case")]
enum ClaimAcceptance {
    MessageAccepted { message: AgentMessage },
}

pub(super) fn intent_purpose(body: &SessionFactBody) -> Option<&'static str> {
    use rsi_agent_session_protocol::{LanguageAttemptStage, ModelEventPurpose};
    match body.language_attempt()?.stage {
        LanguageAttemptStage::Prepared(_, ModelEventPurpose::Conversation, _) => {
            Some("conversation")
        }
        LanguageAttemptStage::Prepared(_, ModelEventPurpose::ContextCompaction, _) => {
            Some("context_compaction")
        }
        _ => None,
    }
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
    if byte_len == 0 || raw_len == 0 || raw_len > MAXIMUM_SEGMENT_RAW_BYTES {
        return Err(StoreError::Corrupt(
            "session log segment length out of bounds".into(),
        ));
    }
    validate_record_extents(&seg.facts, &seg.controls, raw_len)?;
    if byte_len > max_zstd_frame_bytes(raw_len) {
        return Err(StoreError::Corrupt(
            "segment compressed byte_len exceeds Zstandard frame bound".into(),
        ));
    }
    Ok(())
}

fn validate_tail_meta(tail: &TailMeta, tail_frame: Option<&[u8]>) -> Result<()> {
    if tail.is_empty() {
        if tail.first_fact_seq != 0 || tail.first_control_seq != 0 || tail_frame.is_some() {
            return Err(StoreError::Corrupt(
                "empty session tail metadata disagrees with tail_frame".into(),
            ));
        }
        return Ok(());
    }
    let frame = tail_frame
        .ok_or_else(|| StoreError::Corrupt("non-empty tail metadata lacks tail_frame".into()))?;
    let raw_len = tail.raw_len as usize;
    if raw_len == 0 || raw_len > SESSION_LOG_SEAL_BYTES {
        return Err(StoreError::Corrupt(
            "session tail raw_len exceeds 32 KiB bound".into(),
        ));
    }
    if frame.is_empty()
        || frame.len() > MAXIMUM_TAIL_FRAME_BLOB_BYTES
        || frame.len() > max_zstd_frame_bytes(raw_len)
    {
        return Err(StoreError::Corrupt(
            "session tail_frame compressed size out of bounds".into(),
        ));
    }
    validate_record_extents(&tail.facts, &tail.controls, raw_len)
}

fn validate_record_extents(
    facts: &[FactEntryMeta],
    controls: &[ControlEntryMeta],
    raw_len: usize,
) -> Result<()> {
    let mut minimum = 0_usize;
    let mut maximum = 0_usize;
    for fact in facts {
        let len = fact.logical_bytes();
        if len == 0 || len > MAXIMUM_SESSION_FACT_BYTES {
            return Err(StoreError::Corrupt(
                "indexed length exceeds the session Fact byte bound".into(),
            ));
        }
        if fact.acceptance_control_seq().is_some() {
            // References replace the claimed content and include two bounded IDs.
            minimum = minimum.saturating_add(br#"{"k":"f","s":1,"ms":1,"d":{}}"#.len() + 1);
            maximum = maximum.saturating_add(len.max(2048) + 3);
        } else {
            minimum = minimum.saturating_add(len + 3);
            maximum = maximum.saturating_add(len + 3);
        }
    }
    for control in controls {
        let len = control.encoded_bytes();
        if len == 0 || len > MAXIMUM_STORE_CONTROL_PAGE_BYTES {
            return Err(StoreError::Corrupt(
                "indexed control exceeds byte bound".into(),
            ));
        }
        let physical = len + control_line_overhead(control.fact_seq());
        minimum = minimum.saturating_add(physical);
        maximum = maximum.saturating_add(physical);
    }
    if !(minimum..=maximum).contains(&raw_len) {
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
    DICT.get_or_init(|| zstd::dict::EncoderDictionary::copy(SESSION_LOG_ZSTD_DICT, 3))
}

fn sealed_encoder_dict() -> &'static zstd::dict::EncoderDictionary<'static> {
    static DICT: std::sync::OnceLock<zstd::dict::EncoderDictionary<'static>> =
        std::sync::OnceLock::new();
    DICT.get_or_init(|| zstd::dict::EncoderDictionary::copy(SESSION_LOG_ZSTD_DICT, 12))
}

fn decoder_dict() -> &'static zstd::dict::DecoderDictionary<'static> {
    static DICT: std::sync::OnceLock<zstd::dict::DecoderDictionary<'static>> =
        std::sync::OnceLock::new();
    DICT.get_or_init(|| zstd::dict::DecoderDictionary::copy(SESSION_LOG_ZSTD_DICT))
}

thread_local! {
    static THREAD_PLAIN_COMPRESSOR: std::cell::RefCell<Option<zstd::bulk::Compressor<'static>>> =
        const { std::cell::RefCell::new(None) };
    static THREAD_PLAIN_DECOMPRESSOR: std::cell::RefCell<Option<zstd::bulk::Decompressor<'static>>> =
        const { std::cell::RefCell::new(None) };
    static THREAD_DICT_COMPRESSOR: std::cell::RefCell<Option<zstd::bulk::Compressor<'static>>> =
        const { std::cell::RefCell::new(None) };
    static THREAD_SEALED_DICT_COMPRESSOR: std::cell::RefCell<Option<zstd::bulk::Compressor<'static>>> =
        const { std::cell::RefCell::new(None) };
    static THREAD_DICT_DECOMPRESSOR: std::cell::RefCell<Option<zstd::bulk::Decompressor<'static>>> =
        const { std::cell::RefCell::new(None) };
}

pub(super) fn compress_frame(raw: &[u8]) -> Result<Vec<u8>> {
    if raw.len() < SESSION_LOG_DICT_MIN_RAW_BYTES {
        return THREAD_PLAIN_COMPRESSOR.with(|cell| {
            let mut guard = cell.borrow_mut();
            let encoder = match guard.as_mut() {
                Some(existing) => existing,
                None => {
                    let mut created = zstd::bulk::Compressor::new(1).map_err(|error| {
                        StoreError::Io(format!("compressing session frame: {error}"))
                    })?;
                    created.include_checksum(true).map_err(|error| {
                        StoreError::Io(format!("compressing session frame: {error}"))
                    })?;
                    guard.insert(created)
                }
            };
            encoder
                .compress(raw)
                .map_err(|error| StoreError::Io(format!("compressing session frame: {error}")))
        });
    }
    THREAD_DICT_COMPRESSOR.with(|cell| {
        let mut guard = cell.borrow_mut();
        let encoder = match guard.as_mut() {
            Some(existing) => existing,
            None => {
                let mut created =
                    zstd::bulk::Compressor::with_prepared_dictionary(encoder_dict()).map_err(
                        |error| StoreError::Io(format!("compressing session frame: {error}")),
                    )?;
                created
                    .include_checksum(true)
                    .map_err(|error| StoreError::Io(format!("compressing session frame: {error}")))?;
                guard.insert(created)
            }
        };
        encoder
            .compress(raw)
            .map_err(|error| StoreError::Io(format!("compressing session frame: {error}")))
    })
}

fn compress_sealed_frame(raw: &[u8]) -> Result<Vec<u8>> {
    if raw.len() < SESSION_LOG_DICT_MIN_RAW_BYTES {
        return compress_frame(raw);
    }
    THREAD_SEALED_DICT_COMPRESSOR.with(|cell| {
        let mut guard = cell.borrow_mut();
        let encoder = match guard.as_mut() {
            Some(existing) => existing,
            None => {
                let mut created =
                    zstd::bulk::Compressor::with_prepared_dictionary(sealed_encoder_dict())
                        .map_err(|error| {
                            StoreError::Io(format!("compressing session frame: {error}"))
                        })?;
                created
                    .include_checksum(true)
                    .map_err(|error| StoreError::Io(format!("compressing session frame: {error}")))?;
                guard.insert(created)
            }
        };
        encoder
            .compress(raw)
            .map_err(|error| StoreError::Io(format!("compressing session frame: {error}")))
    })
}

pub(super) fn decompress_frame(frame: &[u8], expected_len: usize) -> Result<Vec<u8>> {
    if expected_len > MAXIMUM_SEGMENT_RAW_BYTES || frame.len() > max_zstd_frame_bytes(expected_len)
    {
        return Err(StoreError::Corrupt(
            "Zstandard session frame exceeds bounded allocation limit".into(),
        ));
    }
    let decoded = if expected_len < SESSION_LOG_DICT_MIN_RAW_BYTES {
        THREAD_PLAIN_DECOMPRESSOR.with(|cell| {
            let mut guard = cell.borrow_mut();
            let decoder = match guard.as_mut() {
                Some(existing) => existing,
                None => {
                    let created = zstd::bulk::Decompressor::new().map_err(|error| {
                        StoreError::Corrupt(format!("invalid Zstandard session frame: {error}"))
                    })?;
                    guard.insert(created)
                }
            };
            decoder.decompress(frame, expected_len).map_err(|error| {
                StoreError::Corrupt(format!("invalid Zstandard session frame: {error}"))
            })
        })?
    } else {
        THREAD_DICT_DECOMPRESSOR.with(|cell| {
            let mut guard = cell.borrow_mut();
            let decoder = match guard.as_mut() {
                Some(existing) => existing,
                None => {
                    let created =
                        zstd::bulk::Decompressor::with_prepared_dictionary(decoder_dict()).map_err(
                            |error| {
                                StoreError::Corrupt(format!(
                                    "invalid Zstandard session frame: {error}"
                                ))
                            },
                        )?;
                    guard.insert(created)
                }
            };
            decoder.decompress(frame, expected_len).map_err(|error| {
                StoreError::Corrupt(format!("invalid Zstandard session frame: {error}"))
            })
        })?
    };
    if decoded.len() != expected_len {
        return Err(StoreError::Corrupt(
            "Zstandard session frame decoded length differs from metadata".into(),
        ));
    }
    Ok(decoded)
}

pub(super) fn encode_session_index_bytes(json: &[u8]) -> Result<Vec<u8>> {
    if json.is_empty() || json.len() > MAXIMUM_SESSION_INDEX_RAW_BYTES {
        return Err(StoreError::Invalid(
            "session_index exceeds 16 MiB uncompressed byte bound".into(),
        ));
    }
    let raw_len = u32::try_from(json.len())
        .map_err(|_| StoreError::Invalid("session_index exceeds u32 byte bound".into()))?;
    let compressed = compress_frame(json)?;
    let total_len = 4_usize.saturating_add(compressed.len());
    if total_len > MAXIMUM_SESSION_INDEX_BLOB_BYTES {
        return Err(StoreError::Invalid(
            "session_index exceeds 2 MiB compressed byte bound".into(),
        ));
    }
    let mut blob = Vec::with_capacity(total_len);
    blob.extend_from_slice(&raw_len.to_le_bytes());
    blob.extend_from_slice(&compressed);
    Ok(blob)
}

#[cfg(test)]
pub(super) fn encode_session_index(index: &SessionIndex) -> Result<Vec<u8>> {
    if *index == SessionIndex::default() {
        return Ok(Vec::new());
    }
    let json = serde_json::to_vec(index)
        .map_err(|error| StoreError::Invalid(format!("encoding session index: {error}")))?;
    encode_session_index_bytes(&json)
}

pub(super) fn decode_session_index(blob: &[u8]) -> Result<SessionIndex> {
    if blob.is_empty() {
        return Ok(SessionIndex::default());
    }
    if blob.len() < 5 || blob.len() > MAXIMUM_SESSION_INDEX_BLOB_BYTES {
        return Err(StoreError::Corrupt(
            "session_index blob size out of bounds".into(),
        ));
    }
    let raw_len = u32::from_le_bytes([blob[0], blob[1], blob[2], blob[3]]) as usize;
    if raw_len == 0 || raw_len > MAXIMUM_SESSION_INDEX_RAW_BYTES {
        return Err(StoreError::Corrupt(
            "session_index uncompressed length out of bounds".into(),
        ));
    }
    let decoded = decompress_frame(&blob[4..], raw_len)?;
    serde_json::from_slice(&decoded)
        .map_err(|error| StoreError::Corrupt(format!("invalid session_index JSON: {error}")))
}

pub(super) fn session_digest_hex(session_id: &SessionId) -> String {
    hex::encode(Sha256::digest(session_id.as_str().as_bytes()))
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

fn ensure_shard_directory(
    root: &Path,
    session_id: &SessionId,
) -> Result<(Directory, PathBuf, String)> {
    let root_dir =
        rsi_files_native_fs::open_absolute_directory_no_follow(root).map_err(io_error)?;
    let sessions_dir = ensure_child_directory(&root_dir, "sessions", "Sessions directory")?;
    let digest = session_digest_hex(session_id);
    let shard = &digest[..2];
    let shard_dir = ensure_child_directory(&sessions_dir, shard, "Session shard directory")?;
    let shard_path = root.join("sessions").join(shard);
    Ok((shard_dir, shard_path, digest))
}

fn open_writable_private_file(
    directory: &Directory,
    dir_path: &Path,
    name: &str,
    create: bool,
) -> Result<(File, bool)> {
    #[cfg(windows)]
    {
        let _ = dir_path;
        let rel = Path::new(name);
        if create {
            match rsi_files_native_fs::create_relative_private_file_no_follow(directory, rel) {
                Ok(file) => return Ok((file, true)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(io_error(error)),
            }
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
        Ok((file, false))
    }
    #[cfg(unix)]
    {
        let full = dir_path.join(name);
        filesystem::reject_symlink_if_present(&full, "Session durable file")?;
        let rel = Path::new(name);
        let created = if create {
            match rsi_files_native_fs::create_relative_private_file_no_follow(directory, rel) {
                Ok(file) => Some(file),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => None,
                Err(error) => return Err(io_error(error)),
            }
        } else {
            None
        };
        let (file, created_new) = match created {
            Some(file) => (file, true),
            None => (
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&full)
                    .map_err(io_error)?,
                false,
            ),
        };
        filesystem::validate_open_file(&full, &file, "Session durable file")?;
        Ok((file, created_new))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (directory, dir_path, name, create);
        filesystem::require_native_platform()?;
        unreachable!()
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
pub(super) struct LogRollbackJournal {
    root: PathBuf,
    staging_dir: Option<Directory>,
    entries: BTreeMap<String, RollbackEntry>,
    has_batch_intent: bool,
    committed: bool,
}

impl LogRollbackJournal {
    pub(super) fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            staging_dir: None,
            entries: BTreeMap::new(),
            has_batch_intent: false,
            committed: false,
        }
    }

    fn publish_intent(&mut self, name: &str, payload: &[u8]) -> Result<()> {
        if self.staging_dir.is_none() {
            let root = rsi_files_native_fs::open_absolute_directory_no_follow(&self.root)
                .map_err(io_error)?;
            let sessions = ensure_child_directory(&root, "sessions", "Sessions directory")?;
            self.staging_dir = Some(ensure_child_directory(
                &sessions,
                "staging",
                "Session staging directory",
            )?);
        }
        let staging = self
            .staging_dir
            .as_ref()
            .expect("initialized staging directory");
        let temp = Path::new(INTENT_TEMP_FILE_NAME);
        let mut file = rsi_files_native_fs::create_relative_private_file_no_follow(staging, temp)
            .map_err(io_error)?;
        let result = (|| {
            file.write_all(payload)?;
            file.sync_all()?;
            drop(file);
            staging.publish_child(temp, Path::new(name), EntryKind::File, true)
        })();
        if let Err(error) = result {
            let _ = staging.remove_child(temp);
            return Err(io_error(error));
        }
        staging.sync_all().map_err(io_error)
    }

    #[allow(clippy::too_many_arguments)]
    fn record_before_extend(
        &mut self,
        session_id: &SessionId,
        shard_dir: &Directory,
        shard_path: &Path,
        digest: &str,
        log_name: &str,
        prev_log_bytes: u64,
        current_file_len: u64,
    ) -> Result<()> {
        if current_file_len < prev_log_bytes {
            return Err(StoreError::Corrupt(
                "session log file is shorter than its committed catalog watermark".into(),
            ));
        }
        if self.entries.contains_key(digest) {
            return Ok(());
        }
        let shard_clone = shard_dir.try_clone().map_err(io_error)?;
        let intent_name = format!("{digest}.intent");
        self.publish_intent(&intent_name, session_id.as_str().as_bytes())?;
        self.entries.insert(
            digest.to_owned(),
            RollbackEntry {
                shard_dir: Arc::new(shard_clone),
                shard_path: shard_path.to_path_buf(),
                log_name: log_name.to_owned(),
                intent_name,
                prev_log_bytes,
            },
        );
        Ok(())
    }

    // A seal transaction supplies one row per Session primary key and its own fresh journal.
    fn record_seal_batch(
        &mut self,
        writes: &[ResolvedWrite],
        shards: &BTreeMap<String, SealShard>,
    ) -> Result<()> {
        let mut payload = String::new();
        for entry in writes {
            payload.push_str(entry.write.session_id.as_str());
            payload.push('\n');
        }
        self.publish_intent(BATCH_INTENT_FILE_NAME, payload.as_bytes())?;
        self.has_batch_intent = true;
        for entry in writes {
            let shard = &shards[&entry.digest[..2]];
            self.entries.insert(
                entry.digest.clone(),
                RollbackEntry {
                    shard_dir: Arc::clone(&shard.directory),
                    shard_path: shard.path.clone(),
                    log_name: entry.log_name.clone(),
                    intent_name: String::new(),
                    prev_log_bytes: entry.write.prev_log_bytes,
                },
            );
        }
        Ok(())
    }

    /// Disarms rollback after SQLite `transaction.commit()` succeeds and removes staged `.intent` markers.
    pub(super) fn commit(&mut self) {
        self.committed = true;
        if let Some(staging_dir) = &self.staging_dir {
            for entry in self.entries.values() {
                if !entry.intent_name.is_empty() {
                    let _ = staging_dir.remove_child(Path::new(&entry.intent_name));
                }
            }
            if self.has_batch_intent {
                let _ = staging_dir.remove_child(Path::new(BATCH_INTENT_FILE_NAME));
            }
            let _ = staging_dir.sync_all();
        }
    }
}

impl Drop for LogRollbackJournal {
    fn drop(&mut self) {
        if self.committed || self.entries.is_empty() {
            return;
        }
        let mut dirs_to_sync: BTreeMap<PathBuf, &Directory> = BTreeMap::new();
        for entry in self.entries.values() {
            if entry.prev_log_bytes == 0 {
                let _ = entry.shard_dir.remove_child(Path::new(&entry.log_name));
                dirs_to_sync
                    .entry(entry.shard_path.clone())
                    .or_insert(&entry.shard_dir);
            } else if let Ok((file, _)) = open_writable_private_file(
                &entry.shard_dir,
                &entry.shard_path,
                &entry.log_name,
                false,
            ) {
                let _ = file.set_len(entry.prev_log_bytes);
                let _ = file.sync_all();
            }
        }
        for dir in dirs_to_sync.into_values() {
            let _ = dir.sync_all();
        }
        if let Some(staging_dir) = &self.staging_dir {
            for entry in self.entries.values() {
                if !entry.intent_name.is_empty() {
                    let _ = staging_dir.remove_child(Path::new(&entry.intent_name));
                }
            }
            if self.has_batch_intent {
                let _ = staging_dir.remove_child(Path::new(BATCH_INTENT_FILE_NAME));
            }
            let _ = staging_dir.sync_all();
        }
    }
}

fn open_staging_intent_file(staging_dir: &Directory, name: &str) -> Result<File> {
    #[cfg(unix)]
    let intent_file =
        rsi_files_native_fs::open_relative_file_no_follow(staging_dir, Path::new(name))
            .map_err(io_error)?;
    #[cfg(windows)]
    let intent_file =
        rsi_files_native_fs::open_relative_private_file_no_follow(staging_dir, Path::new(name))
            .map_err(io_error)?;
    Ok(intent_file)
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
            if committed_log_bytes == 0 {
                match shard_dir.child_kind(Path::new(&log_name)) {
                    Ok(EntryKind::File) => {
                        shard_dir
                            .remove_child(Path::new(&log_name))
                            .map_err(io_error)?;
                        shard_dir.sync_all().map_err(io_error)?;
                    }
                    Ok(_) => {
                        return Err(StoreError::Corrupt(
                            "session log entry is not a regular file".into(),
                        ));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(io_error(error)),
                }
            } else {
                let (file, _) =
                    open_writable_private_file(&shard_dir, &shard_path, &log_name, false).map_err(
                        |error| match error {
                            StoreError::Io(_)
                                if shard_dir
                                    .child_kind(Path::new(&log_name))
                                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
                            {
                                StoreError::Corrupt("missing committed session .log.zst".into())
                            }
                            other => other,
                        },
                    )?;
                let current_len = file.metadata().map_err(io_error)?.len();
                if current_len < committed_log_bytes {
                    return Err(StoreError::Corrupt(
                        "session .log.zst is shorter than committed log_bytes".into(),
                    ));
                }
                if current_len > committed_log_bytes {
                    file.set_len(committed_log_bytes).map_err(io_error)?;
                    file.sync_all().map_err(io_error)?;
                }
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
    let mut intent_file = open_staging_intent_file(staging_dir, BATCH_INTENT_FILE_NAME)?;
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
        let mut intent_file = open_staging_intent_file(&staging_dir, intent_name)?;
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

#[derive(Clone, Debug)]
pub(super) struct SessionLogState {
    pub meta: super::catalog_records::SessionCatalogMeta,
    pub needs_prompt_title: bool,
    pub durable_seq: u64,
    pub control_seq: u64,
    pub log_bytes: u64,
    pub index: SessionIndex,
    pub tail_frame: Option<Vec<u8>>,
}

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
    query_session_log_state(connection, session_id, require_live, |_, _| Ok(()))?
        .ok_or_else(|| StoreError::NotFound(session_id.to_string()))
}

pub(super) fn query_session_log_state(
    connection: &Connection,
    session_id: &SessionId,
    require_live: bool,
    check_head: impl FnOnce(u64, u64) -> Result<()>,
) -> Result<Option<SessionLogState>> {
    const SQL: &str = "SELECT CASE WHEN octet_length(meta_json) <= ?2 THEN meta_json END,
            CASE WHEN octet_length(log_blob) <= ?3 THEN log_blob END
        FROM sessions WHERE session_id = ?1";
    static LIVE_SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!("{SQL} AND NOT EXISTS (SELECT 1 FROM store_records WHERE record_key = 'st:' || ?1)")
    });
    let mut statement = connection
        .prepare_cached(if require_live { &LIVE_SQL } else { SQL })
        .map_err(sql_error)?;
    let mut rows = statement
        .query(params![
            session_id.as_str(),
            i64::try_from(super::catalog_records::MAXIMUM_SESSION_META_BYTES)
                .expect("bounded session meta"),
            i64::try_from(super::catalog_records::MAXIMUM_LOG_BLOB_BYTES)
                .expect("bounded log blob"),
        ])
        .map_err(sql_error)?;
    let Some(row) = rows.next().map_err(sql_error)? else {
        return Ok(None);
    };
    let meta = super::catalog_records::SessionCatalogMeta::decode(
        super::optional_text(row, 0, super::catalog_records::MAXIMUM_SESSION_META_BYTES)
            .map_err(sql_error)?
            .as_deref(),
    )?;
    check_head(meta.fs, meta.cs)?;
    let log_blob = match row.get_ref(1).map_err(sql_error)? {
        rusqlite::types::ValueRef::Blob(bytes) => bytes,
        rusqlite::types::ValueRef::Null => {
            return Err(StoreError::Corrupt(
                "sessions.log_blob exceeds byte bound".into(),
            ));
        }
        _ => return Err(StoreError::Corrupt("sessions.log_blob is not BLOB".into())),
    };
    let (tail_slice, index_slice) = super::catalog_records::decode_log_blob(log_blob)?;
    let index = decode_session_index(index_slice)?;
    let tail_frame = tail_slice.map(<[u8]>::to_vec);
    validate_tail_meta(&index.tail, tail_frame.as_deref())?;
    Ok(Some(SessionLogState {
        durable_seq: meta.fs,
        control_seq: meta.cs,
        log_bytes: meta.lb,
        needs_prompt_title: meta.t.is_none(),
        meta,
        index,
        tail_frame,
    }))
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

#[derive(Clone, Copy)]
enum ChunkEntry {
    Fact(u64, FactEntryMeta),
    Control(u64, ControlEntryMeta),
}

struct BuiltChunk {
    raw: Vec<u8>,
    first_fact_seq: u64,
    facts: Vec<FactEntryMeta>,
    first_control_seq: u64,
    controls: Vec<ControlEntryMeta>,
    isolated: bool,
}

struct ChunkBuilder {
    chunks: Vec<BuiltChunk>,
    next_fact: u64,
    next_control: u64,
}

impl ChunkBuilder {
    fn push(&mut self, entry: ChunkEntry, bytes: std::borrow::Cow<'_, [u8]>) -> Result<()> {
        let isolated = bytes.len() >= SESSION_LOG_ISOLATE_RECORD_BYTES;
        if let Some(chunk) = self.chunks.last_mut()
            && !isolated
            && !chunk.isolated
            && chunk.raw.len() + bytes.len() < SESSION_LOG_SEAL_BYTES
        {
            chunk.raw.extend_from_slice(&bytes);
        } else {
            self.chunks.push(BuiltChunk {
                raw: bytes.into_owned(),
                first_fact_seq: self.next_fact,
                facts: Vec::new(),
                first_control_seq: self.next_control,
                controls: Vec::new(),
                isolated,
            });
        }
        let chunk = self.chunks.last_mut().expect("a record starts a chunk");
        match entry {
            ChunkEntry::Fact(seq, meta) => {
                if seq != self.next_fact {
                    return Err(StoreError::Corrupt(
                        "noncontiguous Fact sequence while sealing session chunk".into(),
                    ));
                }
                chunk.facts.push(meta);
                self.next_fact += 1;
            }
            ChunkEntry::Control(seq, meta) => {
                if seq != self.next_control {
                    return Err(StoreError::Corrupt(
                        "noncontiguous control sequence while sealing session chunk".into(),
                    ));
                }
                chunk.controls.push(meta);
                self.next_control += 1;
            }
        }
        Ok(())
    }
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
    frames: Vec<Vec<u8>>,
}

fn existing_log_len(shard_dir: &Directory, log_name: &str, prev_log_bytes: u64) -> Result<u64> {
    match shard_dir.child_kind(Path::new(log_name)) {
        Ok(EntryKind::File) => {
            #[cfg(unix)]
            let f =
                rsi_files_native_fs::open_relative_file_no_follow(shard_dir, Path::new(log_name))
                    .map_err(io_error)?;
            #[cfg(windows)]
            let f = rsi_files_native_fs::open_relative_private_file_no_follow(
                shard_dir,
                Path::new(log_name),
            )
            .map_err(io_error)?;
            Ok(f.metadata().map_err(io_error)?.len())
        }
        Ok(_) => Err(StoreError::Corrupt(
            "session .log.zst entry is not a regular file".into(),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if prev_log_bytes > 0 {
                return Err(StoreError::Corrupt(
                    "missing session .log.zst for positive catalog watermark".into(),
                ));
            }
            Ok(0)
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
    frames: &[Vec<u8>],
) -> Result<(File, bool)> {
    let (mut file, created_new) =
        open_writable_private_file(shard_dir, shard_path, log_name, true)?;
    let current_len = file.metadata().map_err(io_error)?.len();
    if current_len < prev_log_bytes {
        return Err(StoreError::Corrupt(
            "session log file is shorter than its committed catalog watermark".into(),
        ));
    }
    if current_len > prev_log_bytes {
        file.set_len(prev_log_bytes).map_err(io_error)?;
    }
    file.seek(SeekFrom::Start(prev_log_bytes))
        .map_err(io_error)?;
    for frame in frames {
        file.write_all(frame).map_err(io_error)?;
    }
    Ok((file, created_new))
}

fn flush_pending_writes_batched(
    writes: Vec<PendingLogWrite>,
    root: &Path,
    journal: &mut LogRollbackJournal,
) -> Result<()> {
    let writes: Vec<PendingLogWrite> = writes
        .into_iter()
        .filter(|w| !w.frames.is_empty())
        .collect();
    if writes.is_empty() {
        return Ok(());
    }
    if writes.len() == 1 {
        return writes
            .into_iter()
            .next()
            .expect("single write")
            .flush_to_disk(root, journal);
    }

    let root_dir =
        rsi_files_native_fs::open_absolute_directory_no_follow(root).map_err(io_error)?;
    let sessions_dir = ensure_child_directory(&root_dir, "sessions", "Sessions directory")?;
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
        let existing = existing_log_len(&shard.directory, &log_name, write.prev_log_bytes)?;
        if existing < write.prev_log_bytes {
            return Err(StoreError::Corrupt(
                "session log file is shorter than its committed catalog watermark".into(),
            ));
        }
        // A new file cannot have a positive committed watermark.
        shard.needs_sync |= write.prev_log_bytes == 0;
        resolved.push(ResolvedWrite {
            write,
            digest,
            log_name,
        });
    }

    journal.record_seal_batch(&resolved, &shards)?;
    sync_in_parallel(&resolved, |entry| {
        let shard = &shards[&entry.digest[..2]];
        let (file, _) = write_log_frames_unsynced(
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
    pub(super) fn flush_to_disk(self, root: &Path, journal: &mut LogRollbackJournal) -> Result<()> {
        if self.frames.is_empty() {
            return Ok(());
        }
        let (shard_dir, shard_path, digest) = ensure_shard_directory(root, &self.session_id)?;
        let log_name = format!("{digest}.log.zst");
        let existing_len = existing_log_len(&shard_dir, &log_name, self.prev_log_bytes)?;

        journal.record_before_extend(
            &self.session_id,
            &shard_dir,
            &shard_path,
            &digest,
            &log_name,
            self.prev_log_bytes,
            existing_len,
        )?;

        let (file, created_new) = write_log_frames_unsynced(
            &shard_dir,
            &shard_path,
            &log_name,
            self.prev_log_bytes,
            &self.frames,
        )?;
        file.sync_all().map_err(io_error)?;
        if self.prev_log_bytes == 0 || created_new {
            shard_dir.sync_all().map_err(io_error)?;
        }
        Ok(())
    }
}

fn prepare_sealed_chunks_in_memory(
    connection: &Connection,
    session_id: &SessionId,
    log_bytes: &mut u64,
    segments: &mut Vec<LogSegmentMeta>,
    chunks: Vec<BuiltChunk>,
) -> Result<Option<PendingLogWrite>> {
    if chunks.is_empty() {
        return Ok(None);
    }
    let prev_log_bytes = *log_bytes;
    let mut frames = Vec::with_capacity(chunks.len() + usize::from(prev_log_bytes == 0));
    if *log_bytes == 0 {
        let frame0 = compress_sealed_frame(&read_header_frame(connection, session_id)?)?;
        *log_bytes = frame0.len() as u64;
        frames.push(frame0);
    }
    for chunk in chunks {
        let compressed = compress_sealed_frame(&chunk.raw)?;
        let byte_len = u32::try_from(compressed.len())
            .map_err(|_| StoreError::Invalid("compressed segment exceeds u32".into()))?;
        let raw_len = u32::try_from(chunk.raw.len())
            .map_err(|_| StoreError::Invalid("uncompressed segment exceeds u32".into()))?;
        let byte_offset = *log_bytes;
        *log_bytes = log_bytes
            .checked_add(u64::from(byte_len))
            .ok_or_else(|| StoreError::Invalid("session log size overflow".into()))?;
        segments.push(LogSegmentMeta {
            byte_offset,
            byte_len,
            raw_len,
            first_fact_seq: chunk.first_fact_seq,
            facts: chunk.facts,
            first_control_seq: chunk.first_control_seq,
            controls: chunk.controls,
        });
        frames.push(compressed);
    }
    Ok(Some(PendingLogWrite {
        session_id: session_id.clone(),
        prev_log_bytes,
        frames,
    }))
}

/// Appends new canonical Fact/control records to a session's staged tail and prepares any sealed
/// `.log.zst` frames in memory so SQLite/index bounds can be checked before touching disk.
pub(super) fn append_records_to_state(
    connection: &Connection,
    session_id: &SessionId,
    state: &mut SessionLogState,
    records: Vec<RawLogRecord>,
    force_seal: bool,
) -> Result<Option<PendingLogWrite>> {
    let SessionLogState {
        index,
        tail_frame,
        log_bytes,
        ..
    } = state;
    let next_fact_seq = index.fact_count()? + 1;
    let next_control_seq = index.control_count()? + 1;

    let added_raw: usize = records.iter().map(|record| record.line.len()).sum();
    let has_large = records
        .iter()
        .any(|record| record.line.len() >= SESSION_LOG_ISOLATE_RECORD_BYTES);
    let existing_len = index.tail.raw_len as usize;

    if !force_seal
        && !has_large
        && !records.is_empty()
        && existing_len.saturating_add(added_raw) < SESSION_LOG_SEAL_BYTES
    {
        let was_empty = index.tail.is_empty();
        let mut raw = if let Some(frame) = tail_frame.as_deref() {
            decompress_frame(frame, existing_len)?
        } else {
            Vec::with_capacity(added_raw)
        };
        if was_empty {
            index.tail.first_fact_seq = next_fact_seq;
            index.tail.first_control_seq = next_control_seq;
        }
        let mut expected_f = next_fact_seq;
        let mut expected_c = next_control_seq;
        for record in records {
            raw.extend_from_slice(&record.line);
            match record.entry {
                ChunkEntry::Fact(seq, meta) => {
                    if seq != expected_f {
                        return Err(StoreError::Corrupt(
                            "noncontiguous Fact sequence in session tail".into(),
                        ));
                    }
                    index.tail.facts.push(meta);
                    expected_f += 1;
                }
                ChunkEntry::Control(seq, meta) => {
                    if seq != expected_c {
                        return Err(StoreError::Corrupt(
                            "noncontiguous control sequence in session tail".into(),
                        ));
                    }
                    index.tail.controls.push(meta);
                    expected_c += 1;
                }
            }
        }
        index.tail.raw_len = u32::try_from(raw.len())
            .map_err(|_| StoreError::Invalid("tail raw length overflow".into()))?;
        *tail_frame = Some(compress_frame(&raw)?);
        return Ok(None);
    }

    let (next_fact, next_control) = match index.segments.last() {
        Some(seg) => (
            seg.first_fact_seq.saturating_add(seg.facts.len() as u64),
            seg.first_control_seq
                .saturating_add(seg.controls.len() as u64),
        ),
        None => (index.base_fact_seq + 1, index.base_control_seq + 1),
    };

    let mut builder = ChunkBuilder {
        chunks: Vec::new(),
        next_fact,
        next_control,
    };
    if let Some(frame) = tail_frame.take() {
        let raw = decompress_frame(&frame, existing_len)?;
        let mut facts = index.tail.facts.iter();
        let mut controls = index.tail.controls.iter();
        iter_frame_records(&raw, |start, end, record| {
            let entry = if record.fact_watermark.is_some() {
                let meta = controls
                    .next()
                    .ok_or_else(|| StoreError::Corrupt("tail control metadata mismatch".into()))?;
                ChunkEntry::Control(record.seq, *meta)
            } else {
                let meta = facts
                    .next()
                    .ok_or_else(|| StoreError::Corrupt("tail Fact metadata mismatch".into()))?;
                ChunkEntry::Fact(record.seq, *meta)
            };
            builder.push(entry, (&raw[start..end]).into())
        })?;
        if facts.len() != 0 || controls.len() != 0 {
            return Err(StoreError::Corrupt(
                "tail_frame record count disagrees with tail metadata".into(),
            ));
        }
        index.tail = TailMeta::default();
    }

    for record in records {
        builder.push(record.entry, record.line.into())?;
    }

    let mut chunks = builder.chunks;
    if chunks.is_empty() {
        return Ok(None);
    }

    let keep_last_in_tail = !force_seal
        && chunks
            .last()
            .is_some_and(|last| !last.isolated && last.raw.len() < SESSION_LOG_SEAL_BYTES);

    let trailing = if keep_last_in_tail {
        chunks.pop()
    } else {
        None
    };

    let pending_write = prepare_sealed_chunks_in_memory(
        connection,
        session_id,
        log_bytes,
        &mut index.segments,
        chunks,
    )?;

    if let Some(tail) = trailing {
        index.tail = TailMeta {
            raw_len: u32::try_from(tail.raw.len()).expect("bounded tail length"),
            first_fact_seq: tail.first_fact_seq,
            facts: tail.facts,
            first_control_seq: tail.first_control_seq,
            controls: tail.controls,
        };
        *tail_frame = Some(compress_frame(&tail.raw)?);
    } else {
        index.tail = TailMeta::default();
        *tail_frame = None;
    }
    Ok(pending_write)
}

fn prepare_seal_one_session_in_tx(
    tx: &Connection,
    session_id: &SessionId,
    min_raw_bytes: usize,
) -> Result<Option<PendingLogWrite>> {
    let mut state = match load_any_session_log_state(tx, session_id) {
        Ok(state) => state,
        Err(StoreError::NotFound(_)) => return Ok(None),
        Err(error) => return Err(error),
    };
    if state.tail_frame.is_none() || (state.index.tail.raw_len as usize) < min_raw_bytes {
        return Ok(None);
    }
    let pending_write = append_records_to_state(tx, session_id, &mut state, Vec::new(), true)?;
    let encoded_index = super::session_index_pages::spill_and_encode_session_index(
        tx,
        session_id,
        &mut state.index,
    )?;
    let mut meta = super::catalog_records::read_session_meta(tx, session_id.as_str())?
        .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
    meta.lb = state.log_bytes;
    let encoded_meta = meta.encode()?;
    let log_blob = super::catalog_records::encode_log_blob(None, &encoded_index)?;
    tx.execute(
        "UPDATE sessions SET meta_json = ?2, log_blob = ?3 WHERE session_id = ?1",
        params![session_id.as_str(), encoded_meta, log_blob],
    )
    .map_err(sql_error)?;
    Ok(pending_write)
}

fn seal_one_session_in_tx(
    tx: &Connection,
    root: &Path,
    session_id: &SessionId,
    journal: &mut LogRollbackJournal,
) -> Result<bool> {
    let Some(write) = prepare_seal_one_session_in_tx(tx, session_id, 1)? else {
        return Ok(false);
    };
    write.flush_to_disk(root, journal)?;
    Ok(true)
}

/// Seals every session's unsealed `tail_frame` into its `.log.zst` file in bounded keyset batches
/// before compaction, coalescing staging intents and syncing files/shards concurrently.
pub(super) fn seal_all_open_tails(connection: &mut Connection, root: &Path) -> Result<usize> {
    seal_all_open_tails_with_limit(connection, root, SEAL_BATCH_LIMIT, 1)
}

/// Seals open `tail_frame`s at or above the dictionary-compression threshold (`>= 4 KiB` raw)
/// during clean Store drop, leaving sub-`4 KiB` plain-Zstandard tails inline in `sessions.log_blob`.
pub(super) fn seal_dictionary_eligible_open_tails(
    connection: &mut Connection,
    root: &Path,
) -> Result<usize> {
    seal_all_open_tails_with_limit(
        connection,
        root,
        SEAL_BATCH_LIMIT,
        SESSION_LOG_DICT_MIN_RAW_BYTES,
    )
}

pub(super) fn seal_all_open_tails_with_limit(
    connection: &mut Connection,
    root: &Path,
    batch_limit: usize,
    min_raw_bytes: usize,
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
        if batch_ids.is_empty() {
            break;
        }
        after = batch_ids
            .last()
            .expect("non-empty batch")
            .as_str()
            .to_owned();
        let mut journal = LogRollbackJournal::new(root);
        let tx = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let mut pending_writes = Vec::with_capacity(batch_ids.len());
        let mut batch_sealed = 0_usize;
        for session_id in &batch_ids {
            if let Some(write) = prepare_seal_one_session_in_tx(&tx, session_id, min_raw_bytes)? {
                batch_sealed += 1;
                pending_writes.push(write);
            }
        }
        if batch_sealed > 0 {
            flush_pending_writes_batched(pending_writes, root, &mut journal)?;
            tx.commit().map_err(sql_error)?;
            journal.commit();
            total_sealed += batch_sealed;
        }
    }
    Ok(total_sealed)
}

/// Seals open `tail_frame` blobs strictly for `targets` (leaving unrelated live sessions untouched).
pub(super) fn seal_target_open_tails_in_tx(
    tx: &Connection,
    root: &Path,
    targets: &[SessionId],
    journal: &mut LogRollbackJournal,
) -> Result<usize> {
    let mut sealed = 0_usize;
    for target in targets {
        if seal_one_session_in_tx(tx, root, target, journal)? {
            sealed += 1;
        }
    }
    Ok(sealed)
}

#[allow(clippy::too_many_arguments)]
fn read_decompressed_segment(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    cache: &mut PagedIndexCache,
    source: SegmentSource,
    log_file: &mut Option<(File, u64)>,
) -> Result<Vec<u8>> {
    match source {
        SegmentSource::Tail => {
            let frame = state
                .tail_frame
                .as_deref()
                .ok_or_else(|| StoreError::Corrupt("missing session tail_frame blob".into()))?;
            decompress_frame(frame, state.index.tail.raw_len as usize)
        }
        SegmentSource::Sealed(seg_idx) => {
            let seg = state
                .index
                .segments
                .get(seg_idx)
                .ok_or_else(|| StoreError::Corrupt("missing sealed segment metadata".into()))?;
            read_sealed_segment_bytes(root, session_id, state.log_bytes, seg, log_file)
        }
        SegmentSource::Paged { page_seq, seg_idx } => {
            let seg = cache
                .get_or_load_page_by_seq(connection, session_id, state.index.page_count, page_seq)?
                .segments
                .get(seg_idx)
                .ok_or_else(|| StoreError::Corrupt("missing paged segment metadata".into()))?;
            read_sealed_segment_bytes(root, session_id, state.log_bytes, seg, log_file)
        }
    }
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
    if log_file.is_none() {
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
        let actual_len = metadata.len();
        if actual_len < committed_log_bytes {
            return Err(StoreError::Corrupt(
                "session .log.zst file is shorter than committed log_bytes".into(),
            ));
        }
        *log_file = Some((file, actual_len));
    }
    let (file, actual_len) = log_file.as_mut().expect("opened log file");
    if end_offset > *actual_len {
        return Err(StoreError::Corrupt(
            "segment byte range exceeds physical .log.zst length".into(),
        ));
    }
    file.seek(SeekFrom::Start(seg.byte_offset))
        .map_err(io_error)?;
    let mut compressed = vec![0_u8; seg.byte_len as usize];
    file.read_exact(&mut compressed).map_err(|error| {
        if error.kind() == std::io::ErrorKind::UnexpectedEof {
            StoreError::Corrupt("truncated session .log.zst segment".into())
        } else {
            io_error(error)
        }
    })?;
    decompress_frame(&compressed, seg.raw_len as usize)
}

#[derive(Default)]
struct FrameControls {
    first_seq: u64,
    bodies: Vec<std::ops::Range<usize>>,
}

impl FrameControls {
    fn scan(raw: &[u8]) -> Result<Self> {
        let mut controls = Self::default();
        iter_frame_records(raw, |_, end, record| {
            if record.fact_watermark.is_some() {
                let seq = record.seq;
                if controls.bodies.is_empty() {
                    controls.first_seq = seq;
                }
                if seq.checked_sub(controls.first_seq) != Some(controls.bodies.len() as u64) {
                    return Err(StoreError::Corrupt(
                        "non-contiguous controls in session frame".into(),
                    ));
                }
                let body_end = end - 2; // closing envelope brace and LF
                controls.bodies.push(body_end - record.body.len()..body_end);
            }
            Ok(())
        })?;
        Ok(controls)
    }

    fn acceptance<'a>(&mut self, raw: &'a [u8], seq: u64) -> Result<&'a str> {
        if self.bodies.is_empty() {
            *self = Self::scan(raw)?;
        }
        let body = seq
            .checked_sub(self.first_seq)
            .and_then(|index| usize::try_from(index).ok())
            .and_then(|index| self.bodies.get(index))
            .ok_or_else(|| {
                StoreError::Corrupt("missing claim acceptance control in frame".into())
            })?;
        if body.len() > MAXIMUM_SESSION_FACT_BYTES {
            return Err(StoreError::Corrupt(
                "claim acceptance control exceeds byte bound".into(),
            ));
        }
        std::str::from_utf8(&raw[body.clone()])
            .map_err(|error| StoreError::Corrupt(format!("invalid acceptance UTF-8: {error}")))
    }

    fn allocated_bytes(&self) -> usize {
        self.bodies.capacity() * size_of::<std::ops::Range<usize>>()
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

fn decode_body<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T> {
    serde_json::from_slice(body)
        .map_err(|error| StoreError::Corrupt(format!("invalid session record body: {error}")))
}

fn decode_control(record: FrameRecord<'_>, meta: ControlEntryMeta) -> Result<AgentControlRecord> {
    if record.fact_watermark != Some(meta.fact_seq())
        || record.line_bytes != meta.encoded_bytes() + control_line_overhead(meta.fact_seq())
    {
        return Err(StoreError::Corrupt(
            "control frame disagrees with index metadata".into(),
        ));
    }
    AgentControlRecord::new(record.seq, record.ms, decode_body(record.body)?)
        .map_err(|error| StoreError::Corrupt(error.to_string()))
}

fn decode_logical_fact(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    cache: &mut PagedIndexCache,
    meta: FactEntryMeta,
    record: FrameRecord<'_>,
    acceptance_json: Option<&str>,
) -> Result<SessionFact> {
    #[cfg(test)]
    FACT_BODY_DECODES.set(FACT_BODY_DECODES.get() + 1);

    let length = meta.logical_bytes();
    if length == 0
        || length > MAXIMUM_SESSION_FACT_BYTES
        || record.body.len() > MAXIMUM_SESSION_FACT_BYTES
    {
        return Err(StoreError::Corrupt(
            "session Fact exceeds byte bound".into(),
        ));
    }
    let (body, direct_frame) = if let Some(expected_acceptance) = meta.acceptance_control_seq() {
        let ReferencedFact::InputMessageClaimed {
            turn_id,
            step_id,
            accepted_control_seq,
        }: ReferencedFact = decode_body(record.body)?;
        if accepted_control_seq != expected_acceptance {
            return Err(StoreError::Corrupt(
                "claim acceptance coordinate differs".into(),
            ));
        }
        let acceptance = acceptance_json
            .ok_or_else(|| StoreError::Corrupt("claim acceptance control is absent".into()))?;
        let ClaimAcceptance::MessageAccepted { message } = decode_body(acceptance.as_bytes())?;
        let (source, content) = message.into_claimed_parts();
        (
            SessionFactBody::InputMessageClaimed {
                turn_id,
                step_id,
                source,
                content,
            },
            false,
        )
    } else {
        if record.line_bytes != length + 3 {
            return Err(StoreError::Corrupt(
                "indexed Fact length differs from its frame".into(),
            ));
        }
        (
            rsi_agent_session_protocol::with_trusted_durable_decode(|| decode_body(record.body))?,
            true,
        )
    };
    let fact = if direct_frame {
        SessionFact::from_durable_parts(record.seq, record.ms, body, length)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?
    } else {
        SessionFact::new(record.seq, record.ms, body)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?
    };
    if fact.encoded_len() != length
        || !cache.fact_turn_matches(
            connection,
            session_id,
            index,
            meta.turn_ord(),
            fact.body().turn_id(),
        )?
    {
        return Err(StoreError::Corrupt(
            "indexed Fact differs from its stored projection".into(),
        ));
    }
    Ok(fact)
}

fn is_conversation_relevant_body(body: &[u8]) -> bool {
    const PREFIXES: &[&[u8]] = &[
        br#"{"type":"turn_accepted""#,
        br#"{"type":"message_turn_accepted""#,
        br#"{"type":"input_message_claimed""#,
        br#"{"type":"model_attempt_settled""#,
        br#"{"type":"tool_intent""#,
        br#"{"type":"tool_result""#,
        br#"{"type":"turn_terminal""#,
    ];
    let trimmed = body
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .map_or(body, |index| &body[index..]);
    PREFIXES.iter().any(|prefix| trimmed.starts_with(prefix))
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum FactReadMode {
    All,
    ConversationOnly,
    HistoryReferenceOnly,
}

fn is_history_reference_body(body: &[u8]) -> bool {
    const PREFIXES: &[&[u8]] = &[
        br#"{"type":"turn_accepted""#,
        br#"{"type":"image_requested""#,
        br#"{"type":"input_message_claimed""#,
        br#"{"type":"model_attempt_settled""#,
        br#"{"type":"tool_result""#,
    ];
    let trimmed = body
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .map_or(body, |index| &body[index..]);
    PREFIXES.iter().any(|prefix| trimmed.starts_with(prefix))
}

/// Materializes an ordered slice of pre-admitted Fact sequences, decompressing each touched
/// segment at most once across paged and hot `SessionIndex` slices.
pub(super) fn read_facts_admitted(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    cache: &mut PagedIndexCache,
    seqs: &[u64],
) -> Result<Vec<SessionFact>> {
    read_facts_admitted_mode(
        root,
        connection,
        session_id,
        state,
        cache,
        seqs,
        FactReadMode::All,
    )
}

/// Materializes only conversation-relevant Facts from an admitted sequence slice,
/// skipping JSON deserialization of large internal records (`ModelIntent`, `Step*`, etc.).
pub(super) fn read_conversation_facts_admitted(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    cache: &mut PagedIndexCache,
    seqs: &[u64],
) -> Result<Vec<SessionFact>> {
    read_facts_admitted_mode(
        root,
        connection,
        session_id,
        state,
        cache,
        seqs,
        FactReadMode::ConversationOnly,
    )
}

/// Materializes only history-reference-exportable Facts while verifying frame length
/// and zero-allocation JSON syntax for skipped internal Fact records.
pub(super) fn read_history_facts_admitted(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    cache: &mut PagedIndexCache,
    seqs: &[u64],
) -> Result<Vec<SessionFact>> {
    read_facts_admitted_mode(
        root,
        connection,
        session_id,
        state,
        cache,
        seqs,
        FactReadMode::HistoryReferenceOnly,
    )
}

fn read_facts_admitted_mode(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    cache: &mut PagedIndexCache,
    seqs: &[u64],
    mode: FactReadMode,
) -> Result<Vec<SessionFact>> {
    if seqs.is_empty() {
        return Ok(Vec::new());
    }
    let mut fact_by_source: BTreeMap<SegmentSource, BTreeMap<u64, FactEntryMeta>> = BTreeMap::new();
    let mut needed_acceptances: BTreeMap<SegmentSource, BTreeSet<u64>> = BTreeMap::new();

    for &seq in seqs {
        let (meta, source) = cache.locate_fact(connection, session_id, &state.index, seq)?;
        if meta.logical_bytes() == 0 || meta.logical_bytes() > MAXIMUM_SESSION_FACT_BYTES {
            return Err(StoreError::Corrupt(
                "session Fact exceeds its byte bound".into(),
            ));
        }
        if let Some(acc_seq) = meta.acceptance_control_seq() {
            let (ctrl_meta, ctrl_source) =
                cache.locate_control(connection, session_id, &state.index, acc_seq)?;
            if ctrl_meta.encoded_bytes() > MAXIMUM_SESSION_FACT_BYTES {
                return Err(StoreError::Corrupt(
                    "claim acceptance control exceeds byte bound".into(),
                ));
            }
            if ctrl_source != source {
                needed_acceptances
                    .entry(ctrl_source)
                    .or_default()
                    .insert(acc_seq);
            }
        }
        fact_by_source.entry(source).or_default().insert(seq, meta);
    }

    let mut log_file: Option<(File, u64)> = None;
    let mut acceptance_payloads: BTreeMap<u64, String> = BTreeMap::new();
    let mut cached_frames = BTreeMap::new();

    for (ctrl_source, ctrl_seqs) in &needed_acceptances {
        let raw = read_decompressed_segment(
            root,
            connection,
            session_id,
            state,
            cache,
            *ctrl_source,
            &mut log_file,
        )?;
        let mut controls = FrameControls::default();
        for &ctrl_seq in ctrl_seqs {
            let text = controls.acceptance(&raw, ctrl_seq)?;
            acceptance_payloads.insert(ctrl_seq, text.to_owned());
        }
        if fact_by_source.contains_key(ctrl_source) {
            cached_frames.insert(*ctrl_source, (raw, controls));
        }
    }

    let mut decoded_facts: BTreeMap<u64, Option<SessionFact>> = BTreeMap::new();
    for (source, wanted) in fact_by_source {
        let (raw, mut controls) = if let Some(cached) = cached_frames.remove(&source) {
            cached
        } else {
            (
                read_decompressed_segment(
                    root,
                    connection,
                    session_id,
                    state,
                    cache,
                    source,
                    &mut log_file,
                )?,
                FrameControls::default(),
            )
        };
        iter_frame_records(&raw, |_, _, record| {
            let seq = record.seq;
            if record.fact_watermark.is_none()
                && let Some(&meta) = wanted.get(&seq)
            {
                let skip_struct = meta.acceptance_control_seq().is_none()
                    && match mode {
                        FactReadMode::All => false,
                        FactReadMode::ConversationOnly => {
                            !is_conversation_relevant_body(record.body)
                        }
                        FactReadMode::HistoryReferenceOnly => {
                            !is_history_reference_body(record.body)
                        }
                    };
                if skip_struct {
                    if record.line_bytes != meta.logical_bytes() + 3 {
                        return Err(StoreError::Corrupt(
                            "indexed Fact length differs from its frame".into(),
                        ));
                    }
                    if mode == FactReadMode::HistoryReferenceOnly {
                        serde_json::from_slice::<serde::de::IgnoredAny>(record.body).map_err(
                            |error| StoreError::Corrupt(format!("corrupt Fact JSON: {error}")),
                        )?;
                    }
                    decoded_facts.insert(seq, None);
                    return Ok(());
                }
                let acc_json = match meta.acceptance_control_seq() {
                    None => None,
                    Some(acc_seq) => {
                        if let Some(s) = acceptance_payloads.get(&acc_seq) {
                            Some(s.as_str())
                        } else {
                            Some(controls.acceptance(&raw, acc_seq)?)
                        }
                    }
                };
                let fact = decode_logical_fact(
                    connection,
                    session_id,
                    &state.index,
                    cache,
                    meta,
                    record,
                    acc_json,
                )?;
                decoded_facts.insert(seq, Some(fact));
            }
            Ok(())
        })?;
    }

    let mut out = Vec::with_capacity(if mode == FactReadMode::All {
        seqs.len()
    } else {
        seqs.len() / 2
    });
    for seq in seqs {
        let entry = decoded_facts
            .remove(seq)
            .ok_or_else(|| StoreError::Corrupt("indexed Fact missing from segment frame".into()))?;
        if let Some(fact) = entry {
            out.push(fact);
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
    let mut facts = read_facts_admitted(root, connection, session_id, &state, &mut cache, &[seq])?;
    facts
        .pop()
        .ok_or_else(|| StoreError::Corrupt("absent canonical Fact".into()))
}

pub(super) fn read_control(
    root: &Path,
    connection: &Connection,
    session: &SessionId,
    state: &SessionLogState,
    seq: u64,
    maximum: usize,
) -> Result<AgentControlRecord> {
    read_controls_admitted(
        root,
        connection,
        session,
        state,
        &mut PagedIndexCache::default(),
        &[seq],
        maximum,
    )?
    .pop()
    .map(|(record, _)| record)
    .ok_or_else(|| StoreError::Corrupt("absent canonical control".into()))
}

/// Materializes an ordered slice of pre-admitted control sequences, decompressing each touched
/// segment at most once across paged and hot `SessionIndex` slices.
pub(super) fn read_controls_admitted(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    cache: &mut PagedIndexCache,
    seqs: &[u64],
    maximum_each_bytes: usize,
) -> Result<Vec<(AgentControlRecord, u64)>> {
    if seqs.is_empty() {
        return Ok(Vec::new());
    }
    let mut by_source: BTreeMap<SegmentSource, BTreeMap<u64, ControlEntryMeta>> = BTreeMap::new();
    for &seq in seqs {
        let (meta, source) = cache.locate_control(connection, session_id, &state.index, seq)?;
        if meta.encoded_bytes() == 0 || meta.encoded_bytes() > maximum_each_bytes {
            return Err(StoreError::Corrupt(format!(
                "Agent control exceeds {maximum_each_bytes} encoded bytes"
            )));
        }
        by_source.entry(source).or_default().insert(seq, meta);
    }

    let mut log_file: Option<(File, u64)> = None;
    let mut decoded: BTreeMap<u64, (AgentControlRecord, u64)> = BTreeMap::new();
    for (source, wanted) in by_source {
        let raw = read_decompressed_segment(
            root,
            connection,
            session_id,
            state,
            cache,
            source,
            &mut log_file,
        )?;
        iter_frame_records(&raw, |_, _, record| {
            let seq = record.seq;
            if let Some(fact_seq) = record.fact_watermark
                && let Some(&meta) = wanted.get(&seq)
            {
                let parsed = decode_control(record, meta)?;
                #[cfg(test)]
                {
                    ADMITTED_CONTROL_DECODES.set(ADMITTED_CONTROL_DECODES.get() + 1);
                    ADMITTED_OBSERVER.with(|scope| {
                        if let Some(counter) = &*scope.borrow() {
                            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                    });
                }
                decoded.insert(seq, (parsed, fact_seq));
            }
            Ok(())
        })?;
    }

    seqs.iter()
        .map(|seq| {
            decoded.remove(seq).ok_or_else(|| {
                StoreError::Corrupt("missing admitted control inside segment frame".into())
            })
        })
        .collect()
}

/// Replays controls from the merged index, decompressing each contributing segment once.
pub(super) fn stream_merged_controls(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    mut visit: impl FnMut(AgentControlRecord, u64, usize) -> Result<()>,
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
        let raw = read_decompressed_segment(
            root,
            connection,
            session_id,
            state,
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
    visit: &mut impl FnMut(AgentControlRecord, u64, usize) -> Result<()>,
) -> Result<()> {
    let mut cursor = 0_usize;
    iter_frame_records(raw, |_, _, record| {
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
            visit(parsed, fact_seq, meta.encoded_bytes())?;
        }
        Ok(())
    })?;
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
    ) -> Result<&str> {
        if let Some(pos) = self.entries.iter().position(|(src, ..)| *src == source) {
            let item = self.entries.remove(pos).expect("present entry");
            self.entries.push_back(item);
        } else {
            let raw = read_decompressed_segment(
                root, connection, session_id, state, cache, source, log_file,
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
            self.entries.push_back((source, raw, controls));
        }
        let (_, raw, controls) = self.entries.back_mut().expect("frame loaded");
        controls.acceptance(raw, seq)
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
    mut visit: impl FnMut(SessionFact) -> Result<()>,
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
        let raw = read_decompressed_segment(
            root,
            connection,
            session_id,
            state,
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
    visit: &mut impl FnMut(SessionFact) -> Result<()>,
) -> Result<()> {
    let mut controls = FrameControls::default();
    let mut cursor = 0_usize;
    iter_frame_records(raw, |_, _, record| {
        if record.fact_watermark.is_none() {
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
            let acceptance_json = if let Some(acc_seq) = meta.acceptance_control_seq() {
                let (ctrl_meta, ctrl_source) =
                    cache.locate_control(connection, session_id, &state.index, acc_seq)?;
                if ctrl_meta.encoded_bytes() > MAXIMUM_SESSION_FACT_BYTES {
                    return Err(StoreError::Corrupt(
                        "claim acceptance control exceeds byte bound".into(),
                    ));
                }
                Some(if ctrl_source == source {
                    controls.acceptance(raw, acc_seq)?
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
                })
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
                acceptance_json,
            )?;
            visit(fact)?;
        }
        Ok(())
    })?;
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
/// incompressible), syncing both the file and its shard directory before SQLite publication.
pub(super) fn write_checkpoint_file(
    root: &Path,
    session_id: &SessionId,
    generation: u64,
    raw: &[u8],
) -> Result<(u32, Option<u32>)> {
    let (shard_dir, shard_path, digest) = ensure_shard_directory(root, session_id)?;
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
    let (mut file, _) = open_writable_private_file(&shard_dir, &shard_path, &name, true)?;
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
    generation: u64,
    encoded_len: usize,
    uncompressed_len: Option<usize>,
    reservation: rsi_api_protocol::ByteReservation,
) -> Result<rsi_api_protocol::RetainedBytes> {
    if encoded_len == 0 || encoded_len > max_zstd_frame_bytes(MAXIMUM_CONTEXT_CHECKPOINT_BYTES) {
        return Err(StoreError::Corrupt(
            "checkpoint encoded_bytes out of bounds".into(),
        ));
    }
    match uncompressed_len {
        Some(raw_len) => {
            if raw_len <= encoded_len || raw_len > MAXIMUM_CONTEXT_CHECKPOINT_BYTES {
                return Err(StoreError::Corrupt(
                    "checkpoint uncompressed_bytes out of bounds".into(),
                ));
            }
        }
        None => {
            if encoded_len > MAXIMUM_CONTEXT_CHECKPOINT_BYTES {
                return Err(StoreError::Corrupt(
                    "uncompressed checkpoint encoded_bytes exceeds bound".into(),
                ));
            }
        }
    }
    let path = session_checkpoint_path(root, session_id, generation);
    let (mut file, metadata) = cas::open_cas_file(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            StoreError::Corrupt("missing session checkpoint file".into())
        } else if error.kind() == std::io::ErrorKind::InvalidData {
            StoreError::Corrupt(error.to_string())
        } else {
            io_error(error)
        }
    })?;
    if metadata.len() != encoded_len as u64 {
        return Err(StoreError::Corrupt(
            "checkpoint file size differs from catalog metadata".into(),
        ));
    }
    let mut bytes = vec![0_u8; encoded_len];
    file.read_exact(&mut bytes).map_err(io_error)?;
    if let Some(raw_len) = uncompressed_len {
        let decoded = decompress_frame(&bytes, raw_len)?;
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
    let max_key = i64::try_from(
        3 + rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES + 1 + 16,
    )
    .expect("identifier bound fits SQLite INTEGER");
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
            max_key,
        ])
        .map_err(sql_error)?;
    let mut pending = Vec::new();
    while let Some(row) = rows.next().map_err(sql_error)? {
        let raw_key = row
            .get::<_, Option<String>>(0)
            .map_err(sql_error)?
            .ok_or_else(|| StoreError::Corrupt("session_id exceeds byte bound".into()))?;
        let (session_str, generation) = super::catalog_records::parse_fr_key(&raw_key)?;
        if generation == 0 && op_match.is_empty() {
            return Err(StoreError::Corrupt(
                "file reclamation generation zero requires an operation_id".into(),
            ));
        }
        let session = SessionId::new(session_str.to_owned())
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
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
mod frame_control_tests {
    use super::*;

    fn controls(records: &[(u64, &str)]) -> Vec<u8> {
        let mut raw = Vec::new();
        for &(seq, json) in records {
            writeln!(raw, r#"{{"k":"c","s":{seq},"fs":1,"ms":1,"d":{json}}}"#).unwrap();
        }
        raw
    }

    #[test]
    fn resolves_out_of_order_claims_against_the_same_frame() {
        let raw = controls(&[(31, r#"{"first":1}"#), (32, r#"{"second":2}"#)]);
        let mut frame = FrameControls::default();
        assert_eq!(frame.acceptance(&raw, 32).unwrap(), r#"{"second":2}"#);
        assert_eq!(frame.acceptance(&raw, 31).unwrap(), r#"{"first":1}"#);
        assert!(frame.acceptance(&raw, 30).is_err());
        assert!(frame.acceptance(&raw, u64::MAX).is_err());
        for invalid in [32, 34] {
            let raw = controls(&[(32, "{}"), (invalid, "{}")]);
            assert!(matches!(
                FrameControls::scan(&raw),
                Err(StoreError::Corrupt(_))
            ));
        }
    }
}
