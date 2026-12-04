//! Paged historical `SessionIndexPage` spilling, bounded SQL loading, and `O(log S)` / range cursors.

use super::session_log::{
    ControlEntryMeta, FactEntryMeta, IndexedCommandFact, IndexedDomainRequest,
    IndexedDomainVersion, IndexedProgramRun, IndexedTurn, LogSegmentMeta,
    MAXIMUM_SESSION_INDEX_BLOB_BYTES, MAXIMUM_SESSION_INDEX_RAW_BYTES, SegmentSource, SessionIndex,
    SettledMessageEntry, compress_frame, decompress_frame, locate_in_segments_control,
    locate_in_segments_fact,
};
use super::{
    Connection, OptionalExtension, Result, SessionId, StoreError, TurnId, bounded_text, decode_u64,
    params, sql_error, sqlite_u64,
};
use rsi_agent_session_protocol::{
    DomainIdentity, DomainRevision, MAXIMUM_SESSION_DOMAINS, ProgramRunId,
};
use rsi_agent_store_protocol::StoreDomainHead;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::ControlFlow;

/// Uncompressed JSON threshold above which immutable historical `SessionIndex` prefixes spill
/// into `session_index_pages`.
pub(super) const SESSION_INDEX_SPILL_RAW_BYTES: usize = 128 * 1024;

const MAX_CACHED_INDEX_PAGES: usize = 8;

#[cfg(test)]
static TEST_SPILL_OVERRIDE: std::sync::Mutex<Option<(String, usize)>> = std::sync::Mutex::new(None);

#[cfg(test)]
pub(super) struct TestSpillThresholdGuard(Option<(String, usize)>);

#[cfg(test)]
impl TestSpillThresholdGuard {
    pub(super) fn enter(session_id: impl Into<String>, threshold_bytes: usize) -> Self {
        let mut guard = TEST_SPILL_OVERRIDE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev = guard.replace((session_id.into(), threshold_bytes));
        Self(prev)
    }
}

#[cfg(test)]
impl Drop for TestSpillThresholdGuard {
    fn drop(&mut self) {
        let mut guard = TEST_SPILL_OVERRIDE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = self.0.take();
    }
}

fn current_spill_threshold(
    #[cfg_attr(not(test), allow(unused_variables))] session_id: &SessionId,
) -> usize {
    #[cfg(test)]
    {
        let guard = TEST_SPILL_OVERRIDE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((target, custom)) = guard.as_ref()
            && target == session_id.as_str()
        {
            return *custom;
        }
    }
    SESSION_INDEX_SPILL_RAW_BYTES
}

/// Immutable historical slice of `SessionIndex` persisted in `session_index_pages`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct SessionIndexPage {
    #[serde(default)]
    pub first_turn_ord: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<LogSegmentMeta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<IndexedTurn>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub turn_model_effects: BTreeMap<u32, BTreeMap<String, u8>>,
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

impl SessionIndexPage {
    fn is_empty_payload(&self) -> bool {
        self.segments.is_empty()
            && self.turns.is_empty()
            && self.turn_model_effects.is_empty()
            && self.conversation_intents.is_empty()
            && self.compaction_intents.is_empty()
            && self.settled_messages.is_empty()
            && self.queue_mutations.is_empty()
            && self.domain_versions.is_empty()
            && self.domain_removals.is_empty()
            && self.domain_memberships.is_empty()
            && self.domain_requests.is_empty()
            && self.generation_selections.is_empty()
            && self.program_runs.is_empty()
            && self.activation_controls.is_empty()
            && self.message_feedback.is_empty()
            && self.command_facts.is_empty()
    }
}

pub(super) fn encode_index_page(page: &SessionIndexPage) -> Result<Vec<u8>> {
    let json = serde_json::to_vec(page)
        .map_err(|error| StoreError::Invalid(format!("encoding session index page: {error}")))?;
    if json.is_empty() || json.len() > MAXIMUM_SESSION_INDEX_RAW_BYTES {
        return Err(StoreError::Invalid(
            "session index page exceeds 16 MiB uncompressed byte bound".into(),
        ));
    }
    let raw_len = u32::try_from(json.len())
        .map_err(|_| StoreError::Invalid("session index page exceeds u32 byte bound".into()))?;
    let compressed = compress_frame(&json)?;
    let total_len = 4_usize.saturating_add(compressed.len());
    if total_len > MAXIMUM_SESSION_INDEX_BLOB_BYTES {
        return Err(StoreError::Invalid(
            "session index page exceeds 2 MiB compressed byte bound".into(),
        ));
    }
    let mut blob = Vec::with_capacity(total_len);
    blob.extend_from_slice(&raw_len.to_le_bytes());
    blob.extend_from_slice(&compressed);
    Ok(blob)
}

pub(super) fn decode_index_page(blob: &[u8]) -> Result<SessionIndexPage> {
    if blob.len() < 5 || blob.len() > MAXIMUM_SESSION_INDEX_BLOB_BYTES {
        return Err(StoreError::Corrupt(
            "session_index_pages blob size out of bounds".into(),
        ));
    }
    let raw_len = u32::from_le_bytes([blob[0], blob[1], blob[2], blob[3]]) as usize;
    if raw_len == 0 || raw_len > MAXIMUM_SESSION_INDEX_RAW_BYTES {
        return Err(StoreError::Corrupt(
            "session_index_pages uncompressed length out of bounds".into(),
        ));
    }
    let decoded = decompress_frame(&blob[4..], raw_len)?;
    serde_json::from_slice(&decoded)
        .map_err(|error| StoreError::Corrupt(format!("invalid session_index_pages JSON: {error}")))
}

fn hot_max_domain_seq(index: &SessionIndex) -> u64 {
    let mut best = 0_u64;
    for versions in index.domain_versions.values() {
        if let Some(last) = versions.last() {
            best = best.max(last.control_seq);
        }
    }
    for removals in index.domain_removals.values() {
        if let Some(&(seq, _)) = removals.last() {
            best = best.max(seq);
        }
    }
    best
}

/// Spills immutable historical prefixes of `index` into `session_index_pages` while raw JSON
/// exceeds `SESSION_INDEX_SPILL_RAW_BYTES` (128 KiB), then encodes the hot `SessionIndex` with
/// symmetric 16 MiB raw / 2 MiB compressed bounds.
pub(super) fn spill_and_encode_session_index(
    tx: &Connection,
    session_id: &SessionId,
    index: &mut SessionIndex,
) -> Result<Vec<u8>> {
    if *index == SessionIndex::default() {
        return Ok(Vec::new());
    }
    let threshold = current_spill_threshold(session_id);
    loop {
        let json = serde_json::to_vec(index)
            .map_err(|error| StoreError::Invalid(format!("encoding session index: {error}")))?;
        if json.len() <= threshold || index.segments.is_empty() {
            return super::session_log::encode_session_index_bytes(&json);
        }
        let seg_cut = if index.segments.len() >= 2 {
            (index.segments.len() * 3 / 4).max(1)
        } else {
            1
        };
        if !spill_one_page(tx, session_id, index, seg_cut)? {
            return super::session_log::encode_session_index_bytes(&json);
        }
    }
}

