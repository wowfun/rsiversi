use super::catalog_records::{
    MAXIMUM_PURGE_RECORD_PAYLOAD_BYTES, MAXIMUM_RECORD_PAYLOAD_BYTES, PO_END, PO_PREFIX,
    PurgeOperationRecord, ReferenceSource, ST_END, ST_PREFIX, SessionTombstoneRecord,
    parse_ref_target, ref_target_cas, ref_target_session, strip_record_prefix,
};
use super::{
    AgentControlRecord, Connection, MAXIMUM_SESSION_HEADER_BYTES, MAXIMUM_STORE_CONTROL_PAGE_BYTES,
    Path, Result, SessionFact, SessionHeader, SessionId, StoreError, bounded_text, cas_ownership,
    decode_u64, params, sql_error, sqlite_u64, validation,
};
use super::{lineage, session_log};
use rsi_agent_session_protocol::{DurableReference, ReferenceCollector};
use rsi_agent_store_protocol::{control_references, fact_references, header_references};

pub(super) fn available(connection: &Connection, id: &SessionId) -> Result<()> {
    let retired = connection
        .prepare_cached("SELECT 1 FROM store_records WHERE record_key = 'st:' || ?1")
        .and_then(|mut statement| statement.exists([id.as_str()]))
        .map_err(sql_error)?;
    if retired {
        Err(StoreError::NotFound(id.to_string()))
    } else {
        Ok(())
    }
}

fn outgoing<'a>(
    owner: &'a SessionId,
    position: ReferenceSource,
    references: &'a ReferenceCollector,
) -> Option<(String, impl Iterator<Item = &'a DurableReference>)> {
    let mut edges = references.iter().filter(
        move |reference| !matches!(reference, DurableReference::Session(target) if target == owner),
    ).peekable();
    edges.peek()?;
    Some((position.key(owner.as_str()), edges))
}

fn write(
    connection: &Connection,
    id: &SessionId,
    position: ReferenceSource,
    refs: &ReferenceCollector,
    rebuild: bool,
) -> Result<()> {
    let Some((source, edges)) = outgoing(id, position, refs) else {
        return Ok(());
    };
    let mut insert = connection
        .prepare_cached(
            "INSERT INTO reference_edges(source_key,target_key,target_bytes)
                         VALUES(?1,?2,?3)",
        )
        .map_err(sql_error)?;
    for edge in edges {
        let (target_key, bytes) = match edge {
            DurableReference::Session(target) => {
                if rebuild {
                    if !lineage::keep_edge(
                        connection,
                        id,
                        target,
                        matches!(position, ReferenceSource::Header),
                    )? {
                        continue;
                    }
                } else {
                    available(connection, target)?;
                }
                (ref_target_session(target.as_str()), 0)
            }
            DurableReference::Cas { sha256, byte_len } => {
                cas_ownership::require_publication(connection, sha256, *byte_len)?;
                (ref_target_cas(sha256), *byte_len)
            }
        };
        insert
            .execute(params![
                &source,
                &target_key,
                sqlite_u64("reference bytes", bytes)?
            ])
            .map_err(sql_error)?;
    }
    Ok(())
}

/// Writes the edges of canonical records in their owning transaction.
pub(super) struct Writer<'a> {
    connection: &'a Connection,
    id: &'a SessionId,
}

impl super::StoreInner {
    /// The serial writer cannot begin a retirement between this decision and commit.
    pub(super) fn reference_writer<'a>(
        &self,
        connection: &'a super::Transaction<'_>,
        id: &'a SessionId,
    ) -> Result<Writer<'a>> {
        if self
            .retirement_started
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Writer::new(connection, id);
        }
        Ok(Writer { connection, id })
    }
}

impl<'a> Writer<'a> {
    pub(super) fn new(connection: &'a Connection, id: &'a SessionId) -> Result<Self> {
        available(connection, id)?;
        Ok(Self { connection, id })
    }
    pub(super) fn header(&self, header: &SessionHeader) -> Result<String> {
        let encoded = super::encode_json("header", header)?;
        lineage::publish(self.connection, header)?;
        write(
            self.connection,
            self.id,
            ReferenceSource::Header,
            &header_references(header)?,
            false,
        )?;
        Ok(encoded)
    }
    pub(super) fn fact(&self, fact: &SessionFact) -> Result<()> {
        write(
            self.connection,
            self.id,
            ReferenceSource::Fact(fact.seq()),
            &fact_references(fact)?,
            false,
        )
    }
    pub(super) fn control(&self, control: &AgentControlRecord) -> Result<()> {
        write(
            self.connection,
            self.id,
            ReferenceSource::Control(control.seq()),
            control_references(control)?.as_ref(),
            false,
        )
    }
}

