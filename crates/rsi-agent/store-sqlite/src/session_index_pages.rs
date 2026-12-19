//! Paged historical `SessionIndexPage` spilling, bounded SQL loading, and `O(log S)` / range cursors.

use super::catalog_records::read_active_activation;
use super::session_log::{
    ControlEntryMeta, FactEntryMeta, IndexedCommandFact, IndexedDomainRequest,
    IndexedDomainVersion, IndexedProgramRun, IndexedTurn, LogSegmentMeta,
    MAXIMUM_SESSION_INDEX_BLOB_BYTES, MAXIMUM_SESSION_INDEX_RAW_BYTES, SegmentSource, SessionIndex,
    SettledMessageEntry, append_index_frame, append_log_index, decompress_frame,
    locate_in_segments_control, locate_in_segments_fact,
};
use super::{
    Connection, Result, SessionId, StoreError, TurnId, decode_u64, params, sql_error, sqlite_u64,
};
use rsi_agent_session_protocol::{DomainIdentity, DomainRevision, MAXIMUM_SESSION_DOMAINS};
use rsi_agent_store_protocol::{StoreDomainHead, StoreProgramHead};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::ControlFlow;

const PAGE_BOUNDS_HEADER_BYTES: usize = 32;
const MAXIMUM_INDEX_PAGE_BLOB_BYTES: usize =
    PAGE_BOUNDS_HEADER_BYTES + MAXIMUM_SESSION_INDEX_BLOB_BYTES;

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

pub(super) fn encode_index_page(
    bounds: (u64, u64, u64, u64),
    page: &SessionIndexPage,
) -> Result<Vec<u8>> {
    let json = serde_json::to_vec(page)
        .map_err(|error| StoreError::Invalid(format!("encoding session index page: {error}")))?;
    let header = [
        bounds.0.to_le_bytes(),
        bounds.1.to_le_bytes(),
        bounds.2.to_le_bytes(),
        bounds.3.to_le_bytes(),
    ];
    let mut blob = Vec::new();
    append_index_frame(&mut blob, header.as_flattened(), &json)?;
    Ok(blob)
}

pub(super) fn decode_index_page(blob: &[u8]) -> Result<((u64, u64, u64, u64), SessionIndexPage)> {
    if blob.len() < PAGE_BOUNDS_HEADER_BYTES + 5 || blob.len() > MAXIMUM_INDEX_PAGE_BLOB_BYTES {
        return Err(StoreError::Corrupt(
            "session_index_pages blob size out of bounds".into(),
        ));
    }
    let ff = u64::from_le_bytes(blob[0..8].try_into().unwrap());
    let ef = u64::from_le_bytes(blob[8..16].try_into().unwrap());
    let fc = u64::from_le_bytes(blob[16..24].try_into().unwrap());
    let ec = u64::from_le_bytes(blob[24..32].try_into().unwrap());
    if ef < ff || ec < fc {
        return Err(StoreError::Corrupt(
            "session_index_pages header bounds out of order".into(),
        ));
    }
    let raw_len = u32::from_le_bytes([blob[32], blob[33], blob[34], blob[35]]) as usize;
    if raw_len == 0 || raw_len > MAXIMUM_SESSION_INDEX_RAW_BYTES {
        return Err(StoreError::Corrupt(
            "session_index_pages uncompressed length out of bounds".into(),
        ));
    }
    let decoded = decompress_frame(&blob[36..], raw_len)?;
    let page = serde_json::from_slice(&decoded).map_err(|error| {
        StoreError::Corrupt(format!("invalid session_index_pages JSON: {error}"))
    })?;
    Ok(((ff, ef, fc, ec), page))
}