#[allow(clippy::too_many_lines)]
fn spill_one_page(
    tx: &Connection,
    session_id: &SessionId,
    index: &mut SessionIndex,
    seg_cut: usize,
) -> Result<bool> {
    if seg_cut == 0 || seg_cut > index.segments.len() {
        return Ok(false);
    }
    let prev_end_fact = index.base_fact_seq;
    let prev_end_control = index.base_control_seq;
    let spilled_segs: Vec<LogSegmentMeta> = index.segments.drain(..seg_cut).collect();
    let mut added_facts = 0_u64;
    let mut added_controls = 0_u64;
    for seg in &spilled_segs {
        added_facts = added_facts
            .checked_add(seg.facts.len() as u64)
            .ok_or_else(|| StoreError::Invalid("spilled Fact count overflow".into()))?;
        added_controls = added_controls
            .checked_add(seg.controls.len() as u64)
            .ok_or_else(|| StoreError::Invalid("spilled control count overflow".into()))?;
    }
    let new_base_fact = prev_end_fact
        .checked_add(added_facts)
        .ok_or_else(|| StoreError::Invalid("spilled Fact watermark overflow".into()))?;
    let new_base_control = prev_end_control
        .checked_add(added_controls)
        .ok_or_else(|| StoreError::Invalid("spilled control watermark overflow".into()))?;

    let (first_fact_col, end_fact_col) = if added_facts > 0 {
        (prev_end_fact + 1, new_base_fact)
    } else {
        (0, 0)
    };
    let (first_ctrl_col, end_ctrl_col) = if added_controls > 0 {
        (prev_end_control + 1, new_base_control)
    } else {
        (0, 0)
    };

    let page_first_turn_ord = index.first_turn_ord;
    let turn_cut = index
        .turns
        .iter()
        .take_while(|turn| {
            turn.terminal_seq.is_some_and(|ts| ts <= new_base_fact)
                && turn
                    .terminal_control_seq
                    .is_some_and(|cs| cs <= new_base_control)
        })
        .count();
    let spilled_turns: Vec<IndexedTurn> = index.turns.drain(..turn_cut).collect();
    index.first_turn_ord = index
        .first_turn_ord
        .checked_add(
            u32::try_from(turn_cut)
                .map_err(|_| StoreError::Invalid("turn ordinal overflow".into()))?,
        )
        .ok_or_else(|| StoreError::Invalid("turn ordinal overflow".into()))?;

    let mut turn_model_effects = BTreeMap::new();
    for (local_idx, turn) in index.turns.iter_mut().enumerate() {
        if turn.model_effects.len() > 2048 {
            let global_ord = index.first_turn_ord + u32::try_from(local_idx).unwrap();
            turn_model_effects.insert(global_ord, std::mem::take(&mut turn.model_effects));
            turn.has_spilled_effects = true;
        }
    }

    let conv_cut = index
        .conversation_intents
        .partition_point(|&seq| seq <= new_base_fact);
    let spilled_conv: Vec<u64> = index.conversation_intents.drain(..conv_cut).collect();

    let comp_cut = index
        .compaction_intents
        .partition_point(|&seq| seq <= new_base_fact);
    let spilled_comp: Vec<u64> = index.compaction_intents.drain(..comp_cut).collect();

    let settled_cut = index
        .settled_messages
        .partition_point(|entry| entry.settled_control_seq <= new_base_control);
    let spilled_settled: Vec<SettledMessageEntry> =
        index.settled_messages.drain(..settled_cut).collect();

    let mut spilled_queue = BTreeMap::new();
    index.queue_mutations.retain(|op_id, &mut seq| {
        if seq <= new_base_control {
            spilled_queue.insert(op_id.clone(), seq);
            false
        } else {
            true
        }
    });
    index.spilled_queue_mutations = index
        .spilled_queue_mutations
        .saturating_add(spilled_queue.len() as u64);

    let memb_le = index
        .domain_memberships
        .partition_point(|(seq, _)| *seq <= new_base_control);
    let memb_cut = memb_le.min(index.domain_memberships.len().saturating_sub(1));
    let spilled_memberships: Vec<(u64, Vec<String>)> =
        index.domain_memberships.drain(..memb_cut).collect();

    let gen_le = index
        .generation_selections
        .partition_point(|&seq| seq <= new_base_control);
    let gen_cut = gen_le.min(index.generation_selections.len().saturating_sub(1));
    let spilled_generations: Vec<u64> = index.generation_selections.drain(..gen_cut).collect();

    let overall_max_domain = hot_max_domain_seq(index);
    let mut spilled_domain_versions = BTreeMap::new();
    let mut spilled_domain_removals = BTreeMap::new();

    let domain_keys: BTreeSet<String> = index
        .domain_versions
        .keys()
        .chain(index.domain_removals.keys())
        .cloned()
        .collect();
    for key in domain_keys {
        let last_ver = index
            .domain_versions
            .get(&key)
            .and_then(|v| v.last())
            .map_or(0, |v| v.control_seq);
        let last_rem = index
            .domain_removals
            .get(&key)
            .and_then(|r| r.last())
            .map_or(0, |&(seq, _)| seq);
        let is_active = last_ver > last_rem;
        let mut kept_ver_max = 0_u64;
        if let Some(versions) = index.domain_versions.get_mut(&key) {
            let le = versions.partition_point(|v| v.control_seq <= new_base_control);
            let keep_one = is_active || (overall_max_domain > 0 && last_ver == overall_max_domain);
            let limit = if keep_one {
                versions.len().saturating_sub(1)
            } else {
                versions.len()
            };
            let cut = le.min(limit);
            if cut > 0 {
                spilled_domain_versions.insert(key.clone(), versions.drain(..cut).collect());
            }
            kept_ver_max = versions.last().map_or(0, |v| v.control_seq);
            if versions.is_empty() {
                index.domain_versions.remove(&key);
            }
        }
        if let Some(removals) = index.domain_removals.get_mut(&key) {
            let le = removals.partition_point(|&(seq, _)| seq <= new_base_control);
            let keep_one = (overall_max_domain > 0 && last_rem == overall_max_domain)
                || (kept_ver_max > 0 && last_rem > kept_ver_max);
            let limit = if keep_one {
                removals.len().saturating_sub(1)
            } else {
                removals.len()
            };
            let cut = le.min(limit);
            if cut > 0 {
                spilled_domain_removals.insert(key.clone(), removals.drain(..cut).collect());
            }
            if removals.is_empty() {
                index.domain_removals.remove(&key);
            }
        }
    }

    let remaining_turn_ids: BTreeSet<&str> =
        index.turns.iter().map(|t| t.turn_id.as_str()).collect();
    let mut spilled_requests = BTreeMap::new();
    let drainable_req_keys: Vec<String> = index
        .domain_requests
        .iter()
        .filter(|(_, req)| {
            req.control_seq <= new_base_control
                && req
                    .source_turn_id
                    .as_deref()
                    .is_none_or(|tid| !remaining_turn_ids.contains(tid))
        })
        .map(|(k, _)| k.clone())
        .collect();
    for key in drainable_req_keys {
        if let Some(req) = index.domain_requests.remove(&key) {
            spilled_requests.insert(key, req);
        }
    }

    let prog_cut = index
        .program_runs
        .iter()
        .take_while(|run| run.head.terminal && run.head.last_control_seq <= new_base_control)
        .count();
    let spilled_programs: Vec<IndexedProgramRun> = index.program_runs.drain(..prog_cut).collect();

    let active_act: Option<String> = tx
        .query_row(
            "SELECT activation_id FROM active_activations WHERE session_id = ?1",
            [session_id.as_str()],
            |row| bounded_text(row, 0, 256),
        )
        .optional()
        .map_err(sql_error)?;
    let mut spilled_activations = BTreeMap::new();
    let drainable_acts: Vec<String> = index
        .activation_controls
        .iter()
        .filter(|(act_id, seqs)| {
            active_act.as_deref() != Some(act_id.as_str())
                && seqs.last().is_some_and(|&last| last <= new_base_control)
        })
        .map(|(k, _)| k.clone())
        .collect();
    for key in drainable_acts {
        if let Some(seqs) = index.activation_controls.remove(&key) {
            spilled_activations.insert(key, seqs);
        }
    }

    let mut spilled_feedback = BTreeMap::new();
    let fb_keys: Vec<u64> = index.message_feedback.keys().copied().collect();
    for key in fb_keys {
        if let Some(seqs) = index.message_feedback.get_mut(&key) {
            let cut = seqs.partition_point(|&seq| seq <= new_base_control);
            if cut > 0 {
                spilled_feedback.insert(key, seqs.drain(..cut).collect());
            }
            if seqs.is_empty() {
                index.message_feedback.remove(&key);
            }
        }
    }

    let cmd_cut = index
        .command_facts
        .partition_point(|cmd| cmd.seq < new_base_fact);
    let spilled_commands: Vec<IndexedCommandFact> = index.command_facts.drain(..cmd_cut).collect();

    let page = SessionIndexPage {
        first_turn_ord: page_first_turn_ord,
        segments: spilled_segs,
        turns: spilled_turns,
        turn_model_effects,
        conversation_intents: spilled_conv,
        compaction_intents: spilled_comp,
        settled_messages: spilled_settled,
        queue_mutations: spilled_queue,
        domain_versions: spilled_domain_versions,
        domain_removals: spilled_domain_removals,
        domain_memberships: spilled_memberships,
        domain_requests: spilled_requests,
        generation_selections: spilled_generations,
        program_runs: spilled_programs,
        activation_controls: spilled_activations,
        message_feedback: spilled_feedback,
        command_facts: spilled_commands,
    };
    if page.is_empty_payload() {
        return Ok(false);
    }
    let page_blob = encode_index_page(&page)?;
    let page_seq = index.page_count;
    tx.execute(
        "INSERT INTO session_index_pages
            (session_id, page_seq, first_fact_seq, end_fact_seq, first_control_seq, end_control_seq, page_blob)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            session_id.as_str(),
            sqlite_u64("session index page sequence", page_seq)?,
            sqlite_u64("page first Fact sequence", first_fact_col)?,
            sqlite_u64("page end Fact sequence", end_fact_col)?,
            sqlite_u64("page first control sequence", first_ctrl_col)?,
            sqlite_u64("page end control sequence", end_ctrl_col)?,
            page_blob,
        ],
    )
    .map_err(sql_error)?;
    index.base_fact_seq = new_base_fact;
    index.base_control_seq = new_base_control;
    index.page_count = page_seq
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("session index page count overflow".into()))?;
    Ok(true)
}

#[derive(Default)]
pub(super) struct PagedIndexCache {
    pages: BTreeMap<u64, (u64, u64, u64, u64, SessionIndexPage)>,
    order: VecDeque<u64>,
}

impl PagedIndexCache {
    fn insert_page(&mut self, page_seq: u64, bounds: (u64, u64, u64, u64), page: SessionIndexPage) {
        if let std::collections::btree_map::Entry::Occupied(mut existing) =
            self.pages.entry(page_seq)
        {
            existing.insert((bounds.0, bounds.1, bounds.2, bounds.3, page));
            if let Some(pos) = self.order.iter().position(|&p| p == page_seq) {
                self.order.remove(pos);
            }
            self.order.push_back(page_seq);
            return;
        }
        while self.pages.len() >= MAX_CACHED_INDEX_PAGES {
            if let Some(oldest) = self.order.pop_front() {
                self.pages.remove(&oldest);
            } else {
                break;
            }
        }
        self.pages
            .insert(page_seq, (bounds.0, bounds.1, bounds.2, bounds.3, page));
        self.order.push_back(page_seq);
    }

