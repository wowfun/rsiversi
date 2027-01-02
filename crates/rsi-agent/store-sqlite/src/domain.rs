//! Canonical domain positions, revision admission and bounded historical reads.

use super::catalog_records::{
    DH_PREFIX, DomainHeadRecord, MAXIMUM_RECORD_PAYLOAD_BYTES, dh_key, session_prefix_bounds,
    split_session_suffix,
};
use super::session_index_pages::{
    DomainCut, PagedIndexCache, current_domain_cut, domain_cut, find_domain_request_seq,
    hot_max_domain_seq, turn_domain_usage, visit_domain_versions,
};
use super::session_log::{
    self, IndexedDomainRequest, IndexedDomainVersion, SessionIndex, SessionLogState,
};
use super::{
    AgentControlRecord, AgentControlRecordBody, Connection, Path, Result, SessionId, StoreError,
    params, sql_error,
};
use rsi_agent_session_protocol::{
    DomainIdentity, DomainMutationSource, DomainRequestId, DomainRevision, DomainStateCommit,
    MAXIMUM_DOMAIN_CONTROL_BYTES, MAXIMUM_SESSION_DOMAINS, auto_review,
};
use rsi_agent_store_protocol::{
    StoreDomainHead, StoreDomainState, StoreDomainStatePage, StoreDomainValues,
    StoreDomainWatermarks, domain_heads_after, select_domain_horizon,
};
use std::{collections::BTreeMap, sync::Arc};

pub(super) type DomainControlCache =
    rsi_counters::Mutex<hashlink::LruCache<(u64, SessionId, u64), Arc<StoreDomainValues>>>;

impl From<&StoreDomainHead> for IndexedDomainVersion {
    fn from(head: &StoreDomainHead) -> Self {
        Self {
            control_seq: head.control_seq,
            update_index: head.update_index,
            codec_version: head.identity.version(),
            revision: head.revision.get(),
            snapshot_bytes: head.snapshot_bytes,
        }
    }
}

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
        let payload =
            super::optional_text(row, 1, MAXIMUM_RECORD_PAYLOAD_BYTES).map_err(sql_error)?;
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
    session_log::with_live_log(root, connection, session, |_, state| {
        let cuts = StoreDomainWatermarks {
            fact_seq: state.durable_seq,
            control_seq: state.control_seq,
            domain_seq: hot_max_domain_seq(state.index),
        };
        let pos = state.index.generation_selections.last().copied();
        let selection = pos
            .map(|seq| {
                let record = session_log::ControlReader::new(root, connection, session).read(
                    state,
                    seq,
                    MAXIMUM_DOMAIN_CONTROL_BYTES,
                )?;
                rsi_agent_store_protocol::StoreGenerationSelection::from_record(&record)
            })
            .transpose()?;
        Ok((cuts, selection))
    })
}

fn membership_update(
    commit: &DomainStateCommit,
    previous_count: usize,
    heads: &[StoreDomainHead],
) -> Option<Vec<String>> {
    (commit.source().is_initial() || !commit.removed().is_empty() || heads.len() != previous_count)
        .then(|| {
            heads
                .iter()
                .map(|head| head.identity.id().to_owned())
                .collect()
        })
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
            let heads = domain_cut(&db, &session, &index, horizon, None)
                .unwrap()
                .into_heads()
                .unwrap();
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
        index.domain_memberships.push((1, vec!["stable".into()]));
        let head = domain_cut(&db, &session, &index, revisions / 2, Some("stable"))
            .unwrap()
            .into_heads()
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(head.control_seq, revisions / 2);
    }
}

pub(super) fn read_request(
    root: &Path,
    connection: &Connection,
    session: &SessionId,
    request: &DomainRequestId,
) -> Result<Option<AgentControlRecord>> {
    session_log::with_live_log(root, connection, session, |_, state| {
        let Some(seq) =
            find_domain_request_seq(connection, session, state.index, request.as_str())?
        else {
            return Ok(None);
        };
        let record = session_log::ControlReader::new(root, connection, session).read(
            state,
            seq,
            MAXIMUM_DOMAIN_CONTROL_BYTES,
        )?;
        if !matches!(record.body(), AgentControlRecordBody::DomainStateCommitted { commit } if commit.request_id() == Some(request))
        {
            return Err(StoreError::Corrupt(
                "domain request index differs from its canonical identity".into(),
            ));
        }
        Ok(Some(record))
    })
}

