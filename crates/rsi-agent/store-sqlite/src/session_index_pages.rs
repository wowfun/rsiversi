//! Paged historical `SessionIndexPage` spilling, bounded SQL loading, and `O(log S)` / range cursors.

use super::session_log::{
    ControlEntryMeta, FactEntryMeta, FactPosition, IndexedCommandFact, IndexedDomainRequest,
    IndexedDomainVersion, IndexedTurn, LogSegmentMeta, MAXIMUM_SESSION_INDEX_BLOB_BYTES,
    SegmentSource, SessionIndex, SettledMessageEntry, append_index_frame, append_log_index,
    decompress_frame, index_frame, locate_in_segments_control, locate_in_segments_fact,
    read_index_page,
};
use super::{
    Connection, Result, SessionId, StoreError, TurnId, decode_u64, params, sql_error, sqlite_u64,
};
use rsi_agent_session_protocol::{DomainIdentity, DomainRevision, MAXIMUM_SESSION_DOMAINS};
use rsi_agent_store_protocol::StoreDomainHead;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::{ControlFlow, Range};
use std::sync::Arc;

pub(super) type PageBounds = (u64, u64, u64, u64);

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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub message_feedback: BTreeMap<u64, Vec<u64>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command_facts: Vec<IndexedCommandFact>,
}