    pub(super) fn get_or_load_page_by_seq(
        &mut self,
        connection: &Connection,
        session_id: &SessionId,
        expected_page_count: u64,
        page_seq: u64,
    ) -> Result<&SessionIndexPage> {
        if page_seq >= expected_page_count {
            return Err(StoreError::Corrupt(
                "session_index_pages sequence exceeds page_count".into(),
            ));
        }
        if !self.pages.contains_key(&page_seq) {
            let (ff, ef, fc, ec, page) =
                query_single_page_by_seq(connection, session_id, page_seq)?;
            self.insert_page(page_seq, (ff, ef, fc, ec), page);
        }
        Ok(&self.pages.get(&page_seq).expect("cached index page").4)
    }

    pub(super) fn locate_fact(
        &mut self,
        connection: &Connection,
        session_id: &SessionId,
        index: &SessionIndex,
        seq: u64,
    ) -> Result<(FactEntryMeta, SegmentSource)> {
        if seq == 0 {
            return Err(StoreError::Corrupt("zero Fact sequence".into()));
        }
        if seq > index.base_fact_seq {
            return index.locate_fact(seq);
        }
        if index.page_count == 0 {
            return Err(StoreError::Corrupt("missing canonical Fact".into()));
        }
        let hit_seq = self
            .pages
            .iter()
            .find(|(_, (ff, ef, _, _, _))| *ff > 0 && *ff <= seq && seq <= *ef)
            .map(|(&pseq, _)| pseq);
        let page_seq = if let Some(pseq) = hit_seq {
            pseq
        } else {
            let (pseq, bounds, page) =
                query_page_covering_fact(connection, session_id, index.page_count, seq)?;
            self.insert_page(pseq, bounds, page);
            pseq
        };
        let page = &self.pages.get(&page_seq).expect("loaded fact page").4;
        let (meta, seg_idx) = locate_in_segments_fact(&page.segments, seq)
            .ok_or_else(|| StoreError::Corrupt("missing canonical Fact in index page".into()))?;
        Ok((meta, SegmentSource::Paged { page_seq, seg_idx }))
    }

    pub(super) fn locate_control(
        &mut self,
        connection: &Connection,
        session_id: &SessionId,
        index: &SessionIndex,
        seq: u64,
    ) -> Result<(ControlEntryMeta, SegmentSource)> {
        if seq == 0 {
            return Err(StoreError::Corrupt("zero control sequence".into()));
        }
        if seq > index.base_control_seq {
            return index.locate_control(seq);
        }
        if index.page_count == 0 {
            return Err(StoreError::Corrupt("missing canonical control".into()));
        }
        let hit_seq = self
            .pages
            .iter()
            .find(|(_, (_, _, fc, ec, _))| *fc > 0 && *fc <= seq && seq <= *ec)
            .map(|(&pseq, _)| pseq);
        let page_seq = if let Some(pseq) = hit_seq {
            pseq
        } else {
            let (pseq, bounds, page) =
                query_page_covering_control(connection, session_id, index.page_count, seq)?;
            self.insert_page(pseq, bounds, page);
            pseq
        };
        let page = &self.pages.get(&page_seq).expect("loaded control page").4;
        let (meta, seg_idx) = locate_in_segments_control(&page.segments, seq)
            .ok_or_else(|| StoreError::Corrupt("missing canonical control in index page".into()))?;
        Ok((meta, SegmentSource::Paged { page_seq, seg_idx }))
    }

    pub(super) fn fact_turn_matches(
        &mut self,
        connection: &Connection,
        session_id: &SessionId,
        index: &SessionIndex,
        ordinal: Option<usize>,
        actual: Option<&TurnId>,
    ) -> Result<bool> {
        let (Some(global_ord), Some(actual)) = (ordinal, actual) else {
            return Ok(ordinal.is_none() && actual.is_none());
        };
        if let Some(turn) = index.turn_by_global_ord(global_ord) {
            return Ok(turn.turn_id == actual.as_str());
        }
        if index.page_count == 0 {
            return Err(StoreError::Corrupt("Fact turn ordinal out of range".into()));
        }
        for (_, (_, _, _, _, page)) in &self.pages {
            let start = page.first_turn_ord as usize;
            if global_ord >= start && global_ord < start.saturating_add(page.turns.len()) {
                return Ok(page.turns[global_ord - start].turn_id == actual.as_str());
            }
        }
        // Binary search `0..index.page_count` for the page owning `global_ord`.
        let mut lo = 0_u64;
        let mut hi = index.page_count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let page =
                self.get_or_load_page_by_seq(connection, session_id, index.page_count, mid)?;
            let start = page.first_turn_ord as usize;
            let end = start.saturating_add(page.turns.len());
            if global_ord < start {
                hi = mid;
            } else if global_ord >= end {
                lo = mid + 1;
            } else {
                return Ok(page.turns[global_ord - start].turn_id == actual.as_str());
            }
        }
        Err(StoreError::Corrupt("Fact turn ordinal out of range".into()))
    }
}

fn decode_page_row(
    row: &rusqlite::Row<'_>,
) -> Result<(u64, (u64, u64, u64, u64), SessionIndexPage)> {
    let pseq = decode_u64("page_seq", row.get(0).map_err(sql_error)?)?;
    let ff = decode_u64("first_fact_seq", row.get(1).map_err(sql_error)?)?;
    let ef = decode_u64("end_fact_seq", row.get(2).map_err(sql_error)?)?;
    let fc = decode_u64("first_control_seq", row.get(3).map_err(sql_error)?)?;
    let ec = decode_u64("end_control_seq", row.get(4).map_err(sql_error)?)?;
    let blob = match row.get_ref(5).map_err(sql_error)? {
        rusqlite::types::ValueRef::Blob(bytes) => bytes,
        rusqlite::types::ValueRef::Null => {
            return Err(StoreError::Corrupt(
                "session_index_pages blob exceeds byte bound".into(),
            ));
        }
        _ => {
            return Err(StoreError::Corrupt(
                "session_index_pages blob is not BLOB".into(),
            ));
        }
    };
    let page = decode_index_page(blob)?;
    Ok((pseq, (ff, ef, fc, ec), page))
}

fn query_single_page_by_seq(
    connection: &Connection,
    session_id: &SessionId,
    page_seq: u64,
) -> Result<(u64, u64, u64, u64, SessionIndexPage)> {
    let mut stmt = connection
        .prepare_cached(
            "SELECT page_seq, first_fact_seq, end_fact_seq, first_control_seq, end_control_seq,
                    CASE WHEN octet_length(page_blob) <= ?3 THEN page_blob END
             FROM session_index_pages
             WHERE session_id = ?1 AND page_seq = ?2",
        )
        .map_err(sql_error)?;
    let mut rows = stmt
        .query(params![
            session_id.as_str(),
            sqlite_u64("page_seq", page_seq)?,
            i64::try_from(MAXIMUM_SESSION_INDEX_BLOB_BYTES).expect("bounded page blob"),
        ])
        .map_err(sql_error)?;
    let row = rows
        .next()
        .map_err(sql_error)?
        .ok_or_else(|| StoreError::Corrupt("missing session_index_pages row".into()))?;
    let (_, bounds, page) = decode_page_row(row)?;
    Ok((bounds.0, bounds.1, bounds.2, bounds.3, page))
}

fn query_page_covering_fact(
    connection: &Connection,
    session_id: &SessionId,
    page_count: u64,
    seq: u64,
) -> Result<(u64, (u64, u64, u64, u64), SessionIndexPage)> {
    let mut stmt = connection
        .prepare_cached(
            "SELECT page_seq, first_fact_seq, end_fact_seq, first_control_seq, end_control_seq,
                    CASE WHEN octet_length(page_blob) <= ?4 THEN page_blob END
             FROM session_index_pages
             WHERE session_id = ?1
               AND page_seq < ?2
               AND first_fact_seq > 0
               AND first_fact_seq <= ?3
               AND end_fact_seq >= ?3
             ORDER BY page_seq
             LIMIT 1",
        )
        .map_err(sql_error)?;
    let mut rows = stmt
        .query(params![
            session_id.as_str(),
            sqlite_u64("page_count", page_count)?,
            sqlite_u64("Fact sequence", seq)?,
            i64::try_from(MAXIMUM_SESSION_INDEX_BLOB_BYTES).expect("bounded page blob"),
        ])
        .map_err(sql_error)?;
    let row = rows
        .next()
        .map_err(sql_error)?
        .ok_or_else(|| StoreError::Corrupt("missing canonical Fact in paged index".into()))?;
    decode_page_row(row)
}