fn verify(
    connection: &Connection,
    id: &SessionId,
    position: ReferenceSource,
    refs: &ReferenceCollector,
) -> Result<u64> {
    let Some((source, expected)) = outgoing(id, position, refs) else {
        return Ok(0);
    };
    let mut statement = connection
        .prepare_cached(
            "SELECT target_key,target_bytes FROM reference_edges
             WHERE source_key=?1 ORDER BY target_key",
        )
        .map_err(sql_error)?;
    let mut rows = statement.query([&source]).map_err(sql_error)?;
    let mut count = 0;
    for reference in expected {
        let (kind, target, bytes) = match reference {
            DurableReference::Session(target) => {
                if !lineage::keep_edge(
                    connection,
                    id,
                    target,
                    matches!(position, ReferenceSource::Header),
                )? {
                    continue;
                }
                ("session", target.as_str(), 0)
            }
            DurableReference::Cas { sha256, byte_len } => ("cas", sha256.as_str(), *byte_len),
        };
        let row = rows
            .next()
            .map_err(sql_error)?
            .ok_or_else(|| StoreError::Corrupt("missing canonical reference edge".into()))?;
        let raw_target = super::text::borrowed_text(row, 0, 260).map_err(sql_error)?;
        let (actual_kind, actual_target) = parse_ref_target(raw_target)?;
        if actual_kind != kind
            || actual_target != target
            || decode_u64("reference bytes", row.get(1).map_err(sql_error)?)? != bytes
        {
            return Err(StoreError::Corrupt(
                "canonical reference edge differs from its source".into(),
            ));
        }
        count += 1;
    }
    Ok(count)
}

struct Observer<'a> {
    connection: &'a Connection,
    edges: u64,
    grants: u64,
}

impl validation::CanonicalObserver for Observer<'_> {
    fn header(&mut self, header: &SessionHeader) -> Result<()> {
        self.grants += u64::from(lineage::validate_header(self.connection, header)?);
        self.edges += verify(
            self.connection,
            header.session_id(),
            ReferenceSource::Header,
            &header_references(header)?,
        )?;
        Ok(())
    }
    fn fact(&mut self, id: &SessionId, fact: &SessionFact) -> Result<()> {
        self.edges += verify(
            self.connection,
            id,
            ReferenceSource::Fact(fact.seq()),
            &fact_references(fact)?,
        )?;
        Ok(())
    }
    fn control(&mut self, id: &SessionId, control: &AgentControlRecord) -> Result<()> {
        self.edges += verify(
            self.connection,
            id,
            ReferenceSource::Control(control.seq()),
            control_references(control)?.as_ref(),
        )?;
        Ok(())
    }
}

pub(super) fn validate_all(root: &Path, connection: &Connection) -> Result<()> {
    let mut statement = connection
        .prepare(
            "SELECT session_id FROM sessions
             WHERE NOT EXISTS(SELECT 1 FROM store_records WHERE record_key = 'st:' || sessions.session_id)
             ORDER BY session_id",
        )
        .map_err(sql_error)?;
    let mut rows = statement.query([]).map_err(sql_error)?;
    let mut observer = Observer {
        connection,
        edges: 0,
        grants: 0,
    };
    while let Some(row) = rows.next().map_err(sql_error)? {
        let id = SessionId::new(bounded_text(row, 0, 256).map_err(sql_error)?)
            .map_err(|e| StoreError::Corrupt(e.to_string()))?;
        validation::audit_session(root, connection, &id, &mut observer)?;
    }
    observer.finish(root)?;
    lineage::check_coverage(connection, observer.grants)
}

impl Observer<'_> {
    fn finish(&mut self, root: &Path) -> Result<()> {
        let connection = self.connection;
        validate_retiring(root, connection, self)?;
        let expected = self.edges;
        let indexed = connection
            .query_row("SELECT COUNT(*) FROM reference_edges", [], |row| {
                row.get::<_, i64>(0)
            })
            .map_err(sql_error)?;
        if decode_u64("reference edge count", indexed)? != expected {
            return Err(StoreError::Corrupt(
                "reference edges without a canonical source".into(),
            ));
        }
        Ok(())
    }
}

