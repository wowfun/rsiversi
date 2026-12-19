use super::catalog_records::{
    MAXIMUM_RECORD_PAYLOAD_BYTES, PO_END, PO_PREFIX, ST_END, ST_PREFIX, SessionTombstoneRecord,
    parse_ref_target, po_key, ref_source_key, ref_target_cas, ref_target_session, st_key,
    strip_record_prefix,
};
use super::session_log;
use super::{
    AgentControlRecord, Connection, MAXIMUM_STORE_CONTROL_PAGE_BYTES, OptionalExtension, Path,
    Result, SessionFact, SessionHeader, SessionId, StoreError, bounded_text, cas_ownership,
    decode_u64, maintenance, optional_text, params, read_session_header_row, sql_error, sqlite_u64,
    validation,
};
use rsi_agent_session_protocol::{DurableReference, ReferenceCollector};
use rsi_agent_store_protocol::{control_references, fact_references, header_references};

pub(super) fn available(connection: &Connection, id: &SessionId) -> Result<()> {
    let key = st_key(id.as_str());
    let retired = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM store_records WHERE record_key=?1)",
            [&key],
            |row| row.get::<_, bool>(0),
        )
        .map_err(sql_error)?;
    if retired {
        Err(StoreError::NotFound(id.to_string()))
    } else {
        Ok(())
    }
}

fn outgoing<'a>(
    owner: &'a SessionId,
    references: &'a ReferenceCollector,
) -> impl Iterator<Item = &'a DurableReference> {
    references.iter().filter(
        move |reference| !matches!(reference, DurableReference::Session(target) if target == owner),
    )
}

fn write(
    connection: &Connection,
    id: &SessionId,
    stream: &str,
    seq: u64,
    refs: Result<ReferenceCollector>,
) -> Result<()> {
    let refs = refs?;
    let source = ref_source_key(id.as_str(), stream, seq)?;
    for edge in outgoing(id, &refs) {
        let (target_key, bytes) = match edge {
            DurableReference::Session(target) => {
                available(connection, target)?;
                (ref_target_session(target.as_str()), 0)
            }
            DurableReference::Cas { sha256, byte_len } => {
                cas_ownership::available(connection, sha256)?;
                let stored = connection
                    .query_row(
                        "SELECT byte_len FROM cas_objects WHERE sha256=?1",
                        [sha256],
                        |row| row.get::<_, i64>(0),
                    )
                    .optional()
                    .map_err(sql_error)?
                    .ok_or_else(|| StoreError::NotFound(sha256.clone()))?;
                if decode_u64("CAS reference bytes", stored)? != *byte_len {
                    return Err(StoreError::Corrupt("canonical CAS length differs".into()));
                }
                (ref_target_cas(sha256), *byte_len)
            }
        };
        connection
            .execute(
                "INSERT INTO reference_edges(source_key,target_key,target_bytes)
                 VALUES(?1,?2,?3)",
                params![&source, &target_key, sqlite_u64("reference bytes", bytes)?],
            )
            .map_err(sql_error)?;
    }
    Ok(())
}

/// Writes the edges of canonical records in their owning transaction.
pub(super) struct Writer<'a> {
    connection: &'a Connection,
    id: &'a SessionId,
}

impl<'a> Writer<'a> {
    pub(super) fn new(connection: &'a Connection, id: &'a SessionId) -> Result<Self> {
        available(connection, id)?;
        Ok(Self { connection, id })
    }
    pub(super) fn header(&self, header: &SessionHeader) -> Result<String> {
        let encoded = super::encode_json("header", header)?;
        write(
            self.connection,
            self.id,
            "header",
            0,
            header_references(header),
        )?;
        Ok(encoded)
    }
    pub(super) fn fact(&self, fact: &SessionFact) -> Result<()> {
        write(
            self.connection,
            self.id,
            "fact",
            fact.seq(),
            fact_references(fact),
        )
    }
    pub(super) fn control(&self, control: &AgentControlRecord) -> Result<()> {
        write(
            self.connection,
            self.id,
            "control",
            control.seq(),
            control_references(control),
        )
    }
}

fn verify(
    connection: &Connection,
    id: &SessionId,
    stream: &str,
    seq: u64,
    refs: &ReferenceCollector,
) -> Result<u64> {
    rsi_counters::observe!(Verification);
    let mut expected = outgoing(id, refs).peekable();
    if expected.peek().is_none() {
        return Ok(0);
    }
    let source = ref_source_key(id.as_str(), stream, seq)?;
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
            DurableReference::Session(target) => ("session", target.as_str(), 0),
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
}

impl validation::CanonicalObserver for Observer<'_> {
    fn header(&mut self, header: &SessionHeader) -> Result<()> {
        self.edges += verify(
            self.connection,
            header.session_id(),
            "header",
            0,
            &header_references(header)?,
        )?;
        Ok(())
    }
    fn fact(&mut self, id: &SessionId, fact: &SessionFact) -> Result<()> {
        self.edges += verify(
            self.connection,
            id,
            "fact",
            fact.seq(),
            &fact_references(fact)?,
        )?;
        Ok(())
    }
    fn control(&mut self, id: &SessionId, control: &AgentControlRecord) -> Result<()> {
        self.edges += verify(
            self.connection,
            id,
            "control",
            control.seq(),
            &control_references(control)?,
        )?;
        Ok(())
    }
}