fn query_page_covering_control(
    connection: &Connection,
    session_id: &SessionId,
    page_count: u64,
    seq: u64,
) -> Result<(u64, (u64, u64, u64, u64), SessionIndexPage)> {
    let mut stmt = connection
        .prepare_cached(
            "SELECT page_seq, first_fact_seq, end_fact_seq, first_control_seq, end_control_seq,
                    CASE WHEN octet_length(page_blob) <= ?4 THEN page_blob END
             FROM session_index_pages
             WHERE session_id = ?1
               AND page_seq < ?2
               AND first_control_seq > 0
               AND first_control_seq <= ?3
               AND end_control_seq >= ?3
             ORDER BY page_seq
             LIMIT 1",
        )
        .map_err(sql_error)?;
    let mut rows = stmt
        .query(params![
            session_id.as_str(),
            sqlite_u64("page_count", page_count)?,
            sqlite_u64("control sequence", seq)?,
            i64::try_from(MAXIMUM_SESSION_INDEX_BLOB_BYTES).expect("bounded page blob"),
        ])
        .map_err(sql_error)?;
    let row = rows
        .next()
        .map_err(sql_error)?
        .ok_or_else(|| StoreError::Corrupt("missing canonical control in paged index".into()))?;
    decode_page_row(row)
}

/// Streams `(seq, FactEntryMeta)` in ascending order over `start_seq..=end_seq`, seeking initial
/// segments in `O(log S)` and loading only overlapping `session_index_pages` rows until `visit`
/// breaks.
pub(super) fn visit_fact_metas_forward(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    cache: &mut PagedIndexCache,
    start_seq: u64,
    end_seq: u64,
    mut visit: impl FnMut(u64, FactEntryMeta) -> Result<ControlFlow<()>>,
) -> Result<()> {
    if start_seq == 0 || start_seq > end_seq {
        return Ok(());
    }
    let mut expected = start_seq;
    if start_seq <= index.base_fact_seq {
        if index.page_count == 0 {
            return Err(StoreError::Corrupt("missing canonical Fact".into()));
        }
        let paged_end = end_seq.min(index.base_fact_seq);
        let mut stmt = connection
            .prepare_cached(
                "SELECT page_seq, first_fact_seq, end_fact_seq, first_control_seq, end_control_seq,
                        CASE WHEN octet_length(page_blob) <= ?5 THEN page_blob END
                 FROM session_index_pages
                 WHERE session_id = ?1
                   AND page_seq < ?2
                   AND first_fact_seq > 0
                   AND first_fact_seq <= ?4
                   AND end_fact_seq >= ?3
                 ORDER BY page_seq",
            )
            .map_err(sql_error)?;
        let mut rows = stmt
            .query(params![
                session_id.as_str(),
                sqlite_u64("page_count", index.page_count)?,
                sqlite_u64("start Fact sequence", start_seq)?,
                sqlite_u64("end Fact sequence", paged_end)?,
                i64::try_from(MAXIMUM_SESSION_INDEX_BLOB_BYTES).expect("bounded page blob"),
            ])
            .map_err(sql_error)?;
        while let Some(row) = rows.next().map_err(sql_error)? {
            super::cold_validation::check()?;
            let (pseq, bounds, page) = decode_page_row(row)?;
            let broken =
                visit_segments_fact_slice(&page.segments, &mut expected, paged_end, &mut visit)?;
            cache.insert_page(pseq, bounds, page);
            if broken {
                return Ok(());
            }
        }
        if expected <= paged_end {
            return Err(StoreError::Corrupt("missing canonical Fact".into()));
        }
    }
    if expected <= end_seq {
        if visit_segments_fact_slice(&index.segments, &mut expected, end_seq, &mut visit)? {
            return Ok(());
        }
        if expected <= end_seq && !index.tail.facts.is_empty() {
            if expected < index.tail.first_fact_seq {
                return Err(StoreError::Corrupt("missing canonical Fact".into()));
            }
            let start_off = usize::try_from(expected - index.tail.first_fact_seq)
                .map_err(|_| StoreError::Corrupt("Fact tail offset overflow".into()))?;
            for &meta in index.tail.facts.get(start_off..).unwrap_or(&[]) {
                if expected > end_seq {
                    break;
                }
                if visit(expected, meta)?.is_break() {
                    return Ok(());
                }
                expected += 1;
            }
        }
        if expected <= end_seq {
            return Err(StoreError::Corrupt("missing canonical Fact".into()));
        }
    }
    Ok(())
}

fn visit_segments_fact_slice(
    segments: &[LogSegmentMeta],
    expected: &mut u64,
    end_seq: u64,
    visit: &mut impl FnMut(u64, FactEntryMeta) -> Result<ControlFlow<()>>,
) -> Result<bool> {
    let start_idx = segments.partition_point(|seg| {
        seg.first_fact_seq.saturating_add(seg.facts.len() as u64) <= *expected
    });
    for seg in &segments[start_idx..] {
        if seg.facts.is_empty() {
            continue;
        }
        if seg.first_fact_seq > end_seq {
            break;
        }
        if *expected < seg.first_fact_seq {
            return Err(StoreError::Corrupt(
                "noncontiguous Fact segment range".into(),
            ));
        }
        let start_off = usize::try_from(*expected - seg.first_fact_seq)
            .map_err(|_| StoreError::Corrupt("Fact segment offset overflow".into()))?;
        for &meta in seg.facts.get(start_off..).unwrap_or(&[]) {
            if *expected > end_seq {
                return Ok(false);
            }
            if visit(*expected, meta)?.is_break() {
                return Ok(true);
            }
            *expected += 1;
        }
    }
    Ok(false)
}

/// Streams `(seq, FactEntryMeta)` in descending order from `start_seq` down to `1`, loading
/// overlapping `session_index_pages` in `DESC` order only as needed until `visit` breaks.
pub(super) fn visit_fact_metas_backward(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    cache: &mut PagedIndexCache,
    start_seq: u64,
    mut visit: impl FnMut(u64, FactEntryMeta) -> Result<ControlFlow<()>>,
) -> Result<()> {
    if start_seq == 0 {
        return Ok(());
    }
    let mut cursor = start_seq;
    if !index.tail.facts.is_empty() && cursor >= index.tail.first_fact_seq {
        let tail_end = index
            .tail
            .first_fact_seq
            .saturating_add(index.tail.facts.len() as u64)
            - 1;
        if cursor > tail_end {
            return Err(StoreError::Corrupt("missing canonical Fact".into()));
        }
        let max_off = usize::try_from(cursor - index.tail.first_fact_seq)
            .map_err(|_| StoreError::Corrupt("Fact tail offset overflow".into()))?;
        for idx in (0..=max_off).rev() {
            if visit(cursor, index.tail.facts[idx])?.is_break() {
                return Ok(());
            }
            cursor -= 1;
        }
    }
    if cursor > index.base_fact_seq {
        if visit_segments_fact_slice_rev(
            &index.segments,
            &mut cursor,
            index.base_fact_seq,
            &mut visit,
        )? {
            return Ok(());
        }
        if cursor > index.base_fact_seq {
            return Err(StoreError::Corrupt("missing canonical Fact".into()));
        }
    }
    if cursor > 0 {
        if index.page_count == 0 {
            return Err(StoreError::Corrupt("missing canonical Fact".into()));
        }
        let mut stmt = connection
            .prepare_cached(
                "SELECT page_seq, first_fact_seq, end_fact_seq, first_control_seq, end_control_seq,
                        CASE WHEN octet_length(page_blob) <= ?4 THEN page_blob END
                 FROM session_index_pages
                 WHERE session_id = ?1
                   AND page_seq < ?2
                   AND first_fact_seq > 0
                   AND first_fact_seq <= ?3
                 ORDER BY page_seq DESC",
            )
            .map_err(sql_error)?;
        let mut rows = stmt
            .query(params![
                session_id.as_str(),
                sqlite_u64("page_count", index.page_count)?,
                sqlite_u64("cursor Fact sequence", cursor)?,
                i64::try_from(MAXIMUM_SESSION_INDEX_BLOB_BYTES).expect("bounded page blob"),
            ])
            .map_err(sql_error)?;
        while let Some(row) = rows.next().map_err(sql_error)? {
            super::cold_validation::check()?;
            let (pseq, bounds, page) = decode_page_row(row)?;
            let floor = bounds.0.saturating_sub(1);
            let broken =
                visit_segments_fact_slice_rev(&page.segments, &mut cursor, floor, &mut visit)?;
            cache.insert_page(pseq, bounds, page);
            if broken || cursor == 0 {
                return Ok(());
            }
        }
        if cursor > 0 {
            return Err(StoreError::Corrupt("missing canonical Fact".into()));
        }
    }
    Ok(())
}

fn visit_segments_fact_slice_rev(
    segments: &[LogSegmentMeta],
    cursor: &mut u64,
    stop_floor_exclusive: u64,
    visit: &mut impl FnMut(u64, FactEntryMeta) -> Result<ControlFlow<()>>,
) -> Result<bool> {
    if *cursor <= stop_floor_exclusive {
        return Ok(false);
    }
    let start_idx = segments.partition_point(|seg| {
        seg.first_fact_seq.saturating_add(seg.facts.len() as u64) <= *cursor
    });
    let end_seg = if start_idx < segments.len() {
        start_idx
    } else if !segments.is_empty() {
        segments.len() - 1
    } else {
        return Err(StoreError::Corrupt("missing canonical Fact".into()));
    };
    for seg in segments[..=end_seg].iter().rev() {
        if seg.facts.is_empty() {
            continue;
        }
        let seg_last = seg.first_fact_seq + seg.facts.len() as u64 - 1;
        if *cursor > seg_last {
            return Err(StoreError::Corrupt(
                "noncontiguous Fact segment range".into(),
            ));
        }
        let max_off = usize::try_from(*cursor - seg.first_fact_seq)
            .map_err(|_| StoreError::Corrupt("Fact segment offset overflow".into()))?;
        for idx in (0..=max_off).rev() {
            if visit(*cursor, seg.facts[idx])?.is_break() {
                return Ok(true);
            }
            *cursor -= 1;
            if *cursor <= stop_floor_exclusive {
                return Ok(false);
            }
        }
    }
    Ok(false)
}

