//! Per-session concatenated checksummed Zstandard `.log.zst` streams, `.ckpt.zst`
//! checkpoints, and compressed `SessionIndex` projections for Schema 63.

use super::{
    AgentControlRecord, AgentMessage, Connection, MAXIMUM_SESSION_FACT_BYTES,
    MAXIMUM_STORE_CONTROL_PAGE_BYTES, OptionalExtension, Path, PathBuf, Result, SessionFact,
    SessionFactBody, SessionId, StepId, StoreError, TurnId, cas, decode_u64, filesystem, fs,
    io_error, params, sql_error, sqlite_u64,
};
use rsi_agent_session_protocol::MessageDiscardReason;
use rsi_agent_store_protocol::StoreProgramHead;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};

/// Target uncompressed byte threshold at which active tail records coalesce into a sealed `.log.zst` frame.
pub(super) const SESSION_LOG_SEAL_BYTES: usize = 32 * 1024;
/// Individual records at or above this size are isolated into their own dedicated `.log.zst` frame
/// so byte-admitted window/suffix reads never decompress an unadmitted large payload.
pub(super) const SESSION_LOG_ISOLATE_RECORD_BYTES: usize = 8 * 1024;

const RECORD_TAG_FACT: u8 = b'F';
const RECORD_TAG_CONTROL: u8 = b'C';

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

/// Complete per-session historical metadata compressed into `sessions.session_index`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct SessionIndex {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<LogSegmentMeta>,
    #[serde(default, skip_serializing_if = "TailMeta::is_empty")]
    pub tail: TailMeta,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<IndexedTurn>,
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
    Sealed(usize),
    Tail,
}