pub(super) fn validate_all(root: &Path, connection: &Connection) -> Result<()> {
    rsi_counters::observe!(Verification);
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
    };
    while let Some(row) = rows.next().map_err(sql_error)? {
        let id = SessionId::new(bounded_text(row, 0, 256).map_err(sql_error)?)
            .map_err(|e| StoreError::Corrupt(e.to_string()))?;
        validation::audit_session(root, connection, &id, &mut observer)?;
    }
    observer.finish(root)
}

impl Observer<'_> {
    fn finish(self, root: &Path) -> Result<()> {
        let connection = self.connection;
        let expected = self.edges + validate_retiring(root, connection)?;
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
    rsi_counters::observe!(Verification);
    let mut observer = Observer {
        connection,
        edges: 0,
    };
    validation::validate_database_observed(root, connection, &mut observer)?;
    observer.finish(root)
}

fn visit_remaining(
    mut after: u64,
    through: u64,
    mut visit: impl FnMut(&[u64]) -> Result<()>,
) -> Result<()> {
    let mut seqs = Vec::new();
    while after < through {
        let end = after.saturating_add(256).min(through);
        seqs.extend(after + 1..=end);
        visit(&seqs)?;
        seqs.clear();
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
            assert_eq!(seqs.len() as u64, (u64::MAX - last).min(256));
            for &seq in seqs {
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
        visited += seqs.len();
        Err(StoreError::Corrupt("incomplete frame".into()))
    });
    assert!(matches!(result, Err(StoreError::Corrupt(_))));
    assert_eq!(visited, 256);
}

fn validate_retiring(root: &Path, connection: &Connection) -> Result<u64> {
    rsi_counters::observe!(Verification);
    validate_retirement_bindings(connection, None)?;
    let mut statement = connection
        .prepare(
            "SELECT s.session_id,
                    CASE WHEN octet_length(t.payload) <= ?3 THEN t.payload END
             FROM store_records t
             JOIN sessions s ON t.record_key = 'st:' || s.session_id
             WHERE t.record_key >= ?1 AND t.record_key < ?2
               AND json_extract(t.payload, '$.st') = 'retiring'
             ORDER BY t.record_key",
        )
        .map_err(sql_error)?;
    let mut rows = statement
        .query(params![
            ST_PREFIX,
            ST_END,
            i64::try_from(MAXIMUM_RECORD_PAYLOAD_BYTES).expect("bounded tombstone")
        ])
        .map_err(sql_error)?;
    let mut edges = 0_u64;
    while let Some(row) = rows.next().map_err(sql_error)? {
        let id = SessionId::new(bounded_text(row, 0, 256).map_err(sql_error)?)
            .map_err(|e| StoreError::Corrupt(e.to_string()))?;
        let tombstone = SessionTombstoneRecord::decode(
            optional_text(row, 1, MAXIMUM_RECORD_PAYLOAD_BYTES)
                .map_err(sql_error)?
                .as_deref(),
        )?;
        let purged_fact = tombstone.pf;
        let purged_control = tombstone.pc;
        let state = session_log::load_any_session_log_state(connection, &id)?;
        let mut reader = session_log::ControlReader::new(root, connection, &id);
        let header = session_log::read_header_json(connection, &id)?;
        edges += verify_stored_header(connection, &id, &header)?;
        visit_remaining(purged_fact, state.durable_seq, |seqs| {
            for fact in session_log::read_facts_admitted(
                root,
                connection,
                &id,
                &state,
                &mut reader.pages,
                seqs,
            )? {
                edges += verify_fact(connection, &id, &fact)?;
            }
            Ok(())
        })?;
        for previous in purged_control..state.control_seq {
            let control = reader.read(&state, previous + 1, MAXIMUM_STORE_CONTROL_PAGE_BYTES)?;
            edges += verify_control(connection, &id, &control)?;
        }
    }
    Ok(edges)
}

pub(super) fn verify_stored_header(
    connection: &Connection,
    id: &SessionId,
    encoded: &str,
) -> Result<u64> {
    rsi_counters::observe!(Verification);
    rsi_counters::observe!(Serialization);
    let value: SessionHeader =
        serde_json::from_str(encoded).map_err(|e| StoreError::Corrupt(e.to_string()))?;
    verify(connection, id, "header", 0, &header_references(&value)?)
}

pub(super) fn verify_fact(
    connection: &Connection,
    id: &SessionId,
    fact: &SessionFact,
) -> Result<u64> {
    rsi_counters::observe!(Verification);
    verify(connection, id, "fact", fact.seq(), &fact_references(fact)?)
}

pub(super) fn verify_control(
    connection: &Connection,
    id: &SessionId,
    control: &AgentControlRecord,
) -> Result<u64> {
    rsi_counters::observe!(Verification);
    verify(
        connection,
        id,
        "control",
        control.seq(),
        &control_references(control)?,
    )
}