/// Streams `(seq, ControlEntryMeta)` in ascending order over `start_seq..=end_seq`.
pub(super) fn visit_control_metas_forward(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    cache: &mut PagedIndexCache,
    start_seq: u64,
    end_seq: u64,
    mut visit: impl FnMut(u64, ControlEntryMeta) -> Result<ControlFlow<()>>,
) -> Result<()> {
    if start_seq == 0 || start_seq > end_seq {
        return Ok(());
    }
    let mut expected = start_seq;
    if start_seq <= index.base_control_seq {
        if index.page_count == 0 {
            return Err(StoreError::Corrupt("missing canonical control".into()));
        }
        let paged_end = end_seq.min(index.base_control_seq);
        let mut stmt = connection
            .prepare_cached(
                "SELECT page_seq, first_fact_seq, end_fact_seq, first_control_seq, end_control_seq,
                        CASE WHEN octet_length(page_blob) <= ?5 THEN page_blob END
                 FROM session_index_pages
                 WHERE session_id = ?1
                   AND page_seq < ?2
                   AND first_control_seq > 0
                   AND first_control_seq <= ?4
                   AND end_control_seq >= ?3
                 ORDER BY page_seq",
            )
            .map_err(sql_error)?;
        let mut rows = stmt
            .query(params![
                session_id.as_str(),
                sqlite_u64("page_count", index.page_count)?,
                sqlite_u64("start control sequence", start_seq)?,
                sqlite_u64("end control sequence", paged_end)?,
                i64::try_from(MAXIMUM_SESSION_INDEX_BLOB_BYTES).expect("bounded page blob"),
            ])
            .map_err(sql_error)?;
        while let Some(row) = rows.next().map_err(sql_error)? {
            super::cold_validation::check()?;
            let (pseq, bounds, page) = decode_page_row(row)?;
            let broken =
                visit_segments_control_slice(&page.segments, &mut expected, paged_end, &mut visit)?;
            cache.insert_page(pseq, bounds, page);
            if broken {
                return Ok(());
            }
        }
        if expected <= paged_end {
            return Err(StoreError::Corrupt("missing canonical control".into()));
        }
    }
    if expected <= end_seq {
        if visit_segments_control_slice(&index.segments, &mut expected, end_seq, &mut visit)? {
            return Ok(());
        }
        if expected <= end_seq && !index.tail.controls.is_empty() {
            if expected < index.tail.first_control_seq {
                return Err(StoreError::Corrupt("missing canonical control".into()));
            }
            let start_off = usize::try_from(expected - index.tail.first_control_seq)
                .map_err(|_| StoreError::Corrupt("control tail offset overflow".into()))?;
            for &meta in index.tail.controls.get(start_off..).unwrap_or(&[]) {
                if expected > end_seq {
                    break;
                }
                if visit(expected, meta)?.is_break() {
                    return Ok(());
                }
                expected += 1;
            }
        }
        if expected <= end_seq {
            return Err(StoreError::Corrupt("missing canonical control".into()));
        }
    }
    Ok(())
}

fn visit_segments_control_slice(
    segments: &[LogSegmentMeta],
    expected: &mut u64,
    end_seq: u64,
    visit: &mut impl FnMut(u64, ControlEntryMeta) -> Result<ControlFlow<()>>,
) -> Result<bool> {
    let start_idx = segments.partition_point(|seg| {
        seg.first_control_seq
            .saturating_add(seg.controls.len() as u64)
            <= *expected
    });
    for seg in &segments[start_idx..] {
        if seg.controls.is_empty() {
            continue;
        }
        if seg.first_control_seq > end_seq {
            break;
        }
        if *expected < seg.first_control_seq {
            return Err(StoreError::Corrupt(
                "noncontiguous control segment range".into(),
            ));
        }
        let start_off = usize::try_from(*expected - seg.first_control_seq)
            .map_err(|_| StoreError::Corrupt("control segment offset overflow".into()))?;
        for &meta in seg.controls.get(start_off..).unwrap_or(&[]) {
            if *expected > end_seq {
                return Ok(false);
            }
            if visit(*expected, meta)?.is_break() {
                return Ok(true);
            }
            *expected += 1;
        }
    }
    Ok(false)
}

/// Streams all `SessionIndexPage`s of `session_id` in ascending or descending `page_seq` order.
pub(super) fn stream_index_pages(
    connection: &Connection,
    session_id: &SessionId,
    page_count: u64,
    descending: bool,
    mut visit: impl FnMut(u64, (u64, u64, u64, u64), SessionIndexPage) -> Result<ControlFlow<()>>,
) -> Result<()> {
    if page_count == 0 {
        return Ok(());
    }
    let sql = if descending {
        "SELECT page_seq, first_fact_seq, end_fact_seq, first_control_seq, end_control_seq,
                CASE WHEN octet_length(page_blob) <= ?3 THEN page_blob END
         FROM session_index_pages
         WHERE session_id = ?1 AND page_seq < ?2
         ORDER BY page_seq DESC"
    } else {
        "SELECT page_seq, first_fact_seq, end_fact_seq, first_control_seq, end_control_seq,
                CASE WHEN octet_length(page_blob) <= ?3 THEN page_blob END
         FROM session_index_pages
         WHERE session_id = ?1 AND page_seq < ?2
         ORDER BY page_seq"
    };
    let mut stmt = connection.prepare_cached(sql).map_err(sql_error)?;
    let mut rows = stmt
        .query(params![
            session_id.as_str(),
            sqlite_u64("page_count", page_count)?,
            i64::try_from(MAXIMUM_SESSION_INDEX_BLOB_BYTES).expect("bounded page blob"),
        ])
        .map_err(sql_error)?;
    while let Some(row) = rows.next().map_err(sql_error)? {
        super::cold_validation::check()?;
        let (pseq, bounds, page) = decode_page_row(row)?;
        if visit(pseq, bounds, page)?.is_break() {
            break;
        }
    }
    Ok(())
}

pub(super) fn find_turn_anywhere(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    turn_id: &str,
) -> Result<Option<(usize, IndexedTurn)>> {
    if let Some((ord, turn)) = index.find_turn(turn_id) {
        return Ok(Some((ord, turn.clone())));
    }
    if index.page_count == 0 {
        return Ok(None);
    }
    let mut found = None;
    stream_index_pages(
        connection,
        session_id,
        index.page_count,
        true,
        |_, _, page| {
            if let Some((local_idx, turn)) = page
                .turns
                .iter()
                .enumerate()
                .find(|(_, t)| t.turn_id == turn_id)
            {
                found = Some((page.first_turn_ord as usize + local_idx, turn.clone()));
                return Ok(ControlFlow::Break(()));
            }
            Ok(ControlFlow::Continue(()))
        },
    )?;
    Ok(found)
}

pub(super) fn turn_contains_model_effect(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    turn_ord: usize,
    turn: &IndexedTurn,
    effect_id: &str,
    bit: u8,
) -> Result<bool> {
    if (turn.model_effects.get(effect_id).copied().unwrap_or(0) & bit) != 0 {
        return Ok(true);
    }
    if !turn.has_spilled_effects || index.page_count == 0 {
        return Ok(false);
    }
    let ord_u32 = u32::try_from(turn_ord).unwrap_or(u32::MAX);
    let mut matched = false;
    stream_index_pages(
        connection,
        session_id,
        index.page_count,
        true,
        |_, _, page| {
            if let Some(effects) = page.turn_model_effects.get(&ord_u32)
                && (effects.get(effect_id).copied().unwrap_or(0) & bit) != 0
            {
                matched = true;
                return Ok(ControlFlow::Break(()));
            }
            Ok(ControlFlow::Continue(()))
        },
    )?;
    Ok(matched)
}

pub(super) fn previous_intent_seq(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    upper: u64,
    is_compaction: bool,
) -> Result<Option<u64>> {
    let hot_slice = if is_compaction {
        &index.compaction_intents
    } else {
        &index.conversation_intents
    };
    let pos = hot_slice.partition_point(|&seq| seq <= upper);
    if pos > 0 {
        return Ok(Some(hot_slice[pos - 1]));
    }
    if index.page_count == 0 {
        return Ok(None);
    }
    let mut stmt = connection
        .prepare_cached(
            "SELECT page_seq, first_fact_seq, end_fact_seq, first_control_seq, end_control_seq,
                    CASE WHEN octet_length(page_blob) <= ?4 THEN page_blob END
             FROM session_index_pages
             WHERE session_id = ?1
               AND page_seq < ?2
               AND first_fact_seq > 0
               AND first_fact_seq <= ?3
             ORDER BY page_seq DESC",
        )
        .map_err(sql_error)?;
    let mut rows = stmt
        .query(params![
            session_id.as_str(),
            sqlite_u64("page_count", index.page_count)?,
            sqlite_u64("intent horizon", upper)?,
            i64::try_from(MAXIMUM_SESSION_INDEX_BLOB_BYTES).expect("bounded page blob"),
        ])
        .map_err(sql_error)?;
    while let Some(row) = rows.next().map_err(sql_error)? {
        super::cold_validation::check()?;
        let (_, _, page) = decode_page_row(row)?;
        let slice = if is_compaction {
            &page.compaction_intents
        } else {
            &page.conversation_intents
        };
        let p = slice.partition_point(|&seq| seq <= upper);
        if p > 0 {
            return Ok(Some(slice[p - 1]));
        }
    }
    Ok(None)
}

