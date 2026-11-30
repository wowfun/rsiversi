//! Per-session concatenated checksummed Zstandard `.log.zst` streams, `.ckpt.zst`
//! checkpoints, rollback/crash intent reconciliation, and compressed `SessionIndex`
//! projections for Schema 64.

use super::session_index_pages::PagedIndexCache;
use super::{
    AgentControlRecord, AgentMessage, Connection, MAXIMUM_CONTEXT_CHECKPOINT_BYTES,
    MAXIMUM_SESSION_FACT_BYTES, MAXIMUM_STORE_CONTROL_PAGE_BYTES, OptionalExtension, Path, PathBuf,
    Result, SessionFact, SessionFactBody, SessionId, StepId, StoreError, TurnId, cas, decode_u64,
    filesystem, fs, io_error, params, sql_error, sqlite_u64,
};
use rsi_agent_session_protocol::MessageDiscardReason;
use rsi_agent_store_protocol::StoreProgramHead;
use rsi_files_native_fs::{Directory, DirectoryCreationError, EntryKind};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};

/// Target uncompressed byte threshold at which active tail records coalesce into a sealed `.log.zst` frame.
pub(super) const SESSION_LOG_SEAL_BYTES: usize = 32 * 1024;
/// Individual records at or above this size are isolated into their own dedicated `.log.zst` frame
/// so byte-admitted window/suffix reads never decompress an unadmitted large payload.
pub(super) const SESSION_LOG_ISOLATE_RECORD_BYTES: usize = 8 * 1024;

/// Maximum compressed `sessions.session_index` or `session_index_pages.page_blob` size (`2 MiB`).
pub(super) const MAXIMUM_SESSION_INDEX_BLOB_BYTES: usize = 2 * 1024 * 1024;
/// Maximum uncompressed `SessionIndex` or `SessionIndexPage` JSON size (`16 MiB`).
pub(super) const MAXIMUM_SESSION_INDEX_RAW_BYTES: usize = 16 * 1024 * 1024;
/// Maximum compressed `sessions.tail_frame` blob size (`64 KiB`; raw tail is `<= 32 KiB`).
const MAXIMUM_TAIL_FRAME_BLOB_BYTES: usize = 64 * 1024;
/// Maximum uncompressed size of any single sealed segment (`32 MiB`).
// An oversized record is sealed alone, so one maximum Fact plus framing must fit.
const MAXIMUM_SEGMENT_RAW_BYTES: usize = MAXIMUM_SESSION_FACT_BYTES + 64 * 1024;
/// Maximum `.intent` file payload bytes inside `sessions/staging`.
const MAXIMUM_INTENT_FILE_BYTES: usize = 4096;
/// Bounded LRU capacity for cross-segment claimed-message control frames during `stream_facts`.
const STREAM_FACTS_CONTROL_LRU_SEGMENTS: usize = 4;
const STREAM_FACTS_CONTROL_LRU_BYTES: usize = 4 * 1024 * 1024;

pub(super) const MODEL_EFFECT_INTENT: u8 = 1;
pub(super) const MODEL_EFFECT_STARTED: u8 = 2;
pub(super) const MODEL_EFFECT_SETTLED: u8 = 4;

const RECORD_TAG_FACT: u8 = b'F';
const RECORD_TAG_CONTROL: u8 = b'C';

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
    pub terminal_prefix_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_control_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_effects: BTreeMap<String, u8>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_spilled_effects: bool,
}