struct Rebuilder<'a> {
    connection: &'a Connection,
    records: u64,
}

impl validation::CanonicalObserver for Rebuilder<'_> {
    fn header(&mut self, header: &SessionHeader) -> Result<()> {
        write(
            self.connection,
            header.session_id(),
            "header",
            0,
            header_references(header),
        )?;
        self.records += 1;
        Ok(())
    }
    fn fact(&mut self, id: &SessionId, fact: &SessionFact) -> Result<()> {
        write(
            self.connection,
            id,
            "fact",
            fact.seq(),
            fact_references(fact),
        )?;
        self.records += 1;
        Ok(())
    }
    fn control(&mut self, id: &SessionId, control: &AgentControlRecord) -> Result<()> {
        write(
            self.connection,
            id,
            "control",
            control.seq(),
            control_references(control),
        )?;
        self.records += 1;
        Ok(())
    }
}

pub(super) fn rebuild(root: &Path, connection: &Connection) -> Result<u64> {
    validate_retirement_bindings(connection, None)?;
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
    Ok(rebuilder.records)
}

pub(super) fn validate_retirement_bindings(
    connection: &Connection,
    operation: Option<&str>,
) -> Result<()> {
    rsi_counters::observe!(Verification);
    let operation_ids: Vec<String> = if let Some(operation) = operation {
        let key = po_key(operation);
        let exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM store_records WHERE record_key = ?1)",
                [&key],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        if exists {
            vec![operation.to_owned()]
        } else {
            Vec::new()
        }
    } else {
        let mut operations = connection
            .prepare(
                "SELECT record_key FROM store_records
                 WHERE record_key >= ?1 AND record_key < ?2
                 ORDER BY record_key",
            )
            .map_err(sql_error)?;
        let mut rows = operations
            .query(params![PO_PREFIX, PO_END])
            .map_err(sql_error)?;
        let mut list = Vec::new();
        while let Some(row) = rows.next().map_err(sql_error)? {
            let key = bounded_text(row, 0, 260).map_err(sql_error)?;
            list.push(strip_record_prefix(&key, PO_PREFIX)?.to_owned());
        }
        list
    };
    for operation in operation_ids {
        let request = maintenance::operation_request(connection, &operation)?
            .ok_or_else(|| StoreError::Corrupt("missing retirement binding".into()))?;
        let op_key = po_key(&operation);
        let invalid: bool = connection
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM store_records t
                    JOIN store_records p ON p.record_key = ?2
                    WHERE substr(t.record_key, 1, 3) = 'st:'
                      AND json_extract(t.payload, '$.op') = ?1
                      AND (json_extract(t.payload, '$.st') = 'purged') != (json_extract(p.payload, '$.c') = 1)
                 )
                 OR EXISTS(
                    SELECT 1 FROM store_records t
                    JOIN sessions s ON t.record_key = 'st:' || s.session_id
                    WHERE substr(t.record_key, 1, 3) = 'st:'
                      AND json_extract(t.payload, '$.op') = ?1
                      AND json_extract(t.payload, '$.st') = 'purged'
                 )
                 OR EXISTS(
                    SELECT 1 FROM store_records r
                    JOIN store_records p ON p.record_key = ?2
                    WHERE r.record_key >= 'fr:' AND r.record_key < 'fr;'
                      AND r.payload = ?1
                      AND json_extract(p.payload, '$.c') = 1
                 )",
                params![&operation, &op_key],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        if invalid {
            return Err(StoreError::Corrupt(
                "retirement receipt state differs".into(),
            ));
        }
        let count = connection
            .query_row(
                "SELECT COUNT(*) FROM store_records
                 WHERE substr(record_key, 1, 3) = 'st:' AND json_extract(payload, '$.op') = ?1",
                [&operation],
                |row| row.get::<_, i64>(0),
            )
            .map_err(sql_error)?;
        if usize::try_from(count).ok() != Some(request.targets.len()) {
            return Err(StoreError::Corrupt("retirement selection differs".into()));
        }
        let locations = maintenance::operation_locations(connection, &request)?;
        for (target, location) in request.targets.into_iter().zip(locations) {
            let tomb_key = st_key(target.session_id.as_str());
            let bound = connection
                .query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM store_records
                        WHERE record_key = ?1 AND json_extract(payload, '$.op') = ?2
                    )",
                    params![&tomb_key, &operation],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(sql_error)?;
            if !bound {
                return Err(StoreError::Corrupt(
                    "retirement tombstone binding differs".into(),
                ));
            }
            match read_session_header_row(connection, &target.session_id) {
                Ok((header, tail))
                    if rsi_counters::observe!(
                        Verification,
                        header.fingerprint() == target.header_sha256
                    ) && tail == target.fact_seq
                        && header.coordinates().location() == &location => {}
                Err(StoreError::NotFound(_)) => {}
                Ok(_) => {
                    return Err(StoreError::Corrupt(
                        "retiring Header differs from selection".into(),
                    ));
                }
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}
