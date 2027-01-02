//! Cold inherited authority and the independent lifetime of a retired log.
use super::{
    Connection, OptionalExtension, Result, SessionHeader, SessionId, StoreError,
    catalog_records::{
        self, ReferenceSource, ref_source_session_bounds, ref_target_session,
        session_prefix_bounds, st_key,
    },
    params, reference_index, sql_error, validation,
};
use rsi_agent_session_protocol::{ForkTurnSelection, HistoryOrigin};
use rsi_agent_store_protocol::{InheritedAccess, MAXIMUM_DIRECT_INDEPENDENT_FORKS};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct InheritedGrantRecord<'a> {
    phf: &'a str,
    afs: u64,
    rfs: u64,
    rcs: u64,
    et: u64,
    all: bool,
}

impl<'a> From<&'a HistoryOrigin> for InheritedGrantRecord<'a> {
    fn from(o: &'a HistoryOrigin) -> Self {
        Self {
            phf: &o.parent_header_fingerprint,
            afs: o.resolved_after_seq,
            rfs: o.resolved_fact_seq,
            rcs: o.resolved_control_seq,
            et: o.effective_turns,
            all: o.requested_turns == ForkTurnSelection::All,
        }
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Obligation {
    pub op: String,
    pub bytes: u64,
    pub ready: bool,
}
fn invalid() -> StoreError {
    StoreError::Corrupt("independent fork retention binding differs".into())
}
fn key(parent: &str, child: &str) -> String {
    format!("ig:{parent}\x01{child}")
}
fn exists(db: &Connection, key: &str) -> Result<bool> {
    db.prepare_cached("SELECT 1 FROM store_records WHERE record_key=?1")
        .and_then(|mut q| q.exists([key]))
        .map_err(sql_error)
}
fn at_capacity(db: &Connection, id: &str) -> Result<bool> {
    let (lo, hi) = session_prefix_bounds("ig:", id);
    let mut query = db
        .prepare_cached(
            "SELECT 1 FROM store_records WHERE record_key >= ?1 AND record_key < ?2
         LIMIT 1 OFFSET ?3",
        )
        .map_err(sql_error)?;
    rsi_counters::observe!(Budgets);
    query
        .exists(params![
            lo,
            hi,
            i64::try_from(MAXIMUM_DIRECT_INDEPENDENT_FORKS - 1).expect("bounded fork capacity")
        ])
        .map_err(sql_error)
}

pub(super) fn incoming(db: &Connection, id: &str, all: bool) -> Result<bool> {
    let (lo, hi) = session_prefix_bounds("ig:", id);
    db.prepare_cached(if all {"SELECT 1 FROM store_records WHERE record_key>=?1 AND record_key<?2 AND json_extract(payload,'$.all')=1"}
        else {"SELECT 1 FROM store_records WHERE record_key>=?1 AND record_key<?2"})
        .and_then(|mut q|q.exists(params![lo,hi])).map_err(sql_error)
}
fn independent(header: &SessionHeader) -> Option<&HistoryOrigin> {
    if header.fork_origin().is_some() {
        None
    } else {
        header.history_origin()
    }
}
fn check_parent(db: &Connection, o: &HistoryOrigin) -> Result<SessionHeader> {
    let parent = validation::read_session_summary(db, &o.parent_session_id)?;
    if parent.header.fingerprint() != o.parent_header_fingerprint
        || parent.durable_fact_seq < o.resolved_fact_seq
        || parent.durable_control_seq < o.resolved_control_seq
    {
        return Err(invalid());
    }
    Ok(parent.header)
}
pub(super) fn publish(db: &Connection, header: &SessionHeader) -> Result<()> {
    let Some(origin) = independent(header) else {
        return Ok(());
    };
    let parent = origin.parent_session_id.as_str();
    if at_capacity(db, parent)? {
        return Err(StoreError::Capacity);
    }
    reference_index::available(db, &origin.parent_session_id)?;
    check_parent(db, origin)?;
    let raw = serde_json::to_string(&InheritedGrantRecord::from(origin)).map_err(|_| invalid())?;
    if raw.len() > 256
        || !catalog_records::insert_if_absent(db, &key(parent, header.session_id().as_str()), &raw)?
    {
        return Err(invalid());
    }
    Ok(())
}

fn matches(db: &Connection, child: &str, origin: &HistoryOrigin) -> Result<bool> {
    let grant = key(origin.parent_session_id.as_str(), child);
    let mut q=db.prepare_cached("SELECT CASE WHEN octet_length(payload)<=256 THEN payload END FROM store_records WHERE record_key=?1").map_err(sql_error)?;
    let mut rows = q.query([grant]).map_err(sql_error)?;
    let Some(row) = rows.next().map_err(sql_error)? else {
        return Ok(false);
    };
    let raw = super::text::borrowed_text(row, 0, 256).map_err(sql_error)?;
    let value: InheritedGrantRecord<'_> = serde_json::from_str(raw).map_err(|_| invalid())?;
    if value != InheritedGrantRecord::from(origin) {
        return Err(invalid());
    }
    Ok(true)
}

pub(super) fn authorize(db: &Connection, access: &InheritedAccess) -> Result<bool> {
    reference_index::available(db, access.descendant())?;
    let source = access.source();
    let Some(origin) = independent(source) else {
        return Ok(false);
    };
    if matches(db, source.session_id().as_str(), origin)? {
        return Ok(true);
    }
    // A draft has no row. A published child must never fall back to a missing grant.
    if exists(db, &st_key(source.session_id().as_str()))?
        || catalog_records::read_session_meta(db, source.session_id().as_str())?.is_some()
    {
        return Err(invalid());
    }
    Ok(false)
}

pub(super) fn validate_header(db: &Connection, header: &SessionHeader) -> Result<bool> {
    let Some(origin) = independent(header) else {
        return Ok(false);
    };
    let child = header.session_id().as_str();
    let needed = !exists(db, &st_key(child))? || incoming(db, child, true)?;
    if matches(db, child, origin)? != needed {
        return Err(invalid());
    }
    if needed {
        check_parent(db, origin)?;
    }
    Ok(needed)
}

// Both audits visit binary record keys in order. Each parent occupies one run.
#[derive(Default)]
pub(super) struct GrantGroup {
    parent: String,
    children: usize,
}
impl GrantGroup {
    fn next<'a>(&mut self, key: &'a str) -> Result<(&'a str, &'a str)> {
        let (parent, child) = catalog_records::split_session_suffix(key, "ig:")?;
        if self.parent != parent {
            parent.clone_into(&mut self.parent);
            self.children = 0;
        }
        self.children += 1;
        if self.children > MAXIMUM_DIRECT_INDEPENDENT_FORKS {
            return Err(invalid());
        }
        Ok((parent, child))
    }
}