pub(super) fn hot_max_domain_seq(index: &SessionIndex) -> u64 {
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
/// exceeds `SESSION_INDEX_SPILL_RAW_BYTES`, then appends the hot index to the catalog blob.
pub(super) fn append_session_index(
    tx: &Connection,
    session_id: &SessionId,
    index: &mut SessionIndex,
    blob: &mut Vec<u8>,
) -> Result<()> {
    if *index == SessionIndex::default() {
        return Ok(());
    }
    let threshold = current_spill_threshold(session_id);
    loop {
        let json = serde_json::to_vec(index)
            .map_err(|error| StoreError::Invalid(format!("encoding session index: {error}")))?;
        if json.len() <= threshold || index.segments.is_empty() {
            return append_log_index(blob, &json);
        }
        spill_one_page(tx, session_id, index)?;
    }
}

fn spill_range(previous: u64, end: u64) -> (u64, u64) {
    if previous == end {
        (0, 0)
    } else {
        (previous + 1, end)
    }
}

fn ends_by(turn: &IndexedTurn, fact: u64, control: u64) -> bool {
    turn.terminal_seq.is_some_and(|seq| seq <= fact)
        && turn.terminal_control_seq.is_some_and(|seq| seq <= control)
}

#[allow(clippy::too_many_lines)]
fn spill_one_page(tx: &Connection, session_id: &SessionId, index: &mut SessionIndex) -> Result<()> {
    let seg_cut = (index.segments.len() * 3 / 4).max(1);
    let prev_end_fact = index.base_fact_seq;
    let prev_end_control = index.base_control_seq;
    let spilled_segs: Vec<LogSegmentMeta> = index.segments.drain(..seg_cut).collect();
    let mut new_base_fact = prev_end_fact;
    let mut new_base_control = prev_end_control;
    for seg in &spilled_segs {
        new_base_fact = new_base_fact
            .checked_add(seg.facts.len() as u64)
            .ok_or_else(|| StoreError::Invalid("spilled Fact watermark overflow".into()))?;
        new_base_control = new_base_control
            .checked_add(seg.controls.len() as u64)
            .ok_or_else(|| StoreError::Invalid("spilled control watermark overflow".into()))?;
    }
    let (first_fact_col, end_fact_col) = spill_range(prev_end_fact, new_base_fact);
    let (first_ctrl_col, end_ctrl_col) = spill_range(prev_end_control, new_base_control);

    let page_first_turn_ord = index.first_turn_ord;
    let turn_cut = index
        .turns
        .iter()
        .take_while(|turn| ends_by(turn, new_base_fact, new_base_control))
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

    let spilled_queue: BTreeMap<_, _> = index
        .queue_mutations
        .extract_if(.., |_, seq| *seq <= new_base_control)
        .collect();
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

    let remaining_turn_ids = std::cell::LazyCell::new(|| {
        index
            .turns
            .iter()
            .map(|turn| turn.turn_id.as_str())
            .collect::<BTreeSet<_>>()
    });
    let spilled_requests = index
        .domain_requests
        .extract_if(.., |_, req| {
            req.control_seq <= new_base_control
                && req
                    .source_turn_id
                    .as_deref()
                    .is_none_or(|tid| !remaining_turn_ids.contains(tid))
        })
        .collect();

    let prog_cut = index
        .program_runs
        .iter()
        .take_while(|run| run.head.terminal && run.head.last_control_seq <= new_base_control)
        .count();
    let spilled_programs: Vec<IndexedProgramRun> = index.program_runs.drain(..prog_cut).collect();

    let spilled_activations = if index.activation_controls.is_empty() {
        BTreeMap::new()
    } else {
        let active = read_active_activation(tx, session_id)?;
        index
            .activation_controls
            .extract_if(.., |id, seqs| {
                active.as_ref().map(|rec| rec.a.as_str()) != Some(id.as_str())
                    && seqs.last().is_some_and(|&last| last <= new_base_control)
            })
            .collect()
    };

    let mut spilled_feedback = BTreeMap::new();
    index.message_feedback.retain(|&key, seqs| {
        let cut = seqs.partition_point(|&seq| seq <= new_base_control);
        if cut > 0 {
            spilled_feedback.insert(key, seqs.drain(..cut).collect());
        }
        !seqs.is_empty()
    });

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
    let page_bounds = (first_fact_col, end_fact_col, first_ctrl_col, end_ctrl_col);
    let page_blob = encode_index_page(page_bounds, &page)?;
    let page_seq = index.page_count;
    tx.execute(
        "INSERT INTO session_index_pages (session_id, page_seq, page_blob)
         VALUES (?1, ?2, ?3)",
        params![
            session_id.as_str(),
            sqlite_u64("session index page sequence", page_seq)?,
            page_blob,
        ],
    )
    .map_err(sql_error)?;
    index.page_bounds.push(page_bounds);
    index.base_fact_seq = new_base_fact;
    index.base_control_seq = new_base_control;
    index.page_count = page_seq
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("session index page count overflow".into()))?;
    Ok(())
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
                query_page_covering_fact(connection, session_id, index, seq)?;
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
                query_page_covering_control(connection, session_id, index, seq)?;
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
        let mut lo = 0_u64;
        let mut hi = index.page_count;
        let mut raised_lo = false;
        for (&pseq, (_, _, _, _, page)) in &self.pages {
            let start = page.first_turn_ord as usize;
            let end = start.saturating_add(page.turns.len());
            if global_ord >= start && global_ord < end {
                return Ok(page.turns[global_ord - start].turn_id == actual.as_str());
            }
            if global_ord >= end && pseq + 1 > lo {
                lo = pseq + 1;
                raised_lo = true;
            } else if global_ord < start && pseq < hi {
                hi = pseq;
            }
        }
        // Adjacent straddling turns almost always land on `lo`; probe it once before binary search.
        let mut probe_lo_first = raised_lo;
        while lo < hi {
            let mid = if probe_lo_first {
                probe_lo_first = false;
                lo
            } else {
                lo + (hi - lo) / 2
            };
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

fn verified_page_bounds(index: &SessionIndex) -> Result<&[(u64, u64, u64, u64)]> {
    if index.page_bounds.len() as u64 != index.page_count {
        return Err(StoreError::Corrupt(
            "session_index page_bounds length disagrees with page_count".into(),
        ));
    }
    Ok(&index.page_bounds)
}

fn decode_page_row(
    row: &rusqlite::Row<'_>,
) -> Result<(u64, (u64, u64, u64, u64), SessionIndexPage)> {
    let pseq = decode_u64("page_seq", row.get(0).map_err(sql_error)?)?;
    let blob = match row.get_ref(1).map_err(sql_error)? {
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
    let (bounds, page) = decode_index_page(blob)?;
    Ok((pseq, bounds, page))
}

fn query_single_page_by_seq(
    connection: &Connection,
    session_id: &SessionId,
    page_seq: u64,
) -> Result<(u64, u64, u64, u64, SessionIndexPage)> {
    let mut stmt = connection
        .prepare_cached(
            "SELECT page_seq, CASE WHEN octet_length(page_blob) <= ?3 THEN page_blob END
             FROM session_index_pages
             WHERE session_id = ?1 AND page_seq = ?2",
        )
        .map_err(sql_error)?;
    let mut rows = stmt
        .query(params![
            session_id.as_str(),
            sqlite_u64("page_seq", page_seq)?,
            i64::try_from(MAXIMUM_INDEX_PAGE_BLOB_BYTES).expect("bounded page blob"),
        ])
        .map_err(sql_error)?;
    let row = rows
        .next()
        .map_err(sql_error)?
        .ok_or_else(|| StoreError::Corrupt("missing session_index_pages row".into()))?;
    let (_, bounds, page) = decode_page_row(row)?;
    Ok((bounds.0, bounds.1, bounds.2, bounds.3, page))
}

fn query_single_page_checked(
    connection: &Connection,
    session_id: &SessionId,
    page_seq: u64,
    expected_bounds: (u64, u64, u64, u64),
) -> Result<(u64, (u64, u64, u64, u64), SessionIndexPage)> {
    let (ff, ef, fc, ec, page) = query_single_page_by_seq(connection, session_id, page_seq)?;
    if (ff, ef, fc, ec) != expected_bounds {
        return Err(StoreError::Corrupt(
            "session_index_pages bounds disagree with session_index directory".into(),
        ));
    }
    Ok((page_seq, expected_bounds, page))
}

fn query_page_covering_fact(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    seq: u64,
) -> Result<(u64, (u64, u64, u64, u64), SessionIndexPage)> {
    let bounds = verified_page_bounds(index)?;
    let pseq = bounds
        .iter()
        .position(|&(ff, ef, _, _)| ff > 0 && ff <= seq && seq <= ef)
        .ok_or_else(|| StoreError::Corrupt("missing canonical Fact in paged index".into()))?;
    query_single_page_checked(connection, session_id, pseq as u64, bounds[pseq])
}

fn query_page_covering_control(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    seq: u64,
) -> Result<(u64, (u64, u64, u64, u64), SessionIndexPage)> {
    let bounds = verified_page_bounds(index)?;
    let pseq = bounds
        .iter()
        .position(|&(_, _, fc, ec)| fc > 0 && fc <= seq && seq <= ec)
        .ok_or_else(|| StoreError::Corrupt("missing canonical control in paged index".into()))?;
    query_single_page_checked(connection, session_id, pseq as u64, bounds[pseq])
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
        let page_bounds = verified_page_bounds(index)?;
        for (pseq, &bounds) in page_bounds.iter().enumerate() {
            let (ff, ef, _, _) = bounds;
            if ff == 0 || ff > paged_end || ef < start_seq {
                continue;
            }
            super::cold_validation::check()?;
            let (pseq, bounds, page) =
                query_single_page_checked(connection, session_id, pseq as u64, bounds)?;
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
        let page_bounds = verified_page_bounds(index)?;
        for (pseq, &bounds) in page_bounds.iter().enumerate().rev() {
            let (ff, _, _, _) = bounds;
            if ff == 0 || ff > cursor {
                continue;
            }
            super::cold_validation::check()?;
            let (pseq, bounds, page) =
                query_single_page_checked(connection, session_id, pseq as u64, bounds)?;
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
        "SELECT page_seq, CASE WHEN octet_length(page_blob) <= ?3 THEN page_blob END
         FROM session_index_pages
         WHERE session_id = ?1 AND page_seq < ?2
         ORDER BY page_seq DESC"
    } else {
        "SELECT page_seq, CASE WHEN octet_length(page_blob) <= ?3 THEN page_blob END
         FROM session_index_pages
         WHERE session_id = ?1 AND page_seq < ?2
         ORDER BY page_seq"
    };
    let mut stmt = connection.prepare_cached(sql).map_err(sql_error)?;
    let mut rows = stmt
        .query(params![
            session_id.as_str(),
            sqlite_u64("page_count", page_count)?,
            i64::try_from(MAXIMUM_INDEX_PAGE_BLOB_BYTES).expect("bounded page blob"),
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

pub(super) fn find_turn_anywhere<'a>(
    connection: &Connection,
    session_id: &SessionId,
    index: &'a SessionIndex,
    turn_id: &str,
) -> Result<Option<(usize, Cow<'a, IndexedTurn>)>> {
    if let Some((ord, turn)) = index.find_turn(turn_id) {
        return Ok(Some((ord, Cow::Borrowed(turn))));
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
                .into_iter()
                .enumerate()
                .find(|(_, t)| t.turn_id == turn_id)
            {
                found = Some((page.first_turn_ord as usize + local_idx, Cow::Owned(turn)));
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
    page_count: u64,
    turn_ord: usize,
    turn: &IndexedTurn,
    effect_id: &str,
    bit: u8,
) -> Result<bool> {
    if (turn.model_effects.get(effect_id).copied().unwrap_or(0) & bit) != 0 {
        return Ok(true);
    }
    if !turn.has_spilled_effects || page_count == 0 {
        return Ok(false);
    }
    let ord_u32 = u32::try_from(turn_ord).unwrap_or(u32::MAX);
    let mut matched = false;
    stream_index_pages(connection, session_id, page_count, true, |_, _, page| {
        if let Some(effects) = page.turn_model_effects.get(&ord_u32)
            && (effects.get(effect_id).copied().unwrap_or(0) & bit) != 0
        {
            matched = true;
            return Ok(ControlFlow::Break(()));
        }
        Ok(ControlFlow::Continue(()))
    })?;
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
    let page_bounds = verified_page_bounds(index)?;
    for (pseq, &bounds) in page_bounds.iter().enumerate().rev() {
        let (ff, _, _, _) = bounds;
        if ff == 0 || ff > upper {
            continue;
        }
        super::cold_validation::check()?;
        let (_, _, page) = query_single_page_checked(connection, session_id, pseq as u64, bounds)?;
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

pub(super) fn find_settled_message<'a>(
    connection: &Connection,
    session_id: &SessionId,
    index: &'a SessionIndex,
    matches: impl Fn(&str) -> bool,
) -> Result<Option<Cow<'a, SettledMessageEntry>>> {
    if let Some(entry) = index
        .settled_messages
        .iter()
        .find(|entry| matches(&entry.message_id))
    {
        return Ok(Some(Cow::Borrowed(entry)));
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
                .into_iter()
                .find(|entry| matches(&entry.message_id))
            {
                found = Some(Cow::Owned(entry));
                return Ok(ControlFlow::Break(()));
            }
            Ok(ControlFlow::Continue(()))
        },
    )?;
    Ok(found)
}

pub(super) fn latest_settled_for_slot<'a>(
    connection: &Connection,
    session_id: &SessionId,
    index: &'a SessionIndex,
    slot_id: &str,
    after: u64,
) -> Result<Option<Cow<'a, SettledMessageEntry>>> {
    let mut best = index
        .settled_messages
        .iter()
        .filter(|entry| entry.accepted_control_seq > after && entry.queue_slot_id() == slot_id)
        .max_by_key(|entry| entry.accepted_control_seq)
        .map(Cow::Borrowed);
    let mut latest = best
        .as_ref()
        .map_or(after, |entry| entry.accepted_control_seq);
    // A spilled settlement cannot precede its acceptance.
    if latest >= index.base_control_seq {
        return Ok(best);
    }
    stream_index_pages(
        connection,
        session_id,
        index.page_count,
        true,
        |_, bounds, page| {
            if let Some(candidate) = page
                .settled_messages
                .into_iter()
                .filter(|entry| {
                    entry.accepted_control_seq > latest && entry.queue_slot_id() == slot_id
                })
                .max_by_key(|entry| entry.accepted_control_seq)
            {
                latest = candidate.accepted_control_seq;
                best = Some(Cow::Owned(candidate));
            }
            Ok(if bounds.2 != 0 && latest >= bounds.2 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            })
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
    let page_bounds = verified_page_bounds(index)?;
    for (pseq, &bounds) in page_bounds.iter().enumerate().rev() {
        let (_, _, fc, _) = bounds;
        if fc == 0 || fc > through {
            continue;
        }
        super::cold_validation::check()?;
        let (_, _, page) = query_single_page_checked(connection, session_id, pseq as u64, bounds)?;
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

fn last_at<T>(entries: &[T], horizon: u64, position: impl Fn(&T) -> u64) -> Option<&T> {
    let end = entries.partition_point(|entry| position(entry) <= horizon);
    entries[..end].last()
}

fn membership_at<'a>(
    connection: &Connection,
    session: &SessionId,
    index: &'a SessionIndex,
    horizon: u64,
) -> Result<(u64, Cow<'a, [String]>)> {
    if let Some((seq, names)) = last_at(&index.domain_memberships, horizon, |entry| entry.0) {
        return Ok((*seq, Cow::Borrowed(names)));
    }
    let mut membership = (0, Cow::Borrowed(&[][..]));
    if horizon != 0 && !index.domain_memberships.is_empty() {
        stream_index_pages(
            connection,
            session,
            index.page_count,
            true,
            |_, _, mut page| {
                let end = page
                    .domain_memberships
                    .partition_point(|entry| entry.0 <= horizon);
                if end == 0 {
                    return Ok(ControlFlow::Continue(()));
                }
                let (seq, names) = page.domain_memberships.swap_remove(end - 1);
                membership = (seq, Cow::Owned(names));
                Ok(ControlFlow::Break(()))
            },
        )?;
    }
    Ok(membership)
}

pub(super) struct DomainCut {
    pub domain_seq: u64,
    pub generation: Option<u64>,
    pub heads: Vec<StoreDomainHead>,
}

pub(super) fn domain_cut(
    connection: &Connection,
    session: &SessionId,
    index: &SessionIndex,
    horizon: u64,
    domain: Option<&str>,
) -> Result<DomainCut> {
    let (membership, names) = membership_at(connection, session, index, horizon)?;
    check_membership(&names)?;
    let at = |versions: &Vec<IndexedDomainVersion>| {
        last_at(versions, horizon, |v| v.control_seq).copied()
    };
    let mut versions: Vec<_> = names
        .iter()
        .map(|name| index.domain_versions.get(name).and_then(at))
        .collect();
    let need_generation =
        domain.is_none() && horizon > 0 && !index.generation_selections.is_empty();
    let mut generation = if need_generation {
        last_at(&index.generation_selections, horizon, |&seq| seq).copied()
    } else {
        None
    };

    // Each per-name vector and the generation stream spill ordered prefixes.
    // A retained entry can move later than its corresponding control.
    if versions.contains(&None) || (need_generation && generation.is_none()) {
        stream_index_pages(connection, session, index.page_count, true, |_, _, page| {
            if need_generation && generation.is_none() {
                generation = last_at(&page.generation_selections, horizon, |&seq| seq).copied();
            }
            for (name, version) in names.iter().zip(&mut versions) {
                if version.is_none() {
                    *version = page.domain_versions.get(name).and_then(at);
                }
            }
            if versions.contains(&None) || (need_generation && generation.is_none()) {
                Ok(ControlFlow::Continue(()))
            } else {
                Ok(ControlFlow::Break(()))
            }
        })?;
    }

    project_domain_cut(membership, &names, versions, domain, generation)
}

fn check_membership(names: &[String]) -> Result<()> {
    if names.len() > MAXIMUM_SESSION_DOMAINS || names.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(StoreError::Corrupt(
            "domain membership is oversized or unordered".into(),
        ));
    }

    Ok(())
}

pub(super) fn current_domain_cut(index: &SessionIndex, domain: Option<&str>) -> Result<DomainCut> {
    let (membership, names) = index
        .domain_memberships
        .last()
        .map_or((0, &[][..]), |(seq, names)| (*seq, names.as_slice()));
    check_membership(names)?;
    let versions = names.iter().map(|name| {
        index
            .domain_versions
            .get(name)
            .and_then(|entries| entries.last())
            .copied()
    });
    let generation = if domain.is_none() {
        index.generation_selections.last().copied()
    } else {
        None
    };
    project_domain_cut(membership, names, versions, domain, generation)
}

fn project_domain_cut(
    membership: u64,
    names: &[String],
    versions: impl IntoIterator<Item = Option<IndexedDomainVersion>>,
    domain: Option<&str>,
    generation: Option<u64>,
) -> Result<DomainCut> {
    // A removal changes membership. Every later update belongs to a name
    // still present at this cut. An empty initial baseline changes no head.
    let mut domain_seq = if membership == 1 && names.is_empty() {
        0
    } else {
        membership
    };
    let mut heads = Vec::with_capacity(if domain.is_some() { 1 } else { names.len() });
    for (name, selected) in names.iter().zip(versions) {
        let selected = selected.ok_or_else(|| {
            StoreError::Corrupt("domain membership has no selected version".into())
        })?;
        domain_seq = domain_seq.max(selected.control_seq);
        if domain.is_some_and(|id| id != name) {
            continue;
        }
        if selected.control_seq == 0
            || selected.codec_version == 0
            || selected.revision == 0
            || selected.snapshot_bytes == 0
            || selected.update_index >= MAXIMUM_SESSION_DOMAINS
        {
            return Err(StoreError::Corrupt("invalid indexed domain version".into()));
        }
        heads.push(StoreDomainHead {
            identity: DomainIdentity::new(name.as_str(), selected.codec_version)
                .map_err(|error| StoreError::Corrupt(error.to_string()))?,
            control_seq: selected.control_seq,
            update_index: selected.update_index,
            revision: DomainRevision::new(selected.revision),
            snapshot_bytes: selected.snapshot_bytes,
        });
    }
    Ok(DomainCut {
        domain_seq,
        generation,
        heads,
    })
}

#[test]
fn an_empty_domain_baseline_and_last_removal_have_distinct_watermarks() {
    let mut index = SessionIndex::default();
    index.domain_memberships.push((1, Vec::new()));
    index.generation_selections.push(1);
    let initial = current_domain_cut(&index, None).unwrap();
    assert_eq!((initial.domain_seq, initial.generation), (0, Some(1)));
    index.domain_memberships.push((2, vec!["active".into()]));
    index.domain_memberships.push((3, Vec::new()));
    index.domain_removals.insert("active".into(), vec![(3, 1)]);
    let empty = current_domain_cut(&index, Some("active")).unwrap();
    assert_eq!(empty.domain_seq, 3);
    assert_eq!(empty.domain_seq, hot_max_domain_seq(&index));
    assert!(empty.heads.is_empty());
}

#[test]
fn delayed_domain_and_generation_spills_preserve_every_historical_cut() {
    let db = Connection::open_in_memory().unwrap();
    db.execute("CREATE TABLE session_index_pages (session_id TEXT, page_seq INTEGER, page_blob BLOB, PRIMARY KEY(session_id,page_seq)) WITHOUT ROWID", []).unwrap();
    let id = SessionId::new("retained-heads").unwrap();
    let mut hot = SessionIndex::default();
    let version = |control_seq| IndexedDomainVersion {
        control_seq,
        update_index: 0,
        codec_version: 1,
        revision: control_seq,
        snapshot_bytes: 10,
    };
    let spill = |index: &mut SessionIndex, count| {
        index.segments.push(LogSegmentMeta {
            byte_offset: 0,
            byte_len: 1,
            raw_len: 1,
            first_fact_seq: index.base_fact_seq + 1,
            facts: vec![FactEntryMeta(1, FactEntryMeta::NO_TURN, 0)],
            first_control_seq: index.base_control_seq + 1,
            controls: vec![ControlEntryMeta(0, 1); count],
        });
        spill_one_page(&db, &id, index).unwrap();
    };
    hot.domain_versions.insert("a".into(), vec![version(1)]);
    hot.domain_memberships.push((1, vec!["a".into()]));
    hot.generation_selections.push(2);
    spill(&mut hot, 2);
    hot.domain_versions.insert("b".into(), vec![version(3)]);
    hot.domain_memberships
        .push((3, vec!["a".into(), "b".into()]));
    hot.generation_selections.push(4);
    spill(&mut hot, 2);
    hot.domain_versions.get_mut("b").unwrap().push(version(5));
    hot.generation_selections.push(6);
    spill(&mut hot, 2);
    hot.domain_versions.get_mut("a").unwrap().push(version(7));
    hot.generation_selections.push(8);
    spill(&mut hot, 2);
    hot.domain_removals.insert("a".into(), vec![(9, 1)]);
    hot.domain_memberships.push((9, vec!["b".into()]));
    spill(&mut hot, 1);
    hot.domain_versions
        .entry("a".into())
        .or_default()
        .push(version(10));
    hot.domain_memberships
        .push((10, vec!["a".into(), "b".into()]));
    // A Fact-only page can receive older metadata when later controls are hot.
    spill(&mut hot, 0);
    spill(&mut hot, 1);
    let full = load_merged_session_index(&db, &id, hot.clone()).unwrap();
    for horizon in 0..=10 {
        let expected_a = match horizon {
            0 | 9 => None,
            1..=6 => Some(1),
            7 | 8 => Some(7),
            _ => Some(10),
        };
        let expected_b = match horizon {
            0..=2 => None,
            3 | 4 => Some(3),
            _ => Some(5),
        };
        let expected_seq = [0, 1, 1, 3, 3, 5, 5, 7, 7, 9, 10][usize::try_from(horizon).unwrap()];
        for index in [&full, &hot] {
            let selected = domain_cut(&db, &id, index, horizon, None).unwrap();
            assert_eq!(
                selected.generation,
                (horizon >= 2).then_some((horizon / 2 * 2).min(8))
            );
            assert_eq!(selected.domain_seq, expected_seq, "control {horizon}");
            let members = selected
                .heads
                .iter()
                .map(|h| (h.identity.id(), h.control_seq))
                .collect::<Vec<_>>();
            assert_eq!(
                members,
                expected_a
                    .map(|v| ("a", v))
                    .into_iter()
                    .chain(expected_b.map(|v| ("b", v)))
                    .collect::<Vec<_>>(),
                "control {horizon}"
            );
            for (name, expected) in [("a", expected_a), ("b", expected_b), ("c", None)] {
                let named = domain_cut(&db, &id, index, horizon, Some(name)).unwrap();
                assert_eq!(named.domain_seq, expected_seq);
                assert!(named.generation.is_none());
                assert_eq!(named.heads.first().map(|v| v.control_seq), expected);
            }
        }
    }
}

pub(super) fn find_program<'a>(
    connection: &Connection,
    session_id: &SessionId,
    index: &'a SessionIndex,
    matches: impl Fn(&StoreProgramHead) -> bool,
) -> Result<Option<Cow<'a, IndexedProgramRun>>> {
    let mut found = None;
    visit_program_runs_reverse(connection, session_id, index, |entry| {
        if matches(&entry.head) {
            found = Some(entry);
            return Ok(ControlFlow::Break(()));
        }
        Ok(ControlFlow::Continue(()))
    })?;
    Ok(found)
}

pub(super) fn visit_program_runs_reverse<'a>(
    connection: &Connection,
    session_id: &SessionId,
    index: &'a SessionIndex,
    mut visit: impl FnMut(Cow<'a, IndexedProgramRun>) -> Result<ControlFlow<()>>,
) -> Result<()> {
    for entry in index.program_runs.iter().rev() {
        if visit(Cow::Borrowed(entry))?.is_break() {
            return Ok(());
        }
    }
    stream_index_pages(
        connection,
        session_id,
        index.page_count,
        true,
        |_, _, page| {
            for entry in page.program_runs.into_iter().rev() {
                if visit(Cow::Owned(entry))?.is_break() {
                    return Ok(ControlFlow::Break(()));
                }
            }
            Ok(ControlFlow::Continue(()))
        },
    )
}

pub(super) fn find_activation_controls<'a>(
    connection: &Connection,
    session_id: &SessionId,
    index: &'a SessionIndex,
    activation_id: &str,
) -> Result<Option<Cow<'a, [u64]>>> {
    if let Some(seqs) = index.activation_controls.get(activation_id) {
        return Ok(Some(Cow::Borrowed(seqs)));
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
        |_, _, mut page| {
            if let Some(seqs) = page.activation_controls.remove(activation_id) {
                found = Some(Cow::Owned(seqs));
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
    hot: SessionIndex,
) -> Result<SessionIndex> {
    if hot.page_count == 0 {
        if hot.first_turn_ord != 0
            || hot.base_fact_seq != 0
            || hot.base_control_seq != 0
            || hot.spilled_queue_mutations != 0
            || !hot.page_bounds.is_empty()
        {
            return Err(StoreError::Corrupt(
                "unpaged session_index carries nonzero spill offsets".into(),
            ));
        }
        return Ok(hot);
    }
    let mut expected_pages = verified_page_bounds(&hot)?.iter().enumerate();
    let mut stmt = connection
        .prepare_cached(
            "SELECT page_seq, CASE WHEN octet_length(page_blob) <= ?3 THEN page_blob END
             FROM session_index_pages
             WHERE session_id = ?1
             ORDER BY page_seq
             LIMIT ?2",
        )
        .map_err(sql_error)?;
    let mut rows = stmt
        .query(params![
            session_id.as_str(),
            sqlite_u64("page lookahead", hot.page_count + 1)?,
            i64::try_from(MAXIMUM_INDEX_PAGE_BLOB_BYTES).expect("bounded page blob"),
        ])
        .map_err(sql_error)?;

    let mut merged = SessionIndex::default();
    let mut pending_turn_effects: BTreeMap<u32, BTreeMap<String, u8>> = BTreeMap::new();
    let mut running_fact_end = 0_u64;
    let mut running_ctrl_end = 0_u64;

    while let Some(row) = rows.next().map_err(sql_error)? {
        super::cold_validation::check()?;
        let Some((expected_seq, &expected_bounds)) = expected_pages.next() else {
            return Err(StoreError::Corrupt(
                "extra session_index_pages row beyond page_count".into(),
            ));
        };
        let (pseq, bounds, page) = decode_page_row(row)?;
        if pseq != expected_seq as u64 || page.first_turn_ord as usize != merged.turns.len() {
            return Err(StoreError::Corrupt(
                "noncontiguous session_index_pages sequence or turn ordinal".into(),
            ));
        }
        let previous_fact = running_fact_end;
        let previous_control = running_ctrl_end;
        for seg in &page.segments {
            if seg.first_fact_seq != running_fact_end + 1
                || seg.first_control_seq != running_ctrl_end + 1
            {
                return Err(StoreError::Corrupt(
                    "noncontiguous segment sequence inside session_index_pages".into(),
                ));
            }
            running_fact_end += seg.facts.len() as u64;
            running_ctrl_end += seg.controls.len() as u64;
        }
        let (ff, ef) = spill_range(previous_fact, running_fact_end);
        let (fc, ec) = spill_range(previous_control, running_ctrl_end);
        if bounds != expected_bounds || bounds != (ff, ef, fc, ec) {
            return Err(StoreError::Corrupt(
                "session_index_pages bounds disagree with page segments".into(),
            ));
        }
        if page
            .turns
            .iter()
            .any(|turn| !ends_by(turn, running_fact_end, running_ctrl_end))
        {
            return Err(StoreError::Corrupt(
                "spilled Turn crosses its page boundary".into(),
            ));
        }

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
    }

    if expected_pages.next().is_some()
        || running_fact_end != hot.base_fact_seq
        || running_ctrl_end != hot.base_control_seq
        || merged.turns.len() != hot.first_turn_ord as usize
        || merged.queue_mutations.len() as u64 != hot.spilled_queue_mutations
        || (!merged.domain_memberships.is_empty() && hot.domain_memberships.is_empty())
        || (!merged.generation_selections.is_empty() && hot.generation_selections.is_empty())
    {
        return Err(StoreError::Corrupt(
            "session_index_pages summary disagrees with hot session_index".into(),
        ));
    }

    merged.segments.extend(hot.segments);
    merged.tail = hot.tail;
    merged.turns.extend(hot.turns);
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
    merged.conversation_intents.extend(hot.conversation_intents);
    merged.compaction_intents.extend(hot.compaction_intents);
    merged.settled_messages.extend(hot.settled_messages);
    for (op, seq) in hot.queue_mutations {
        if merged.queue_mutations.insert(op, seq).is_some() {
            return Err(StoreError::Corrupt(
                "duplicate queue mutation across page and hot index".into(),
            ));
        }
    }
    for (k, v) in hot.domain_versions {
        merged.domain_versions.entry(k).or_default().extend(v);
    }
    for (k, r) in hot.domain_removals {
        merged.domain_removals.entry(k).or_default().extend(r);
    }
    merged.domain_memberships.extend(hot.domain_memberships);
    for (k, req) in hot.domain_requests {
        if merged.domain_requests.insert(k, req).is_some() {
            return Err(StoreError::Corrupt(
                "duplicate domain request across page and hot index".into(),
            ));
        }
    }
    merged
        .generation_selections
        .extend(hot.generation_selections);
    merged.program_runs.extend(hot.program_runs);
    for (k, seqs) in hot.activation_controls {
        if merged.activation_controls.insert(k, seqs).is_some() {
            return Err(StoreError::Corrupt(
                "duplicate activation entry across page and hot index".into(),
            ));
        }
    }
    for (k, seqs) in hot.message_feedback {
        merged.message_feedback.entry(k).or_default().extend(seqs);
    }
    merged.command_facts.extend(hot.command_facts);
    Ok(merged)
}