pub(super) fn latest_command_fact_seq(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    command_id: &str,
) -> Result<Option<u64>> {
    if let Some(seq) = index
        .command_facts
        .iter()
        .filter(|entry| entry.command_id == command_id)
        .map(|entry| entry.seq)
        .max()
    {
        return Ok(Some(seq));
    }
    if index.page_count == 0 {
        return Ok(None);
    }
    let mut found = None;
    stream_index_pages(
        connection,
        session_id,
        index.page_count,
        true,
        |_, _, page| {
            if let Some(seq) = page
                .command_facts
                .iter()
                .filter(|entry| entry.command_id == command_id)
                .map(|entry| entry.seq)
                .max()
            {
                found = Some(seq);
                return Ok(ControlFlow::Break(()));
            }
            Ok(ControlFlow::Continue(()))
        },
    )?;
    Ok(found)
}

pub(super) fn command_stage_exists(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    command_id: &str,
    stage: &str,
) -> Result<bool> {
    if index
        .command_facts
        .iter()
        .any(|entry| entry.command_id == command_id && entry.stage == stage)
    {
        return Ok(true);
    }
    if index.page_count == 0 {
        return Ok(false);
    }
    let mut exists = false;
    stream_index_pages(
        connection,
        session_id,
        index.page_count,
        true,
        |_, _, page| {
            if page
                .command_facts
                .iter()
                .any(|entry| entry.command_id == command_id && entry.stage == stage)
            {
                exists = true;
                return Ok(ControlFlow::Break(()));
            }
            Ok(ControlFlow::Continue(()))
        },
    )?;
    Ok(exists)
}

pub(super) fn find_settled_message(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    message_id: &str,
) -> Result<Option<SettledMessageEntry>> {
    if let Some(entry) = index
        .settled_messages
        .iter()
        .find(|entry| entry.message_id == message_id)
    {
        return Ok(Some(entry.clone()));
    }
    if index.page_count == 0 {
        return Ok(None);
    }
    let mut found = None;
    stream_index_pages(
        connection,
        session_id,
        index.page_count,
        true,
        |_, _, page| {
            if let Some(entry) = page
                .settled_messages
                .iter()
                .find(|entry| entry.message_id == message_id)
            {
                found = Some(entry.clone());
                return Ok(ControlFlow::Break(()));
            }
            Ok(ControlFlow::Continue(()))
        },
    )?;
    Ok(found)
}

pub(super) fn latest_settled_for_slot(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    slot_id: &str,
) -> Result<Option<SettledMessageEntry>> {
    let mut best: Option<SettledMessageEntry> = index
        .settled_messages
        .iter()
        .filter(|entry| entry.queue_slot_id == slot_id)
        .max_by_key(|entry| entry.accepted_control_seq)
        .cloned();
    if index.page_count == 0 {
        return Ok(best);
    }
    stream_index_pages(
        connection,
        session_id,
        index.page_count,
        true,
        |_, _, page| {
            if let Some(candidate) = page
                .settled_messages
                .iter()
                .filter(|entry| entry.queue_slot_id == slot_id)
                .max_by_key(|entry| entry.accepted_control_seq)
            {
                if best
                    .as_ref()
                    .is_none_or(|b| candidate.accepted_control_seq > b.accepted_control_seq)
                {
                    best = Some(candidate.clone());
                }
            }
            Ok(ControlFlow::Continue(()))
        },
    )?;
    Ok(best)
}

pub(super) fn find_queue_mutation_seq(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    operation_id: &str,
) -> Result<Option<u64>> {
    if let Some(&seq) = index.queue_mutations.get(operation_id) {
        return Ok(Some(seq));
    }
    if index.page_count == 0 {
        return Ok(None);
    }
    let mut found = None;
    stream_index_pages(
        connection,
        session_id,
        index.page_count,
        true,
        |_, _, page| {
            if let Some(&seq) = page.queue_mutations.get(operation_id) {
                found = Some(seq);
                return Ok(ControlFlow::Break(()));
            }
            Ok(ControlFlow::Continue(()))
        },
    )?;
    Ok(found)
}

pub(super) fn find_feedback_control_seq(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    message_seq: u64,
    through: u64,
) -> Result<Option<u64>> {
    if let Some(positions) = index.message_feedback.get(&message_seq)
        && let Some(&seq) = positions.iter().rev().find(|&&seq| seq <= through)
    {
        return Ok(Some(seq));
    }
    if index.page_count == 0 {
        return Ok(None);
    }
    let mut stmt = connection
        .prepare_cached(
            "SELECT page_seq, first_fact_seq, end_fact_seq, first_control_seq, end_control_seq,
                    CASE WHEN octet_length(page_blob) <= ?4 THEN page_blob END
             FROM session_index_pages
             WHERE session_id = ?1
               AND page_seq < ?2
               AND first_control_seq > 0
               AND first_control_seq <= ?3
             ORDER BY page_seq DESC",
        )
        .map_err(sql_error)?;
    let mut rows = stmt
        .query(params![
            session_id.as_str(),
            sqlite_u64("page_count", index.page_count)?,
            sqlite_u64("feedback horizon", through)?,
            i64::try_from(MAXIMUM_SESSION_INDEX_BLOB_BYTES).expect("bounded page blob"),
        ])
        .map_err(sql_error)?;
    while let Some(row) = rows.next().map_err(sql_error)? {
        super::cold_validation::check()?;
        let (_, _, page) = decode_page_row(row)?;
        if let Some(positions) = page.message_feedback.get(&message_seq)
            && let Some(&seq) = positions.iter().rev().find(|&&seq| seq <= through)
        {
            return Ok(Some(seq));
        }
    }
    Ok(None)
}

pub(super) fn find_domain_request(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    request_id: &str,
) -> Result<Option<IndexedDomainRequest>> {
    if let Some(req) = index.domain_requests.get(request_id) {
        return Ok(Some(req.clone()));
    }
    if index.page_count == 0 {
        return Ok(None);
    }
    let mut found = None;
    stream_index_pages(
        connection,
        session_id,
        index.page_count,
        true,
        |_, _, page| {
            if let Some(req) = page.domain_requests.get(request_id) {
                found = Some(req.clone());
                return Ok(ControlFlow::Break(()));
            }
            Ok(ControlFlow::Continue(()))
        },
    )?;
    Ok(found)
}

pub(super) fn turn_domain_usage(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    turn_id: &str,
) -> Result<(u64, u64)> {
    let mut records = 0_u64;
    let mut bytes = 0_u64;
    for entry in index.domain_requests.values() {
        if entry.source_turn_id.as_deref() == Some(turn_id) {
            records += 1;
            bytes = bytes
                .checked_add(entry.control_bytes as u64)
                .ok_or_else(|| StoreError::Corrupt("domain usage bytes overflow".into()))?;
        }
    }
    if index.page_count > 0 && index.find_turn(turn_id).is_none() {
        stream_index_pages(
            connection,
            session_id,
            index.page_count,
            false,
            |_, _, page| {
                for entry in page.domain_requests.values() {
                    if entry.source_turn_id.as_deref() == Some(turn_id) {
                        records += 1;
                        bytes = bytes
                            .checked_add(entry.control_bytes as u64)
                            .ok_or_else(|| {
                                StoreError::Corrupt("domain usage bytes overflow".into())
                            })?;
                    }
                }
                Ok(ControlFlow::Continue(()))
            },
        )?;
    }
    Ok((records, bytes))
}

fn query_pages_through_control_desc<T>(
    connection: &Connection,
    session_id: &SessionId,
    page_count: u64,
    horizon: u64,
    mut visit: impl FnMut(&SessionIndexPage) -> Result<ControlFlow<T>>,
) -> Result<Option<T>> {
    if page_count == 0 || horizon == 0 {
        return Ok(None);
    }
    let mut stmt = connection
        .prepare_cached(
            "SELECT page_seq, first_fact_seq, end_fact_seq, first_control_seq, end_control_seq,
                    CASE WHEN octet_length(page_blob) <= ?4 THEN page_blob END
             FROM session_index_pages
             WHERE session_id = ?1
               AND page_seq < ?2
               AND first_control_seq > 0
               AND first_control_seq <= ?3
             ORDER BY page_seq DESC",
        )
        .map_err(sql_error)?;
    let mut rows = stmt
        .query(params![
            session_id.as_str(),
            sqlite_u64("page_count", page_count)?,
            sqlite_u64("control horizon", horizon)?,
            i64::try_from(MAXIMUM_SESSION_INDEX_BLOB_BYTES).expect("bounded page blob"),
        ])
        .map_err(sql_error)?;
    while let Some(row) = rows.next().map_err(sql_error)? {
        super::cold_validation::check()?;
        let (_, _, page) = decode_page_row(row)?;
        if let ControlFlow::Break(value) = visit(&page)? {
            return Ok(Some(value));
        }
    }
    Ok(None)
}