// The live audit already checked each required grant against its Header. Only
// keys are needed to detect surplus rows and overfull groups in this snapshot.
pub(super) fn check_coverage(db: &Connection, expected: u64) -> Result<()> {
    let mut query = db
        .prepare(
            "SELECT CASE WHEN octet_length(record_key) <= 520 THEN record_key END
         FROM store_records WHERE record_key >= 'ig:' AND record_key < 'ig;' ORDER BY record_key",
        )
        .map_err(sql_error)?;
    let mut rows = query.query([]).map_err(sql_error)?;
    let mut group = GrantGroup::default();
    let mut total = 0;
    while let Some(row) = rows.next().map_err(sql_error)? {
        let key = super::text::borrowed_text(row, 0, 520).map_err(sql_error)?;
        group.next(key)?;
        total += 1;
    }
    if total != expected {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn validate_record(
    db: &Connection,
    k: &str,
    raw: &str,
    grants: &mut GrantGroup,
) -> Result<()> {
    if k.starts_with("ig:") {
        let (parent, child) = grants.next(k)?;
        let child = SessionId::new(child).map_err(|_| invalid())?;
        let (header, _) = validation::read_session_header_row(db, &child)?;
        let origin = independent(&header).ok_or_else(invalid)?;
        if raw.len() > 256
            || origin.parent_session_id.as_str() != parent
            || serde_json::from_str::<InheritedGrantRecord<'_>>(raw).map_err(|_| invalid())?
                != InheritedGrantRecord::from(origin)
        {
            return Err(invalid());
        }
    } else if k.starts_with("ro:") {
        let id = &k[3..];
        if raw.len() > 512 || !exists(db, &st_key(id))? {
            return Err(invalid());
        }
        let ro: Obligation = serde_json::from_str(raw).map_err(|_| invalid())?;
        if ro.ready == incoming(db, id, false)? {
            return Err(invalid());
        }
    } else {
        let (id, generation) = catalog_records::split_session_suffix(k, "rf:")?;
        catalog_records::parse_position(generation)?;
        if !exists(db, &format!("ro:{id}"))? || !raw.is_empty() {
            return Err(invalid());
        }
    }
    Ok(())
}

pub(super) fn exempt(db: &Connection, source: &str, raw: &str, target: &str) -> Result<bool> {
    Ok(
        (raw == ReferenceSource::Header.key(source) && exists(db, &key(target, source))?)
            || exists(db, &format!("ro:{source}"))?,
    )
}

/// The same predicate governs live pruning, canonical audit and index rebuilding.
pub(super) fn keep_edge(
    db: &Connection,
    source: &SessionId,
    target: &SessionId,
    header: bool,
) -> Result<bool> {
    let id = source.as_str();
    if header && exists(db, &key(target.as_str(), id))? {
        return Ok(true);
    }
    if !exists(db, &st_key(id))? {
        return Ok(true);
    }
    if header {
        let (value, _) = validation::read_session_header_row(db, source)?;
        if independent(&value).is_some_and(|o| o.parent_session_id == *target) {
            return Ok(false);
        }
    }
    Ok(!exists(db, &st_key(target.as_str()))?)
}

pub(super) fn retire(db: &Connection, session: &SessionId) -> Result<()> {
    let mut child = session.clone();
    loop {
        let id = child.as_str();
        if !exists(db, &st_key(id))? {
            break;
        }
        if !incoming(db, id, false)? {
            db.execute("UPDATE store_records SET payload=json_set(payload,'$.ready',json('true')) WHERE record_key=?1",[format!("ro:{id}")]).map_err(sql_error)?;
        } else if incoming(db, id, true)? {
            break;
        }
        let (header, _) = validation::read_session_header_row(db, &child)?;
        let Some(origin) = independent(&header) else {
            break;
        };
        let parent = origin.parent_session_id.as_str();
        if db
            .execute(
                "DELETE FROM store_records WHERE record_key=?1",
                [key(parent, id)],
            )
            .map_err(sql_error)?
            == 0
        {
            break;
        }
        db.execute(
            "DELETE FROM reference_edges WHERE source_key=?1 AND target_key=?2",
            params![ReferenceSource::Header.key(id), ref_target_session(parent)],
        )
        .map_err(sql_error)?;
        child = origin.parent_session_id.clone();
    }
    let id = session.as_str();
    let (lo, hi) = ref_source_session_bounds(id);
    // Omit retired-to-retired Session edges except live inherited Header grants.
    // Keep CAS edges until the source is physically reclaimed.
    db.execute(
        "DELETE FROM reference_edges
         WHERE ((source_key>=?1 AND source_key<?2 AND substr(target_key,1,2)='0:'
                 AND EXISTS(SELECT 1 FROM store_records
                            WHERE record_key='st:'||substr(target_key,3)))
             OR (target_key=?3 AND EXISTS(
                    SELECT 1 FROM store_records
                    WHERE record_key='st:'||substr(source_key,1,instr(source_key,char(1))-1))))
           AND NOT (substr(source_key,-17,1)='h' AND EXISTS(
                    SELECT 1 FROM store_records
                    WHERE record_key='ig:'||substr(target_key,3)||char(1)||
                                     substr(source_key,1,instr(source_key,char(1))-1)))",
        params![lo, hi, ref_target_session(id)],
    )
    .map_err(sql_error)?;
    Ok(())
}
pub(super) fn obligation(db: &Connection, id: &str) -> Result<Option<Obligation>> {
    db.query_row("SELECT CASE WHEN octet_length(payload)<=512 THEN payload END FROM store_records WHERE record_key=?1",[format!("ro:{id}")],|r|r.get::<_,String>(0))
        .optional().map_err(sql_error)?.map(|raw|serde_json::from_str(&raw).map_err(|_|invalid())).transpose()
}