/// Settled (claimed or discarded) mailbox entry retained per session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct SettledMessageEntry {
    pub message_id: String,
    pub accepted_control_seq: u64,
    pub accepted_timestamp_ms: u64,
    pub delivery: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_turn_id: Option<String>,
    pub queue_slot_id: String,
    pub queue_timestamp_ms: u64,
    pub queue_control_seq: u64,
    pub root_session_id: String,
    pub message_source: String,
    pub has_turn_options: bool,
    pub target: String,
    pub wake_required: bool,
    pub settled_control_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discarded_reason: Option<MessageDiscardReason>,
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
    let idx = segments.partition_point(|seg| {
        seg.first_fact_seq.saturating_add(seg.facts.len() as u64) <= seq
    });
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
enum ReferencedFact {
    InputMessageClaimed {
        seq: u64,
        timestamp_ms: u64,
        turn_id: TurnId,
        step_id: StepId,
        accepted_control_seq: u64,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClaimAcceptance {
    MessageAccepted { seq: u64, message: AgentMessage },
}

pub(super) fn claim_json(fact: &SessionFact, acceptance: Option<u64>) -> Result<String> {
    if let Some(accepted_control_seq) = acceptance {
        let SessionFactBody::InputMessageClaimed {
            turn_id, step_id, ..
        } = fact.body()
        else {
            return Err(StoreError::Invalid(
                "only mailbox claims can reference acceptance".into(),
            ));
        };
        super::encode_json(
            "fact",
            &ReferencedFact::InputMessageClaimed {
                seq: fact.seq(),
                timestamp_ms: fact.timestamp_ms(),
                turn_id: turn_id.clone(),
                step_id: step_id.clone(),
                accepted_control_seq,
            },
        )
    } else {
        super::encode_json("fact", fact)
    }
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

/// Raw record staged for framing into `tail_frame` or `.log.zst`.
#[derive(Clone, Debug)]
pub(super) enum RawLogRecord {
    Fact {
        seq: u64,
        meta: FactEntryMeta,
        physical_json: String,
    },
    Control {
        seq: u64,
        meta: ControlEntryMeta,
        json: String,
    },
}

impl RawLogRecord {
    pub fn framed_len(&self) -> usize {
        match self {
            Self::Fact { physical_json, .. } => 1 + 8 + 8 + 4 + 4 + physical_json.len(),
            Self::Control { json, .. } => 1 + 8 + 8 + 4 + json.len(),
        }
    }

    pub fn write_into(&self, out: &mut Vec<u8>) -> Result<()> {
        match self {
            Self::Fact {
                seq,
                meta,
                physical_json,
            } => {
                let physical_len = u32::try_from(physical_json.len())
                    .map_err(|_| StoreError::Invalid("Fact JSON exceeds u32".into()))?;
                out.push(RECORD_TAG_FACT);
                out.extend_from_slice(&seq.to_le_bytes());
                out.extend_from_slice(&meta.2.to_le_bytes());
                out.extend_from_slice(&meta.0.to_le_bytes());
                out.extend_from_slice(&physical_len.to_le_bytes());
                out.extend_from_slice(physical_json.as_bytes());
            }
            Self::Control { seq, meta, json } => {
                out.push(RECORD_TAG_CONTROL);
                out.extend_from_slice(&seq.to_le_bytes());
                out.extend_from_slice(&meta.0.to_le_bytes());
                out.extend_from_slice(&meta.1.to_le_bytes());
                out.extend_from_slice(json.as_bytes());
            }
        }
        Ok(())
    }
}

pub(super) enum BorrowedFrameRecord<'a> {
    Fact {
        seq: u64,
        acceptance: u64,
        logical_bytes: u32,
        json: &'a [u8],
    },
    Control {
        seq: u64,
        fact_seq: u64,
        encoded_bytes: u32,
        json: &'a [u8],
    },
}

pub(super) fn iter_frame_records<'a>(
    raw: &'a [u8],
    mut visit: impl FnMut(usize, usize, BorrowedFrameRecord<'a>) -> Result<()>,
) -> Result<()> {
    let mut pos = 0_usize;
    while pos < raw.len() {
        super::cold_validation::check()?;
        let start = pos;
        let tag = raw[pos];
        pos += 1;
        match tag {
            RECORD_TAG_FACT => {
                if pos + 24 > raw.len() {
                    return Err(StoreError::Corrupt(
                        "truncated Fact header in session frame".into(),
                    ));
                }
                let seq = u64::from_le_bytes(raw[pos..pos + 8].try_into().unwrap());
                let acceptance = u64::from_le_bytes(raw[pos + 8..pos + 16].try_into().unwrap());
                let logical_bytes = u32::from_le_bytes(raw[pos + 16..pos + 20].try_into().unwrap());
                let physical_len =
                    u32::from_le_bytes(raw[pos + 20..pos + 24].try_into().unwrap()) as usize;
                pos += 24;
                let end = pos
                    .checked_add(physical_len)
                    .filter(|&end| end <= raw.len())
                    .ok_or_else(|| {
                        StoreError::Corrupt("truncated Fact body in session frame".into())
                    })?;
                visit(
                    start,
                    end,
                    BorrowedFrameRecord::Fact {
                        seq,
                        acceptance,
                        logical_bytes,
                        json: &raw[pos..end],
                    },
                )?;
                pos = end;
            }
            RECORD_TAG_CONTROL => {
                if pos + 20 > raw.len() {
                    return Err(StoreError::Corrupt(
                        "truncated control header in session frame".into(),
                    ));
                }
                let seq = u64::from_le_bytes(raw[pos..pos + 8].try_into().unwrap());
                let fact_seq = u64::from_le_bytes(raw[pos + 8..pos + 16].try_into().unwrap());
                let encoded_bytes = u32::from_le_bytes(raw[pos + 16..pos + 20].try_into().unwrap());
                pos += 20;
                let len = encoded_bytes as usize;
                let end = pos
                    .checked_add(len)
                    .filter(|&end| end <= raw.len())
                    .ok_or_else(|| {
                        StoreError::Corrupt("truncated control body in session frame".into())
                    })?;
                visit(
                    start,
                    end,
                    BorrowedFrameRecord::Control {
                        seq,
                        fact_seq,
                        encoded_bytes,
                        json: &raw[pos..end],
                    },
                )?;
                pos = end;
            }
            _ => {
                return Err(StoreError::Corrupt(
                    "unknown record tag in session frame".into(),
                ));
            }
        }
    }
    Ok(())
}

/// Conservative upper bound on a valid single-frame checksummed Zstandard payload for `raw_len`.
pub(super) const fn max_zstd_frame_bytes(raw_len: usize) -> usize {
    raw_len.saturating_add(raw_len >> 7).saturating_add(512)
}

pub(super) fn validate_segment_meta(seg: &LogSegmentMeta) -> Result<()> {
    let byte_len = seg.byte_len as usize;
    let raw_len = seg.raw_len as usize;
    if byte_len == 0 || raw_len == 0 || raw_len > MAXIMUM_SEGMENT_RAW_BYTES {
        return Err(StoreError::Corrupt(
            "session log segment length out of bounds".into(),
        ));
    }
    if seg.facts.is_empty() && seg.controls.is_empty() {
        return Err(StoreError::Corrupt(
            "session log segment contains no Fact or control entries".into(),
        ));
    }
    let mut min_raw = 0_usize;
    let mut max_raw = 0_usize;
    for fact in &seg.facts {
        let len = fact.logical_bytes();
        if len == 0 || len > MAXIMUM_SESSION_FACT_BYTES {
            return Err(StoreError::Corrupt(
                "segment metadata exceeds the session Fact byte bound".into(),
            ));
        }
        min_raw = min_raw
            .checked_add(26)
            .ok_or_else(|| StoreError::Corrupt("segment minimum byte bound overflow".into()))?;
        max_raw = max_raw
            .checked_add(25_usize.saturating_add(len.max(2048)))
            .ok_or_else(|| StoreError::Corrupt("segment maximum byte bound overflow".into()))?;
    }
    for ctrl in &seg.controls {
        let len = ctrl.encoded_bytes();
        if len == 0 || len > MAXIMUM_STORE_CONTROL_PAGE_BYTES {
            return Err(StoreError::Corrupt(
                "segment control metadata exceeds byte bound".into(),
            ));
        }
        min_raw = min_raw
            .checked_add(21_usize.saturating_add(len))
            .ok_or_else(|| StoreError::Corrupt("segment minimum byte bound overflow".into()))?;
        max_raw = max_raw
            .checked_add(21_usize.saturating_add(len.max(2048)))
            .ok_or_else(|| StoreError::Corrupt("segment maximum byte bound overflow".into()))?;
    }
    if raw_len < min_raw || raw_len > max_raw.min(MAXIMUM_SEGMENT_RAW_BYTES) {
        return Err(StoreError::Corrupt(
            "segment raw_len disagrees with indexed entry byte bounds".into(),
        ));
    }
    if byte_len > max_zstd_frame_bytes(raw_len) {
        return Err(StoreError::Corrupt(
            "segment compressed byte_len exceeds Zstandard frame bound".into(),
        ));
    }
    Ok(())
}

pub(super) fn validate_tail_meta(tail: &TailMeta, tail_frame: Option<&[u8]>) -> Result<()> {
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
    if tail.facts.is_empty() && tail.controls.is_empty() {
        return Err(StoreError::Corrupt(
            "session tail has positive raw_len with no entries".into(),
        ));
    }
    let mut min_raw = 0_usize;
    let mut max_raw = 0_usize;
    for fact in &tail.facts {
        let len = fact.logical_bytes();
        if len == 0 || len > MAXIMUM_SESSION_FACT_BYTES {
            return Err(StoreError::Corrupt(
                "tail metadata exceeds the session Fact byte bound".into(),
            ));
        }
        min_raw = min_raw.saturating_add(26);
        max_raw = max_raw.saturating_add(25_usize.saturating_add(len.max(2048)));
    }
    for ctrl in &tail.controls {
        let len = ctrl.encoded_bytes();
        if len == 0 || len > MAXIMUM_STORE_CONTROL_PAGE_BYTES {
            return Err(StoreError::Corrupt(
                "tail control metadata exceeds byte bound".into(),
            ));
        }
        min_raw = min_raw.saturating_add(21_usize.saturating_add(len));
        max_raw = max_raw.saturating_add(21_usize.saturating_add(len.max(2048)));
    }
    if raw_len < min_raw || raw_len > max_raw {
        return Err(StoreError::Corrupt(
            "tail raw_len disagrees with indexed entry byte bounds".into(),
        ));
    }
    Ok(())
}

pub(super) fn compress_frame(raw: &[u8]) -> Result<Vec<u8>> {
    zstd::bulk::Compressor::new(3)
        .and_then(|mut encoder| {
            encoder.include_checksum(true)?;
            encoder.compress(raw)
        })
        .map_err(|error| StoreError::Io(format!("compressing session frame: {error}")))
}

pub(super) fn decompress_frame(frame: &[u8], expected_len: usize) -> Result<Vec<u8>> {
    if expected_len > MAXIMUM_SEGMENT_RAW_BYTES || frame.len() > max_zstd_frame_bytes(expected_len)
    {
        return Err(StoreError::Corrupt(
            "Zstandard session frame exceeds bounded allocation limit".into(),
        ));
    }
    let decoded = zstd::bulk::decompress(frame, expected_len).map_err(|error| {
        StoreError::Corrupt(format!("invalid Zstandard session frame: {error}"))
    })?;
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

/// Ensures one private child directory exists below `parent` without following links, syncing
/// both child and parent handles iff the directory was newly created (`0` fsyncs when existing).
pub(super) fn ensure_child_directory(
    parent: &Directory,
    name: &str,
    label: &str,
) -> Result<Directory> {
    let rel = Path::new(name);
    match parent.child_kind(rel) {
        Ok(EntryKind::Directory) => {
            let dir = rsi_files_native_fs::open_relative_directory_no_follow(parent, rel)
                .map_err(io_error)?;
            ensure_existing_directory_private(parent, name, &dir)?;
            Ok(dir)
        }
        Ok(_) => Err(StoreError::Invalid(format!("{label} is not a directory"))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match rsi_files_native_fs::create_directory_no_follow(parent, OsStr::new(name)) {
                Ok(child) => {
                    ensure_existing_directory_private(parent, name, &child)?;
                    child.sync_all().map_err(io_error)?;
                    parent.sync_all().map_err(io_error)?;
                    Ok(child)
                }
                Err(DirectoryCreationError::NotCreated(err))
                    if err.kind() == std::io::ErrorKind::AlreadyExists =>
                {
                    let dir = rsi_files_native_fs::open_relative_directory_no_follow(parent, rel)
                        .map_err(io_error)?;
                    ensure_existing_directory_private(parent, name, &dir)?;
                    Ok(dir)
                }
                Err(DirectoryCreationError::NotCreated(err) | DirectoryCreationError::Created(err)) => {
                    Err(io_error(err))
                }
            }
        }
        Err(error) => Err(io_error(error)),
    }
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
    let root_dir = rsi_files_native_fs::open_absolute_directory_no_follow(root).map_err(io_error)?;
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
    let full = dir_path.join(name);
    filesystem::reject_symlink_if_present(&full, "Session durable file")?;
    #[cfg(windows)]
    {
        let existed = match directory.child_kind(Path::new(name)) {
            Ok(EntryKind::File) => true,
            Ok(_) => {
                return Err(StoreError::Invalid(
                    "Session durable file is not a regular file".into(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(io_error(error)),
        };
        let file = filesystem::private_file(&full, create).map_err(io_error)?;
        Ok((file, !existed))
    }
    #[cfg(unix)]
    {
        let rel = Path::new(name);
        let mut created_new = false;
        if create {
            match rsi_files_native_fs::create_relative_private_file_no_follow(directory, rel) {
                Ok(file) => {
                    drop(file);
                    created_new = true;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(io_error(error)),
            }
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(false)
            .open(&full)
            .map_err(io_error)?;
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
    shard_dir: Directory,
    shard_path: PathBuf,
    log_name: String,
    intent_name: String,
    prev_log_bytes: u64,
}

/// RAII rollback journal & crash-intent recorder for `.log.zst` extensions across writer transactions.
pub(super) struct LogRollbackJournal {
    root: PathBuf,
    staging_dir: Option<(Directory, PathBuf)>,
    entries: BTreeMap<String, RollbackEntry>,
    committed: bool,
}

impl LogRollbackJournal {
    pub(super) fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            staging_dir: None,
            entries: BTreeMap::new(),
            committed: false,
        }
    }

    fn ensure_staging(&mut self) -> Result<&(Directory, PathBuf)> {
        if self.staging_dir.is_none() {
            let root_dir =
                rsi_files_native_fs::open_absolute_directory_no_follow(&self.root).map_err(io_error)?;
            let sessions_dir =
                ensure_child_directory(&root_dir, "sessions", "Sessions directory")?;
            let staging_dir = ensure_child_directory(
                &sessions_dir,
                "staging",
                "Session staging directory",
            )?;
            let staging_path = self.root.join("sessions").join("staging");
            self.staging_dir = Some((staging_dir, staging_path));
        }
        Ok(self.staging_dir.as_ref().expect("initialized staging dir"))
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
        {
            let (staging_dir, staging_path) = self.ensure_staging()?;
            let (mut intent_file, _) =
                open_writable_private_file(staging_dir, staging_path, &intent_name, true)?;
            intent_file.set_len(0).map_err(io_error)?;
            intent_file.seek(SeekFrom::Start(0)).map_err(io_error)?;
            intent_file
                .write_all(session_id.as_str().as_bytes())
                .map_err(io_error)?;
            intent_file.sync_all().map_err(io_error)?;
            staging_dir.sync_all().map_err(io_error)?;
        }
        self.entries.insert(
            digest.to_owned(),
            RollbackEntry {
                shard_dir: shard_clone,
                shard_path: shard_path.to_path_buf(),
                log_name: log_name.to_owned(),
                intent_name,
                prev_log_bytes,
            },
        );
        Ok(())
    }

    /// Disarms rollback after SQLite `transaction.commit()` succeeds and removes staged `.intent` markers.
    pub(super) fn commit(&mut self) {
        self.committed = true;
        if let Some((staging_dir, _)) = &self.staging_dir {
            for entry in self.entries.values() {
                let _ = staging_dir.remove_child(Path::new(&entry.intent_name));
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
        for entry in self.entries.values() {
            if entry.prev_log_bytes == 0 {
                let _ = entry.shard_dir.remove_child(Path::new(&entry.log_name));
                let _ = entry.shard_dir.sync_all();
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
        if let Some((staging_dir, _)) = &self.staging_dir {
            for entry in self.entries.values() {
                let _ = staging_dir.remove_child(Path::new(&entry.intent_name));
            }
            let _ = staging_dir.sync_all();
        }
    }
}

/// Reconciles any crash-orphaned `sessions/staging/*.intent` files against committed `sessions.log_bytes`
/// under an exclusive writer lease (`SqliteStore::open` and `SqliteStore::compact`).
pub(super) fn reconcile_staged_log_intents(root: &Path, connection: &Connection) -> Result<()> {
    let root_dir = rsi_files_native_fs::open_absolute_directory_no_follow(root).map_err(io_error)?;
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
        let Some(digest) = name_str.strip_suffix(".intent") else {
            return Err(StoreError::Corrupt(
                "unexpected file in session staging directory".into(),
            ));
        };
        cas::validate_sha256("session staging intent", digest)?;
        intent_names.push((name_str.to_owned(), digest.to_owned()));
    }
    if intent_names.is_empty() {
        return Ok(());
    }

    for (intent_name, expected_digest) in &intent_names {
        #[cfg(unix)]
        let mut intent_file =
            rsi_files_native_fs::open_relative_file_no_follow(&staging_dir, Path::new(intent_name))
                .map_err(io_error)?;
        #[cfg(windows)]
        let mut intent_file = rsi_files_native_fs::open_relative_private_file_no_follow(
            &staging_dir,
            Path::new(intent_name),
        )
        .map_err(io_error)?;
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
        let committed_log_bytes = connection
            .query_row(
                "SELECT log_bytes FROM sessions WHERE session_id = ?1",
                [session_id.as_str()],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(sql_error)?
            .map(|val| decode_u64("session log_bytes", val))
            .transpose()?
            .unwrap_or(0);

        let shard = &expected_digest[..2];
        let shard_path = root.join("sessions").join(shard);
        let log_name = format!("{expected_digest}.log.zst");
        match rsi_files_native_fs::open_relative_directory_no_follow(
            &sessions_dir,
            Path::new(shard),
        ) {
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
                        open_writable_private_file(&shard_dir, &shard_path, &log_name, false)
                            .map_err(|error| match error {
                                StoreError::Io(_)
                                    if shard_dir
                                        .child_kind(Path::new(&log_name))
                                        .is_err_and(|e| {
                                            e.kind() == std::io::ErrorKind::NotFound
                                        }) =>
                                {
                                    StoreError::Corrupt("missing committed session .log.zst".into())
                                }
                                other => other,
                            })?;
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
        staging_dir
            .remove_child(Path::new(intent_name))
            .map_err(io_error)?;
    }
    staging_dir.sync_all().map_err(io_error)?;
    Ok(())
}

#[derive(Clone, Debug)]
pub(super) struct SessionLogState {
    pub header_json: String,
    pub durable_seq: u64,
    pub control_seq: u64,
    pub fact_prefix_sha256: String,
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
    let sql = if require_live {
        "SELECT CASE WHEN length(CAST(header_json AS BLOB)) <= ?2 THEN header_json END,
                durable_seq, control_seq,
                CASE WHEN length(CAST(fact_prefix_sha256 AS BLOB)) <= 64 THEN fact_prefix_sha256 END,
                log_bytes,
                CASE WHEN octet_length(session_index) <= ?3 THEN session_index END,
                tail_frame IS NOT NULL,
                CASE WHEN tail_frame IS NOT NULL AND octet_length(tail_frame) <= ?4 THEN tail_frame END
         FROM sessions
         WHERE session_id = ?1 AND session_id NOT IN (SELECT session_id FROM session_tombstones)"
    } else {
        "SELECT CASE WHEN length(CAST(header_json AS BLOB)) <= ?2 THEN header_json END,
                durable_seq, control_seq,
                CASE WHEN length(CAST(fact_prefix_sha256 AS BLOB)) <= 64 THEN fact_prefix_sha256 END,
                log_bytes,
                CASE WHEN octet_length(session_index) <= ?3 THEN session_index END,
                tail_frame IS NOT NULL,
                CASE WHEN tail_frame IS NOT NULL AND octet_length(tail_frame) <= ?4 THEN tail_frame END
         FROM sessions
         WHERE session_id = ?1"
    };
    let row = connection
        .query_row(
            sql,
            params![
                session_id.as_str(),
                i64::try_from(rsi_agent_session_protocol::MAXIMUM_SESSION_HEADER_BYTES)
                    .expect("header bound fits SQLite INTEGER"),
                i64::try_from(MAXIMUM_SESSION_INDEX_BLOB_BYTES).expect("bounded index"),
                i64::try_from(MAXIMUM_TAIL_FRAME_BLOB_BYTES).expect("bounded tail"),
            ],
            |row| {
                let index = match row.get_ref(5)? {
                    rusqlite::types::ValueRef::Blob(bytes) => Some(decode_session_index(bytes)),
                    rusqlite::types::ValueRef::Null => None,
                    _ => Some(Err(StoreError::Corrupt(
                        "session_index is not BLOB".into(),
                    ))),
                };
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, i64>(4)?,
                    index,
                    row.get::<_, bool>(6)?,
                    row.get::<_, Option<Vec<u8>>>(7)?,
                ))
            },
        )
        .optional()
        .map_err(sql_error)?
        .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
    let header_json = row
        .0
        .ok_or_else(|| StoreError::Corrupt("session header exceeds byte bound".into()))?;
    let durable_seq = decode_u64("durable sequence", row.1)?;
    let control_seq = decode_u64("control sequence", row.2)?;
    let fact_prefix_sha256 = row
        .3
        .ok_or_else(|| StoreError::Corrupt("Fact-prefix digest exceeds byte bound".into()))?;
    let log_bytes = decode_u64("session log byte watermark", row.4)?;
    let index = row
        .5
        .ok_or_else(|| StoreError::Corrupt("session_index exceeds byte bound".into()))??;
    let has_tail = row.6;
    let tail_frame = row.7;
    if has_tail && tail_frame.is_none() {
        return Err(StoreError::Corrupt(
            "tail_frame exceeds byte bound".into(),
        ));
    }
    validate_tail_meta(&index.tail, tail_frame.as_deref())?;
    Ok(SessionLogState {
        header_json,
        durable_seq,
        control_seq,
        fact_prefix_sha256,
        log_bytes,
        index,
        tail_frame,
    })
}

struct ChunkItem {
    bytes: Vec<u8>,
    fact: Option<(u64, FactEntryMeta)>,
    control: Option<(u64, ControlEntryMeta)>,
}

struct BuiltChunk {
    raw: Vec<u8>,
    first_fact_seq: u64,
    facts: Vec<FactEntryMeta>,
    first_control_seq: u64,
    controls: Vec<ControlEntryMeta>,
    isolated: bool,
}

impl BuiltChunk {
    fn new(first_fact_seq: u64, first_control_seq: u64) -> Self {
        Self {
            raw: Vec::new(),
            first_fact_seq,
            facts: Vec::new(),
            first_control_seq,
            controls: Vec::new(),
            isolated: false,
        }
    }

    fn is_empty(&self) -> bool {
        self.raw.is_empty()
    }

    fn push(
        &mut self,
        item: ChunkItem,
        isolated: bool,
        running_fact: &mut u64,
        running_control: &mut u64,
    ) -> Result<()> {
        self.raw.extend_from_slice(&item.bytes);
        if let Some((seq, meta)) = item.fact {
            if seq != *running_fact {
                return Err(StoreError::Corrupt(
                    "noncontiguous Fact sequence while sealing session chunk".into(),
                ));
            }
            self.facts.push(meta);
            *running_fact += 1;
        }
        if let Some((seq, meta)) = item.control {
            if seq != *running_control {
                return Err(StoreError::Corrupt(
                    "noncontiguous control sequence while sealing session chunk".into(),
                ));
            }
            self.controls.push(meta);
            *running_control += 1;
        }
        self.isolated = isolated;
        Ok(())
    }
}

pub(super) fn header_frame_raw(header_json: &str) -> Vec<u8> {
    let mut raw = Vec::with_capacity(3 + header_json.len());
    raw.extend_from_slice(b"H\t");
    raw.extend_from_slice(header_json.as_bytes());
    raw.push(b'\n');
    raw
}

/// Pre-compressed sealed `.log.zst` frames ready to be durably written and synced to disk
/// after SQLite/index validation succeeds.
pub(super) struct PendingLogWrite {
    session_id: SessionId,
    prev_log_bytes: u64,
    frames: Vec<Vec<u8>>,
}

impl PendingLogWrite {
    pub(super) fn flush_to_disk(
        self,
        root: &Path,
        journal: &mut LogRollbackJournal,
    ) -> Result<()> {
        if self.frames.is_empty() {
            return Ok(());
        }
        let (shard_dir, shard_path, digest) = ensure_shard_directory(root, &self.session_id)?;
        let log_name = format!("{digest}.log.zst");
        let existing_len = match shard_dir.child_kind(Path::new(&log_name)) {
            Ok(EntryKind::File) => {
                #[cfg(unix)]
                let f =
                    rsi_files_native_fs::open_relative_file_no_follow(&shard_dir, Path::new(&log_name))
                        .map_err(io_error)?;
                #[cfg(windows)]
                let f = rsi_files_native_fs::open_relative_private_file_no_follow(
                    &shard_dir,
                    Path::new(&log_name),
                )
                .map_err(io_error)?;
                f.metadata().map_err(io_error)?.len()
            }
            Ok(_) => {
                return Err(StoreError::Corrupt(
                    "session .log.zst entry is not a regular file".into(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if self.prev_log_bytes > 0 {
                    return Err(StoreError::Corrupt(
                        "missing session .log.zst for positive catalog watermark".into(),
                    ));
                }
                0
            }
            Err(error) => return Err(io_error(error)),
        };

        journal.record_before_extend(
            &self.session_id,
            &shard_dir,
            &shard_path,
            &digest,
            &log_name,
            self.prev_log_bytes,
            existing_len,
        )?;

        let (mut file, created_new) =
            open_writable_private_file(&shard_dir, &shard_path, &log_name, true)?;
        let current_len = file.metadata().map_err(io_error)?.len();
        if current_len < self.prev_log_bytes {
            return Err(StoreError::Corrupt(
                "session log file is shorter than its committed catalog watermark".into(),
            ));
        }
        if current_len > self.prev_log_bytes {
            file.set_len(self.prev_log_bytes).map_err(io_error)?;
        }
        file.seek(SeekFrom::Start(self.prev_log_bytes))
            .map_err(io_error)?;
        for frame in &self.frames {
            file.write_all(frame).map_err(io_error)?;
        }
        file.sync_all().map_err(io_error)?;
        if self.prev_log_bytes == 0 || created_new {
            shard_dir.sync_all().map_err(io_error)?;
        }
        Ok(())
    }
}

fn prepare_sealed_chunks_in_memory(
    session_id: &SessionId,
    header_json: &str,
    log_bytes: &mut u64,
    segments: &mut Vec<LogSegmentMeta>,
    chunks: &[BuiltChunk],
) -> Result<Option<PendingLogWrite>> {
    if chunks.is_empty() {
        return Ok(None);
    }
    let prev_log_bytes = *log_bytes;
    let mut frames = Vec::with_capacity(chunks.len() + usize::from(prev_log_bytes == 0));
    if *log_bytes == 0 {
        let frame0 = compress_frame(&header_frame_raw(header_json))?;
        *log_bytes = frame0.len() as u64;
        frames.push(frame0);
    }
    for chunk in chunks {
        let compressed = compress_frame(&chunk.raw)?;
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
            facts: chunk.facts.clone(),
            first_control_seq: chunk.first_control_seq,
            controls: chunk.controls.clone(),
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
    session_id: &SessionId,
    header_json: &str,
    log_bytes: &mut u64,
    index: &mut SessionIndex,
    tail_frame: &mut Option<Vec<u8>>,
    records: Vec<RawLogRecord>,
    force_seal: bool,
) -> Result<Option<PendingLogWrite>> {
    validate_tail_meta(&index.tail, tail_frame.as_deref())?;
    let next_fact_seq = index.fact_count()? + 1;
    let next_control_seq = index.control_count()? + 1;

    let added_raw: usize = records.iter().map(RawLogRecord::framed_len).sum();
    let has_large = records
        .iter()
        .any(|record| record.framed_len() >= SESSION_LOG_ISOLATE_RECORD_BYTES);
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
            record.write_into(&mut raw)?;
            match record {
                RawLogRecord::Fact { seq, meta, .. } => {
                    if seq != expected_f {
                        return Err(StoreError::Corrupt(
                            "noncontiguous Fact sequence in session tail".into(),
                        ));
                    }
                    index.tail.facts.push(meta);
                    expected_f += 1;
                }
                RawLogRecord::Control { seq, meta, .. } => {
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

    let (mut running_fact, mut running_control) = match index.segments.last() {
        Some(seg) => (
            seg.first_fact_seq.saturating_add(seg.facts.len() as u64),
            seg.first_control_seq
                .saturating_add(seg.controls.len() as u64),
        ),
        None => (index.base_fact_seq + 1, index.base_control_seq + 1),
    };

    let mut items = Vec::new();
    if let Some(frame) = tail_frame.take() {
        let raw = decompress_frame(&frame, existing_len)?;
        let mut fact_idx = 0_usize;
        let mut control_idx = 0_usize;
        iter_frame_records(&raw, |start, end, record| {
            match record {
                BorrowedFrameRecord::Fact { seq, .. } => {
                    let meta = *index
                        .tail
                        .facts
                        .get(fact_idx)
                        .ok_or_else(|| StoreError::Corrupt("tail Fact metadata mismatch".into()))?;
                    fact_idx += 1;
                    items.push(ChunkItem {
                        bytes: raw[start..end].to_vec(),
                        fact: Some((seq, meta)),
                        control: None,
                    });
                }
                BorrowedFrameRecord::Control { seq, .. } => {
                    let meta = *index.tail.controls.get(control_idx).ok_or_else(|| {
                        StoreError::Corrupt("tail control metadata mismatch".into())
                    })?;
                    control_idx += 1;
                    items.push(ChunkItem {
                        bytes: raw[start..end].to_vec(),
                        fact: None,
                        control: Some((seq, meta)),
                    });
                }
            }
            Ok(())
        })?;
        if fact_idx != index.tail.facts.len() || control_idx != index.tail.controls.len() {
            return Err(StoreError::Corrupt(
                "tail_frame record count disagrees with tail metadata".into(),
            ));
        }
        index.tail = TailMeta::default();
    }

    for record in records {
        let mut bytes = Vec::with_capacity(record.framed_len());
        record.write_into(&mut bytes)?;
        match record {
            RawLogRecord::Fact { seq, meta, .. } => items.push(ChunkItem {
                bytes,
                fact: Some((seq, meta)),
                control: None,
            }),
            RawLogRecord::Control { seq, meta, .. } => items.push(ChunkItem {
                bytes,
                fact: None,
                control: Some((seq, meta)),
            }),
        }
    }

    if items.is_empty() {
        return Ok(None);
    }

    let mut chunks: Vec<BuiltChunk> = Vec::new();
    let mut current = BuiltChunk::new(running_fact, running_control);
    for item in items {
        let len = item.bytes.len();
        if len >= SESSION_LOG_ISOLATE_RECORD_BYTES {
            if !current.is_empty() {
                chunks.push(std::mem::replace(
                    &mut current,
                    BuiltChunk::new(running_fact, running_control),
                ));
            }
            let mut isolated = BuiltChunk::new(running_fact, running_control);
            isolated.push(item, true, &mut running_fact, &mut running_control)?;
            chunks.push(isolated);
            current = BuiltChunk::new(running_fact, running_control);
        } else {
            if !current.is_empty() && current.raw.len() + len >= SESSION_LOG_SEAL_BYTES {
                chunks.push(std::mem::replace(
                    &mut current,
                    BuiltChunk::new(running_fact, running_control),
                ));
            }
            current.push(item, false, &mut running_fact, &mut running_control)?;
        }
    }
    if !current.is_empty() {
        chunks.push(current);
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
        session_id,
        header_json,
        log_bytes,
        &mut index.segments,
        &chunks,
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

fn seal_one_session_in_tx(
    tx: &Connection,
    root: &Path,
    session_id: &SessionId,
    journal: &mut LogRollbackJournal,
) -> Result<bool> {
    let mut state = match load_any_session_log_state(tx, session_id) {
        Ok(state) => state,
        Err(StoreError::NotFound(_)) => return Ok(false),
        Err(error) => return Err(error),
    };
    if state.tail_frame.is_none() {
        return Ok(false);
    }
    let pending_write = append_records_to_state(
        session_id,
        &state.header_json,
        &mut state.log_bytes,
        &mut state.index,
        &mut state.tail_frame,
        Vec::new(),
        true,
    )?;
    let encoded_index = super::session_index_pages::spill_and_encode_session_index(
        tx,
        session_id,
        &mut state.index,
    )?;
    tx.execute(
        "UPDATE sessions SET log_bytes = ?2, session_index = ?3, tail_frame = NULL WHERE session_id = ?1",
        params![
            session_id.as_str(),
            sqlite_u64("session log bytes", state.log_bytes)?,
            encoded_index,
        ],
    )
    .map_err(sql_error)?;
    if let Some(write) = pending_write {
        write.flush_to_disk(root, journal)?;
    }
    Ok(true)
}

/// Seals every session's unsealed `tail_frame` into its `.log.zst` file in bounded keyset batches
/// before clean close or compaction.
pub(super) fn seal_all_open_tails(connection: &mut Connection, root: &Path) -> Result<usize> {
    let mut total_sealed = 0_usize;
    let mut after = String::new();
    let max_id = i64::try_from(rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES)
        .expect("identifier bound fits SQLite INTEGER");
    loop {
        let batch_ids: Vec<SessionId> = {
            let mut stmt = connection
                .prepare(
                    "SELECT CASE WHEN length(CAST(session_id AS BLOB)) <= ?2 THEN session_id END
                     FROM sessions
                     WHERE tail_frame IS NOT NULL AND session_id > ?1
                     ORDER BY session_id
                     LIMIT 64",
                )
                .map_err(sql_error)?;
            let mut rows = stmt.query(params![after.as_str(), max_id]).map_err(sql_error)?;
            let mut out = Vec::new();
            while let Some(row) = rows.next().map_err(sql_error)? {
                let raw = row
                    .get::<_, Option<String>>(0)
                    .map_err(sql_error)?
                    .ok_or_else(|| {
                        StoreError::Corrupt("session_id exceeds identifier byte bound".into())
                    })?;
                out.push(
                    SessionId::new(raw)
                        .map_err(|error| StoreError::Corrupt(error.to_string()))?,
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
        let mut batch_sealed = 0_usize;
        for session_id in &batch_ids {
            if seal_one_session_in_tx(&tx, root, session_id, &mut journal)? {
                batch_sealed += 1;
            }
        }
        if batch_sealed > 0 {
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
            validate_tail_meta(&state.index.tail, state.tail_frame.as_deref())?;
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
                .cloned()
                .ok_or_else(|| StoreError::Corrupt("missing paged segment metadata".into()))?;
            read_sealed_segment_bytes(root, session_id, state.log_bytes, &seg, log_file)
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

fn extract_claim_acceptance_json<'a>(raw: &'a [u8], target_seq: u64) -> Result<&'a str> {
    let mut found = None;
    iter_frame_records(raw, |_, _, record| {
        if let BorrowedFrameRecord::Control {
            seq,
            encoded_bytes,
            json,
            ..
        } = record
            && seq == target_seq
        {
            if encoded_bytes as usize > MAXIMUM_SESSION_FACT_BYTES
                || json.len() != encoded_bytes as usize
            {
                return Err(StoreError::Corrupt(
                    "claim acceptance control exceeds byte bound".into(),
                ));
            }
            let text = std::str::from_utf8(json)
                .map_err(|error| StoreError::Corrupt(format!("invalid acceptance UTF-8: {error}")))?;
            found = Some(text);
        }
        Ok(())
    })?;
    found.ok_or_else(|| StoreError::Corrupt("missing claim acceptance control in frame".into()))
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

fn decode_logical_fact_with_turn(
    expected_turn: Option<&str>,
    expected_seq: u64,
    expected_meta: FactEntryMeta,
    frame_acceptance: u64,
    frame_logical_bytes: u32,
    physical_bytes: &[u8],
    acceptance_json: Option<&str>,
) -> Result<SessionFact> {
    #[cfg(test)]
    FACT_BODY_DECODES.set(FACT_BODY_DECODES.get() + 1);

    let length = expected_meta.logical_bytes();
    if length == 0
        || length > MAXIMUM_SESSION_FACT_BYTES
        || frame_logical_bytes != expected_meta.0
        || frame_acceptance != expected_meta.2
        || physical_bytes.len() > MAXIMUM_SESSION_FACT_BYTES
    {
        return Err(StoreError::Corrupt(
            "session Fact metadata disagrees with frame header".into(),
        ));
    }
    let physical_str = std::str::from_utf8(physical_bytes)
        .map_err(|error| StoreError::Corrupt(format!("invalid Fact UTF-8: {error}")))?;
    let fact = if let Some(expected_acceptance) = expected_meta.acceptance_control_seq() {
        let record: ReferencedFact = cas::decode_projected_json(
            "referenced Fact",
            (
                i64::try_from(physical_str.len()).expect("bounded physical Fact"),
                Some(physical_str),
            ),
            MAXIMUM_SESSION_FACT_BYTES,
        )?;
        let ReferencedFact::InputMessageClaimed {
            seq,
            timestamp_ms,
            turn_id,
            step_id,
            accepted_control_seq,
        } = record;
        if accepted_control_seq != expected_acceptance {
            return Err(StoreError::Corrupt(
                "claim acceptance coordinate differs".into(),
            ));
        }
        let acceptance_str = acceptance_json
            .ok_or_else(|| StoreError::Corrupt("claim acceptance control is absent".into()))?;
        let ClaimAcceptance::MessageAccepted {
            seq: control_seq,
            message,
        } = cas::decode_projected_json(
            "claim acceptance",
            (
                i64::try_from(acceptance_str.len()).expect("bounded acceptance"),
                Some(acceptance_str),
            ),
            MAXIMUM_SESSION_FACT_BYTES,
        )?;
        if control_seq != accepted_control_seq {
            return Err(StoreError::Corrupt(
                "claim acceptance sequence differs".into(),
            ));
        }
        let (source, content) = message.into_claimed_parts();
        SessionFact::new(
            seq,
            timestamp_ms,
            SessionFactBody::InputMessageClaimed {
                turn_id,
                step_id,
                source,
                content,
            },
        )
        .map_err(|error| StoreError::Corrupt(error.to_string()))?
    } else {
        cas::decode_projected_json(
            "session Fact",
            (
                i64::try_from(physical_str.len()).expect("bounded Fact"),
                Some(physical_str),
            ),
            MAXIMUM_SESSION_FACT_BYTES,
        )?
    };

    if fact.seq() != expected_seq
        || fact.encoded_len() != length
        || fact.body().turn_id().map(TurnId::as_str) != expected_turn
    {
        return Err(StoreError::Corrupt(
            "indexed Fact differs from its stored projection".into(),
        ));
    }
    Ok(fact)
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
    if seqs.is_empty() {
        return Ok(Vec::new());
    }
    let mut fact_by_source: BTreeMap<SegmentSource, BTreeMap<u64, (FactEntryMeta, Option<String>)>> =
        BTreeMap::new();
    let mut needed_acceptances: BTreeMap<SegmentSource, BTreeSet<u64>> = BTreeMap::new();

    for &seq in seqs {
        let (meta, source) = cache.locate_fact(connection, session_id, &state.index, seq)?;
        if meta.logical_bytes() == 0 || meta.logical_bytes() > MAXIMUM_SESSION_FACT_BYTES {
            return Err(StoreError::Corrupt(
                "session Fact exceeds its byte bound".into(),
            ));
        }
        let expected_turn = match meta.turn_ord() {
            None => None,
            Some(ord) => Some(cache.turn_id_for_ord(
                connection,
                session_id,
                &state.index,
                ord,
            )?),
        };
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
        fact_by_source
            .entry(source)
            .or_default()
            .insert(seq, (meta, expected_turn));
    }

    let mut log_file: Option<(File, u64)> = None;
    let mut acceptance_payloads: BTreeMap<u64, String> = BTreeMap::new();
    let mut cached_frames: BTreeMap<SegmentSource, Vec<u8>> = BTreeMap::new();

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
        for &ctrl_seq in ctrl_seqs {
            let text = extract_claim_acceptance_json(&raw, ctrl_seq)?;
            acceptance_payloads.insert(ctrl_seq, text.to_owned());
        }
        if fact_by_source.contains_key(ctrl_source) {
            cached_frames.insert(*ctrl_source, raw);
        }
    }

    let mut decoded_facts: BTreeMap<u64, SessionFact> = BTreeMap::new();
    for (source, wanted) in fact_by_source {
        let raw = if let Some(cached) = cached_frames.remove(&source) {
            cached
        } else {
            read_decompressed_segment(
                root,
                connection,
                session_id,
                state,
                cache,
                source,
                &mut log_file,
            )?
        };
        iter_frame_records(&raw, |_, _, record| {
            if let BorrowedFrameRecord::Fact {
                seq,
                acceptance,
                logical_bytes,
                json,
            } = record
                && let Some((meta, expected_turn)) = wanted.get(&seq)
            {
                let acc_json = match meta.acceptance_control_seq() {
                    None => None,
                    Some(acc_seq) => {
                        if let Some(s) = acceptance_payloads.get(&acc_seq) {
                            Some(s.as_str())
                        } else {
                            Some(extract_claim_acceptance_json(&raw, acc_seq)?)
                        }
                    }
                };
                let fact = decode_logical_fact_with_turn(
                    expected_turn.as_deref(),
                    seq,
                    *meta,
                    acceptance,
                    logical_bytes,
                    json,
                    acc_json,
                )?;
                decoded_facts.insert(seq, fact);
            }
            Ok(())
        })?;
        if wanted.keys().any(|seq| !decoded_facts.contains_key(seq)) {
            return Err(StoreError::Corrupt(
                "missing admitted Fact inside segment frame".into(),
            ));
        }
    }

    seqs.iter()
        .map(|seq| {
            decoded_facts
                .remove(seq)
                .ok_or_else(|| StoreError::Corrupt("missing decoded Fact".into()))
        })
        .collect()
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
            if let BorrowedFrameRecord::Control {
                seq,
                fact_seq,
                encoded_bytes,
                json,
            } = record
                && let Some(&meta) = wanted.get(&seq)
            {
                if fact_seq != meta.fact_seq()
                    || encoded_bytes != meta.1
                    || json.len() != meta.encoded_bytes()
                {
                    return Err(StoreError::Corrupt(
                        "control frame header disagrees with index metadata".into(),
                    ));
                }
                let text = std::str::from_utf8(json).map_err(|error| {
                    StoreError::Corrupt(format!("invalid control UTF-8: {error}"))
                })?;
                let parsed: AgentControlRecord = cas::decode_projected_json(
                    "Agent control record",
                    (
                        i64::try_from(meta.encoded_bytes()).expect("bounded control"),
                        Some(text),
                    ),
                    maximum_each_bytes,
                )?;
                if parsed.seq() != seq {
                    return Err(StoreError::Corrupt(
                        "control row and record sequence disagree".into(),
                    ));
                }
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
        if wanted.keys().any(|seq| !decoded.contains_key(seq)) {
            return Err(StoreError::Corrupt(
                "missing admitted control inside segment frame".into(),
            ));
        }
    }

    seqs.iter()
        .map(|seq| {
            decoded
                .remove(seq)
                .ok_or_else(|| StoreError::Corrupt("missing decoded control".into()))
        })
        .collect()
}

/// Streams all canonical controls of a session in ascending sequence order across paged and hot
/// segments, decompressing each segment at most once.
pub(super) fn stream_controls(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    mut visit: impl FnMut(AgentControlRecord, u64, usize) -> Result<()>,
) -> Result<()> {
    let mut log_file: Option<(File, u64)> = None;
    let mut cache = PagedIndexCache::default();

    for page_seq in 0..state.index.page_count {
        let seg_count = cache
            .get_or_load_page_by_seq(connection, session_id, state.index.page_count, page_seq)?
            .segments
            .len();
        for seg_idx in 0..seg_count {
            let (first_seq, metas) = {
                let page = cache.get_or_load_page_by_seq(
                    connection,
                    session_id,
                    state.index.page_count,
                    page_seq,
                )?;
                let seg = &page.segments[seg_idx];
                (seg.first_control_seq, seg.controls.clone())
            };
            if metas.is_empty() {
                continue;
            }
            let raw = read_decompressed_segment(
                root,
                connection,
                session_id,
                state,
                &mut cache,
                SegmentSource::Paged { page_seq, seg_idx },
                &mut log_file,
            )?;
            decode_streamed_control_frame(&raw, first_seq, &metas, &mut visit)?;
        }
    }

    let hot_sources = (0..state.index.segments.len())
        .map(SegmentSource::Sealed)
        .chain((!state.index.tail.is_empty()).then_some(SegmentSource::Tail));

    for source in hot_sources {
        let (first_seq, metas): (u64, &[ControlEntryMeta]) = match source {
            SegmentSource::Sealed(idx) => {
                let seg = &state.index.segments[idx];
                (seg.first_control_seq, &seg.controls)
            }
            SegmentSource::Tail => (state.index.tail.first_control_seq, &state.index.tail.controls),
            SegmentSource::Paged { .. } => unreachable!(),
        };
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
        if let BorrowedFrameRecord::Control {
            seq,
            fact_seq,
            encoded_bytes,
            json,
        } = record
        {
            let meta = *metas.get(cursor).ok_or_else(|| {
                StoreError::Corrupt("extra control record in segment frame".into())
            })?;
            let expected_seq = first_seq + cursor as u64;
            cursor += 1;
            if seq != expected_seq
                || fact_seq != meta.fact_seq()
                || encoded_bytes != meta.1
                || meta.encoded_bytes() > MAXIMUM_STORE_CONTROL_PAGE_BYTES
                || json.len() != meta.encoded_bytes()
            {
                return Err(StoreError::Corrupt(
                    "control stream coordinates disagree with segment metadata".into(),
                ));
            }
            let text = std::str::from_utf8(json).map_err(|error| {
                StoreError::Corrupt(format!("invalid control UTF-8: {error}"))
            })?;
            let parsed: AgentControlRecord = cas::decode_projected_json(
                "Agent control record",
                (
                    i64::try_from(meta.encoded_bytes()).expect("bounded control"),
                    Some(text),
                ),
                MAXIMUM_STORE_CONTROL_PAGE_BYTES,
            )?;
            if parsed.seq() != expected_seq {
                return Err(StoreError::Corrupt(
                    "control sequence differs from its canonical row".into(),
                ));
            }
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
    entries: VecDeque<(SegmentSource, Vec<u8>)>,
    total_bytes: usize,
}

impl ControlSegmentLru {
    #[allow(clippy::too_many_arguments)]
    fn get_or_load<'a>(
        &'a mut self,
        root: &Path,
        connection: &Connection,
        session_id: &SessionId,
        state: &SessionLogState,
        cache: &mut PagedIndexCache,
        source: SegmentSource,
        log_file: &mut Option<(File, u64)>,
    ) -> Result<&'a [u8]> {
        if let Some(pos) = self.entries.iter().position(|(src, _)| *src == source) {
            let item = self.entries.remove(pos).expect("present entry");
            self.entries.push_back(item);
            return Ok(self.entries.back().expect("pushed entry").1.as_slice());
        }
        let raw = read_decompressed_segment(
            root,
            connection,
            session_id,
            state,
            cache,
            source,
            log_file,
        )?;
        let len = raw.len();
        while !self.entries.is_empty()
            && (self.entries.len() >= STREAM_FACTS_CONTROL_LRU_SEGMENTS
                || self.total_bytes.saturating_add(len) > STREAM_FACTS_CONTROL_LRU_BYTES)
        {
            if let Some((_, evicted)) = self.entries.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.len());
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(len);
        self.entries.push_back((source, raw));
        Ok(self.entries.back().expect("pushed entry").1.as_slice())
    }
}

/// Streams all canonical logical Facts of a session in ascending sequence order, resolving
/// referenced mailbox claims on demand via same-frame borrowing or a bounded `<= 4` segment /
/// `<= 4 MiB` control-segment LRU.
pub(super) fn stream_facts(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    mut visit: impl FnMut(SessionFact) -> Result<()>,
) -> Result<()> {
    let mut log_file: Option<(File, u64)> = None;
    let mut cache = PagedIndexCache::default();
    let mut ctrl_lru = ControlSegmentLru::default();

    for page_seq in 0..state.index.page_count {
        let seg_count = cache
            .get_or_load_page_by_seq(connection, session_id, state.index.page_count, page_seq)?
            .segments
            .len();
        for seg_idx in 0..seg_count {
            let source = SegmentSource::Paged { page_seq, seg_idx };
            let (first_seq, metas) = {
                let page = cache.get_or_load_page_by_seq(
                    connection,
                    session_id,
                    state.index.page_count,
                    page_seq,
                )?;
                let seg = &page.segments[seg_idx];
                (seg.first_fact_seq, seg.facts.clone())
            };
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
                &metas,
                &mut visit,
            )?;
        }
    }

    let hot_sources = (0..state.index.segments.len())
        .map(SegmentSource::Sealed)
        .chain((!state.index.tail.is_empty()).then_some(SegmentSource::Tail));

    for source in hot_sources {
        let (first_seq, metas): (u64, &[FactEntryMeta]) = match source {
            SegmentSource::Sealed(idx) => {
                let seg = &state.index.segments[idx];
                (seg.first_fact_seq, &seg.facts)
            }
            SegmentSource::Tail => (state.index.tail.first_fact_seq, &state.index.tail.facts),
            SegmentSource::Paged { .. } => unreachable!(),
        };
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
    let mut cursor = 0_usize;
    iter_frame_records(raw, |_, _, record| {
        if let BorrowedFrameRecord::Fact {
            seq,
            acceptance,
            logical_bytes,
            json,
        } = record
        {
            let meta = *metas.get(cursor).ok_or_else(|| {
                StoreError::Corrupt("extra Fact record in segment frame".into())
            })?;
            let expected_seq = first_seq + cursor as u64;
            cursor += 1;
            if seq != expected_seq {
                return Err(StoreError::Corrupt(
                    "Fact sequence differs from its contiguous durable row".into(),
                ));
            }
            let expected_turn = match meta.turn_ord() {
                None => None,
                Some(ord) => Some(cache.turn_id_for_ord(
                    connection,
                    session_id,
                    &state.index,
                    ord,
                )?),
            };
            let fact = if let Some(acc_seq) = meta.acceptance_control_seq() {
                let (ctrl_meta, ctrl_source) =
                    cache.locate_control(connection, session_id, &state.index, acc_seq)?;
                if ctrl_meta.encoded_bytes() > MAXIMUM_SESSION_FACT_BYTES {
                    return Err(StoreError::Corrupt(
                        "claim acceptance control exceeds byte bound".into(),
                    ));
                }
                if ctrl_source == source {
                    let acc_json = extract_claim_acceptance_json(raw, acc_seq)?;
                    decode_logical_fact_with_turn(
                        expected_turn.as_deref(),
                        expected_seq,
                        meta,
                        acceptance,
                        logical_bytes,
                        json,
                        Some(acc_json),
                    )?
                } else {
                    let ctrl_raw = ctrl_lru.get_or_load(
                        root,
                        connection,
                        session_id,
                        state,
                        cache,
                        ctrl_source,
                        log_file,
                    )?;
                    let acc_json = extract_claim_acceptance_json(ctrl_raw, acc_seq)?;
                    decode_logical_fact_with_turn(
                        expected_turn.as_deref(),
                        expected_seq,
                        meta,
                        acceptance,
                        logical_bytes,
                        json,
                        Some(acc_json),
                    )?
                }
            } else {
                decode_logical_fact_with_turn(
                    expected_turn.as_deref(),
                    expected_seq,
                    meta,
                    acceptance,
                    logical_bytes,
                    json,
                    None,
                )?
            };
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
    session_id: &SessionId,
    expected_header_json: &str,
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
    let first_seg = all_segments.first().ok_or_else(|| {
        StoreError::Corrupt("positive log_bytes has no sealed segments".into())
    })?;
    let expected_raw = header_frame_raw(expected_header_json);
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReclaimFileKind {
    Log,
    Ckpt,
}

impl ReclaimFileKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Log => "log",
            Self::Ckpt => "ckpt",
        }
    }

    pub fn from_str(raw: &str) -> Result<Self> {
        match raw {
            "log" => Ok(Self::Log),
            "ckpt" => Ok(Self::Ckpt),
            _ => Err(StoreError::Corrupt(format!(
                "unknown pending_file_reclamations kind {raw:?}"
            ))),
        }
    }
}

/// Strictly unlinks one retired regular `.log.zst` or `.ckpt.zst` file via a no-follow directory
/// handle and syncs the shard directory (`NotFound` is idempotent `Ok(())`; non-regular entries
/// return an error so the reclamation row stays pending).
pub(super) fn reclaim_session_file(
    root: &Path,
    session_id: &SessionId,
    kind: ReclaimFileKind,
    ckpt_gen: u64,
) -> Result<()> {
    let (shard_path, digest) = session_shard_dir(root, session_id);
    let file_name = match kind {
        ReclaimFileKind::Log => format!("{digest}.log.zst"),
        ReclaimFileKind::Ckpt => format!("{digest}.{ckpt_gen}.ckpt.zst"),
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

/// Drains `pending_file_reclamations WHERE operation_id IS NULL` (superseded checkpoint files)
/// under an exclusive writer lease (`SqliteStore::open` and `StoreInner::drop`).
pub(super) fn drain_null_operation_reclamations(
    connection: &mut Connection,
    root: &Path,
) -> Result<usize> {
    let max_id = i64::try_from(rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES)
        .expect("identifier bound fits SQLite INTEGER");
    let rows: Vec<(SessionId, ReclaimFileKind, u64)> = {
        let mut stmt = connection
            .prepare(
                "SELECT CASE WHEN length(CAST(session_id AS BLOB)) <= ?1 THEN session_id END,
                        file_kind, ckpt_gen
                 FROM pending_file_reclamations
                 WHERE operation_id IS NULL
                 ORDER BY session_id, file_kind, ckpt_gen",
            )
            .map_err(sql_error)?;
        let mut iter = stmt.query([max_id]).map_err(sql_error)?;
        let mut out = Vec::new();
        while let Some(row) = iter.next().map_err(sql_error)? {
            let sid_str = row
                .get::<_, Option<String>>(0)
                .map_err(sql_error)?
                .ok_or_else(|| StoreError::Corrupt("session_id exceeds byte bound".into()))?;
            let sid =
                SessionId::new(sid_str).map_err(|error| StoreError::Corrupt(error.to_string()))?;
            let kind_str: String = row.get(1).map_err(sql_error)?;
            let kind = ReclaimFileKind::from_str(&kind_str)?;
            let ckpt_gen = decode_u64("ckpt_gen", row.get(2).map_err(sql_error)?)?;
            out.push((sid, kind, ckpt_gen));
        }
        out
    };
    if rows.is_empty() {
        return Ok(0);
    }
    for (sid, kind, ckpt_gen) in &rows {
        reclaim_session_file(root, sid, *kind, *ckpt_gen)?;
    }
    let tx = connection
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    for (sid, kind, ckpt_gen) in &rows {
        tx.execute(
            "DELETE FROM pending_file_reclamations
             WHERE session_id = ?1 AND file_kind = ?2 AND ckpt_gen = ?3 AND operation_id IS NULL",
            params![
                sid.as_str(),
                kind.as_str(),
                sqlite_u64("ckpt_gen", *ckpt_gen)?,
            ],
        )
        .map_err(sql_error)?;
    }
    tx.commit().map_err(sql_error)?;
    Ok(rows.len())
}