pub(super) fn verify_database(root: &Path, connection: &Connection) -> Result<()> {
    let mut observer = Observer {
        connection,
        edges: 0,
        grants: 0,
    };
    validation::validate_database_observed(root, connection, &mut observer)?;
    observer.finish(root)
}

fn visit_remaining(
    mut after: u64,
    through: u64,
    mut visit: impl FnMut(std::ops::RangeInclusive<u64>) -> Result<()>,
) -> Result<()> {
    while after < through {
        let end = after.saturating_add(256).min(through);
        visit(after + 1..=end)?;
        after = end;
    }
    Ok(())
}

#[test]
fn remaining_batches_start_after_the_cursor_and_stop_at_the_first_error() {
    for len in [0, 1, 256, 257, 513] {
        let after = u64::MAX - len;
        let mut last = after;
        visit_remaining(after, u64::MAX, |seqs| {
            assert_eq!(*seqs.end() - last, (u64::MAX - last).min(256));
            for seq in seqs {
                assert_eq!(seq, last + 1);
                last = seq;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(last, u64::MAX);
    }
    let mut visited = 0;
    let result = visit_remaining(0, i64::MAX as u64, |seqs| {
        visited += seqs.count();
        Err(StoreError::Corrupt("incomplete frame".into()))
    });
    assert!(matches!(result, Err(StoreError::Corrupt(_))));
    assert_eq!(visited, 256);
}

fn validate_retiring(
    root: &Path,
    connection: &Connection,
    observer: &mut impl validation::CanonicalObserver,
) -> Result<()> {
    validate_retirement_bindings(connection)?;
    let mut statement = connection
        .prepare(
            "SELECT s.session_id,
                    CASE WHEN octet_length(t.payload) <= ?3 THEN t.payload END,
                    CASE WHEN octet_length(s.header_json) <= ?4 THEN s.header_json END
             FROM store_records t
             JOIN sessions s ON s.session_id = substr(t.record_key, 4)
             WHERE t.record_key >= ?1 AND t.record_key < ?2
               AND json_extract(t.payload, '$.st') IN ('retiring','retired_retained')
             ORDER BY t.record_key",
        )
        .map_err(sql_error)?;
    let mut rows = statement
        .query(params![
            ST_PREFIX,
            ST_END,
            i64::try_from(MAXIMUM_RECORD_PAYLOAD_BYTES).expect("bounded tombstone"),
            i64::try_from(MAXIMUM_SESSION_HEADER_BYTES).expect("bounded session Header")
        ])
        .map_err(sql_error)?;
    while let Some(row) = rows.next().map_err(sql_error)? {
        let id = SessionId::new(bounded_text(row, 0, 256).map_err(sql_error)?)
            .map_err(|e| StoreError::Corrupt(e.to_string()))?;
        let tombstone = SessionTombstoneRecord::decode(
            super::text::optional_borrowed_text(row, 1, MAXIMUM_RECORD_PAYLOAD_BYTES)
                .map_err(sql_error)?,
        )?;
        let purged_fact = tombstone.pf;
        let purged_control = tombstone.pc;
        let state = session_log::load_any_session_log_state(connection, &id)?;
        let mut reader = session_log::ControlReader::new(root, connection, &id);
        let header = super::text::optional_borrowed_text(row, 2, MAXIMUM_SESSION_HEADER_BYTES)
            .map_err(sql_error)?
            .ok_or_else(|| StoreError::Corrupt("session Header exceeds byte bound".into()))?;
        let decoded: SessionHeader =
            serde_json::from_str(header).map_err(|error| StoreError::Corrupt(error.to_string()))?;
        observer.header(&decoded)?;
        visit_remaining(purged_fact, state.durable_seq, |seqs| {
            for fact in session_log::read_facts_admitted(
                &mut session_log::FactReader::new(root, connection),
                &id,
                state.view(),
                &mut reader.pages,
                seqs,
            )? {
                if fact.seq() == 1
                    && state.index.origin_first_fact != session_log::FirstFactKind::of(&fact)
                {
                    return Err(StoreError::Corrupt("retained first Fact mismatch".into()));
                }
                observer.fact(&id, &fact)?;
            }
            Ok(())
        })?;
        for previous in purged_control..state.control_seq {
            let control =
                reader.read(state.view(), previous + 1, MAXIMUM_STORE_CONTROL_PAGE_BYTES)?;
            observer.control(&id, &control)?;
        }
    }
    Ok(())
}

pub(super) fn verify_stored_header(
    connection: &Connection,
    id: &SessionId,
    encoded: &str,
) -> Result<u64> {
    rsi_counters::observe!(Serialization);
    let value: SessionHeader =
        serde_json::from_str(encoded).map_err(|e| StoreError::Corrupt(e.to_string()))?;
    verify(
        connection,
        id,
        ReferenceSource::Header,
        &header_references(&value)?,
    )
}

pub(super) fn verify_fact(
    connection: &Connection,
    id: &SessionId,
    fact: &SessionFact,
) -> Result<u64> {
    verify(
        connection,
        id,
        ReferenceSource::Fact(fact.seq()),
        &fact_references(fact)?,
    )
}

pub(super) fn verify_control(
    connection: &Connection,
    id: &SessionId,
    control: &AgentControlRecord,
) -> Result<u64> {
    verify(
        connection,
        id,
        ReferenceSource::Control(control.seq()),
        control_references(control)?.as_ref(),
    )
}

struct Rebuilder<'a> {
    connection: &'a Connection,
    records: u64,
}

impl validation::CanonicalObserver for Rebuilder<'_> {
    fn header(&mut self, header: &SessionHeader) -> Result<()> {
        lineage::validate_header(self.connection, header)?;
        write(
            self.connection,
            header.session_id(),
            ReferenceSource::Header,
            &header_references(header)?,
            true,
        )?;
        self.records += 1;
        Ok(())
    }
    fn fact(&mut self, id: &SessionId, fact: &SessionFact) -> Result<()> {
        write(
            self.connection,
            id,
            ReferenceSource::Fact(fact.seq()),
            &fact_references(fact)?,
            true,
        )?;
        self.records += 1;
        Ok(())
    }
    fn control(&mut self, id: &SessionId, control: &AgentControlRecord) -> Result<()> {
        write(
            self.connection,
            id,
            ReferenceSource::Control(control.seq()),
            control_references(control)?.as_ref(),
            true,
        )?;
        self.records += 1;
        Ok(())
    }
}

pub(super) fn rebuild(root: &Path, connection: &Connection) -> Result<u64> {
    connection
        .execute("DELETE FROM reference_edges", [])
        .map_err(sql_error)?;
    let mut rebuilder = Rebuilder {
        connection,
        records: 0,
    };
    let mut cursor = None;
    loop {
        let ids = validation::session_id_page(connection, cursor.as_ref())?;
        if ids.is_empty() {
            break;
        }
        for id in &ids {
            validation::audit_session(root, connection, id, &mut rebuilder)?;
        }
        cursor = ids.last().cloned();
    }
    validate_retiring(root, connection, &mut rebuilder)?;
    Ok(rebuilder.records)
}

fn validate_retirement_bindings(connection: &Connection) -> Result<()> {
    let mut operations = connection
        .prepare(
            "SELECT record_key, CASE WHEN octet_length(payload) <= ?3 THEN payload END
         FROM store_records WHERE record_key >= ?1 AND record_key < ?2 ORDER BY record_key",
        )
        .map_err(sql_error)?;
    let mut rows = operations
        .query(params![
            PO_PREFIX,
            PO_END,
            i64::try_from(MAXIMUM_PURGE_RECORD_PAYLOAD_BYTES).expect("bounded purge op")
        ])
        .map_err(sql_error)?;
    while let Some(row) = rows.next().map_err(sql_error)? {
        let key = super::text::borrowed_text(row, 0, 260).map_err(sql_error)?;
        let record = PurgeOperationRecord::decode(
            super::text::optional_borrowed_text(row, 1, MAXIMUM_PURGE_RECORD_PAYLOAD_BYTES)
                .map_err(sql_error)?,
        )?;
        let operation = strip_record_prefix(key, PO_PREFIX)?;
        let files = record.recovered_files(connection, operation)?;
        validate_retirement_binding(connection, operation, &record, &files)?;
    }
    Ok(())
}

/// Returns the surviving Sessions and their exact cursors in immutable target order.
pub(super) fn validate_retirement_binding(
    connection: &Connection,
    operation: &str,
    record: &PurgeOperationRecord,
    files: &[(SessionId, u64)],
) -> Result<Vec<(SessionId, SessionTombstoneRecord)>> {
    static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!(
            "SELECT t.record_key,
                    CASE WHEN octet_length(t.payload) <= {MAXIMUM_RECORD_PAYLOAD_BYTES}
                         THEN t.payload END,
                    s.session_id IS NOT NULL,
                    (SELECT CASE WHEN octet_length(payload)<=512 THEN payload ELSE '' END FROM store_records WHERE record_key='ro:'||substr(t.record_key,4)),
                    EXISTS(SELECT 1 FROM store_records WHERE record_key>='ig:'||substr(t.record_key,4)||char(1) AND record_key<'ig:'||substr(t.record_key,4)||char(2)),
                    EXISTS(SELECT 1 FROM store_records WHERE record_key>='rf:'||substr(t.record_key,4)||char(1) AND record_key<'rf:'||substr(t.record_key,4)||char(2)), {}
             FROM store_records t
             LEFT JOIN sessions s INDEXED BY sqlite_autoindex_sessions_1
                    ON s.session_id = substr(t.record_key, 4)
             WHERE substr(t.record_key, 1, 3) = 'st:'
               AND json_extract(t.payload, '$.op') = ?1
             ORDER BY t.record_key",
            validation::header_projection()
        )
    });
    let (request, locations) = record.binding(operation)?;
    let complete = record.c != 0;

    let invalid = || StoreError::Corrupt("retirement receipt state differs".into());
    for (id, _) in files {
        if request
            .targets
            .binary_search_by(|target| target.session_id.cmp(id))
            .is_err()
        {
            return Err(StoreError::Corrupt(
                "pending file is outside the retirement selection".into(),
            ));
        }
    }
    let mut statement = connection.prepare_cached(&SQL).map_err(sql_error)?;
    let mut rows = statement.query([operation]).map_err(sql_error)?;
    let mismatch = || StoreError::Corrupt("retirement selection differs".into());
    let mut remaining = Vec::new();
    for (target, location) in request.targets.into_iter().zip(locations) {
        let row = rows.next().map_err(sql_error)?.ok_or_else(mismatch)?;
        let key = super::text::borrowed_text(row, 0, 260).map_err(sql_error)?;
        if strip_record_prefix(key, ST_PREFIX)? != target.session_id.as_str() {
            return Err(mismatch());
        }
        let tombstone = SessionTombstoneRecord::decode(
            super::text::optional_borrowed_text(row, 1, MAXIMUM_RECORD_PAYLOAD_BYTES)
                .map_err(sql_error)?,
        )?;
        let present: bool = row.get(2).map_err(sql_error)?;
        let retained = tombstone.st == "retired_retained";
        let ro = super::text::optional_borrowed_text(row, 3, 512)
            .map_err(sql_error)?
            .map(serde_json::from_str::<lineage::Obligation>)
            .transpose()
            .map_err(|_| invalid())?;
        let has_grants = row.get::<_, bool>(4).map_err(sql_error)?;
        let claimed = row.get::<_, bool>(5).map_err(sql_error)?;
        let bound = if !complete {
            tombstone.st == "retiring" && ro.is_none() && !claimed && (!has_grants || present)
        } else if retained {
            ro.is_some_and(|o| o.op == operation && o.ready != has_grants)
                && present != claimed
                && (present || !has_grants)
        } else {
            tombstone.st == "purged"
                && tombstone.pf == target.fact_seq
                && tombstone.pc == target.control_seq
                && !present
                && !claimed
                && !has_grants
                && ro.is_none()
        };
        if !bound
            || tombstone.pf > target.fact_seq
            || tombstone.pc > target.control_seq
            || (tombstone.pc != 0 && tombstone.pf != target.fact_seq)
        {
            return Err(invalid());
        }
        if present {
            let projection = validation::read_header_projection(row, 6).map_err(sql_error)?;
            let session = validation::HeaderReader::ONE.project(
                target.session_id.as_str().as_bytes(),
                projection,
                validation::HeaderFields::Identity,
            )?;
            if session.header.fingerprint() != target.header_sha256
                || session.durable_fact_seq != target.fact_seq
                || session.durable_control_seq != target.control_seq
                || session.header.coordinates().location() != &location
            {
                return Err(StoreError::Corrupt(
                    "retiring Session differs from selection".into(),
                ));
            }
            if !complete && !has_grants {
                remaining.push((target.session_id, tombstone));
            }
        }
    }
    if rows.next().map_err(sql_error)?.is_some() {
        return Err(mismatch());
    }
    Ok(remaining)
}