pub(super) fn read_admission(
    connection: &Connection,
    session: &SessionId,
) -> Result<rsi_agent_store_protocol::StoreDomainAdmissionSnapshot> {
    let state = session_log::load_live_session_index(connection, session)?;
    let cut = current_domain_cut(&state.index, None)?;
    rsi_agent_store_protocol::StoreDomainAdmissionSnapshot::new(
        StoreDomainWatermarks {
            fact_seq: state.durable_seq,
            control_seq: state.control_seq,
            domain_seq: cut.domain_seq,
        },
        cut.into_heads()?,
    )
}

pub(super) fn read_watermarks(
    connection: &Connection,
    session: &SessionId,
) -> Result<StoreDomainWatermarks> {
    let state = session_log::load_live_session_index(connection, session)?;
    Ok(StoreDomainWatermarks {
        fact_seq: state.durable_seq,
        control_seq: state.control_seq,
        domain_seq: hot_max_domain_seq(&state.index),
    })
}

#[cfg(test)]
pub(super) fn read_states(
    root: &Path,
    connection: &Connection,
    session: &SessionId,
    horizon: Option<u64>,
    domain: Option<&str>,
) -> Result<StoreDomainStatePage> {
    read_states_cached(root, connection, session, horizon, domain, None)
}

pub(super) fn read_versions(
    root: &Path,
    connection: &Connection,
    session: &SessionId,
    domain: &str,
    horizon: Option<u64>,
    limit: usize,
) -> Result<Vec<StoreDomainState>> {
    use std::ops::ControlFlow;

    session_log::with_live_log(root, connection, session, |_, state| {
        let horizon = select_domain_horizon(state.control_seq, horizon)?;
        let mut reader = session_log::ControlReader::new(root, connection, session);
        let mut states = Vec::new();
        visit_domain_versions(connection, session, state.index, horizon, domain, |head| {
            let record = reader.read(state, head.control_seq, MAXIMUM_DOMAIN_CONTROL_BYTES)?;
            let update = head.update_from(&record)?;
            states.push(StoreDomainState {
                head,
                snapshot: update.snapshot().clone(),
            });
            Ok(
                if states.len() == limit || update.expected_revision().get() == 0 {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                },
            )
        })?;
        Ok(states)
    })
}

pub(super) fn read_states_cached(
    root: &Path,
    connection: &Connection,
    session: &SessionId,
    horizon: Option<u64>,
    domain: Option<&str>,
    control_cache: Option<(u64, &DomainControlCache)>,
) -> Result<StoreDomainStatePage> {
    session_log::with_live_log(root, connection, session, |_, state| {
        let durable_control_seq = state.control_seq;
        let selected_control_seq = select_domain_horizon(durable_control_seq, horizon)?;
        let DomainCut {
            domain_seq: domain_control_seq,
            mut generation,
            names,
            mut positions,
        } = if selected_control_seq == durable_control_seq {
            current_domain_cut(state.index, domain)?
        } else {
            domain_cut(
                connection,
                session,
                state.index,
                selected_control_seq,
                domain,
            )?
        };
        let mut states = Vec::with_capacity(positions.len());
        positions.sort_unstable_by_key(|(_, version)| version.control_seq);
        let mut positions = positions.into_iter().peekable();
        let mut selection = None;
        let mut reader = session_log::ControlReader::new(root, connection, session);
        while let Some(seq) = generation
            .into_iter()
            .chain(positions.peek().map(|(_, version)| version.control_seq))
            .min()
        {
            let cached = control_cache.and_then(|(epoch, cache)| {
                cache
                    .lock()
                    .ok()
                    .and_then(|mut guard| guard.get(&(epoch, session.clone(), seq)).cloned())
            });
            let record = if let Some(hit) = cached {
                hit
            } else {
                let decoded = reader.read(state, seq, MAXIMUM_DOMAIN_CONTROL_BYTES)?;
                let loaded = Arc::new(StoreDomainValues::from_record(decoded)?);
                if let Some((epoch, cache)) = control_cache
                    && let Ok(mut guard) = cache.lock()
                {
                    guard.insert((epoch, session.clone(), seq), loaded.clone());
                }
                loaded
            };
            if generation == Some(seq) {
                selection = Some(record.generation()?);
                generation = None;
            }
            while let Some((slot, version)) =
                positions.next_if(|(_, candidate)| candidate.control_seq == seq)
            {
                let state = record.state(version.update_index)?;
                if rsi_counters::observe!(
                    Verification,
                    names[slot] != state.head.identity.id()
                        || version != IndexedDomainVersion::from(&state.head)
                ) {
                    return Err(StoreError::Corrupt(
                        "domain position differs from its canonical snapshot".into(),
                    ));
                }
                states.push(state);
            }
        }
        states
            .sort_unstable_by(|left, right| left.head.identity.id().cmp(right.head.identity.id()));
        let page = StoreDomainStatePage {
            has_imported_exchange: state.index.origin_first_fact
                == session_log::FirstFactKind::ImportedExchange,
            durable_fact_seq: state.durable_seq,
            durable_control_seq,
            selected_control_seq,
            domain_control_seq,
            generation: selection,
            states,
        };
        page.validate_positions()?;
        Ok(page)
    })
}

