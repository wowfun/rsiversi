//! Canonical domain positions, revision admission and bounded historical reads.

use super::catalog_records::{
    DH_PREFIX, DomainHeadRecord, MAXIMUM_RECORD_PAYLOAD_BYTES, dh_key, session_prefix_bounds,
    split_session_suffix,
};
use super::session_index_pages::{
    PagedIndexCache, find_domain_request, max_domain_seq_at, read_domain_membership_at,
    read_domain_version_at, read_generation_position_at, turn_domain_usage,
};
use super::session_log::{
    self, IndexedDomainRequest, IndexedDomainVersion, SessionIndex, SessionLogState,
};
use super::{
    AgentControlRecord, AgentControlRecordBody, Connection, Path, Result, SessionId, StoreError,
    params, sql_error,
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

pub(super) fn read_heads(
    connection: &Connection,
    session: &SessionId,
) -> Result<Vec<StoreDomainHead>> {
    let (lower, upper) = session_prefix_bounds(DH_PREFIX, session.as_str());
    let mut statement = connection
        .prepare_cached(
            "SELECT CASE WHEN octet_length(record_key) <= 516 THEN record_key END,
                    CASE WHEN octet_length(payload) <= ?3 THEN payload END
             FROM store_records
             WHERE record_key >= ?1 AND record_key < ?2
             ORDER BY record_key LIMIT 65",
        )
        .map_err(sql_error)?;
    let mut rows = statement
        .query(params![
            lower,
            upper,
            i64::try_from(MAXIMUM_RECORD_PAYLOAD_BYTES).expect("bounded domain head")
        ])
        .map_err(sql_error)?;
    let mut heads = Vec::new();
    while let Some(row) = rows.next().map_err(sql_error)? {
        let key = super::optional_text(row, 0, 516)
            .map_err(sql_error)?
            .ok_or_else(|| {
                StoreError::Corrupt("domain identity exceeds its stored byte bound".into())
            })?;
        let (_, domain_id) = split_session_suffix(&key, DH_PREFIX)?;
        if domain_id.len() > 256 {
            return Err(StoreError::Corrupt(
                "domain identity exceeds its stored byte bound".into(),
            ));
        }
        let payload = super::optional_text(row, 1, MAXIMUM_RECORD_PAYLOAD_BYTES)
            .map_err(sql_error)?;
        let record = DomainHeadRecord::decode(payload.as_deref())?;
        heads.push(StoreDomainHead {
            identity: DomainIdentity::new(domain_id.to_owned(), record.2)
                .map_err(|error| StoreError::Corrupt(error.to_string()))?,
            control_seq: record.0,
            update_index: record.1,
            revision: DomainRevision::new(record.3),
            snapshot_bytes: record.4,
        });
    }
    if heads.len() > MAXIMUM_SESSION_DOMAINS {
        return Err(StoreError::Corrupt(
            "domain head count exceeds its bound".into(),
        ));
    }
    Ok(heads)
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
        domain_seq: max_domain_seq_at(connection, session, &state.index, None)?,
    };
    let pos = read_generation_position_at(connection, session, &state.index, cuts.control_seq)?;
    let selection = pos
        .map(|seq| {
            let record = read_domain_control(root, connection, session, &state, seq)?;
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

fn historical_heads(
    connection: &Connection,
    session: &SessionId,
    index: &SessionIndex,
    horizon: u64,
) -> Result<Vec<StoreDomainHead>> {
    let Some((_, names)) = read_domain_membership_at(connection, session, index, horizon)? else {
        return Ok(Vec::new());
    };
    names
        .into_iter()
        .map(|name| {
            read_domain_version_at(connection, session, index, &name, horizon)?.ok_or_else(|| {
                StoreError::Corrupt("domain membership has no selected version".into())
            })
        })
        .collect()
}

#[test]
fn historical_membership_work_is_independent_of_lifetime_name_churn() {
    let db = Connection::open_in_memory().unwrap();
    let session = SessionId::new("domain-churn-session").unwrap();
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
            let heads = historical_heads(&db, &session, &index, horizon).unwrap();
            assert_eq!(heads.len(), 1);
            assert_eq!(heads[0].control_seq, horizon);
        }
    }
}

#[test]
fn named_domain_lookup_does_not_scan_revision_history() {
    let db = Connection::open_in_memory().unwrap();
    let session = SessionId::new("domain-rev-session").unwrap();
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
        let head = read_domain_version_at(&db, &session, &index, "stable", revisions / 2)
            .unwrap()
            .unwrap();
        assert_eq!(head.control_seq, revisions / 2);
    }
}

fn read_domain_control(
    root: &Path,
    connection: &Connection,
    session: &SessionId,
    state: &SessionLogState,
    seq: u64,
) -> Result<AgentControlRecord> {
    let record = session_log::read_control(
        root,
        connection,
        session,
        state,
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
    connection: &Connection,
    session: &SessionId,
    state: &SessionLogState,
    positions: &BTreeSet<u64>,
    mut visit: impl FnMut(&AgentControlRecord) -> Result<()>,
) -> Result<()> {
    if positions.is_empty() {
        return Ok(());
    }
    let seqs: Vec<u64> = positions.iter().copied().collect();
    let mut cache = PagedIndexCache::default();
    let controls = session_log::read_controls_admitted(
        root,
        connection,
        session,
        state,
        &mut cache,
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
    let Some(entry) = find_domain_request(connection, session, &state.index, request.as_str())?
    else {
        return Ok(None);
    };
    let record = read_domain_control(root, connection, session, &state, entry.control_seq)?;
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
        domain_seq: max_domain_seq_at(connection, session, &state.index, None)?,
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
    let domain_control_seq = max_domain_seq_at(connection, session, &state.index, horizon)?;
    let mut states = Vec::new();
    let generation = if domain.is_none() {
        read_generation_position_at(connection, session, &state.index, selected_control_seq)?
    } else {
        None
    };
    let heads = match domain {
        Some(id) => {
            read_domain_version_at(connection, session, &state.index, id, selected_control_seq)?
                .into_iter()
                .collect()
        }
        None if selected_control_seq == durable_control_seq => read_heads(connection, session)?,
        None => historical_heads(connection, session, &state.index, selected_control_seq)?,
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
    visit_controls(root, connection, session, &state, &positions, |record| {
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
    let (records, bytes) = turn_domain_usage(connection, session, &state.index, turn.as_str())?;
    Ok(rsi_agent_store_protocol::StoreTurnDomainUsage {
        durable_fact_seq: state.durable_seq,
        durable_control_seq: state.control_seq,
        records,
        bytes,
    })
}

fn source_turn(commit: &DomainStateCommit) -> Option<String> {
    commit.source().turn_id().map(|id| id.as_str().to_owned())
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
        && find_domain_request(connection, session, index, request.as_str())?.is_some()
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
                "DELETE FROM store_records WHERE record_key = ?1",
                [dh_key(session.as_str(), removed.id())],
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
        let encoded = DomainHeadRecord(
            head.control_seq,
            head.update_index,
            head.identity.version(),
            head.revision.get(),
            head.snapshot_bytes,
        )
        .encode()?;
        connection
            .execute(
                "INSERT INTO store_records (record_key, payload)
                 VALUES (?1, ?2)
                 ON CONFLICT(record_key) DO UPDATE SET payload = excluded.payload",
                params![dh_key(session.as_str(), head.identity.id()), encoded],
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
        connection: &Connection,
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
                let mut cache = PagedIndexCache::default();
                let facts = session_log::read_facts_admitted(
                    root, connection, session, state, &mut cache, &seqs,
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