impl SessionIndex {
    pub fn find_turn(&self, turn_id: &str) -> Option<(usize, &IndexedTurn)> {
        self.turns
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.turn_id == turn_id)
    }

    pub fn find_turn_mut(&mut self, turn_id: &str) -> Option<(usize, &mut IndexedTurn)> {
        self.turns
            .iter_mut()
            .enumerate()
            .find(|(_, entry)| entry.turn_id == turn_id)
    }

    pub fn fact_count(&self) -> Result<u64> {
        let mut expected = 1_u64;
        for seg in &self.segments {
            if seg.facts.is_empty() {
                if seg.first_fact_seq != 0 {
                    return Err(StoreError::Corrupt(
                        "empty Fact segment has nonzero start sequence".into(),
                    ));
                }
                continue;
            }
            if seg.first_fact_seq != expected {
                return Err(StoreError::Corrupt(
                    "noncontiguous Fact segment boundary".into(),
                ));
            }
            expected = expected
                .checked_add(seg.facts.len() as u64)
                .ok_or_else(|| StoreError::Corrupt("Fact segment count overflow".into()))?;
        }
        if !self.tail.facts.is_empty() {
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
        let mut expected = 1_u64;
        for seg in &self.segments {
            if seg.controls.is_empty() {
                if seg.first_control_seq != 0 {
                    return Err(StoreError::Corrupt(
                        "empty control segment has nonzero start sequence".into(),
                    ));
                }
                continue;
            }
            if seg.first_control_seq != expected {
                return Err(StoreError::Corrupt(
                    "noncontiguous control segment boundary".into(),
                ));
            }
            expected = expected
                .checked_add(seg.controls.len() as u64)
                .ok_or_else(|| StoreError::Corrupt("control segment count overflow".into()))?;
        }
        if !self.tail.controls.is_empty() {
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
        for (idx, seg) in self.segments.iter().enumerate() {
            if seg.facts.is_empty() || seq < seg.first_fact_seq {
                continue;
            }
            let end = seg.first_fact_seq.saturating_add(seg.facts.len() as u64);
            if seq < end {
                let offset = (seq - seg.first_fact_seq) as usize;
                return Ok((seg.facts[offset], SegmentSource::Sealed(idx)));
            }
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
        for (idx, seg) in self.segments.iter().enumerate() {
            if seg.controls.is_empty() || seq < seg.first_control_seq {
                continue;
            }
            let end = seg
                .first_control_seq
                .saturating_add(seg.controls.len() as u64);
            if seq < end {
                let offset = (seq - seg.first_control_seq) as usize;
                return Ok((seg.controls[offset], SegmentSource::Sealed(idx)));
            }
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

pub(super) fn compress_frame(raw: &[u8]) -> Result<Vec<u8>> {
    zstd::bulk::Compressor::new(3)
        .and_then(|mut encoder| {
            encoder.include_checksum(true)?;
            encoder.compress(raw)
        })
        .map_err(|error| StoreError::Io(format!("compressing session frame: {error}")))
}

pub(super) fn decompress_frame(frame: &[u8], expected_len: usize) -> Result<Vec<u8>> {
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

pub(super) fn encode_session_index(index: &SessionIndex) -> Result<Vec<u8>> {
    if *index == SessionIndex::default() {
        return Ok(Vec::new());
    }
    let json = serde_json::to_vec(index)
        .map_err(|error| StoreError::Invalid(format!("encoding session index: {error}")))?;
    let raw_len = u32::try_from(json.len())
        .map_err(|_| StoreError::Invalid("session index exceeds u32 byte bound".into()))?;
    let compressed = compress_frame(&json)?;
    let mut blob = Vec::with_capacity(4 + compressed.len());
    blob.extend_from_slice(&raw_len.to_le_bytes());
    blob.extend_from_slice(&compressed);
    Ok(blob)
}

/// Maximum compressed `sessions.session_index` blob size (`2 MiB`).
const MAXIMUM_SESSION_INDEX_BLOB_BYTES: usize = 2 * 1024 * 1024;
/// Maximum uncompressed `SessionIndex` JSON size (`16 MiB`).
const MAXIMUM_SESSION_INDEX_RAW_BYTES: usize = 16 * 1024 * 1024;
/// Maximum compressed `sessions.tail_frame` blob size (`64 KiB`; raw tail is `< 32 KiB`).
const MAXIMUM_TAIL_FRAME_BLOB_BYTES: usize = 64 * 1024;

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

fn ensure_shard_directory(root: &Path, session_id: &SessionId) -> Result<(PathBuf, String)> {
    let sessions_root = root.join("sessions");
    filesystem::prepare_owned_directory(&sessions_root, "Sessions directory")?;
    let (shard_dir, digest) = session_shard_dir(root, session_id);
    filesystem::prepare_owned_directory(&shard_dir, "Session shard directory")?;
    Ok((shard_dir, digest))
}

fn open_writable_private_file(dir: &Path, name: &str, create: bool) -> Result<File> {
    let full = dir.join(name);
    filesystem::reject_symlink_if_present(&full, "Session durable file")?;
    #[cfg(windows)]
    {
        filesystem::private_file(&full, create).map_err(io_error)
    }
    #[cfg(unix)]
    {
        let directory =
            rsi_files_native_fs::open_absolute_directory_no_follow(dir).map_err(io_error)?;
        let rel = Path::new(name);
        if create {
            match rsi_files_native_fs::create_relative_private_file_no_follow(&directory, rel) {
                Ok(file) => drop(file),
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
        Ok(file)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (dir, name, create);
        filesystem::require_native_platform()?;
        unreachable!()
    }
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
    if index.tail.is_empty() != tail_frame.is_none() {
        return Err(StoreError::Corrupt(
            "session tail metadata disagrees with tail_frame presence".into(),
        ));
    }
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
    fn new() -> Self {
        Self {
            raw: Vec::new(),
            first_fact_seq: 0,
            facts: Vec::new(),
            first_control_seq: 0,
            controls: Vec::new(),
            isolated: false,
        }
    }

    fn is_empty(&self) -> bool {
        self.raw.is_empty()
    }

    fn push(&mut self, item: ChunkItem, isolated: bool) {
        self.raw.extend_from_slice(&item.bytes);
        if let Some((seq, meta)) = item.fact {
            if self.facts.is_empty() {
                self.first_fact_seq = seq;
            }
            self.facts.push(meta);
        }
        if let Some((seq, meta)) = item.control {
            if self.controls.is_empty() {
                self.first_control_seq = seq;
            }
            self.controls.push(meta);
        }
        self.isolated = isolated;
    }
}

pub(super) fn header_frame_raw(header_json: &str) -> Vec<u8> {
    let mut raw = Vec::with_capacity(3 + header_json.len());
    raw.extend_from_slice(b"H\t");
    raw.extend_from_slice(header_json.as_bytes());
    raw.push(b'\n');
    raw
}

fn append_sealed_chunks_to_disk(
    root: &Path,
    session_id: &SessionId,
    header_json: &str,
    log_bytes: &mut u64,
    segments: &mut Vec<LogSegmentMeta>,
    chunks: &[BuiltChunk],
) -> Result<()> {
    if chunks.is_empty() {
        return Ok(());
    }
    let (shard_dir, digest) = ensure_shard_directory(root, session_id)?;
    let log_name = format!("{digest}.log.zst");
    let mut file = open_writable_private_file(&shard_dir, &log_name, true)?;
    let current_len = file.metadata().map_err(io_error)?.len();
    if current_len < *log_bytes {
        return Err(StoreError::Corrupt(
            "session log file is shorter than its committed catalog watermark".into(),
        ));
    }
    if current_len > *log_bytes {
        file.set_len(*log_bytes).map_err(io_error)?;
    }
    file.seek(SeekFrom::Start(*log_bytes)).map_err(io_error)?;
    if *log_bytes == 0 {
        let frame0 = compress_frame(&header_frame_raw(header_json))?;
        file.write_all(&frame0).map_err(io_error)?;
        *log_bytes = frame0.len() as u64;
    }
    for chunk in chunks {
        let compressed = compress_frame(&chunk.raw)?;
        let byte_len = u32::try_from(compressed.len())
            .map_err(|_| StoreError::Invalid("compressed segment exceeds u32".into()))?;
        let raw_len = u32::try_from(chunk.raw.len())
            .map_err(|_| StoreError::Invalid("uncompressed segment exceeds u32".into()))?;
        let byte_offset = *log_bytes;
        file.write_all(&compressed).map_err(io_error)?;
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
    }
    file.flush().map_err(io_error)?;
    Ok(())
}

/// Appends new canonical Fact/control records to a session's staged tail and seals full or
/// oversized chunks into `<sha256>.log.zst`.
pub(super) fn append_records_to_state(
    root: &Path,
    session_id: &SessionId,
    header_json: &str,
    log_bytes: &mut u64,
    index: &mut SessionIndex,
    tail_frame: &mut Option<Vec<u8>>,
    records: Vec<RawLogRecord>,
    force_seal: bool,
) -> Result<()> {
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
        let mut raw = if let Some(frame) = tail_frame.as_deref() {
            decompress_frame(frame, existing_len)?
        } else {
            Vec::with_capacity(added_raw)
        };
        for record in records {
            record.write_into(&mut raw)?;
            match record {
                RawLogRecord::Fact { seq, meta, .. } => {
                    if index.tail.facts.is_empty() {
                        index.tail.first_fact_seq = seq;
                    }
                    index.tail.facts.push(meta);
                }
                RawLogRecord::Control { seq, meta, .. } => {
                    if index.tail.controls.is_empty() {
                        index.tail.first_control_seq = seq;
                    }
                    index.tail.controls.push(meta);
                }
            }
        }
        index.tail.raw_len = u32::try_from(raw.len())
            .map_err(|_| StoreError::Invalid("tail raw length overflow".into()))?;
        *tail_frame = Some(compress_frame(&raw)?);
        return Ok(());
    }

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
        return Ok(());
    }

    let mut chunks: Vec<BuiltChunk> = Vec::new();
    let mut current = BuiltChunk::new();
    for item in items {
        let len = item.bytes.len();
        if len >= SESSION_LOG_ISOLATE_RECORD_BYTES {
            if !current.is_empty() {
                chunks.push(std::mem::replace(&mut current, BuiltChunk::new()));
            }
            let mut isolated = BuiltChunk::new();
            isolated.push(item, true);
            chunks.push(isolated);
        } else {
            if !current.is_empty() && current.raw.len() + len >= SESSION_LOG_SEAL_BYTES {
                chunks.push(std::mem::replace(&mut current, BuiltChunk::new()));
            }
            current.push(item, false);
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

    append_sealed_chunks_to_disk(
        root,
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
    Ok(())
}

/// Seals every session's unsealed `tail_frame` into its `.log.zst` file before clean close or compaction.
pub(super) fn seal_all_open_tails(connection: &mut Connection, root: &Path) -> Result<usize> {
    let tx = connection
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    let count = seal_open_tails_in_tx(&tx, root)?;
    if count > 0 {
        tx.commit().map_err(sql_error)?;
    }
    Ok(count)
}

pub(super) fn seal_open_tails_in_tx(tx: &Connection, root: &Path) -> Result<usize> {
    let rows = {
        let mut statement = tx
            .prepare(
                "SELECT session_id, header_json, log_bytes, session_index, tail_frame
                 FROM sessions WHERE tail_frame IS NOT NULL ORDER BY session_id",
            )
            .map_err(sql_error)?;
        let mapped = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Vec<u8>>(3)?,
                    row.get::<_, Vec<u8>>(4)?,
                ))
            })
            .map_err(sql_error)?;
        mapped
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql_error)?
    };
    let count = rows.len();
    if count == 0 {
        return Ok(0);
    }
    for (id_str, header_json, log_bytes_i64, index_blob, frame) in rows {
        let session_id =
            SessionId::new(id_str).map_err(|error| StoreError::Corrupt(error.to_string()))?;
        let mut log_bytes = decode_u64("session log bytes", log_bytes_i64)?;
        let mut index = decode_session_index(&index_blob)?;
        let mut tail_frame = Some(frame);
        append_records_to_state(
            root,
            &session_id,
            &header_json,
            &mut log_bytes,
            &mut index,
            &mut tail_frame,
            Vec::new(),
            true,
        )?;
        let encoded_index = encode_session_index(&index)?;
        tx.execute(
            "UPDATE sessions SET log_bytes = ?2, session_index = ?3, tail_frame = NULL WHERE session_id = ?1",
            params![
                session_id.as_str(),
                sqlite_u64("session log bytes", log_bytes)?,
                encoded_index,
            ],
        )
        .map_err(sql_error)?;
    }
    Ok(count)
}

fn read_decompressed_segment(
    root: &Path,
    session_id: &SessionId,
    index: &SessionIndex,
    tail_frame: Option<&[u8]>,
    source: SegmentSource,
    log_file: &mut Option<File>,
) -> Result<Vec<u8>> {
    match source {
        SegmentSource::Tail => {
            let frame = tail_frame
                .ok_or_else(|| StoreError::Corrupt("missing session tail_frame blob".into()))?;
            decompress_frame(frame, index.tail.raw_len as usize)
        }
        SegmentSource::Sealed(seg_idx) => {
            let seg = index
                .segments
                .get(seg_idx)
                .ok_or_else(|| StoreError::Corrupt("missing sealed segment metadata".into()))?;
            if log_file.is_none() {
                let path = session_log_path(root, session_id);
                let (file, _) = cas::open_cas_file(&path).map_err(|error| {
                    if error.kind() == std::io::ErrorKind::NotFound {
                        StoreError::Corrupt("missing session .log.zst file".into())
                    } else if error.kind() == std::io::ErrorKind::InvalidData {
                        StoreError::Corrupt(error.to_string())
                    } else {
                        io_error(error)
                    }
                })?;
                *log_file = Some(file);
            }
            let file = log_file.as_mut().expect("opened log file");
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
    }
}

fn extract_claim_acceptance_json<'a>(
    raw: &'a [u8],
    target_seq: u64,
) -> Result<&'a str> {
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
            if encoded_bytes as usize > MAXIMUM_SESSION_FACT_BYTES || json.len() != encoded_bytes as usize {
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

fn decode_logical_fact(
    index: &SessionIndex,
    expected_seq: u64,
    expected_meta: FactEntryMeta,
    frame_acceptance: u64,
    frame_logical_bytes: u32,
    physical_bytes: &[u8],
    acceptance_json: Option<&str>,
) -> Result<SessionFact> {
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

    let expected_turn = match expected_meta.turn_ord() {
        None => None,
        Some(ord) => Some(
            index
                .turns
                .get(ord)
                .ok_or_else(|| StoreError::Corrupt("Fact turn ordinal out of range".into()))?
                .turn_id
                .as_str(),
        ),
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
/// segment at most once.
pub(super) fn read_facts_admitted(
    root: &Path,
    session_id: &SessionId,
    index: &SessionIndex,
    tail_frame: Option<&[u8]>,
    seqs: &[u64],
) -> Result<Vec<SessionFact>> {
    if seqs.is_empty() {
        return Ok(Vec::new());
    }
    let mut fact_by_source: BTreeMap<SegmentSource, BTreeMap<u64, FactEntryMeta>> = BTreeMap::new();
    let mut needed_acceptances: BTreeMap<SegmentSource, BTreeSet<u64>> = BTreeMap::new();
    for &seq in seqs {
        let (meta, source) = index.locate_fact(seq)?;
        if meta.logical_bytes() == 0 || meta.logical_bytes() > MAXIMUM_SESSION_FACT_BYTES {
            return Err(StoreError::Corrupt(
                "session Fact exceeds its byte bound".into(),
            ));
        }
        if let Some(acc_seq) = meta.acceptance_control_seq() {
            let (ctrl_meta, ctrl_source) = index.locate_control(acc_seq)?;
            if ctrl_meta.encoded_bytes() > MAXIMUM_SESSION_FACT_BYTES {
                return Err(StoreError::Corrupt(
                    "claim acceptance control exceeds byte bound".into(),
                ));
            }
            needed_acceptances
                .entry(ctrl_source)
                .or_default()
                .insert(acc_seq);
        }
        fact_by_source.entry(source).or_default().insert(seq, meta);
    }

    let mut log_file: Option<File> = None;
    let mut acceptance_payloads: BTreeMap<u64, String> = BTreeMap::new();
    let mut cached_frames: BTreeMap<SegmentSource, Vec<u8>> = BTreeMap::new();

    for (ctrl_source, ctrl_seqs) in &needed_acceptances {
        let raw = read_decompressed_segment(
            root,
            session_id,
            index,
            tail_frame,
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
            read_decompressed_segment(root, session_id, index, tail_frame, source, &mut log_file)?
        };
        iter_frame_records(&raw, |_, _, record| {
            if let BorrowedFrameRecord::Fact {
                seq,
                acceptance,
                logical_bytes,
                json,
            } = record
                && let Some(&meta) = wanted.get(&seq)
            {
                let acc_json = meta
                    .acceptance_control_seq()
                    .and_then(|acc_seq| acceptance_payloads.get(&acc_seq).map(String::as_str));
                let fact = decode_logical_fact(
                    index,
                    seq,
                    meta,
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
    let mut facts = read_facts_admitted(
        root,
        session_id,
        &state.index,
        state.tail_frame.as_deref(),
        &[seq],
    )?;
    facts
        .pop()
        .ok_or_else(|| StoreError::Corrupt("absent canonical Fact".into()))
}

#[cfg(test)]
thread_local! {
    pub(super) static ADMITTED_CONTROL_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ADMITTED_OBSERVER: std::cell::RefCell<Option< std::sync::Arc<std::sync::atomic::AtomicU64> >> = const { std::cell::RefCell::new(None) };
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

/// Materializes an ordered slice of pre-admitted control sequences, decompressing each touched
/// segment at most once.
pub(super) fn read_controls_admitted(
    root: &Path,
    session_id: &SessionId,
    index: &SessionIndex,
    tail_frame: Option<&[u8]>,
    seqs: &[u64],
    maximum_each_bytes: usize,
) -> Result<Vec<(AgentControlRecord, u64)>> {
    if seqs.is_empty() {
        return Ok(Vec::new());
    }
    let mut by_source: BTreeMap<SegmentSource, BTreeMap<u64, ControlEntryMeta>> = BTreeMap::new();
    for &seq in seqs {
        let (meta, source) = index.locate_control(seq)?;
        if meta.encoded_bytes() == 0 || meta.encoded_bytes() > maximum_each_bytes {
            return Err(StoreError::Corrupt(format!(
                "Agent control exceeds {maximum_each_bytes} encoded bytes"
            )));
        }
        by_source.entry(source).or_default().insert(seq, meta);
    }

    let mut log_file: Option<File> = None;
    let mut decoded: BTreeMap<u64, (AgentControlRecord, u64)> = BTreeMap::new();
    for (source, wanted) in by_source {
        let raw =
            read_decompressed_segment(root, session_id, index, tail_frame, source, &mut log_file)?;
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

/// Streams all canonical controls of a session in ascending sequence order, decompressing each
/// segment at most once.
pub(super) fn stream_controls(
    root: &Path,
    session_id: &SessionId,
    index: &SessionIndex,
    tail_frame: Option<&[u8]>,
    mut visit: impl FnMut(AgentControlRecord, u64, usize) -> Result<()>,
) -> Result<()> {
    let mut log_file: Option<File> = None;
    let sources = (0..index.segments.len())
        .map(SegmentSource::Sealed)
        .chain((!index.tail.is_empty()).then_some(SegmentSource::Tail));

    for source in sources {
        let (first_seq, metas): (u64, &[ControlEntryMeta]) = match source {
            SegmentSource::Sealed(idx) => {
                let seg = &index.segments[idx];
                (seg.first_control_seq, &seg.controls)
            }
            SegmentSource::Tail => (index.tail.first_control_seq, &index.tail.controls),
        };
        if metas.is_empty() {
            continue;
        }
        let raw =
            read_decompressed_segment(root, session_id, index, tail_frame, source, &mut log_file)?;
        let mut cursor = 0_usize;
        iter_frame_records(&raw, |_, _, record| {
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
    }
    Ok(())
}

/// Streams all canonical logical Facts of a session in ascending sequence order, decompressing
/// each segment at most once and resolving referenced mailbox claims.
pub(super) fn stream_facts(
    root: &Path,
    session_id: &SessionId,
    index: &SessionIndex,
    tail_frame: Option<&[u8]>,
    mut visit: impl FnMut(SessionFact) -> Result<()>,
) -> Result<()> {
    let mut needed_acceptances: BTreeMap<SegmentSource, BTreeSet<u64>> = BTreeMap::new();
    for meta in index
        .segments
        .iter()
        .flat_map(|seg| seg.facts.iter())
        .chain(index.tail.facts.iter())
    {
        if let Some(acc_seq) = meta.acceptance_control_seq() {
            let (_, ctrl_source) = index.locate_control(acc_seq)?;
            needed_acceptances
                .entry(ctrl_source)
                .or_default()
                .insert(acc_seq);
        }
    }

    let mut log_file: Option<File> = None;
    let mut acceptance_payloads: BTreeMap<u64, String> = BTreeMap::new();
    for (ctrl_source, ctrl_seqs) in &needed_acceptances {
        let raw = read_decompressed_segment(
            root,
            session_id,
            index,
            tail_frame,
            *ctrl_source,
            &mut log_file,
        )?;
        for &ctrl_seq in ctrl_seqs {
            let text = extract_claim_acceptance_json(&raw, ctrl_seq)?;
            acceptance_payloads.insert(ctrl_seq, text.to_owned());
        }
    }

    let sources = (0..index.segments.len())
        .map(SegmentSource::Sealed)
        .chain((!index.tail.is_empty()).then_some(SegmentSource::Tail));

    for source in sources {
        let (first_seq, metas): (u64, &[FactEntryMeta]) = match source {
            SegmentSource::Sealed(idx) => {
                let seg = &index.segments[idx];
                (seg.first_fact_seq, &seg.facts)
            }
            SegmentSource::Tail => (index.tail.first_fact_seq, &index.tail.facts),
        };
        if metas.is_empty() {
            continue;
        }
        let raw =
            read_decompressed_segment(root, session_id, index, tail_frame, source, &mut log_file)?;
        let mut cursor = 0_usize;
        iter_frame_records(&raw, |_, _, record| {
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
                let acc_json = meta
                    .acceptance_control_seq()
                    .and_then(|acc_seq| acceptance_payloads.get(&acc_seq).map(String::as_str));
                let fact = decode_logical_fact(
                    index,
                    expected_seq,
                    meta,
                    acceptance,
                    logical_bytes,
                    json,
                    acc_json,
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
    }
    Ok(())
}

/// Verifies `<sha256>.log.zst` Frame 0 header and exact byte watermark during offline audit.
pub(super) fn verify_session_log_file(
    root: &Path,
    session_id: &SessionId,
    expected_header_json: &str,
    log_bytes: u64,
    index: &SessionIndex,
) -> Result<()> {
    let path = session_log_path(root, session_id);
    if log_bytes == 0 {
        if !index.segments.is_empty() {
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
    let first_seg = index.segments.first().ok_or_else(|| {
        StoreError::Corrupt("positive log_bytes has no sealed segments".into())
    })?;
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
    let frame0_len = usize::try_from(first_seg.byte_offset)
        .map_err(|_| StoreError::Corrupt("invalid Frame 0 byte offset".into()))?;
    let mut frame0 = vec![0_u8; frame0_len];
    file.read_exact(&mut frame0).map_err(io_error)?;
    let expected_raw = header_frame_raw(expected_header_json);
    let decoded_raw = decompress_frame(&frame0, expected_raw.len())?;
    if decoded_raw != expected_raw {
        return Err(StoreError::Corrupt(
            "session .log.zst Frame 0 differs from catalog SessionHeader".into(),
        ));
    }
    let mut expected_offset = first_seg.byte_offset;
    for seg in &index.segments {
        if seg.byte_offset != expected_offset || seg.byte_len == 0 || seg.raw_len == 0 {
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
    Ok(())
}

/// Writes `<sha256>.<generation>.ckpt.zst` as a single checksummed Zstandard frame (or raw when incompressible).
pub(super) fn write_checkpoint_file(
    root: &Path,
    session_id: &SessionId,
    generation: u64,
    raw: &[u8],
) -> Result<(u32, Option<u32>)> {
    let (shard_dir, digest) = ensure_shard_directory(root, session_id)?;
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
    let mut file = open_writable_private_file(&shard_dir, &name, true)?;
    file.set_len(0).map_err(io_error)?;
    file.seek(SeekFrom::Start(0)).map_err(io_error)?;
    file.write_all(body).map_err(io_error)?;
    file.sync_data().map_err(io_error)?;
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
    }
}

/// Removes `<sha256>.log.zst` and any `<sha256>.*.ckpt.zst` files for a retired session.
pub(super) fn remove_session_files(
    root: &Path,
    session_id: &SessionId,
    ckpt_gen: u64,
) -> Result<()> {
    let (shard_dir, digest) = session_shard_dir(root, session_id);
    let directory = match rsi_files_native_fs::open_absolute_directory_no_follow(&shard_dir) {
        Ok(dir) => dir,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error(error)),
    };
    let log_name = format!("{digest}.log.zst");
    match directory.remove_child(Path::new(&log_name)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_error(error)),
    }
    if ckpt_gen > 0 {
        let ckpt_name = format!("{digest}.{ckpt_gen}.ckpt.zst");
        match directory.remove_child(Path::new(&ckpt_name)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(error)),
        }
    }
    Ok(())
}