pub(super) fn read_turn_usage(
    connection: &Connection,
    session: &SessionId,
    turn: &rsi_agent_session_protocol::TurnId,
) -> Result<rsi_agent_store_protocol::StoreTurnDomainUsage> {
    session_log::with_live_index(connection, session, |state| {
        let (records, bytes) = turn_domain_usage(connection, session, &state.index, turn.as_str())?;
        Ok(rsi_agent_store_protocol::StoreTurnDomainUsage {
            durable_fact_seq: state.durable_seq,
            durable_control_seq: state.control_seq,
            records,
            bytes,
        })
    })
}

fn source_turn(commit: &DomainStateCommit) -> Option<String> {
    commit.source().turn_id().map(|id| id.as_str().to_owned())
}

fn index_review(badges: &mut Vec<auto_review::Badge>, head: auto_review::Head) -> Result<()> {
    if let Some(segment) = head.outcome {
        if badges
            .last()
            .is_some_and(|last| last.fact_anchor >= segment.badge.fact_anchor)
        {
            return Err(StoreError::Corrupt("review anchor out of order".into()));
        }
        badges.push(segment.badge);
    }
    if badges.len() != usize::from(head.segments) {
        return Err(StoreError::Corrupt("review segment count differs".into()));
    }
    Ok(())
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
        && find_domain_request_seq(connection, session, index, request.as_str())?.is_some()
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
    let previous_count = heads.len();
    let next = domain_heads_after(heads, record.seq(), commit)?;
    if matches!(commit.source(), DomainMutationSource::AutoReview { .. }) {
        let head = auto_review::Head::from_snapshot(commit.updates()[0].snapshot())
            .map_err(|e| StoreError::Corrupt(e.to_string()))?;
        index_review(&mut index.reviews, head)?;
    }
    if let Some(names) = membership_update(commit, previous_count, &next) {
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
            .push(IndexedDomainVersion::from(head));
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
    reviews: Vec<auto_review::Badge>,
    review_history: auto_review::Replay,
}

impl Projection {
    pub(super) fn apply(
        &mut self,
        root: &Path,
        connection: &Connection,
        session: &SessionId,
        state: &SessionLogState,
        record: &AgentControlRecord,
        watermark: u64,
    ) -> Result<()> {
        let AgentControlRecordBody::DomainStateCommitted { commit } = record.body() else {
            return Ok(());
        };
        if let Some(turn_id) = commit.source().turn_id() {
            let (_, turn) = state
                .index
                .find_turn(turn_id.as_str())
                .filter(|(_, turn)| {
                    turn.terminal_control_seq
                        .is_none_or(|terminal| terminal > record.seq())
                })
                .ok_or_else(|| {
                    StoreError::Corrupt(
                        "domain control references an absent or already terminal Turn".into(),
                    )
                })?;
            if matches!(commit.source(), DomainMutationSource::AutoReview { .. }) {
                let head = self
                    .review_history
                    .read(turn_id, commit.updates()[0].snapshot())
                    .map_err(|e| StoreError::Corrupt(e.to_string()))?;
                if head.fact_anchor <= turn.accepted_seq || head.fact_anchor > watermark {
                    return Err(StoreError::Corrupt(
                        "review outside the Turn's durable Facts".into(),
                    ));
                }
                index_review(&mut self.reviews, head)?;
            }
            if let Some(span) = commit.fact_span() {
                let mut builder = rsi_agent_session_protocol::DomainFactSpanBuilder::default();
                let facts = session_log::read_facts_admitted(
                    &mut session_log::FactReader::new(root, connection),
                    session,
                    state.view(),
                    &mut PagedIndexCache::default(),
                    span.first_seq()..=span.last_seq(),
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
        let previous_count = self.heads.len();
        let next = domain_heads_after(std::mem::take(&mut self.heads), record.seq(), commit)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        if let Some(names) = membership_update(commit, previous_count, &next) {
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
                .push(IndexedDomainVersion::from(head));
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
            || index.reviews != self.reviews
            || read_heads(connection, session)? != self.heads
        {
            return Err(StoreError::Corrupt(
                "domain index differs from canonical controls".into(),
            ));
        }
        Ok(())
    }
}
