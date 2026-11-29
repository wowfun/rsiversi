//! Canonical domain positions, revision admission and bounded historical reads.

use super::feedback::read_control_from_state_or_staged;
use super::session_log::{
    self, IndexedDomainRequest, IndexedDomainVersion, SessionIndex, SessionLogState,
};
use super::{
    AgentControlRecord, AgentControlRecordBody, Connection, Path, Result, SessionId, StoreError,
    decode_u64, params, sql_error, sqlite_u64,
};
use rsi_agent_session_protocol::{
    DomainIdentity, DomainRequestId, DomainRevision, DomainStateCommit,
    MAXIMUM_DOMAIN_CONTROL_BYTES, MAXIMUM_SESSION_DOMAINS,
};
use rsi_agent_store_protocol::{
    StoreDomainHead, StoreDomainState, StoreDomainStatePage, StoreDomainWatermarks,
    domain_heads_after,
};
use std::collections::{BTreeMap, BTreeSet};

type HeadRow = (Option<String>, i64, i64, i64, i64, i64);

fn head_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<HeadRow> {
    Ok((
        super::optional_text(row, 0, 256)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
    ))
}

fn decode_head(row: HeadRow) -> Result<StoreDomainHead> {
    let version = u32::try_from(row.3)
        .map_err(|_| StoreError::Corrupt("invalid domain codec version".into()))?;
    Ok(StoreDomainHead {
        identity: DomainIdentity::new(
            row.0.ok_or_else(|| {
                StoreError::Corrupt("domain identity exceeds its stored byte bound".into())
            })?,
            version,
        )
        .map_err(|error| StoreError::Corrupt(error.to_string()))?,
        control_seq: decode_u64("domain control sequence", row.1)?,
        update_index: usize::try_from(row.2)
            .map_err(|_| StoreError::Corrupt("invalid domain update index".into()))?,
        revision: DomainRevision::new(decode_u64("domain revision", row.4)?),
        snapshot_bytes: usize::try_from(row.5)
            .map_err(|_| StoreError::Corrupt("invalid domain snapshot size".into()))?,
    })
}

pub(super) fn read_heads(
    connection: &Connection,
    session: &SessionId,
) -> Result<Vec<StoreDomainHead>> {
    let mut statement = connection
        .prepare(
            "SELECT CASE WHEN length(CAST(domain_id AS BLOB)) <= 256 THEN domain_id END,
                    control_seq, update_index, codec_version, revision, snapshot_bytes
             FROM domain_heads WHERE session_id = ?1 ORDER BY domain_id LIMIT 65",
        )
        .map_err(sql_error)?;
    let heads = statement
        .query_map([session.as_str()], head_row)
        .map_err(sql_error)?
        .map(|row| decode_head(row.map_err(sql_error)?))
        .collect::<Result<Vec<_>>>()?;
    if heads.len() > MAXIMUM_SESSION_DOMAINS {
        return Err(StoreError::Corrupt(
            "domain head count exceeds its bound".into(),
        ));
    }
    Ok(heads)
}