pub(super) fn encode_index_page(bounds: PageBounds, page: &SessionIndexPage) -> Result<Vec<u8>> {
    rsi_counters::observe!(Serialization);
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

pub(super) fn decode_index_page(blob: &[u8]) -> Result<(PageBounds, SessionIndexPage)> {
    if blob.len() < PAGE_BOUNDS_HEADER_BYTES || blob.len() > MAXIMUM_INDEX_PAGE_BLOB_BYTES {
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
    let (frame, raw_len) = index_frame(&blob[PAGE_BOUNDS_HEADER_BYTES..])?;
    let decoded = decompress_frame(frame, raw_len)?;
    rsi_counters::observe!(Serialization);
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
/// exceeds `SESSION_INDEX_SPILL_RAW_BYTES`, then appends the hot index to the catalog blob
/// and returns its starting offset.
pub(super) fn append_session_index(
    tx: &Connection,
    session_id: &SessionId,
    index: &mut SessionIndex,
    blob: &mut Vec<u8>,
    raw_tail: &mut Vec<u8>,
) -> Result<usize> {
    if *index == SessionIndex::default() {
        return Ok(blob.len());
    }
    let threshold = current_spill_threshold(session_id);
    let tail_len = raw_tail.len();
    loop {
        rsi_counters::observe!(Serialization);
        serde_json::to_writer(&mut *raw_tail, index)
            .map_err(|error| StoreError::Invalid(format!("encoding session index: {error}")))?;
        let json = &raw_tail[tail_len..];
        if json.len() <= threshold || index.segments.is_empty() {
            let start = append_log_index(blob, json)?;
            raw_tail.truncate(tail_len);
            return Ok(start);
        }
        raw_tail.truncate(tail_len);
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
    rsi_counters::observe!(Counting);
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
        if turn.model_effects.len() > IndexedTurn::SPILL_EFFECTS_ABOVE {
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

fn fact_range(&(first, last, _, _): &PageBounds) -> (u64, u64) {
    (first, last)
}
fn control_range(&(_, _, first, last): &PageBounds) -> (u64, u64) {
    (first, last)
}

fn covering_page(
    bounds: &[PageBounds],
    seq: u64,
    range: impl Fn(&PageBounds) -> (u64, u64),
) -> Option<usize> {
    let mut lo = 0;
    let mut hi = bounds.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        // Empty pages for this stream carry (0, 0). Exclude the entire
        // skipped run from the next probe, whichever half we keep.
        let Some((offset, (first, last))) = bounds[mid..hi]
            .iter()
            .map(&range)
            .enumerate()
            .find(|(_, (first, _))| *first != 0)
        else {
            hi = mid;
            continue;
        };
        if seq < first {
            hi = mid;
        } else if seq > last {
            lo = mid + offset + 1;
        } else {
            return Some(mid + offset);
        }
    }
    None
}

#[derive(Default)]
pub(super) struct PagedIndexCache {
    pages: VecDeque<(usize, Arc<SessionIndexPage>)>,
}

impl PagedIndexCache {
    fn load(
        &mut self,
        connection: &Connection,
        session_id: &SessionId,
        page_seq: usize,
        bounds: PageBounds,
    ) -> Result<&SessionIndexPage> {
        let page = query_single_page_checked(connection, session_id, page_seq, bounds)?;
        if self.pages.len() == MAX_CACHED_INDEX_PAGES {
            self.pages.pop_back();
        }
        self.pages.push_front((page_seq, page));
        Ok(&self.pages[0].1)
    }

    pub(super) fn get_or_load_page_by_seq(
        &mut self,
        connection: &Connection,
        session_id: &SessionId,
        directory: &[PageBounds],
        page_seq: usize,
    ) -> Result<&SessionIndexPage> {
        if let Some(pos) = self.pages.iter().position(|(key, _)| *key == page_seq) {
            return Ok(&self.pages[pos].1);
        }
        self.load(connection, session_id, page_seq, directory[page_seq])
    }

    fn covering(
        &mut self,
        connection: &Connection,
        session_id: &SessionId,
        index: &SessionIndex,
        seq: u64,
        range: impl Fn(&PageBounds) -> (u64, u64),
    ) -> Result<(usize, &SessionIndexPage)> {
        let directory = &index.page_bounds;
        if let Some(pos) = self.pages.iter().position(|(key, _)| {
            let (first, last) = range(&directory[*key]);
            first <= seq && seq <= last
        }) {
            let (page_seq, page) = &self.pages[pos];
            return Ok((*page_seq, page));
        }
        let page_seq = covering_page(directory, seq, range).ok_or_else(|| {
            StoreError::Corrupt("missing canonical sequence in paged index".into())
        })?;
        Ok((
            page_seq,
            self.load(connection, session_id, page_seq, directory[page_seq])?,
        ))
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
        let (page_seq, page) = self.covering(connection, session_id, index, seq, fact_range)?;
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
        let (page_seq, page) = self.covering(connection, session_id, index, seq, control_range)?;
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
        self.map_turn(connection, session_id, index, global_ord, |turn| {
            turn.turn_id == actual.as_str()
        })
    }

    pub(super) fn map_turn<T>(
        &mut self,
        connection: &Connection,
        session_id: &SessionId,
        index: &SessionIndex,
        global_ord: usize,
        project: impl FnOnce(&IndexedTurn) -> T,
    ) -> Result<T> {
        if let Some(turn) = index.turn_by_global_ord(global_ord) {
            return Ok(project(turn));
        }
        let directory = &index.page_bounds;
        let mut lo = 0;
        let mut hi = directory.len();
        for &(pseq, ref page) in &self.pages {
            let start = page.first_turn_ord as usize;
            let end = start.saturating_add(page.turns.len());
            if global_ord >= start && global_ord < end {
                return Ok(project(&page.turns[global_ord - start]));
            }
            if global_ord >= end && pseq + 1 > lo {
                lo = pseq + 1;
            } else if global_ord < start && pseq < hi {
                hi = pseq;
            }
        }
        // Adjacent straddling turns almost always land on `lo`; probe it once before binary search.
        let mut probe_lo_first = lo != 0;
        while lo < hi {
            let mid = if probe_lo_first {
                probe_lo_first = false;
                lo
            } else {
                lo + (hi - lo) / 2
            };
            let page = self.get_or_load_page_by_seq(connection, session_id, directory, mid)?;
            let start = page.first_turn_ord as usize;
            let end = start.saturating_add(page.turns.len());
            if global_ord < start {
                hi = mid;
            } else if global_ord >= end {
                lo = mid + 1;
            } else {
                return Ok(project(&page.turns[global_ord - start]));
            }
        }
        Err(StoreError::Corrupt("Fact turn ordinal out of range".into()))
    }
}

fn decode_page_row(row: &rusqlite::Row<'_>) -> Result<(u64, PageBounds, SessionIndexPage)> {
    let pseq = decode_u64("page_seq", row.get(0).map_err(sql_error)?)?;
    let (bounds, page) = decode_index_page(page_blob(row, 1)?)?;
    Ok((pseq, bounds, page))
}

fn page_blob<'a>(row: &'a rusqlite::Row<'_>, column: usize) -> Result<&'a [u8]> {
    use rusqlite::types::ValueRef;
    match row.get_ref(column).map_err(sql_error)? {
        ValueRef::Blob(bytes) => Ok(bytes),
        ValueRef::Null => Err(StoreError::Corrupt(
            "session_index_pages blob exceeds byte bound".into(),
        )),
        _ => Err(StoreError::Corrupt(
            "session_index_pages blob is not BLOB".into(),
        )),
    }
}

fn query_single_page_checked(
    connection: &Connection,
    session_id: &SessionId,
    page_seq: usize,
    expected_bounds: PageBounds,
) -> Result<Arc<SessionIndexPage>> {
    let mut stmt = connection
        .prepare_cached(
            "SELECT CASE WHEN octet_length(page_blob) <= ?3 THEN page_blob END
             FROM session_index_pages
             WHERE session_id = ?1 AND page_seq = ?2",
        )
        .map_err(sql_error)?;
    let mut rows = stmt
        .query(params![
            session_id.as_str(),
            sqlite_u64("page_seq", page_seq as u64)?,
            i64::try_from(MAXIMUM_INDEX_PAGE_BLOB_BYTES).expect("bounded page blob"),
        ])
        .map_err(sql_error)?;
    let row = rows
        .next()
        .map_err(sql_error)?
        .ok_or_else(|| StoreError::Corrupt("missing session_index_pages row".into()))?;
    let (bounds, page) = read_index_page(page_blob(row, 0)?)?;
    if bounds != expected_bounds {
        return Err(StoreError::Corrupt(
            "session_index_pages bounds disagree with session_index directory".into(),
        ));
    }
    Ok(page)
}

/// Visits Fact positions in ascending order over `start_seq..=end_seq`, seeking initial
/// segments in `O(log S)` and loading only overlapping `session_index_pages` rows until `visit`
/// breaks.
pub(super) fn visit_fact_positions_forward(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    cache: &mut PagedIndexCache,
    start_seq: u64,
    end_seq: u64,
    mut visit: impl FnMut(FactPosition) -> Result<ControlFlow<()>>,
) -> Result<()> {
    visit_fact_slices_forward(
        connection,
        session_id,
        index,
        cache,
        start_seq,
        end_seq,
        |first, facts, source| {
            for (offset, &meta) in facts.iter().enumerate() {
                if visit(FactPosition {
                    seq: first + offset as u64,
                    meta,
                    source,
                })?
                .is_break()
                {
                    return Ok(ControlFlow::Break(()));
                }
            }
            Ok(ControlFlow::Continue(()))
        },
    )
}

/// Exposes the exact physical location while the containing index page is resident.
pub(super) fn visit_fact_slices_forward(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    cache: &mut PagedIndexCache,
    start_seq: u64,
    end_seq: u64,
    mut visit: impl FnMut(u64, &[FactEntryMeta], SegmentSource) -> Result<ControlFlow<()>>,
) -> Result<()> {
    if start_seq == 0 || start_seq > end_seq {
        return Ok(());
    }
    let mut expected = start_seq;
    if start_seq <= index.base_fact_seq {
        let paged_end = end_seq.min(index.base_fact_seq);
        let directory = &index.page_bounds;
        let start = covering_page(directory, start_seq, fact_range)
            .ok_or_else(|| StoreError::Corrupt("missing canonical Fact".into()))?;
        for (pseq, &(first, _, _, _)) in directory.iter().enumerate().skip(start) {
            if first == 0 {
                continue;
            }
            super::cold_validation::check()?;
            let page = cache.get_or_load_page_by_seq(connection, session_id, directory, pseq)?;
            if visit_segments_fact_slice(
                &page.segments,
                Some(pseq),
                &mut expected,
                paged_end,
                &mut visit,
            )? {
                return Ok(());
            }
            if expected > paged_end {
                break;
            }
        }
        if expected <= paged_end {
            return Err(StoreError::Corrupt("missing canonical Fact".into()));
        }
    }
    if expected <= end_seq {
        if visit_segments_fact_slice(&index.segments, None, &mut expected, end_seq, &mut visit)? {
            return Ok(());
        }
        if expected <= end_seq && !index.tail.facts.is_empty() {
            if expected < index.tail.first_fact_seq {
                return Err(StoreError::Corrupt("missing canonical Fact".into()));
            }
            if visit_fact_slice(
                &index.tail.facts,
                index.tail.first_fact_seq,
                SegmentSource::Tail,
                &mut expected,
                end_seq,
                &mut visit,
            )? {
                return Ok(());
            }
        }
        if expected <= end_seq {
            return Err(StoreError::Corrupt("missing canonical Fact".into()));
        }
    }
    Ok(())
}

fn segment_source(page: Option<usize>, seg_idx: usize) -> SegmentSource {
    match page {
        Some(page_seq) => SegmentSource::Paged { page_seq, seg_idx },
        None => SegmentSource::Sealed(seg_idx),
    }
}

fn visit_segments_fact_slice(
    segments: &[LogSegmentMeta],
    page: Option<usize>,
    expected: &mut u64,
    end_seq: u64,
    visit: &mut impl FnMut(u64, &[FactEntryMeta], SegmentSource) -> Result<ControlFlow<()>>,
) -> Result<bool> {
    let start_idx = segments.partition_point(|seg| {
        seg.first_fact_seq.saturating_add(seg.facts.len() as u64) <= *expected
    });
    for (seg_idx, seg) in segments.iter().enumerate().skip(start_idx) {
        if seg.facts.is_empty() {
            continue;
        }
        if *expected > end_seq || seg.first_fact_seq > end_seq {
            break;
        }
        if *expected < seg.first_fact_seq {
            return Err(StoreError::Corrupt(
                "noncontiguous Fact segment range".into(),
            ));
        }
        let source = segment_source(page, seg_idx);
        if visit_fact_slice(
            &seg.facts,
            seg.first_fact_seq,
            source,
            expected,
            end_seq,
            visit,
        )? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn visit_fact_slice(
    facts: &[FactEntryMeta],
    first_seq: u64,
    source: SegmentSource,
    expected: &mut u64,
    end_seq: u64,
    visit: &mut impl FnMut(u64, &[FactEntryMeta], SegmentSource) -> Result<ControlFlow<()>>,
) -> Result<bool> {
    let offset = usize::try_from(*expected - first_seq)
        .map_err(|_| StoreError::Corrupt("Fact segment offset overflow".into()))?;
    let suffix = facts.get(offset..).unwrap_or_default();
    let count = usize::try_from(end_seq - *expected + 1)
        .unwrap_or(usize::MAX)
        .min(suffix.len());
    if count > 0 && visit(*expected, &suffix[..count], source)?.is_break() {
        return Ok(true);
    }
    *expected += count as u64;
    Ok(false)
}

/// Visits Fact positions in descending order from `start_seq` down to `1`, loading
/// overlapping `session_index_pages` in `DESC` order only as needed until `visit` breaks.
pub(super) fn visit_fact_positions_backward(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    cache: &mut PagedIndexCache,
    start_seq: u64,
    mut visit: impl FnMut(FactPosition) -> Result<ControlFlow<()>>,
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
            if visit(FactPosition {
                seq: cursor,
                meta: index.tail.facts[idx],
                source: SegmentSource::Tail,
            })?
            .is_break()
            {
                return Ok(());
            }
            cursor -= 1;
        }
    }
    if cursor > index.base_fact_seq {
        if visit_segments_fact_slice_rev(
            &index.segments,
            None,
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
        let directory = &index.page_bounds;
        let start = covering_page(directory, cursor, fact_range)
            .ok_or_else(|| StoreError::Corrupt("missing canonical Fact".into()))?;
        for (pseq, &(first, _, _, _)) in directory[..=start].iter().enumerate().rev() {
            if first == 0 {
                continue;
            }
            super::cold_validation::check()?;
            let page = cache.get_or_load_page_by_seq(connection, session_id, directory, pseq)?;
            if visit_segments_fact_slice_rev(
                &page.segments,
                Some(pseq),
                &mut cursor,
                first - 1,
                &mut visit,
            )? || cursor == 0
            {
                return Ok(());
            }
        }
        return Err(StoreError::Corrupt("missing canonical Fact".into()));
    }
    Ok(())
}

fn visit_segments_fact_slice_rev(
    segments: &[LogSegmentMeta],
    page: Option<usize>,
    cursor: &mut u64,
    stop_floor_exclusive: u64,
    visit: &mut impl FnMut(FactPosition) -> Result<ControlFlow<()>>,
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
    for (seg_idx, seg) in segments[..=end_seg].iter().enumerate().rev() {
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
        let source = segment_source(page, seg_idx);
        for idx in (0..=max_off).rev() {
            if visit(FactPosition {
                seq: *cursor,
                meta: seg.facts[idx],
                source,
            })?
            .is_break()
            {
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

/// Visits a range of archived pages in sequence order or reverse sequence order.
fn stream_index_pages(
    connection: &Connection,
    session_id: &SessionId,
    pages: Range<u64>,
    descending: bool,
    mut visit: impl FnMut(PageBounds, &SessionIndexPage) -> Result<ControlFlow<()>>,
) -> Result<()> {
    if pages.is_empty() {
        return Ok(());
    }
    let sql = if descending {
        "SELECT CASE WHEN octet_length(page_blob) <= ?4 THEN page_blob END
         FROM session_index_pages
         WHERE session_id = +?1 AND page_seq >= +?2 AND page_seq < +?3
         ORDER BY page_seq DESC"
    } else {
        "SELECT CASE WHEN octet_length(page_blob) <= ?4 THEN page_blob END
         FROM session_index_pages
         WHERE session_id = +?1 AND page_seq >= +?2 AND page_seq < +?3
         ORDER BY page_seq"
    };
    let mut stmt = connection.prepare_cached(sql).map_err(sql_error)?;
    let mut rows = stmt
        .query(params![
            session_id.as_str(),
            sqlite_u64("first page", pages.start)?,
            sqlite_u64("page end", pages.end)?,
            i64::try_from(MAXIMUM_INDEX_PAGE_BLOB_BYTES).expect("bounded page blob"),
        ])
        .map_err(sql_error)?;
    let mut cache_slots = 1..super::session_log::INDEX_CACHE_CAPACITY;
    while let Some(row) = rows.next().map_err(sql_error)? {
        super::cold_validation::check()?;
        let blob = page_blob(row, 0)?;
        // Leave room for the hot index. A longer scan would evict its own prefix.
        let action = if rsi_counters::observe!(Budgets, cache_slots.next().is_some()) {
            let (bounds, page) = read_index_page(blob)?;
            visit(bounds, &page)?
        } else {
            let (bounds, page) = decode_index_page(blob)?;
            visit(bounds, &page)?
        };
        if action.is_break() {
            break;
        }
    }
    Ok(())
}

fn find_spilled<T>(
    connection: &Connection,
    session_id: &SessionId,
    pages: Range<u64>,
    select: impl Fn(&SessionIndexPage) -> Option<T>,
) -> Result<Option<T>> {
    let mut found = None;
    stream_index_pages(connection, session_id, pages, true, |_, page| {
        found = select(page);
        Ok(if found.is_some() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        })
    })?;
    Ok(found)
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
    if index.first_turn_ord == 0 {
        return Ok(None);
    }
    find_spilled(connection, session_id, 0..index.page_count, |page| {
        page.turns
            .iter()
            .enumerate()
            .find(|(_, turn)| turn.turn_id == turn_id)
            .map(|(offset, turn)| {
                (
                    page.first_turn_ord as usize + offset,
                    Cow::Owned(turn.clone()),
                )
            })
    })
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
    if !turn.model_intents.is_empty() {
        return Ok(bit == super::session_log::MODEL_EFFECT_INTENT
            && turn
                .model_intents
                .binary_search_by(|id| id.as_str().cmp(effect_id))
                .is_ok());
    }
    if (turn.model_effects.get(effect_id).copied().unwrap_or(0) & bit) != 0 {
        return Ok(true);
    }
    if !turn.has_spilled_effects || page_count == 0 {
        return Ok(false);
    }
    let ord_u32 = u32::try_from(turn_ord).unwrap_or(u32::MAX);
    let mut matched = false;
    stream_index_pages(connection, session_id, 0..page_count, true, |_, page| {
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
    for (pseq, &bounds) in index.page_bounds.iter().enumerate().rev() {
        let (ff, _, _, _) = bounds;
        if ff == 0 || ff > upper {
            continue;
        }
        super::cold_validation::check()?;
        let page = query_single_page_checked(connection, session_id, pseq, bounds)?;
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
    stage: Option<&str>,
) -> Result<Option<u64>> {
    let latest = |entries: &[IndexedCommandFact]| {
        entries
            .iter()
            .rfind(|entry| {
                entry.command_id == command_id && stage.is_none_or(|target| entry.stage == target)
            })
            .map(|entry| entry.seq)
    };
    if let Some(seq) = latest(&index.command_facts) {
        return Ok(Some(seq));
    }
    find_spilled(connection, session_id, 0..index.page_count, |page| {
        latest(&page.command_facts)
    })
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
    find_spilled(connection, session_id, 0..index.page_count, |page| {
        page.settled_messages
            .iter()
            .find(|entry| matches(&entry.message_id))
            .cloned()
            .map(Cow::Owned)
    })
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
        0..index.page_count,
        true,
        |bounds, page| {
            if let Some(candidate) = page
                .settled_messages
                .iter()
                .filter(|entry| {
                    entry.accepted_control_seq > latest && entry.queue_slot_id() == slot_id
                })
                .max_by_key(|entry| entry.accepted_control_seq)
            {
                latest = candidate.accepted_control_seq;
                best = Some(Cow::Owned(candidate.clone()));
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
    if index.spilled_queue_mutations == 0 {
        return Ok(None);
    }
    find_spilled(connection, session_id, 0..index.page_count, |page| {
        page.queue_mutations.get(operation_id).copied()
    })
}

pub(super) fn find_feedback_control_seq(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    message_seq: u64,
) -> Result<Option<u64>> {
    let latest = |positions: &BTreeMap<u64, Vec<u64>>| positions.get(&message_seq)?.last().copied();
    let hot = latest(&index.message_feedback);
    if hot.is_some() || index.base_control_seq == 0 {
        return Ok(hot);
    }
    let mut end = index.page_count;
    for run in index
        .page_bounds
        .chunk_by(|a, b| (a.2 == 0) == (b.2 == 0))
        .rev()
    {
        let start = end - run.len() as u64;
        if run[0].2 != 0
            && let Some(seq) = find_spilled(connection, session_id, start..end, |page| {
                latest(&page.message_feedback)
            })?
        {
            return Ok(Some(seq));
        }
        end = start;
    }
    Ok(None)
}

pub(super) fn find_domain_request_seq(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    request_id: &str,
) -> Result<Option<u64>> {
    if let Some(req) = index.domain_requests.get(request_id) {
        return Ok(Some(req.control_seq));
    }
    find_spilled(connection, session_id, 0..index.page_count, |page| {
        page.domain_requests
            .get(request_id)
            .map(|req| req.control_seq)
    })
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
            0..index.page_count,
            false,
            |_, page| {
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
        stream_index_pages(connection, session, 0..index.page_count, true, |_, page| {
            let Some((seq, names)) = last_at(&page.domain_memberships, horizon, |entry| entry.0)
            else {
                return Ok(ControlFlow::Continue(()));
            };
            membership = (*seq, Cow::Owned(names.clone()));
            Ok(ControlFlow::Break(()))
        })?;
    }
    Ok(membership)
}

pub(super) struct DomainCut<'a> {
    pub domain_seq: u64,
    pub generation: Option<u64>,
    pub names: Cow<'a, [String]>,
    pub positions: Vec<(usize, IndexedDomainVersion)>,
}

impl DomainCut<'_> {
    pub(super) fn into_heads(self) -> Result<Vec<StoreDomainHead>> {
        self.positions
            .into_iter()
            .map(|(slot, version)| indexed_domain_head(&self.names[slot], version))
            .collect()
    }
}

pub(super) fn domain_cut<'a>(
    connection: &Connection,
    session: &SessionId,
    index: &'a SessionIndex,
    horizon: u64,
    domain: Option<&str>,
) -> Result<DomainCut<'a>> {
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
        stream_index_pages(connection, session, 0..index.page_count, true, |_, page| {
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

    project_domain_cut(membership, names, versions, domain, generation)
}

fn check_membership(names: &[String]) -> Result<()> {
    if names.len() > MAXIMUM_SESSION_DOMAINS || names.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(StoreError::Corrupt(
            "domain membership is oversized or unordered".into(),
        ));
    }

    Ok(())
}

fn indexed_domain_head(name: &str, selected: IndexedDomainVersion) -> Result<StoreDomainHead> {
    if selected.control_seq == 0
        || selected.codec_version == 0
        || selected.revision == 0
        || selected.snapshot_bytes == 0
        || selected.update_index >= MAXIMUM_SESSION_DOMAINS
    {
        return Err(StoreError::Corrupt("invalid indexed domain version".into()));
    }
    Ok(StoreDomainHead {
        identity: DomainIdentity::new(name, selected.codec_version)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
        control_seq: selected.control_seq,
        update_index: selected.update_index,
        revision: DomainRevision::new(selected.revision),
        snapshot_bytes: selected.snapshot_bytes,
    })
}

pub(super) fn visit_domain_versions(
    connection: &Connection,
    session: &SessionId,
    index: &SessionIndex,
    horizon: u64,
    domain: &str,
    mut visit: impl FnMut(StoreDomainHead) -> Result<ControlFlow<()>>,
) -> Result<()> {
    let (_, names) = membership_at(connection, session, index, horizon)?;
    check_membership(&names)?;
    if !names.iter().any(|name| name == domain) {
        return Ok(());
    }

    // Each name spills ordered prefixes independently of the page's control bounds.
    let mut complete = false;
    let mut scan = |versions: Option<&Vec<IndexedDomainVersion>>| {
        if let Some(versions) = versions {
            let end = versions.partition_point(|v| v.control_seq <= horizon);
            for &version in versions[..end].iter().rev() {
                if visit(indexed_domain_head(domain, version)?)?.is_break() {
                    complete = true;
                    return Ok(ControlFlow::Break(()));
                }
            }
        }
        Ok(ControlFlow::Continue(()))
    };
    if scan(index.domain_versions.get(domain))?.is_continue() {
        stream_index_pages(connection, session, 0..index.page_count, true, |_, page| {
            scan(page.domain_versions.get(domain))
        })?;
    }
    if !complete {
        return Err(StoreError::Corrupt(
            "domain registration has no initial version".into(),
        ));
    }
    Ok(())
}

pub(super) fn current_domain_cut<'a>(
    index: &'a SessionIndex,
    domain: Option<&str>,
) -> Result<DomainCut<'a>> {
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
    project_domain_cut(
        membership,
        Cow::Borrowed(names),
        versions,
        domain,
        generation,
    )
}

fn project_domain_cut<'a>(
    membership: u64,
    names: Cow<'a, [String]>,
    versions: impl IntoIterator<Item = Option<IndexedDomainVersion>>,
    domain: Option<&str>,
    generation: Option<u64>,
) -> Result<DomainCut<'a>> {
    // A removal changes membership. Every later update belongs to a name
    // still present at this cut. An empty initial baseline changes no head.
    let mut domain_seq = if membership == 1 && names.is_empty() {
        0
    } else {
        membership
    };
    let mut positions = Vec::with_capacity(if domain.is_some() { 1 } else { names.len() });
    for (slot, (name, selected)) in names.iter().zip(versions).enumerate() {
        let selected = selected.ok_or_else(|| {
            StoreError::Corrupt("domain membership has no selected version".into())
        })?;
        domain_seq = domain_seq.max(selected.control_seq);
        if domain.is_some_and(|id| id != name) {
            continue;
        }
        positions.push((slot, selected));
    }
    Ok(DomainCut {
        domain_seq,
        generation,
        names,
        positions,
    })
}

#[test]
fn catalog_decode_rejects_short_and_long_page_directories() {
    for (count, directory) in [(1, vec![]), (0, vec![(1, 2, 0, 0)])] {
        let index = SessionIndex {
            page_count: count,
            page_bounds: directory,
            ..Default::default()
        };
        let mut log = Vec::new();
        append_log_index(&mut log, &serde_json::to_vec(&index).unwrap()).unwrap();
        let (_, data) = crate::catalog_records::decode_log_blob(&log).unwrap();
        assert!(matches!(
            crate::session_log::decode_session_index(data),
            Err(StoreError::Corrupt(message)) if message.contains("page_bounds length")
        ));
    }
}

#[test]
fn empty_turn_and_queue_prefixes_do_not_query_pages() {
    // No page table. A lookup that needs storage will fail here.
    let db = Connection::open_in_memory().unwrap();
    let id = SessionId::new("controls-only").unwrap();
    let index = SessionIndex {
        page_count: 1,
        base_control_seq: 1,
        page_bounds: vec![(0, 0, 1, 1)],
        ..Default::default()
    };
    let turn = find_turn_anywhere(&db, &id, &index, "new-turn");
    let receipt = find_queue_mutation_seq(&db, &id, &index, "new-operation");
    assert!(turn.unwrap().is_none());
    assert!(receipt.unwrap().is_none());
}

#[test]
fn sparse_page_seeks_match_the_containing_interval() {
    for shape in 0..256 {
        let mut end = 0;
        let directory: Vec<_> = (0..8)
            .map(|i| {
                let first = end;
                if shape & (1 << i) != 0 {
                    end += i + 1;
                }
                let (start, stop) = spill_range(first, end);
                (start, stop, 0, 0)
            })
            .collect();
        for seq in 1..=end + 1 {
            let expected = directory
                .iter()
                .position(|&(first, last, _, _)| first <= seq && seq <= last);
            assert_eq!(
                covering_page(&directory, seq, fact_range),
                expected,
                "shape {shape} seq {seq}"
            );
        }
    }
    let dense: Vec<_> = (1..=4096).map(|seq| (0, 0, seq, seq)).collect();
    let visits = std::cell::Cell::new(0);
    let page = covering_page(&dense, 4096, |bounds| {
        visits.set(visits.get() + 1);
        control_range(bounds)
    });
    assert_eq!(page, Some(4095));
    assert!(visits.get() <= 13);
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
    assert!(empty.positions.is_empty());
}

#[cfg(test)]
fn page_database() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute("CREATE TABLE session_index_pages (session_id TEXT, page_seq INTEGER, page_blob BLOB, PRIMARY KEY(session_id,page_seq)) WITHOUT ROWID", []).unwrap();
    db
}

#[cfg(test)]
fn spill_test_segment(db: &Connection, id: &SessionId, index: &mut SessionIndex, count: usize) {
    index.segments.push(LogSegmentMeta {
        byte_offset: 0,
        byte_len: 1,
        raw_len: 1,
        first_fact_seq: index.base_fact_seq + 1,
        facts: vec![FactEntryMeta(
            1_u32.try_into().unwrap(),
            FactEntryMeta::NO_TURN,
            0,
        )],
        first_control_seq: index.base_control_seq + 1,
        controls: vec![ControlEntryMeta(0, 1); count],
    });
    spill_one_page(db, id, index).unwrap();
}

#[test]
fn paged_reads_reuse_index_ranges_and_merge_limits() {
    use rusqlite::{
        StatementStatus,
        trace::{TraceEvent, TraceEventCodes},
    };
    use std::sync::OnceLock;

    static REPLANNED: OnceLock<String> = OnceLock::new();
    fn trace(event: TraceEvent<'_>) {
        if let TraceEvent::Profile(stmt, _) = event
            && stmt.get_status(StatementStatus::RePrepare) != 0
        {
            REPLANNED.get_or_init(|| stmt.sql().into_owned());
        }
    }

    let mut db = page_database();
    let mut sessions = Vec::new();
    for n in 1..=8 {
        let id = SessionId::new(format!("pages-{n}")).unwrap();
        let mut index = SessionIndex::default();
        for _ in 0..n {
            spill_test_segment(&db, &id, &mut index, 1);
        }
        sessions.push((id, index));
    }
    db.execute_batch("ANALYZE").unwrap();
    db.trace_v2(TraceEventCodes::SQLITE_TRACE_PROFILE, Some(trace))
        .unwrap();
    for (id, index) in sessions {
        let count = index.page_count;
        for descending in [false, true] {
            let mut positions = Vec::new();
            stream_index_pages(&db, &id, count / 2..count, descending, |bounds, _| {
                positions.push(bounds.0);
                Ok(ControlFlow::Continue(()))
            })
            .unwrap();
            if descending {
                positions.reverse();
            }
            assert_eq!(positions, (count / 2 + 1..=count).collect::<Vec<_>>());
        }
        let merged = load_merged_session_index(&db, &id, Arc::new(index)).unwrap();
        assert_eq!(merged.segments.len() as u64, count);
    }
    assert_eq!(REPLANNED.get(), None);
}

#[test]
fn closing_a_spilled_turn_preserves_lookup_across_the_split() {
    use crate::session_log::{MODEL_EFFECT_INTENT, MODEL_EFFECT_STARTED};
    let db = page_database();
    let id = SessionId::new("split-turn").unwrap();
    let mut hot = SessionIndex::default();
    let mut turn: IndexedTurn =
        serde_json::from_str(r#"{"turn_id":"t","accepted_seq":1}"#).unwrap();
    for i in 0..=IndexedTurn::SPILL_EFFECTS_ABOVE {
        turn.model_effects
            .insert(format!("m{i}"), MODEL_EFFECT_INTENT);
    }
    hot.turns.push(turn);
    spill_test_segment(&db, &id, &mut hot, 0);
    let turn = &mut hot.turns[0];
    assert!(turn.model_effects.is_empty());
    turn.model_effects.insert("m0".into(), MODEL_EFFECT_STARTED);
    turn.model_effects
        .insert("last".into(), MODEL_EFFECT_INTENT);
    turn.finish(3, false);
    for name in ["m0", "last"] {
        assert!(
            turn_contains_model_effect(
                &db,
                &id,
                hot.page_count,
                0,
                turn,
                name,
                MODEL_EFFECT_INTENT
            )
            .unwrap()
        );
    }
    let merged = load_merged_session_index(&db, &id, Arc::new(hot.clone())).unwrap();
    assert_eq!(
        merged.turns[0].model_effects["m0"],
        MODEL_EFFECT_INTENT | MODEL_EFFECT_STARTED
    );
    hot.turns[0].has_spilled_effects = false;
    assert!(matches!(
        load_merged_session_index(&db, &id, Arc::new(hot)),
        Err(StoreError::Corrupt(_))
    ));
}

#[test]
fn feedback_cannot_be_hidden_on_a_fact_only_page() {
    let db = page_database();
    let id = SessionId::new("misplaced-feedback").unwrap();
    let mut hot = SessionIndex::default();
    spill_test_segment(&db, &id, &mut hot, 1);
    hot.message_feedback.insert(1, vec![1]);
    spill_test_segment(&db, &id, &mut hot, 0);
    assert!(hot.message_feedback.is_empty());
    assert!(matches!(
        load_merged_session_index(&db, &id, Arc::new(hot)),
        Err(StoreError::Corrupt(_))
    ));
}

#[test]
fn spilled_identities_match_the_merged_index() {
    let db = page_database();
    let id = SessionId::new("indexed-identities").unwrap();
    let mut hot = SessionIndex::default();
    hot.queue_mutations.insert("queued".into(), 1);
    hot.message_feedback.insert(1, vec![1]);
    hot.message_feedback.insert(2, vec![2, 3]);
    hot.domain_requests.insert(
        "request".into(),
        IndexedDomainRequest {
            control_seq: 2,
            control_bytes: 1,
            source_turn_id: None,
        },
    );
    for (seq, stage) in [(1, "prepared"), (2, "started")] {
        hot.command_facts.push(IndexedCommandFact {
            command_id: "compact".into(),
            stage: stage.into(),
            effect_id: "model".into(),
            seq,
        });
        spill_test_segment(&db, &id, &mut hot, if seq == 1 { 2 } else { 0 });
    }
    assert_eq!(hot.command_facts.len(), 1);
    assert_eq!(hot.spilled_queue_mutations, 1);
    assert!(hot.domain_requests.is_empty());
    let full = load_merged_session_index(&db, &id, Arc::new(hot.clone())).unwrap();
    for index in [&hot, &full] {
        assert_eq!(
            find_queue_mutation_seq(&db, &id, index, "queued").unwrap(),
            Some(1)
        );
        assert_eq!(
            find_domain_request_seq(&db, &id, index, "request").unwrap(),
            Some(2)
        );
        let feedback = |message| find_feedback_control_seq(&db, &id, index, message).unwrap();
        assert_eq!(feedback(1), Some(1));
        assert_eq!(feedback(2), Some(3));
        assert_eq!(feedback(3), None);
        let latest = |stage| latest_command_fact_seq(&db, &id, index, "compact", stage).unwrap();
        assert_eq!(latest(None), Some(2));
        assert_eq!(latest(Some("prepared")), Some(1));
        assert_eq!(latest(Some("settled")), None);
    }
}

#[cfg(test)]
fn spill_domain_changes(db: &Connection, id: &SessionId) -> SessionIndex {
    let mut hot = SessionIndex::default();
    let version = |control_seq| IndexedDomainVersion {
        control_seq,
        update_index: 0,
        codec_version: 1,
        revision: control_seq,
        snapshot_bytes: 10,
    };
    hot.reviews
        .push(rsi_agent_session_protocol::auto_review::Badge {
            fact_anchor: 1,
            source: rsi_agent_session_protocol::EffectId::new("reviewed").unwrap(),
            decision: rsi_agent_session_protocol::auto_review::Decision::Allowed,
        });
    hot.domain_versions.insert("a".into(), vec![version(1)]);
    hot.domain_memberships.push((1, vec!["a".into()]));
    hot.generation_selections.push(2);
    spill_test_segment(db, id, &mut hot, 2);
    hot.domain_versions.insert("b".into(), vec![version(3)]);
    hot.domain_memberships
        .push((3, vec!["a".into(), "b".into()]));
    hot.generation_selections.push(4);
    spill_test_segment(db, id, &mut hot, 2);
    hot.domain_versions.get_mut("b").unwrap().push(version(5));
    hot.generation_selections.push(6);
    spill_test_segment(db, id, &mut hot, 2);
    hot.domain_versions.get_mut("a").unwrap().push(version(7));
    hot.generation_selections.push(8);
    spill_test_segment(db, id, &mut hot, 2);
    hot.domain_removals.insert("a".into(), vec![(9, 1)]);
    hot.domain_memberships.push((9, vec!["b".into()]));
    spill_test_segment(db, id, &mut hot, 1);
    hot.domain_versions
        .entry("a".into())
        .or_default()
        .push(version(10));
    hot.domain_memberships
        .push((10, vec!["a".into(), "b".into()]));
    // A Fact-only page can receive older metadata when later controls are hot.
    spill_test_segment(db, id, &mut hot, 0);
    spill_test_segment(db, id, &mut hot, 1);
    hot
}

#[test]
fn delayed_domain_and_generation_spills_preserve_every_historical_cut() {
    let db = page_database();
    let id = SessionId::new("retained-heads").unwrap();
    let hot = spill_domain_changes(&db, &id);
    let full = load_merged_session_index(&db, &id, Arc::new(hot.clone())).unwrap();
    assert_eq!(full.reviews, hot.reviews);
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
            let heads = selected.into_heads().unwrap();
            let members = heads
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
                assert_eq!(
                    named.into_heads().unwrap().first().map(|v| v.control_seq),
                    expected
                );

                let mut versions = Vec::new();
                visit_domain_versions(&db, &id, index, horizon, name, |head| {
                    versions.push(head.control_seq);
                    Ok(if matches!(head.control_seq, 1 | 3 | 10) {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    })
                })
                .unwrap();
                let mut history: Vec<_> = expected.into_iter().collect();
                match expected {
                    Some(7) => history.push(1),
                    Some(5) => history.push(3),
                    _ => {}
                }
                assert_eq!(versions, history, "version history of {name} at {horizon}");
            }
        }
    }
}

/// Validates and merges all `0..hot.page_count` pages with `hot` into one contiguous `SessionIndex`
/// view. Issues **zero** SQL queries when `hot.page_count == 0`.
#[allow(clippy::too_many_lines)]
pub(super) fn load_merged_session_index(
    connection: &Connection,
    session_id: &SessionId,
    hot: Arc<SessionIndex>,
) -> Result<Arc<SessionIndex>> {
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
        return Ok(hot);
    }
    let mut expected_pages = hot.page_bounds.iter().enumerate();
    let mut stmt = connection
        .prepare_cached(
            "SELECT page_seq, CASE WHEN octet_length(page_blob) <= ?3 THEN page_blob END
             FROM session_index_pages
             WHERE session_id = +?1
             ORDER BY page_seq
             LIMIT +?2",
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
        if fc == 0 && !page.message_feedback.is_empty() {
            return Err(StoreError::Corrupt(
                "feedback index on a page without controls".into(),
            ));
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

    let hot = Arc::unwrap_or_clone(hot);
    merged.segments.extend(hot.segments);
    merged.tail = hot.tail;
    merged.reviews = hot.reviews;
    merged.turns.extend(hot.turns);
    for (ord, effects) in pending_turn_effects {
        let turn = merged.turns.get_mut(ord as usize).ok_or_else(|| {
            StoreError::Corrupt("spilled turn effect ordinal out of range".into())
        })?;
        if !turn.has_spilled_effects {
            return Err(StoreError::Corrupt(
                "turn omits its spilled model effects".into(),
            ));
        }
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
    for (k, seqs) in hot.message_feedback {
        merged.message_feedback.entry(k).or_default().extend(seqs);
    }
    merged.command_facts.extend(hot.command_facts);
    Ok(Arc::new(merged))
}