pub(super) fn read_domain_version_at(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    id: &str,
    horizon: u64,
) -> Result<Option<StoreDomainHead>> {
    let mut best_ver: Option<IndexedDomainVersion> = None;
    if let Some(versions) = index.domain_versions.get(id) {
        let pos = versions.partition_point(|entry| entry.control_seq <= horizon);
        if pos > 0 {
            best_ver = Some(versions[pos - 1]);
        }
    }
    if best_ver.is_none() && index.page_count > 0 {
        best_ver = query_pages_through_control_desc(
            connection,
            session_id,
            index.page_count,
            horizon,
            |page| {
                if let Some(versions) = page.domain_versions.get(id) {
                    let pos = versions.partition_point(|entry| entry.control_seq <= horizon);
                    if pos > 0 {
                        return Ok(ControlFlow::Break(versions[pos - 1]));
                    }
                }
                Ok(ControlFlow::Continue(()))
            },
        )?;
    }
    let Some(selected) = best_ver else {
        return Ok(None);
    };

    let mut latest_rem_seq = 0_u64;
    if let Some(removals) = index.domain_removals.get(id) {
        let rpos = removals.partition_point(|&(seq, _)| seq <= horizon);
        if rpos > 0 {
            latest_rem_seq = removals[rpos - 1].0;
        }
    }
    if latest_rem_seq == 0 && index.page_count > 0 && selected.control_seq <= index.base_control_seq
    {
        if let Some(rseq) = query_pages_through_control_desc(
            connection,
            session_id,
            index.page_count,
            horizon,
            |page| {
                if let Some(removals) = page.domain_removals.get(id) {
                    let rpos = removals.partition_point(|&(seq, _)| seq <= horizon);
                    if rpos > 0 {
                        return Ok(ControlFlow::Break(removals[rpos - 1].0));
                    }
                }
                Ok(ControlFlow::Continue(()))
            },
        )? {
            latest_rem_seq = rseq;
        }
    }
    if latest_rem_seq > selected.control_seq {
        return Ok(None);
    }
    if selected.control_seq == 0
        || selected.codec_version == 0
        || selected.revision == 0
        || selected.snapshot_bytes == 0
        || selected.update_index >= MAXIMUM_SESSION_DOMAINS
    {
        return Err(StoreError::Corrupt("invalid indexed domain version".into()));
    }
    Ok(Some(StoreDomainHead {
        identity: DomainIdentity::new(id, selected.codec_version)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
        control_seq: selected.control_seq,
        update_index: selected.update_index,
        revision: DomainRevision::new(selected.revision),
        snapshot_bytes: selected.snapshot_bytes,
    }))
}

pub(super) fn read_domain_membership_at(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    horizon: u64,
) -> Result<Option<(u64, Vec<String>)>> {
    let pos = index
        .domain_memberships
        .partition_point(|(seq, _)| *seq <= horizon);
    let candidate = if pos > 0 {
        Some(index.domain_memberships[pos - 1].clone())
    } else if index.page_count > 0 {
        query_pages_through_control_desc(
            connection,
            session_id,
            index.page_count,
            horizon,
            |page| {
                let p = page
                    .domain_memberships
                    .partition_point(|(seq, _)| *seq <= horizon);
                if p > 0 {
                    return Ok(ControlFlow::Break(page.domain_memberships[p - 1].clone()));
                }
                Ok(ControlFlow::Continue(()))
            },
        )?
    } else {
        None
    };
    let Some((cut, names)) = candidate else {
        return Ok(None);
    };
    if names.len() > MAXIMUM_SESSION_DOMAINS || names.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(StoreError::Corrupt(
            "domain membership is oversized or unordered".into(),
        ));
    }
    for name in &names {
        rsi_agent_session_protocol::validate_identifier("domain", name)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
    }
    Ok(Some((cut, names)))
}

pub(super) fn read_generation_position_at(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    horizon: u64,
) -> Result<Option<u64>> {
    let pos = index
        .generation_selections
        .partition_point(|&seq| seq <= horizon);
    if pos > 0 {
        return Ok(Some(index.generation_selections[pos - 1]));
    }
    query_pages_through_control_desc(connection, session_id, index.page_count, horizon, |page| {
        let p = page
            .generation_selections
            .partition_point(|&seq| seq <= horizon);
        if p > 0 {
            return Ok(ControlFlow::Break(page.generation_selections[p - 1]));
        }
        Ok(ControlFlow::Continue(()))
    })
}

pub(super) fn max_domain_seq_at(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    horizon: Option<u64>,
) -> Result<u64> {
    let Some(cap) = horizon else {
        // Hot `SessionIndex` always retains the overall `max_domain_seq` entry during spilling!
        return Ok(hot_max_domain_seq(index));
    };
    let mut best = 0_u64;
    for versions in index.domain_versions.values() {
        let pos = versions.partition_point(|entry| entry.control_seq <= cap);
        if pos > 0 {
            best = best.max(versions[pos - 1].control_seq);
        }
    }
    for removals in index.domain_removals.values() {
        let pos = removals.partition_point(|&(seq, _)| seq <= cap);
        if pos > 0 {
            best = best.max(removals[pos - 1].0);
        }
    }
    if best <= index.base_control_seq && index.page_count > 0 && cap > 0 {
        let _ = query_pages_through_control_desc(
            connection,
            session_id,
            index.page_count,
            cap,
            |page| {
                let mut page_best = 0_u64;
                for versions in page.domain_versions.values() {
                    let pos = versions.partition_point(|entry| entry.control_seq <= cap);
                    if pos > 0 {
                        page_best = page_best.max(versions[pos - 1].control_seq);
                    }
                }
                for removals in page.domain_removals.values() {
                    let pos = removals.partition_point(|&(seq, _)| seq <= cap);
                    if pos > 0 {
                        page_best = page_best.max(removals[pos - 1].0);
                    }
                }
                if page_best > 0 {
                    best = best.max(page_best);
                    return Ok(ControlFlow::Break(()));
                }
                Ok(ControlFlow::Continue(()))
            },
        )?;
    }
    Ok(best)
}

pub(super) fn find_program_run(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    run_id: &ProgramRunId,
) -> Result<Option<IndexedProgramRun>> {
    if let Some(entry) = index
        .program_runs
        .iter()
        .find(|candidate| &candidate.head.run_id == run_id)
    {
        return Ok(Some(entry.clone()));
    }
    if index.page_count == 0 {
        return Ok(None);
    }
    let mut found = None;
    stream_index_pages(
        connection,
        session_id,
        index.page_count,
        true,
        |_, _, page| {
            if let Some(entry) = page
                .program_runs
                .iter()
                .find(|candidate| &candidate.head.run_id == run_id)
            {
                found = Some(entry.clone());
                return Ok(ControlFlow::Break(()));
            }
            Ok(ControlFlow::Continue(()))
        },
    )?;
    Ok(found)
}

pub(super) fn find_program_for_creator(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    creator_turn: &TurnId,
) -> Result<Option<ProgramRunId>> {
    if let Some(entry) = index
        .program_runs
        .iter()
        .find(|entry| &entry.head.creator_turn_id == creator_turn)
    {
        return Ok(Some(entry.head.run_id.clone()));
    }
    if index.page_count == 0 {
        return Ok(None);
    }
    let mut found = None;
    stream_index_pages(
        connection,
        session_id,
        index.page_count,
        true,
        |_, _, page| {
            if let Some(entry) = page
                .program_runs
                .iter()
                .find(|entry| &entry.head.creator_turn_id == creator_turn)
            {
                found = Some(entry.head.run_id.clone());
                return Ok(ControlFlow::Break(()));
            }
            Ok(ControlFlow::Continue(()))
        },
    )?;
    Ok(found)
}

pub(super) fn visit_program_runs_reverse(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    mut visit: impl FnMut(&IndexedProgramRun) -> Result<ControlFlow<()>>,
) -> Result<()> {
    for entry in index.program_runs.iter().rev() {
        if visit(entry)?.is_break() {
            return Ok(());
        }
    }
    if index.page_count == 0 {
        return Ok(());
    }
    stream_index_pages(
        connection,
        session_id,
        index.page_count,
        true,
        |_, _, page| {
            for entry in page.program_runs.iter().rev() {
                if visit(entry)?.is_break() {
                    return Ok(ControlFlow::Break(()));
                }
            }
            Ok(ControlFlow::Continue(()))
        },
    )
}

pub(super) fn find_activation_controls(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    activation_id: &str,
) -> Result<Option<Vec<u64>>> {
    if let Some(seqs) = index.activation_controls.get(activation_id) {
        return Ok(Some(seqs.clone()));
    }
    if index.page_count == 0 {
        return Ok(None);
    }
    let mut found = None;
    stream_index_pages(
        connection,
        session_id,
        index.page_count,
        true,
        |_, _, page| {
            if let Some(seqs) = page.activation_controls.get(activation_id) {
                found = Some(seqs.clone());
                return Ok(ControlFlow::Break(()));
            }
            Ok(ControlFlow::Continue(()))
        },
    )?;
    Ok(found)
}