fn read_version_from_index(
    index: &SessionIndex,
    id: &str,
    horizon: u64,
) -> Result<Option<StoreDomainHead>> {
    let Some(versions) = index.domain_versions.get(id) else {
        return Ok(None);
    };
    let pos = versions.partition_point(|entry| entry.control_seq <= horizon);
    if pos == 0 {
        return Ok(None);
    }
    let selected = versions[pos - 1];
    if let Some(removals) = index.domain_removals.get(id) {
        let rpos = removals.partition_point(|&(seq, _)| seq <= horizon);
        if rpos > 0 && removals[rpos - 1].0 > selected.control_seq {
            return Ok(None);
        }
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

fn generation_position_from_index(index: &SessionIndex, horizon: u64) -> Option<u64> {
    let pos = index.generation_selections.partition_point(|&seq| seq <= horizon);
    (pos > 0).then(|| index.generation_selections[pos - 1])
}

fn max_domain_seq(index: &SessionIndex, horizon: Option<u64>) -> u64 {
    let cap = horizon.unwrap_or(u64::MAX);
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
    best
}

pub(super) fn read_executable_generation(
    root: &Path,
    connection: &Connection,
    session: &SessionId,
) -> Result<(
    StoreDomainWatermarks,
    Option<rsi_agent_store_protocol::StoreGenerationSelection>,
)> {
    let state = session_log::load_live_session_log_state(connection, session)?;
    let cuts = StoreDomainWatermarks {
        fact_seq: state.durable_seq,
        control_seq: state.control_seq,
        domain_seq: max_domain_seq(&state.index, None),
    };
    let pos = generation_position_from_index(&state.index, cuts.control_seq);
    let selection = pos
        .map(|seq| {
            let record = read_domain_control(root, session, &state, seq)?;
            rsi_agent_store_protocol::StoreGenerationSelection::from_record(&record)
        })
        .transpose()?;
    Ok((cuts, selection))
}

fn membership_changed(before: &[StoreDomainHead], after: &[StoreDomainHead]) -> bool {
    !before
        .iter()
        .map(|head| head.identity.id())
        .eq(after.iter().map(|head| head.identity.id()))
}

fn read_membership_from_index(
    index: &SessionIndex,
    horizon: u64,
) -> Result<Option<(u64, Vec<String>)>> {
    let pos = index.domain_memberships.partition_point(|(seq, _)| *seq <= horizon);
    if pos == 0 {
        return Ok(None);
    }
    let (cut, names) = &index.domain_memberships[pos - 1];
    if names.len() > MAXIMUM_SESSION_DOMAINS || names.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(StoreError::Corrupt(
            "domain membership is oversized or unordered".into(),
        ));
    }
    for name in names {
        rsi_agent_session_protocol::validate_identifier("domain", name)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
    }
    Ok(Some((*cut, names.clone())))
}

fn historical_heads(index: &SessionIndex, horizon: u64) -> Result<Vec<StoreDomainHead>> {
    let Some((_, names)) = read_membership_from_index(index, horizon)? else {
        return Ok(Vec::new());
    };
    names
        .into_iter()
        .map(|name| {
            read_version_from_index(index, &name, horizon)?.ok_or_else(|| {
                StoreError::Corrupt("domain membership has no selected version".into())
            })
        })
        .collect()
}

#[test]
fn historical_membership_work_is_independent_of_lifetime_name_churn() {
    for count in [64_u64, 4096, 65_536] {
        let mut index = SessionIndex::default();
        for seq in 1..=count {
            let id = format!("d{seq:06}");
            index.domain_versions.insert(
                id.clone(),
                vec![IndexedDomainVersion {
                    control_seq: seq,
                    update_index: 0,
                    codec_version: 1,
                    revision: 1,
                    snapshot_bytes: 10,
                }],
            );
            if seq < count {
                index.domain_removals.insert(id.clone(), vec![(seq + 1, 1)]);
            }
            index.domain_memberships.push((seq, vec![id]));
        }
        for horizon in [1, count / 2, count] {
            let heads = historical_heads(&index, horizon).unwrap();
            assert_eq!(heads.len(), 1);
            assert_eq!(heads[0].control_seq, horizon);
        }
    }
}

#[test]
fn named_domain_lookup_does_not_scan_revision_history() {
    for revisions in [128_u64, 8192] {
        let mut index = SessionIndex::default();
        index.domain_versions.insert(
            "stable".into(),
            (1..=revisions)
                .map(|seq| IndexedDomainVersion {
                    control_seq: seq,
                    update_index: 0,
                    codec_version: 1,
                    revision: seq,
                    snapshot_bytes: 10,
                })
                .collect(),
        );
        let head = read_version_from_index(&index, "stable", revisions / 2)
            .unwrap()
            .unwrap();
        assert_eq!(head.control_seq, revisions / 2);
    }
}

fn read_domain_control(
    root: &Path,
    session: &SessionId,
    state: &SessionLogState,
    seq: u64,
) -> Result<AgentControlRecord> {
    let record = read_control_from_state_or_staged(
        root,
        session,
        &state.index,
        state.tail_frame.as_deref(),
        &[],
        seq,
        MAXIMUM_DOMAIN_CONTROL_BYTES,
    )?;
    if !matches!(
        record.body(),
        AgentControlRecordBody::DomainStateCommitted { .. }
    ) {
        return Err(StoreError::Corrupt(
            "domain position differs from its canonical control".into(),
        ));
    }
    Ok(record)
}

fn visit_controls(
    root: &Path,
    session: &SessionId,
    state: &SessionLogState,
    positions: &BTreeSet<u64>,
    mut visit: impl FnMut(&AgentControlRecord) -> Result<()>,
) -> Result<()> {
    if positions.is_empty() {
        return Ok(());
    }
    let seqs: Vec<u64> = positions.iter().copied().collect();
    let controls = session_log::read_controls_admitted(
        root,
        session,
        &state.index,
        state.tail_frame.as_deref(),
        &seqs,
        MAXIMUM_DOMAIN_CONTROL_BYTES,
    )?;
    for (expected_seq, (record, _)) in seqs.into_iter().zip(controls) {
        if record.seq() != expected_seq
            || !matches!(
                record.body(),
                AgentControlRecordBody::DomainStateCommitted { .. }
            )
        {
            return Err(StoreError::Corrupt(
                "domain position differs from its canonical control".into(),
            ));
        }
        visit(&record)?;
    }
    Ok(())
}

pub(super) fn read_request(
    root: &Path,
    connection: &Connection,
    session: &SessionId,
    request: &DomainRequestId,
) -> Result<Option<AgentControlRecord>> {
    let state = session_log::load_live_session_log_state(connection, session)?;
    let Some(entry) = state.index.domain_requests.get(request.as_str()) else {
        return Ok(None);
    };
    let record = read_domain_control(root, session, &state, entry.control_seq)?;
    if !matches!(record.body(), AgentControlRecordBody::DomainStateCommitted { commit } if commit.request_id() == Some(request))
    {
        return Err(StoreError::Corrupt(
            "domain request index differs from its canonical identity".into(),
        ));
    }
    Ok(Some(record))
}

pub(super) fn read_admission(
    connection: &Connection,
    session: &SessionId,
) -> Result<rsi_agent_store_protocol::StoreDomainAdmissionSnapshot> {
    rsi_agent_store_protocol::StoreDomainAdmissionSnapshot::new(
        read_watermarks(connection, session)?,
        read_heads(connection, session)?,
    )
}

pub(super) fn read_watermarks(
    connection: &Connection,
    session: &SessionId,
) -> Result<StoreDomainWatermarks> {
    let state = session_log::load_live_session_log_state(connection, session)?;
    Ok(StoreDomainWatermarks {
        fact_seq: state.durable_seq,
        control_seq: state.control_seq,
        domain_seq: max_domain_seq(&state.index, None),
    })
}

pub(super) fn read_states(
    root: &Path,
    connection: &Connection,
    session: &SessionId,
    horizon: Option<u64>,
    domain: Option<&str>,
) -> Result<StoreDomainStatePage> {
    let state = session_log::load_live_session_log_state(connection, session)?;
    let durable_control_seq = state.control_seq;
    let selected_control_seq = horizon.unwrap_or(durable_control_seq);
    if selected_control_seq > durable_control_seq {
        return Err(StoreError::Invalid(
            "domain horizon exceeds current control tail".into(),
        ));
    }
    let domain_control_seq = max_domain_seq(&state.index, horizon);
    let mut states = Vec::new();
    let generation = if domain.is_none() {
        generation_position_from_index(&state.index, selected_control_seq)
    } else {
        None
    };
    let heads = match domain {
        Some(id) => read_version_from_index(&state.index, id, selected_control_seq)?
            .into_iter()
            .collect(),
        None if selected_control_seq == durable_control_seq => read_heads(connection, session)?,
        None => historical_heads(&state.index, selected_control_seq)?,
    };
    if heads.len() > MAXIMUM_SESSION_DOMAINS {
        return Err(StoreError::Corrupt(
            "domain head count exceeds its bound".into(),
        ));
    }
    let mut grouped = BTreeMap::<_, Vec<_>>::new();
    for head in heads {
        grouped.entry(head.control_seq).or_default().push(head);
    }
    let positions = grouped.keys().copied().chain(generation).collect();
    let mut selection = None;
    visit_controls(root, session, &state, &positions, |record| {
        if Some(record.seq()) == generation {
            selection =
                Some(rsi_agent_store_protocol::StoreGenerationSelection::from_record(record)?);
        }
        for head in grouped.remove(&record.seq()).unwrap_or_default() {
            let snapshot = head.snapshot_from(record)?.clone();
            states.push(StoreDomainState { head, snapshot });
        }
        Ok(())
    })?;
    states.sort_unstable_by(|left, right| left.head.identity.id().cmp(right.head.identity.id()));
    let page = StoreDomainStatePage {
        durable_fact_seq: state.durable_seq,
        durable_control_seq,
        selected_control_seq,
        domain_control_seq,
        generation: selection,
        states,
    };
    page.validate()?;
    Ok(page)
}

pub(super) fn read_turn_usage(
    connection: &Connection,
    session: &SessionId,
    turn: &rsi_agent_session_protocol::TurnId,
) -> Result<rsi_agent_store_protocol::StoreTurnDomainUsage> {
    let state = session_log::load_live_session_log_state(connection, session)?;
    let mut records = 0_u64;
    let mut bytes = 0_u64;
    for entry in state.index.domain_requests.values() {
        if entry.source_turn_id.as_deref() == Some(turn.as_str()) {
            records += 1;
            bytes = bytes
                .checked_add(entry.control_bytes as u64)
                .ok_or_else(|| StoreError::Corrupt("domain usage bytes overflow".into()))?;
        }
    }
    Ok(rsi_agent_store_protocol::StoreTurnDomainUsage {
        durable_fact_seq: state.durable_seq,
        durable_control_seq: state.control_seq,
        records,
        bytes,
    })
}

fn source_turn(commit: &DomainStateCommit) -> Option<String> {
    commit
        .source()
        .turn_id()
        .map(|id| id.as_str().to_owned())
}

pub(super) fn insert(
    connection: &Connection,
    session: &SessionId,
    index: &mut SessionIndex,
    minimum_fact_seq: u64,
    record: &AgentControlRecord,
    commit: &DomainStateCommit,
) -> Result<()> {
    if let Some(request) = commit.request_id()
        && index.domain_requests.contains_key(request.as_str())
    {
        return Err(StoreError::DomainRequestConflict {
            request_id: request.to_string(),
        });
    }
    if let Some(turn_id) = commit.source().turn_id() {
        let live = index.find_turn(turn_id.as_str()).is_some_and(|(_, turn)| {
            turn.terminal_seq
                .is_none_or(|terminal| terminal >= minimum_fact_seq)
        });
        if !live {
            return Err(StoreError::Invalid(
                "domain mutation has no open originating Turn".into(),
            ));
        }
    }
    let heads = read_heads(connection, session)?;
    let next = domain_heads_after(&heads, record.seq(), commit)?;
    if commit.source().is_initial() || membership_changed(&heads, &next) {
        let names: Vec<String> = next
            .iter()
            .map(|head| head.identity.id().to_owned())
            .collect();
        index.domain_memberships.push((record.seq(), names));
    }
    if commit.source().is_generation() {
        index.generation_selections.push(record.seq());
    }
    for removed in commit.removed() {
        connection
            .execute(
                "DELETE FROM domain_heads WHERE session_id = ?1 AND domain_id = ?2",
                params![session.as_str(), removed.id()],
            )
            .map_err(sql_error)?;
        index
            .domain_removals
            .entry(removed.id().to_owned())
            .or_default()
            .push((record.seq(), removed.version()));
    }
    for head in next.iter().filter(|head| head.control_seq == record.seq()) {
        index
            .domain_versions
            .entry(head.identity.id().to_owned())
            .or_default()
            .push(IndexedDomainVersion {
                control_seq: head.control_seq,
                update_index: head.update_index,
                codec_version: head.identity.version(),
                revision: head.revision.get(),
                snapshot_bytes: head.snapshot_bytes,
            });
        connection
            .execute(
                "INSERT INTO domain_heads
                     (session_id, domain_id, control_seq, update_index, codec_version, revision, snapshot_bytes)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(session_id, domain_id) DO UPDATE SET
                     control_seq = excluded.control_seq,
                     update_index = excluded.update_index,
                     codec_version = excluded.codec_version,
                     revision = excluded.revision,
                     snapshot_bytes = excluded.snapshot_bytes",
                params![
                    session.as_str(),
                    head.identity.id(),
                    sqlite_u64("domain control sequence", head.control_seq)?,
                    i64::try_from(head.update_index).unwrap(),
                    i64::from(head.identity.version()),
                    sqlite_u64("domain revision", head.revision.get())?,
                    i64::try_from(head.snapshot_bytes).unwrap(),
                ],
            )
            .map_err(sql_error)?;
    }
    if let Some(request) = commit.request_id() {
        index.domain_requests.insert(
            request.to_string(),
            IndexedDomainRequest {
                control_seq: record.seq(),
                source_turn_id: source_turn(commit),
                control_bytes: record.encoded_len(),
            },
        );
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Projection {
    heads: Vec<StoreDomainHead>,
    versions: BTreeMap<String, Vec<IndexedDomainVersion>>,
    removals: BTreeMap<String, Vec<(u64, u32)>>,
    memberships: Vec<(u64, Vec<String>)>,
    requests: BTreeMap<String, IndexedDomainRequest>,
    generations: Vec<u64>,
}

impl Projection {
    pub(super) fn apply(
        &mut self,
        root: &Path,
        session: &SessionId,
        state: &SessionLogState,
        record: &AgentControlRecord,
    ) -> Result<()> {
        let AgentControlRecordBody::DomainStateCommitted { commit } = record.body() else {
            return Ok(());
        };
        if let Some(turn_id) = commit.source().turn_id() {
            let valid = state
                .index
                .find_turn(turn_id.as_str())
                .is_some_and(|(_, turn)| {
                    turn.terminal_control_seq
                        .is_none_or(|terminal| terminal > record.seq())
                });
            if !valid {
                return Err(StoreError::Corrupt(
                    "domain control references an absent or already terminal Turn".into(),
                ));
            }
            if let Some(span) = commit.fact_span() {
                let mut builder = rsi_agent_session_protocol::DomainFactSpanBuilder::default();
                let seqs: Vec<u64> = (span.first_seq()..=span.last_seq()).collect();
                let facts = session_log::read_facts_admitted(
                    root,
                    session,
                    &state.index,
                    state.tail_frame.as_deref(),
                    &seqs,
                )?;
                for fact in &facts {
                    if fact.body().turn_id() != Some(turn_id) {
                        return Err(StoreError::Corrupt(
                            "domain request Fact span changed its originating Turn".into(),
                        ));
                    }
                    builder
                        .push(fact)
                        .map_err(|error| StoreError::Corrupt(error.to_string()))?;
                }
                if &builder
                    .finish()
                    .map_err(|error| StoreError::Corrupt(error.to_string()))?
                    != span
                {
                    return Err(StoreError::Corrupt(
                        "domain request Fact span differs from canonical Facts".into(),
                    ));
                }
            }
        }
        let next = domain_heads_after(&self.heads, record.seq(), commit)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        if commit.source().is_initial() || membership_changed(&self.heads, &next) {
            let names: Vec<String> = next
                .iter()
                .map(|head| head.identity.id().to_owned())
                .collect();
            self.memberships.push((record.seq(), names));
        }
        if commit.source().is_generation() {
            self.generations.push(record.seq());
        }
        for removed in commit.removed() {
            self.removals
                .entry(removed.id().to_owned())
                .or_default()
                .push((record.seq(), removed.version()));
        }
        for head in next.iter().filter(|head| head.control_seq == record.seq()) {
            self.versions
                .entry(head.identity.id().to_owned())
                .or_default()
                .push(IndexedDomainVersion {
                    control_seq: head.control_seq,
                    update_index: head.update_index,
                    codec_version: head.identity.version(),
                    revision: head.revision.get(),
                    snapshot_bytes: head.snapshot_bytes,
                });
        }
        if let Some(request) = commit.request_id() {
            self.requests.insert(
                request.to_string(),
                IndexedDomainRequest {
                    control_seq: record.seq(),
                    source_turn_id: source_turn(commit),
                    control_bytes: record.encoded_len(),
                },
            );
        }
        self.heads = next;
        Ok(())
    }

    pub(super) fn finish(
        self,
        connection: &Connection,
        session: &SessionId,
        index: &SessionIndex,
    ) -> Result<()> {
        if index.domain_versions != self.versions
            || index.domain_removals != self.removals
            || index.domain_memberships != self.memberships
            || index.domain_requests != self.requests
            || index.generation_selections != self.generations
            || read_heads(connection, session)? != self.heads
        {
            return Err(StoreError::Corrupt(
                "domain index differs from canonical controls".into(),
            ));
        }
        Ok(())
    }
}