/// Validates and merges all `0..hot.page_count` pages with `hot` into one contiguous `SessionIndex`
/// view. Issues **zero** SQL queries when `hot.page_count == 0`.
#[allow(clippy::too_many_lines)]
pub(super) fn load_merged_session_index(
    connection: &Connection,
    session_id: &SessionId,
    hot: &SessionIndex,
) -> Result<SessionIndex> {
    if hot.page_count == 0 {
        if hot.first_turn_ord != 0
            || hot.base_fact_seq != 0
            || hot.base_control_seq != 0
            || hot.spilled_queue_mutations != 0
        {
            return Err(StoreError::Corrupt(
                "unpaged session_index carries nonzero spill offsets".into(),
            ));
        }
        return Ok(hot.clone());
    }

    let lookahead = hot
        .page_count
        .checked_add(1)
        .ok_or_else(|| StoreError::Corrupt("session index page_count overflow".into()))?;
    let mut stmt = connection
        .prepare_cached(
            "SELECT page_seq, first_fact_seq, end_fact_seq, first_control_seq, end_control_seq,
                    CASE WHEN octet_length(page_blob) <= ?3 THEN page_blob END
             FROM session_index_pages
             WHERE session_id = ?1
             ORDER BY page_seq
             LIMIT ?2",
        )
        .map_err(sql_error)?;
    let mut rows = stmt
        .query(params![
            session_id.as_str(),
            sqlite_u64("page lookahead", lookahead)?,
            i64::try_from(MAXIMUM_SESSION_INDEX_BLOB_BYTES).expect("bounded page blob"),
        ])
        .map_err(sql_error)?;

    let mut merged = SessionIndex::default();
    let mut pending_turn_effects: BTreeMap<u32, BTreeMap<String, u8>> = BTreeMap::new();
    let mut expected_page_seq = 0_u64;
    let mut running_fact_end = 0_u64;
    let mut running_ctrl_end = 0_u64;
    let mut expected_turn_ord = 0_u32;
    let mut observed_spilled_queue = 0_u64;

    while let Some(row) = rows.next().map_err(sql_error)? {
        super::cold_validation::check()?;
        if expected_page_seq >= hot.page_count {
            return Err(StoreError::Corrupt(
                "extra session_index_pages row beyond page_count".into(),
            ));
        }
        let (pseq, (ff, ef, fc, ec), page) = decode_page_row(row)?;
        if pseq != expected_page_seq || page.first_turn_ord != expected_turn_ord {
            return Err(StoreError::Corrupt(
                "noncontiguous session_index_pages sequence or turn ordinal".into(),
            ));
        }
        let mut page_facts = 0_u64;
        let mut page_ctrls = 0_u64;
        let mut expect_f = running_fact_end + 1;
        let mut expect_c = running_ctrl_end + 1;
        for seg in &page.segments {
            if seg.first_fact_seq != expect_f || seg.first_control_seq != expect_c {
                return Err(StoreError::Corrupt(
                    "noncontiguous segment sequence inside session_index_pages".into(),
                ));
            }
            page_facts = page_facts
                .checked_add(seg.facts.len() as u64)
                .ok_or_else(|| StoreError::Corrupt("page Fact count overflow".into()))?;
            page_ctrls = page_ctrls
                .checked_add(seg.controls.len() as u64)
                .ok_or_else(|| StoreError::Corrupt("page control count overflow".into()))?;
            expect_f += seg.facts.len() as u64;
            expect_c += seg.controls.len() as u64;
        }
        let expected_ff_ef = if page_facts > 0 {
            (running_fact_end + 1, running_fact_end + page_facts)
        } else {
            (0, 0)
        };
        let expected_fc_ec = if page_ctrls > 0 {
            (running_ctrl_end + 1, running_ctrl_end + page_ctrls)
        } else {
            (0, 0)
        };
        if (ff, ef) != expected_ff_ef || (fc, ec) != expected_fc_ec {
            return Err(StoreError::Corrupt(
                "session_index_pages SQL bounds disagree with page segments".into(),
            ));
        }
        running_fact_end += page_facts;
        running_ctrl_end += page_ctrls;
        expected_turn_ord = expected_turn_ord
            .checked_add(
                u32::try_from(page.turns.len())
                    .map_err(|_| StoreError::Corrupt("page turn count overflow".into()))?,
            )
            .ok_or_else(|| StoreError::Corrupt("page turn ordinal overflow".into()))?;

        merged.segments.extend(page.segments);
        merged.turns.extend(page.turns);
        for (ord, effects) in page.turn_model_effects {
            let target = pending_turn_effects.entry(ord).or_default();
            for (eff_id, mask) in effects {
                let slot = target.entry(eff_id).or_insert(0);
                if (*slot & mask) != 0 {
                    return Err(StoreError::Corrupt(
                        "duplicate spilled model effect stage in session_index_pages".into(),
                    ));
                }
                *slot |= mask;
            }
        }
        merged
            .conversation_intents
            .extend(page.conversation_intents);
        merged.compaction_intents.extend(page.compaction_intents);
        merged.settled_messages.extend(page.settled_messages);
        observed_spilled_queue =
            observed_spilled_queue.saturating_add(page.queue_mutations.len() as u64);
        for (op, seq) in page.queue_mutations {
            if merged.queue_mutations.insert(op, seq).is_some() {
                return Err(StoreError::Corrupt(
                    "duplicate queue mutation in session_index_pages".into(),
                ));
            }
        }
        for (k, v) in page.domain_versions {
            merged.domain_versions.entry(k).or_default().extend(v);
        }
        for (k, r) in page.domain_removals {
            merged.domain_removals.entry(k).or_default().extend(r);
        }
        merged.domain_memberships.extend(page.domain_memberships);
        for (k, req) in page.domain_requests {
            if merged.domain_requests.insert(k, req).is_some() {
                return Err(StoreError::Corrupt(
                    "duplicate domain request in session_index_pages".into(),
                ));
            }
        }
        merged
            .generation_selections
            .extend(page.generation_selections);
        merged.program_runs.extend(page.program_runs);
        for (k, seqs) in page.activation_controls {
            if merged.activation_controls.insert(k, seqs).is_some() {
                return Err(StoreError::Corrupt(
                    "duplicate activation entry in session_index_pages".into(),
                ));
            }
        }
        for (k, seqs) in page.message_feedback {
            merged.message_feedback.entry(k).or_default().extend(seqs);
        }
        merged.command_facts.extend(page.command_facts);
        expected_page_seq += 1;
    }

    if expected_page_seq != hot.page_count
        || running_fact_end != hot.base_fact_seq
        || running_ctrl_end != hot.base_control_seq
        || expected_turn_ord != hot.first_turn_ord
        || observed_spilled_queue != hot.spilled_queue_mutations
    {
        return Err(StoreError::Corrupt(
            "session_index_pages summary disagrees with hot session_index".into(),
        ));
    }

    merged.segments.extend(hot.segments.iter().cloned());
    merged.tail = hot.tail.clone();
    merged.turns.extend(hot.turns.iter().cloned());
    for (ord, effects) in pending_turn_effects {
        let turn = merged.turns.get_mut(ord as usize).ok_or_else(|| {
            StoreError::Corrupt("spilled turn effect ordinal out of range".into())
        })?;
        for (eff_id, mask) in effects {
            let slot = turn.model_effects.entry(eff_id).or_insert(0);
            if (*slot & mask) != 0 {
                return Err(StoreError::Corrupt(
                    "duplicate model effect stage across page and hot index".into(),
                ));
            }
            *slot |= mask;
        }
        turn.has_spilled_effects = false;
    }
    merged
        .conversation_intents
        .extend(hot.conversation_intents.iter().copied());
    merged
        .compaction_intents
        .extend(hot.compaction_intents.iter().copied());
    merged
        .settled_messages
        .extend(hot.settled_messages.iter().cloned());
    for (op, &seq) in &hot.queue_mutations {
        if merged.queue_mutations.insert(op.clone(), seq).is_some() {
            return Err(StoreError::Corrupt(
                "duplicate queue mutation across page and hot index".into(),
            ));
        }
    }
    for (k, v) in &hot.domain_versions {
        merged
            .domain_versions
            .entry(k.clone())
            .or_default()
            .extend(v.iter().copied());
    }
    for (k, r) in &hot.domain_removals {
        merged
            .domain_removals
            .entry(k.clone())
            .or_default()
            .extend(r.iter().copied());
    }
    merged
        .domain_memberships
        .extend(hot.domain_memberships.iter().cloned());
    for (k, req) in &hot.domain_requests {
        if merged
            .domain_requests
            .insert(k.clone(), req.clone())
            .is_some()
        {
            return Err(StoreError::Corrupt(
                "duplicate domain request across page and hot index".into(),
            ));
        }
    }
    merged
        .generation_selections
        .extend(hot.generation_selections.iter().copied());
    merged.program_runs.extend(hot.program_runs.iter().cloned());
    for (k, seqs) in &hot.activation_controls {
        if merged
            .activation_controls
            .insert(k.clone(), seqs.clone())
            .is_some()
        {
            return Err(StoreError::Corrupt(
                "duplicate activation entry across page and hot index".into(),
            ));
        }
    }
    for (k, seqs) in &hot.message_feedback {
        merged
            .message_feedback
            .entry(*k)
            .or_default()
            .extend(seqs.iter().copied());
    }
    merged
        .command_facts
        .extend(hot.command_facts.iter().cloned());
    Ok(merged)
}
