use super::session_log::{self, SessionIndex, SessionLogState};
use super::*;

pub(super) trait CanonicalObserver {
    fn header(&mut self, _: &SessionHeader) -> Result<()> {
        Ok(())
    }
    fn checkpoint(&mut self) -> Result<()> {
        Ok(())
    }
    fn control(&mut self, _: &SessionId, _: &AgentControlRecord) -> Result<()> {
        Ok(())
    }
    fn fact(&mut self, _: &SessionId, _: &SessionFact) -> Result<()> {
        Ok(())
    }
}
struct Unobserved;
impl CanonicalObserver for Unobserved {}

pub(super) fn initialize_or_validate_schema(
    connection: &mut Connection,
    may_initialize: bool,
) -> Result<u32> {
    let version = pragma_user_version(connection)?;
    if version == AGENT_STORE_SCHEMA_VERSION {
        validate_schema_shape(connection)?;
        return Ok(version);
    }
    let mismatch = StoreError::SchemaMismatch {
        expected: AGENT_STORE_SCHEMA_VERSION,
        actual: version,
    };
    if !may_initialize || version != 0 {
        return Err(mismatch);
    }
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    let occupied: bool = transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema)",
            [],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    if occupied {
        return Err(mismatch);
    }
    for (_, sql) in EXPECTED_TABLES.iter().chain(&EXPECTED_INDEXES) {
        transaction.execute(sql, []).map_err(sql_error)?;
    }
    transaction
        .pragma_update(None, "user_version", AGENT_STORE_SCHEMA_VERSION)
        .map_err(sql_error)?;
    transaction.commit().map_err(sql_error)?;
    Ok(AGENT_STORE_SCHEMA_VERSION)
}

pub(super) fn validate_schema_shape(connection: &Connection) -> Result<()> {
    use rusqlite::types::ValueRef;

    let mut expected: BTreeMap<_, _> = EXPECTED_TABLES
        .iter()
        .map(|&(name, sql)| (name, ("table", sql)))
        .chain(
            EXPECTED_INDEXES
                .iter()
                .map(|&(name, sql)| (name, ("index", sql))),
        )
        .collect();
    let mut statement = connection
        .prepare(
            "SELECT type, name, sql FROM main.sqlite_schema
         WHERE type NOT IN ('table', 'index') OR name NOT GLOB 'sqlite_*'",
        )
        .map_err(sql_error)?;
    let mut rows = statement.query([]).map_err(sql_error)?;
    while let Some(row) = rows.next().map_err(sql_error)? {
        let name = row
            .get_ref(1)
            .map_err(sql_error)?
            .as_str()
            .map_err(|_| StoreError::Corrupt("invalid SQLite object name".into()))?;
        let Some((name, (kind, sql))) = expected.remove_entry(name) else {
            return Err(StoreError::Corrupt(
                "unexpected SQLite schema object".into(),
            ));
        };
        if row.get_ref(0).map_err(sql_error)? != ValueRef::Text(kind.as_bytes())
            || row.get_ref(2).map_err(sql_error)? != ValueRef::Text(sql.as_bytes())
        {
            return Err(StoreError::Corrupt(format!(
                "SQLite {kind} `{name}` does not match the exact schema"
            )));
        }
    }
    if let Some((name, _)) = expected.first_key_value() {
        return Err(StoreError::Corrupt(format!(
            "missing SQLite schema object `{name}`"
        )));
    }
    Ok(())
}

pub(super) fn pragma_user_version(connection: &Connection) -> Result<u32> {
    let version = connection
        .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
        .map_err(sql_error)?;
    u32::try_from(version).map_err(|_| StoreError::Corrupt("negative user_version".into()))
}

#[cfg(test)]
pub(super) fn validate_session(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
) -> Result<ControlReplaySummary> {
    replay_session_controls(root, connection, session_id, &mut Unobserved)
        .map(|(controls, _)| controls)
}

pub(super) fn validate_session_state(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
) -> Result<SessionLogState> {
    replay_session_controls(root, connection, session_id, &mut Unobserved)
        .map(|(_, state)| state)
}

pub(super) fn audit_session(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    observer: &mut impl CanonicalObserver,
) -> Result<u64> {
    let (controls, state) = replay_session_controls(root, connection, session_id, observer)?;
    let facts = validate_canonical_facts(root, connection, session_id, &state, observer)?;
    Ok(controls.activity_ms.max(facts))
}

fn replay_session_controls(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    observer: &mut impl CanonicalObserver,
) -> Result<(ControlReplaySummary, SessionLogState)> {
    let session = read_session_summary(connection, session_id)?;
    let header = &session.header;
    observer.header(header)?;
    let mut state = session_log::load_any_session_log_state(connection, session_id)?;
    state.index =
        super::session_index_pages::load_merged_session_index(connection, session_id, state.index)?;
    rsi_agent_store_protocol::validate_program_header(
        &super::program_graph::Graph { root, connection },
        header,
    )
    .map_err(|error| StoreError::Corrupt(error.to_string()))?;

    if state.durable_seq != session.durable_fact_seq
        || state.index.fact_count()? != session.durable_fact_seq
    {
        return Err(StoreError::Corrupt(
            "session durable watermark differs from its contiguous Fact stream".into(),
        ));
    }
    if state.control_seq != session.durable_control_seq
        || state.index.control_count()? != session.durable_control_seq
    {
        return Err(StoreError::Corrupt(
            "session control watermark differs from its contiguous control stream".into(),
        ));
    }

    validate_turn_index(connection, session_id, &state)?;
    validate_session_lineage(connection, header)?;
    let controls = validate_agent_indexes_observed(root, connection, &session, &state, observer)?;
    Ok((controls, state))
}

fn validate_session_lineage(connection: &Connection, header: &SessionHeader) -> Result<()> {
    const RECORD_SQL: &str = "SELECT CASE WHEN octet_length(payload) <= ?2 THEN payload END
             FROM store_records WHERE record_key = ?1";
    let session_id = header.session_id();
    let max_payload = i64::try_from(catalog_records::MAXIMUM_RECORD_PAYLOAD_BYTES)
        .expect("bounded catalog payload");
    let node_raw = {
        let mut statement = connection.prepare_cached(RECORD_SQL).map_err(sql_error)?;
        statement
            .query_row(
                params![catalog_records::an_key(session_id.as_str()), max_payload],
                |row| optional_text(row, 0, catalog_records::MAXIMUM_RECORD_PAYLOAD_BYTES),
            )
            .optional()
            .map_err(sql_error)?
    };
    let node = node_raw
        .map(|raw| catalog_records::AgentNodeRecord::decode(raw.as_deref()))
        .transpose()?;
    match (header.fork_origin(), node) {
        (None, None) => {}
        (Some(origin), Some(node))
            if node.r == origin.root_session_id.as_str()
                && node.p == origin.parent.session_id().as_str()
                && decode_json::<rsi_agent_session_protocol::AgentPath>("Agent path", &node.path)?
                    == origin.path
                && node.t == origin.task_name
                && Some(&decode_json::<rsi_agent_session_protocol::ExecutionOwner>(
                    "execution owner",
                    &node.o,
                )?) == header.execution_owner() => {}
        _ => {
            return Err(StoreError::Corrupt(
                "Agent node index disagrees with immutable Header lineage".into(),
            ));
        }
    }
    if let Some(origin) = header.fork_origin() {
        let (parent, _) = read_session_header_row(connection, origin.parent.session_id())?;
        rsi_agent_store_protocol::validate_agent_lineage(header, &parent)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
    }
    let active_raw = {
        let mut statement = connection.prepare_cached(RECORD_SQL).map_err(sql_error)?;
        statement
            .query_row(
                params![catalog_records::aa_key(session_id.as_str()), max_payload],
                |row| optional_text(row, 0, catalog_records::MAXIMUM_RECORD_PAYLOAD_BYTES),
            )
            .optional()
            .map_err(sql_error)?
    };
    if let Some(raw) = active_raw {
        let active = catalog_records::ActiveActivationRecord::decode(raw.as_deref())?;
        if active.p.as_deref()
            != header
                .fork_origin()
                .map(|origin| origin.parent.session_id().as_str())
        {
            return Err(StoreError::Corrupt(
                "active activation parent disagrees with Header lineage".into(),
            ));
        }
    }
    Ok(())
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static CONTROL_OBSERVER: std::cell::RefCell<Option<Arc<AtomicU64>>> = const { std::cell::RefCell::new(None) };
}
#[cfg(any(test, feature = "test-support"))]
pub(super) struct ControlObserver(Option<Arc<AtomicU64>>);
#[cfg(any(test, feature = "test-support"))]
impl ControlObserver {
    pub(super) fn enter(counter: Arc<AtomicU64>) -> Self {
        Self(CONTROL_OBSERVER.with(|scope| scope.replace(Some(counter))))
    }
}
#[cfg(any(test, feature = "test-support"))]
impl Drop for ControlObserver {
    fn drop(&mut self) {
        CONTROL_OBSERVER.with(|scope| scope.replace(self.0.take()));
    }
}
#[cfg(test)]
thread_local! {
    pub(super) static CONTROL_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static HEADER_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn header_projection() -> String {
    format!(
        "created_at_ms,
         CASE WHEN octet_length(header_json) <= {MAXIMUM_SESSION_HEADER_BYTES}
              THEN header_json END,
         coordinates_key, last_activity_ms,
         CASE WHEN octet_length(meta_json) <= {}
              THEN meta_json END",
        catalog_records::MAXIMUM_SESSION_META_BYTES
    )
}

pub(super) struct HeaderRow {
    created_at_ms: i64,
    header_json: Option<String>,
    coordinates_key: String,
    last_activity_ms: i64,
    meta_json: Option<String>,
}

pub(super) fn read_header_projection(
    row: &rusqlite::Row<'_>,
    offset: usize,
) -> rusqlite::Result<HeaderRow> {
    Ok(HeaderRow {
        created_at_ms: row.get(offset)?,
        header_json: optional_text(row, offset + 1, MAXIMUM_SESSION_HEADER_BYTES)?,
        coordinates_key: bounded_text(row, offset + 2, 128 * 1024)?,
        last_activity_ms: row.get(offset + 3)?,
        meta_json: optional_text(row, offset + 4, catalog_records::MAXIMUM_SESSION_META_BYTES)?,
    })
}

pub(super) fn read_session_header_row(
    connection: &Connection,
    session_id: &SessionId,
) -> Result<(SessionHeader, u64)> {
    read_session_summary(connection, session_id).map(|row| (row.header, row.durable_fact_seq))
}

pub(super) fn read_session_summary(
    connection: &Connection,
    session_id: &SessionId,
) -> Result<StoreRecentSession> {
    static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!(
            "SELECT {} FROM sessions WHERE session_id = ?1",
            header_projection()
        )
    });
    let mut statement = connection.prepare_cached(&SQL).map_err(sql_error)?;
    read_selected_header(&mut statement, session_id)
}

pub(super) fn live_headers(connection: &Connection) -> Result<rusqlite::CachedStatement<'_>> {
    static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!(
            "SELECT {} FROM sessions WHERE session_id = ?1
         AND NOT EXISTS (SELECT 1 FROM store_records WHERE record_key = 'st:' || ?1)",
            header_projection()
        )
    });
    connection.prepare_cached(&SQL).map_err(sql_error)
}

pub(super) fn read_selected_header(
    statement: &mut rusqlite::Statement<'_>,
    session_id: &SessionId,
) -> Result<StoreRecentSession> {
    #[cfg(test)]
    HEADER_READS.set(HEADER_READS.get() + 1);
    let row = statement
        .query_row([session_id.as_str()], |row| read_header_projection(row, 0))
        .optional()
        .map_err(sql_error)?
        .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
    decode_header_projection(session_id, row)
}

pub(super) fn decode_header_projection(
    session_id: &SessionId,
    row: HeaderRow,
) -> Result<StoreRecentSession> {
    let HeaderRow {
        created_at_ms,
        header_json,
        coordinates_key,
        last_activity_ms,
        meta_json,
    } = row;
    let meta = catalog_records::SessionCatalogMeta::decode(meta_json.as_deref())?;
    let durable_seq = meta.fs;
    let control_seq = meta.cs;
    let directory_control_seq = i64::try_from(meta.ds)
        .map_err(|_| StoreError::Corrupt("directory change exceeds SQLite integer".into()))?;
    let last_activity_ms = decode_u64("activity timestamp", last_activity_ms)?;
    let header: SessionHeader = super::cas::decode_projected_json(
        "session header",
        header_json,
        MAXIMUM_SESSION_HEADER_BYTES,
    )?;
    if header.session_id() != session_id {
        return Err(StoreError::Corrupt(
            "session header identity differs from its durable row".into(),
        ));
    }
    if header.created_at_ms() != decode_u64("session creation timestamp", created_at_ms)? {
        return Err(StoreError::Corrupt(
            "session creation timestamp differs from its durable header".into(),
        ));
    }
    if super::activity::coordinates_key(header.coordinates())? != coordinates_key
        || last_activity_ms < header.created_at_ms()
    {
        return Err(StoreError::Corrupt(
            "Session coordinate or activity projection differs from its Header".into(),
        ));
    }
    Ok(StoreRecentSession {
        prompt_title: meta.t,
        working_directory: indexed_working_directory(
            header.coordinates(),
            control_seq,
            directory_control_seq,
            meta.wd,
        )?,
        header,
        last_activity_ms,
        durable_fact_seq: durable_seq,
        durable_control_seq: control_seq,
    })
}
pub(super) fn indexed_working_directory(
    coordinates: &rsi_agent_session_protocol::ExecutionCoordinates,
    control_seq: u64,
    directory_control_seq: i64,
    path: Option<String>,
) -> Result<Option<rsi_agent_store_protocol::WorkingDirectoryChange>> {
    let seq = decode_u64("directory change", directory_control_seq)?;
    if seq > control_seq || (seq == 0) != path.is_none() {
        return Err(StoreError::Corrupt(
            "invalid working-directory control position".into(),
        ));
    }
    path.map(|cwd| {
        rsi_agent_store_protocol::WorkingDirectoryChange::new(coordinates.location(), seq, cwd)
    })
    .transpose()
    .map_err(|error| StoreError::Corrupt(error.to_string()))
}

pub(super) fn validate_turn_index(
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
) -> Result<()> {
    let mut seen_turn_ids = BTreeSet::new();
    let mut seen_accepted = BTreeSet::new();
    let mut seen_terminal = BTreeSet::new();
    let mut seen_terminal_ctrl = BTreeSet::new();
    let mut expected_open = Vec::new();

    for turn in &state.index.turns {
        TurnId::new(&turn.turn_id).map_err(|error| StoreError::Corrupt(error.to_string()))?;
        if turn.accepted_seq == 0
            || turn.accepted_seq > state.durable_seq
            || !seen_turn_ids.insert(turn.turn_id.as_str())
            || !seen_accepted.insert(turn.accepted_seq)
        {
            return Err(StoreError::Corrupt(
                "turn index contains duplicate or out-of-range acceptance".into(),
            ));
        }
        match (turn.terminal_seq, turn.terminal_control_seq) {
            (None, None) => {
                expected_open.push((turn.accepted_seq, turn.turn_id.clone()));
            }
            (Some(tseq), Some(cseq)) => {
                if tseq <= turn.accepted_seq
                    || tseq > state.durable_seq
                    || cseq == 0
                    || cseq > state.control_seq
                    || !seen_terminal.insert(tseq)
                    || !seen_terminal_ctrl.insert(cseq)
                {
                    return Err(StoreError::Corrupt(
                        "turn index contains invalid terminal coordinates".into(),
                    ));
                }
            }
            _ => {
                return Err(StoreError::Corrupt(
                    "turn index has incomplete terminal fields".into(),
                ));
            }
        }
    }
    expected_open.sort_unstable_by_key(|(seq, _)| *seq);

    let (ot_lo, ot_hi) = catalog_records::session_prefix_bounds(
        catalog_records::OT_PREFIX,
        session_id.as_str(),
    );
    let mut stmt = connection
        .prepare_cached(
            "SELECT record_key, payload FROM store_records
             WHERE record_key >= ?1 AND record_key < ?2
             ORDER BY record_key",
        )
        .map_err(sql_error)?;
    let actual_open: Vec<(u64, String)> = stmt
        .query_map(params![ot_lo, ot_hi], |row| {
            Ok((bounded_text(row, 0, 520)?, bounded_text(row, 1, 256)?))
        })
        .map_err(sql_error)?
        .map(|row| {
            let (key, id) = row.map_err(sql_error)?;
            let (key_session, seq) = catalog_records::parse_ot_key(&key)?;
            if key_session != session_id.as_str() {
                return Err(StoreError::Corrupt(
                    "open_turns record key session mismatch".into(),
                ));
            }
            Ok((seq, id))
        })
        .collect::<Result<Vec<_>>>()?;
    if actual_open != expected_open {
        return Err(StoreError::Corrupt(
            "open_turns table disagrees with session_index".into(),
        ));
    }

    let mut seen_accepted_fact = vec![false; state.index.turns.len()];
    let mut seen_terminal_fact = vec![false; state.index.turns.len()];
    let mut command_seqs = BTreeSet::new();
    for cmd in &state.index.command_facts {
        if cmd.seq == 0 || cmd.seq > state.durable_seq || !command_seqs.insert(cmd.seq) {
            return Err(StoreError::Corrupt(
                "command Fact index sequence out of range or duplicated".into(),
            ));
        }
    }

    let mut seq = 0_u64;
    for meta in state
        .index
        .segments
        .iter()
        .flat_map(|seg| seg.facts.iter())
        .chain(state.index.tail.facts.iter())
    {
        seq += 1;
        if meta.logical_bytes() == 0 || meta.logical_bytes() > MAXIMUM_SESSION_FACT_BYTES {
            return Err(StoreError::Corrupt(
                "Fact metadata logical_bytes out of bounds".into(),
            ));
        }
        if let Some(acc) = meta.acceptance_control_seq()
            && acc > state.control_seq
        {
            return Err(StoreError::Corrupt(
                "Fact acceptance reference exceeds control watermark".into(),
            ));
        }
        match meta.turn_ord() {
            Some(ord) => {
                if command_seqs.contains(&seq) {
                    return Err(StoreError::Corrupt(
                        "command Fact carries a Turn ordinal".into(),
                    ));
                }
                let turn = state.index.turns.get(ord).ok_or_else(|| {
                    StoreError::Corrupt("Fact Turn ordinal exceeds turn index".into())
                })?;
                if seq < turn.accepted_seq {
                    return Err(StoreError::Corrupt(
                        "turn Fact precedes its Turn acceptance".into(),
                    ));
                }
                if seq == turn.accepted_seq {
                    seen_accepted_fact[ord] = true;
                }
                if let Some(tseq) = turn.terminal_seq {
                    if seq > tseq {
                        return Err(StoreError::Corrupt(
                            "turn Fact follows its Turn terminal".into(),
                        ));
                    }
                    if seq == tseq {
                        seen_terminal_fact[ord] = true;
                    }
                }
            }
            None => {
                if !command_seqs.contains(&seq) {
                    return Err(StoreError::Corrupt(
                        "turnless Fact is missing from command_facts".into(),
                    ));
                }
            }
        }
    }

    for (ord, turn) in state.index.turns.iter().enumerate() {
        if !seen_accepted_fact[ord] || (turn.terminal_seq.is_some() && !seen_terminal_fact[ord]) {
            return Err(StoreError::Corrupt(
                "turn index boundary Fact is absent from Fact metadata".into(),
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_database(root: &Path, connection: &Connection) -> Result<()> {
    validate_database_observed(root, connection, &mut Unobserved)
}

pub(super) fn validate_database_observed(
    root: &Path,
    connection: &Connection,
    observer: &mut impl CanonicalObserver,
) -> Result<()> {
    let integrity = connection
        .query_row("PRAGMA integrity_check", [], |row| {
            bounded_text(
                row,
                0,
                rsi_agent_session_protocol::MAXIMUM_AGENT_DIAGNOSTIC_BYTES,
            )
        })
        .map_err(sql_error)?;
    if integrity != "ok" {
        return Err(StoreError::Corrupt(format!(
            "SQLite integrity_check returned {integrity:?}"
        )));
    }
    let foreign_key_failure = {
        let mut statement = connection
            .prepare("PRAGMA foreign_key_check")
            .map_err(sql_error)?;
        let mut rows = statement.query([]).map_err(sql_error)?;
        rows.next().map_err(sql_error)?.is_some()
    };
    if foreign_key_failure {
        return Err(StoreError::Corrupt(
            "SQLite foreign_key_check reported a violation".into(),
        ));
    }
    let oversized_agent_tree = connection
        .query_row(
            "SELECT 1 FROM store_records
             WHERE substr(record_key, 1, 3) = 'an:'
             GROUP BY json_extract(payload, '$.r') HAVING COUNT(*) >= ?1 LIMIT 1",
            [i64::try_from(MAXIMUM_DURABLE_AGENT_TREE_NODES)
                .expect("durable Agent-tree bound fits SQLite INTEGER")],
            |_| Ok(()),
        )
        .optional()
        .map_err(sql_error)?
        .is_some();
    if oversized_agent_tree {
        return Err(StoreError::Corrupt(
            "Agent tree exceeds its durable node bound".into(),
        ));
    }
    let mut cursor = None;
    loop {
        observer.checkpoint()?;
        let page = session_id_page(connection, cursor.as_ref())?;
        if page.is_empty() {
            break;
        }
        for session_id in &page {
            observer.checkpoint()?;
            let last_record = audit_session(root, connection, session_id, observer)?;
            let (created, activity) = connection
                .query_row(
                    "SELECT created_at_ms, last_activity_ms FROM sessions WHERE session_id = ?1",
                    [session_id.as_str()],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
                )
                .map_err(sql_error)?;
            if decode_u64("activity timestamp", activity)?
                != decode_u64("creation timestamp", created)?.max(last_record)
            {
                return Err(StoreError::Corrupt(
                    "activity index differs from canonical records".into(),
                ));
            }
        }
        cursor = page.last().cloned();
    }
    validate_store_records_integrity(connection, observer)?;
    let mut expected_total_pages = 0_u64;
    {
        let mut stmt = connection
            .prepare(
                "SELECT CASE WHEN octet_length(log_blob) <= ?1 THEN log_blob END
                 FROM sessions",
            )
            .map_err(sql_error)?;
        let mut rows = stmt
            .query(
                [i64::try_from(catalog_records::MAXIMUM_LOG_BLOB_BYTES)
                    .expect("bounded log_blob")],
            )
            .map_err(sql_error)?;
        while let Some(row) = rows.next().map_err(sql_error)? {
            let blob = row
                .get::<_, Option<Vec<u8>>>(0)
                .map_err(sql_error)?
                .ok_or_else(|| StoreError::Corrupt("sessions.log_blob exceeds byte bound".into()))?;
            let (_, index_blob) = catalog_records::decode_log_blob(&blob)?;
            let idx = session_log::decode_session_index(index_blob)?;
            expected_total_pages = expected_total_pages
                .checked_add(idx.page_count)
                .ok_or_else(|| {
                    StoreError::Corrupt("session_index_pages total count overflow".into())
                })?;
        }
    }
    let actual_total_pages = decode_u64(
        "session_index_pages row count",
        connection
            .query_row("SELECT COUNT(*) FROM session_index_pages", [], |row| {
                row.get(0)
            })
            .map_err(sql_error)?,
    )?;
    if actual_total_pages != expected_total_pages {
        return Err(StoreError::Corrupt(
            "session_index_pages row count differs from sessions.session_index page_count sum"
                .into(),
        ));
    }
    Ok(())
}

fn validate_store_records_integrity(
    connection: &Connection,
    observer: &mut impl CanonicalObserver,
) -> Result<()> {
    let max_purge = i64::try_from(catalog_records::MAXIMUM_PURGE_RECORD_PAYLOAD_BYTES)
        .expect("bounded purge payload");
    let max_record = i64::try_from(catalog_records::MAXIMUM_RECORD_PAYLOAD_BYTES)
        .expect("bounded record payload");
    let mut stmt = connection
        .prepare(
            "SELECT CASE WHEN octet_length(record_key) <= 520 THEN record_key END,
                    CASE WHEN substr(record_key, 1, 3) = 'po:'
                         THEN CASE WHEN octet_length(payload) <= ?1 THEN payload END
                         ELSE CASE WHEN octet_length(payload) <= ?2 THEN payload END
                    END
             FROM store_records
             ORDER BY record_key",
        )
        .map_err(sql_error)?;
    let mut session_exists = connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM sessions WHERE session_id = ?1)")
        .map_err(sql_error)?;
    let mut record_exists = connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM store_records WHERE record_key = ?1)")
        .map_err(sql_error)?;
    let check_session = |stmt: &mut rusqlite::CachedStatement<'_>, sid: &str| -> Result<()> {
        let exists: bool = stmt.query_row([sid], |row| row.get(0)).map_err(sql_error)?;
        if !exists {
            return Err(StoreError::Corrupt(
                "store_records references missing session".into(),
            ));
        }
        Ok(())
    };
    let check_purge_op = |stmt: &mut rusqlite::CachedStatement<'_>, op: &str| -> Result<()> {
        let exists: bool = stmt
            .query_row([catalog_records::po_key(op)], |row| row.get(0))
            .map_err(sql_error)?;
        if !exists {
            return Err(StoreError::Corrupt(
                "store_records references missing purge operation".into(),
            ));
        }
        Ok(())
    };
    let mut rows = stmt.query(params![max_purge, max_record]).map_err(sql_error)?;
    while let Some(row) = rows.next().map_err(sql_error)? {
        observer.checkpoint()?;
        let key = optional_text(row, 0, 520)
            .map_err(sql_error)?
            .ok_or_else(|| StoreError::Corrupt("store_records key exceeds bound".into()))?;
        let payload = optional_text(row, 1, catalog_records::MAXIMUM_PURGE_RECORD_PAYLOAD_BYTES)
            .map_err(sql_error)?
            .ok_or_else(|| StoreError::Corrupt("store_records payload exceeds bound".into()))?;
        if key.starts_with(catalog_records::OT_PREFIX) {
            let (sid, _) = catalog_records::parse_ot_key(&key)?;
            if payload.is_empty() || payload.len() > 256 {
                return Err(StoreError::Corrupt("invalid open_turn payload".into()));
            }
            check_session(&mut session_exists, sid)?;
        } else if key.starts_with(catalog_records::PM_PREFIX) {
            let (sid, mid) = catalog_records::split_session_suffix(&key, catalog_records::PM_PREFIX)?;
            let rec = catalog_records::PendingMessageRecord::decode(Some(&payload))?;
            if rec.s != sid || rec.m != mid {
                return Err(StoreError::Corrupt(
                    "pending_message record key disagrees with payload".into(),
                ));
            }
            check_session(&mut session_exists, &rec.s)?;
            check_session(&mut session_exists, &rec.r)?;
        } else if key.starts_with(catalog_records::AN_PREFIX) {
            let sid = catalog_records::strip_record_prefix(&key, catalog_records::AN_PREFIX)?;
            let rec = catalog_records::AgentNodeRecord::decode(Some(&payload))?;
            if sid.is_empty() || sid.len() > 256 || sid == rec.p || sid == rec.r {
                return Err(StoreError::Corrupt("invalid agent_node lineage key".into()));
            }
            check_session(&mut session_exists, sid)?;
            check_session(&mut session_exists, &rec.r)?;
            check_session(&mut session_exists, &rec.p)?;
        } else if key.starts_with(catalog_records::AA_PREFIX) {
            let sid = catalog_records::strip_record_prefix(&key, catalog_records::AA_PREFIX)?;
            let rec = catalog_records::ActiveActivationRecord::decode(Some(&payload))?;
            if sid.is_empty() || sid.len() > 256 {
                return Err(StoreError::Corrupt("invalid active_activation key".into()));
            }
            check_session(&mut session_exists, sid)?;
            if let Some(parent) = &rec.p {
                check_session(&mut session_exists, parent)?;
            }
        } else if key.starts_with(catalog_records::DH_PREFIX) {
            let (sid, domain) =
                catalog_records::split_session_suffix(&key, catalog_records::DH_PREFIX)?;
            if sid.is_empty() || sid.len() > 256 || domain.is_empty() || domain.len() > 256 {
                return Err(StoreError::Corrupt("invalid domain_head key".into()));
            }
            catalog_records::DomainHeadRecord::decode(Some(&payload))?;
            check_session(&mut session_exists, sid)?;
        } else if key.starts_with(catalog_records::AP_PREFIX) {
            let (sid, run_id) =
                catalog_records::split_session_suffix(&key, catalog_records::AP_PREFIX)?;
            if sid.is_empty()
                || sid.len() > 256
                || run_id.is_empty()
                || run_id.len() > 256
                || payload.is_empty()
                || payload.len() > 256
            {
                return Err(StoreError::Corrupt("invalid active_program record".into()));
            }
            check_session(&mut session_exists, sid)?;
        } else if key.starts_with(catalog_records::PO_PREFIX) {
            let op_id = catalog_records::strip_record_prefix(&key, catalog_records::PO_PREFIX)?;
            if op_id.is_empty() || op_id.len() > 256 {
                return Err(StoreError::Corrupt("invalid purge_operation key".into()));
            }
            catalog_records::PurgeOperationRecord::decode(Some(&payload))?;
        } else if key.starts_with(catalog_records::ST_PREFIX) {
            let sid = catalog_records::strip_record_prefix(&key, catalog_records::ST_PREFIX)?;
            if sid.is_empty() || sid.len() > 256 {
                return Err(StoreError::Corrupt("invalid session_tombstone key".into()));
            }
            let rec = catalog_records::SessionTombstoneRecord::decode(Some(&payload))?;
            check_purge_op(&mut record_exists, &rec.op)?;
        } else if key.starts_with(catalog_records::FR_PREFIX) {
            let (sid, ckpt_gen) = catalog_records::parse_fr_key(&key)?;
            if sid.is_empty() || sid.len() > 256 || payload.len() > 256 {
                return Err(StoreError::Corrupt(
                    "invalid pending_file_reclamation key".into(),
                ));
            }
            if payload.is_empty() {
                if ckpt_gen == 0 {
                    return Err(StoreError::Corrupt(
                        "non-operation file reclamation must target a checkpoint generation".into(),
                    ));
                }
            } else {
                check_purge_op(&mut record_exists, &payload)?;
            }
        } else if key.starts_with(catalog_records::CD_PREFIX) {
            let op_id = catalog_records::strip_record_prefix(&key, catalog_records::CD_PREFIX)?;
            if op_id.is_empty() || op_id.len() > 256 {
                return Err(StoreError::Corrupt("invalid cas_deletion key".into()));
            }
            catalog_records::CasDeletionRecord::decode(Some(&payload))?;
        } else {
            return Err(StoreError::Corrupt("unknown store_records prefix".into()));
        }
    }
    Ok(())
}

pub(super) fn session_id_page(
    connection: &Connection,
    after: Option<&SessionId>,
) -> Result<Vec<SessionId>> {
    let projection =
        "SELECT CASE WHEN length(CAST(session_id AS BLOB)) <= ?1 THEN session_id END FROM sessions";
    let sql = if after.is_some() {
        format!(
            "{projection} WHERE NOT EXISTS(SELECT 1 FROM store_records t WHERE t.record_key = 'st:' || sessions.session_id) AND session_id > ?2 ORDER BY session_id LIMIT 256"
        )
    } else {
        format!(
            "{projection} WHERE NOT EXISTS(SELECT 1 FROM store_records t WHERE t.record_key = 'st:' || sessions.session_id) ORDER BY session_id LIMIT 256"
        )
    };
    let maximum = i64::try_from(rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES)
        .expect("identity bound fits SQLite INTEGER");
    let mut statement = connection.prepare(&sql).map_err(sql_error)?;
    let mut rows = if let Some(after) = after {
        statement.query(params![maximum, after.as_str()])
    } else {
        statement.query([maximum])
    }
    .map_err(sql_error)?;
    let mut page = Vec::with_capacity(256);
    while let Some(row) = rows.next().map_err(sql_error)? {
        let encoded = row
            .get::<_, Option<String>>(0)
            .map_err(|error| {
                StoreError::Corrupt(format!("invalid durable session identity: {error}"))
            })?
            .ok_or_else(|| {
                StoreError::Corrupt(
                    "durable session identity is missing or exceeds its byte bound".into(),
                )
            })?;
        page.push(SessionId::new(encoded).map_err(|error| {
            StoreError::Corrupt(format!("durable session identity is invalid: {error}"))
        })?);
    }
    Ok(page)
}

#[derive(Default)]
struct MailboxProjection {
    settled_checked: usize,
    expected_messages: BTreeMap<MessageId, PendingReplay>,
}

struct PendingReplay {
    message: StoreAgentMessage,
    ready_order: Option<(u64, u64)>,
}

impl MailboxProjection {
    #[allow(clippy::too_many_lines)]
    fn apply(
        &mut self,
        root: &Path,
        connection: &Connection,
        state: &SessionLogState,
        header: &SessionHeader,
        record: &AgentControlRecord,
        slot: Option<&rsi_agent_session_protocol::QueueSlot>,
    ) -> Result<()> {
        let session_id = header.session_id();
        let Self {
            settled_checked,
            expected_messages,
        } = self;
        match record.body() {
            AgentControlRecordBody::MessageSuccessor { predecessor_id, .. } => {
                let mut predecessor = expected_messages
                    .remove(predecessor_id)
                    .ok_or_else(|| StoreError::Corrupt("queue predecessor is not pending".into()))?
                    .message;
                super::queue::validate_successor(
                    root,
                    connection,
                    session_id,
                    state,
                    &predecessor,
                    record,
                )?;
                predecessor.state = StoreAgentMessageState::Discarded {
                    reason: MessageDiscardReason::Replaced,
                    control_seq: record.seq(),
                };
                validate_indexed_message(connection, session_id, state, &predecessor, None)?;
                *settled_checked += 1;
            }
            AgentControlRecordBody::MessageAccepted {
                message,
                delivery,
                bound_turn_id,
                root_session_id,
                target,
                wake_required,
            } => {
                if header
                    .fork_origin()
                    .map_or(session_id, |origin| &origin.root_session_id)
                    != root_session_id
                {
                    return Err(StoreError::Corrupt(
                        "canonical Agent message names a foreign root".into(),
                    ));
                }
                if expected_messages
                    .insert(
                        message.message_id.clone(),
                        PendingReplay {
                            ready_order: None,
                            message: StoreAgentMessage {
                                queue_slot: slot.expect("canonical acceptance slot").clone(),
                                delivery: *delivery,
                                bound_turn_id: bound_turn_id.clone(),
                                accepted_timestamp_ms: record.timestamp_ms(),
                                message: message.clone(),
                                encoded_message_bytes: message
                                    .encoded_len()
                                    .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                                root_session_id: root_session_id.clone(),
                                target: *target,
                                wake_required: *wake_required,
                                accepted_control_seq: record.seq(),
                                state: StoreAgentMessageState::Pending,
                            },
                        },
                    )
                    .is_some()
                {
                    return Err(StoreError::Corrupt(
                        "canonical controls repeat a mailbox message identity".into(),
                    ));
                }
                if expected_messages.len()
                    > rsi_agent_session_protocol::MAXIMUM_PENDING_AGENT_MESSAGES
                {
                    return Err(StoreError::Corrupt(
                        "canonical pending mailbox exceeds its count bound".into(),
                    ));
                }
            }
            AgentControlRecordBody::MessageClaimed {
                message_id,
                activation_id,
                turn_id,
                step_id,
                claimed_fact_seq,
            } => {
                let pending = expected_messages.get_mut(message_id).ok_or_else(|| {
                    StoreError::Corrupt("canonical claim has no accepted message".into())
                })?;
                let expected = &mut pending.message;
                if !matches!(expected.state, StoreAgentMessageState::Pending) {
                    return Err(StoreError::Corrupt(
                        "canonical claim references a non-pending message".into(),
                    ));
                }
                expected.validate_claim_turn(turn_id)?;
                expected.state = StoreAgentMessageState::Claimed {
                    activation_id: activation_id.clone(),
                    turn_id: turn_id.clone(),
                    step_id: step_id.clone(),
                    claimed_fact_seq: *claimed_fact_seq,
                };
            }
            AgentControlRecordBody::MessagePromoted { message_id } => {
                let pending = expected_messages.get_mut(message_id).ok_or_else(|| {
                    StoreError::Corrupt("canonical promotion has no accepted message".into())
                })?;
                let expected = &mut pending.message;
                if !matches!(expected.state, StoreAgentMessageState::Pending)
                    || expected.target != MessageTarget::NextStep
                    || !expected.permits_promotion()
                {
                    return Err(StoreError::Corrupt(
                        "canonical promotion requires eligible pending next-Step input".into(),
                    ));
                }
                pending.ready_order =
                    Some(expected.promotion_order(record.timestamp_ms(), record.seq()));
                expected.target = MessageTarget::NextTurn;
                expected.wake_required = true;
            }
            AgentControlRecordBody::MessageDiscarded { message_id, reason } => {
                let pending = expected_messages.get_mut(message_id).ok_or_else(|| {
                    StoreError::Corrupt("canonical discard has no accepted message".into())
                })?;
                let expected = &mut pending.message;
                if !matches!(expected.state, StoreAgentMessageState::Pending) {
                    return Err(StoreError::Corrupt(
                        "canonical discard references a non-pending message".into(),
                    ));
                }
                expected.state = StoreAgentMessageState::Discarded {
                    reason: *reason,
                    control_seq: record.seq(),
                };
            }
            AgentControlRecordBody::QueueMutationRecorded { .. }
            | AgentControlRecordBody::ActivationStarted { .. }
            | AgentControlRecordBody::ActivationWaitingForDescendants { .. }
            | AgentControlRecordBody::ActivationSettled { .. }
            | AgentControlRecordBody::WaitParked { .. }
            | AgentControlRecordBody::WaitResumed { .. }
            | AgentControlRecordBody::CompletionReserved { .. }
            | AgentControlRecordBody::TurnBoundaryRecorded { .. }
            | AgentControlRecordBody::DomainStateCommitted { .. }
            | AgentControlRecordBody::ProgramRun { .. }
            | AgentControlRecordBody::ProgramCompletionReserved { .. }
            | AgentControlRecordBody::WorkspaceChangesRecorded { .. }
            | AgentControlRecordBody::MessageFeedbackChanged { .. }
            | AgentControlRecordBody::WorkingDirectoryChanged { .. }
            | AgentControlRecordBody::InboxPaused
            | AgentControlRecordBody::InboxResumed => {}
        }
        if let AgentControlRecordBody::MessageClaimed { message_id, .. }
        | AgentControlRecordBody::MessageDiscarded { message_id, .. } = record.body()
        {
            let expected = expected_messages
                .remove(message_id)
                .expect("validated closing message")
                .message;
            validate_indexed_message(connection, session_id, state, &expected, None)?;
            *settled_checked += 1;
        }
        Ok(())
    }

    fn finish(
        self,
        connection: &Connection,
        selected: &SessionId,
        state: &SessionLogState,
    ) -> Result<()> {
        let Self {
            settled_checked,
            expected_messages,
        } = self;

        for pending in expected_messages.values() {
            validate_indexed_message(
                connection,
                selected,
                state,
                &pending.message,
                pending.ready_order,
            )?;
        }
        if state.index.settled_messages.len() != settled_checked {
            return Err(StoreError::Corrupt(
                "settled mailbox index cardinality differs from canonical controls".into(),
            ));
        }
        let pending = i64::try_from(expected_messages.len()).expect("bounded pending mailbox");
        let (pm_lo, pm_hi) = catalog_records::session_prefix_bounds(
            catalog_records::PM_PREFIX,
            selected.as_str(),
        );
        let surplus = connection
            .prepare_cached(
                "SELECT 1 FROM store_records
                 WHERE record_key >= ?1 AND record_key < ?2
                 LIMIT 1 OFFSET ?3",
            )
            .and_then(|mut rows| rows.exists(params![pm_lo, pm_hi, pending]))
            .map_err(sql_error)?;
        if surplus {
            return Err(StoreError::Corrupt(
                "mailbox index cardinality differs from canonical controls".into(),
            ));
        }
        Ok(())
    }
}

pub(super) fn read_indexed_agent_message(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    message_id: &MessageId,
) -> Result<StoreAgentMessage> {
    let state = session_log::load_any_session_log_state(connection, session_id)?;
    super::append::read_message_in_state(root, connection, session_id, &state, &[], message_id)?
        .ok_or_else(|| {
            StoreError::Corrupt("canonical mailbox control has no indexed message".into())
        })
}

pub(super) fn validate_indexed_message(
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    expected: &StoreAgentMessage,
    ready_order: Option<(u64, u64)>,
) -> Result<()> {
    if expected.encoded_message_bytes > MAXIMUM_STORE_MAILBOX_PAGE_BYTES {
        return Err(StoreError::Corrupt(
            "Agent message exceeds mailbox byte capacity".into(),
        ));
    }
    let command_key = match &expected.message.source {
        AgentMessageSource::Command { source } => Some(format!(
            "{}:{}",
            source.request_id.as_str(),
            source.invocation_sha256
        )),
        _ => None,
    };
    let expected_has_options =
        expected.message.options != rsi_agent_session_protocol::MessageOptions::default();
    if matches!(expected.state, StoreAgentMessageState::Pending) {
        let (timestamp, seq) = expected
            .wake_required
            .then(|| {
                ready_order.unwrap_or((
                    expected.queue_slot.timestamp_ms,
                    expected.queue_slot.control_seq,
                ))
            })
            .unzip();
        let raw = {
            let mut stmt = connection
                .prepare_cached(
                    "SELECT CASE WHEN octet_length(payload) <= ?2 THEN payload END
                     FROM store_records WHERE record_key = ?1",
                )
                .map_err(sql_error)?;
            stmt.query_row(
                params![
                    catalog_records::pm_key(
                        session_id.as_str(),
                        expected.message.message_id.as_str(),
                    ),
                    i64::try_from(catalog_records::MAXIMUM_RECORD_PAYLOAD_BYTES)
                        .expect("bounded pending message payload")
                ],
                |row| optional_text(row, 0, catalog_records::MAXIMUM_RECORD_PAYLOAD_BYTES),
            )
            .optional()
            .map_err(sql_error)?
        };
        let Some(raw) = raw else {
            return Err(StoreError::Corrupt(
                "mailbox pending index projection differs from canonical controls".into(),
            ));
        };
        let rec = catalog_records::PendingMessageRecord::decode(raw.as_deref())?;
        let matches = rec.s == session_id.as_str()
            && rec.m == expected.message.message_id.as_str()
            && rec.src == super::append::message_source_name(&expected.message.source)
            && rec.r == expected.root_session_id.as_str()
            && rec.rc == seq
            && rec.rt == timestamp
            && rec.ac == expected.accepted_control_seq
            && rec.d == super::append::message_delivery_name(expected.delivery)
            && rec.bt.as_deref() == expected.bound_turn_id.as_ref().map(TurnId::as_str)
            && rec.at == expected.accepted_timestamp_ms
            && rec.qs == expected.queue_slot.id.as_str()
            && rec.qt == expected.queue_slot.timestamp_ms
            && rec.qc == expected.queue_slot.control_seq
            && rec.o == expected_has_options
            && rec.cmd == command_key;
        if !matches {
            return Err(StoreError::Corrupt(
                "mailbox pending index projection differs from canonical controls".into(),
            ));
        }
        return Ok(());
    }

    let pending_exists: bool = {
        let mut stmt = connection
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM store_records WHERE record_key = ?1)")
            .map_err(sql_error)?;
        stmt.query_row(
            [catalog_records::pm_key(
                session_id.as_str(),
                expected.message.message_id.as_str(),
            )],
            |row| row.get(0),
        )
        .map_err(sql_error)?
    };
    if pending_exists {
        return Err(StoreError::Corrupt(
            "settled message remains in pending_messages".into(),
        ));
    }
    let settled = state
        .index
        .settled_messages
        .iter()
        .find(|entry| entry.message_id == expected.message.message_id.as_str())
        .ok_or_else(|| {
            StoreError::Corrupt("canonical mailbox control has no indexed settled message".into())
        })?;
    let expected_settled = match &expected.state {
        StoreAgentMessageState::Pending => unreachable!(),
        StoreAgentMessageState::Claimed { .. } => (None, None),
        StoreAgentMessageState::Discarded {
            reason,
            control_seq,
        } => (Some(*control_seq), Some(*reason)),
    };
    let state_matches = match (&expected.state, settled.discarded_reason) {
        (StoreAgentMessageState::Claimed { .. }, None) => {
            settled.settled_control_seq > settled.accepted_control_seq
                && settled.settled_control_seq <= state.control_seq
        }
        (StoreAgentMessageState::Discarded { .. }, Some(reason)) => {
            Some(settled.settled_control_seq) == expected_settled.0
                && Some(reason) == expected_settled.1
        }
        _ => false,
    };
    if !state_matches
        || settled.accepted_control_seq != expected.accepted_control_seq
        || settled.accepted_timestamp_ms != expected.accepted_timestamp_ms
        || settled.delivery != super::append::message_delivery_name(expected.delivery)
        || settled.bound_turn_id.as_deref() != expected.bound_turn_id.as_ref().map(TurnId::as_str)
        || settled.queue_slot_id != expected.queue_slot.id.as_str()
        || settled.queue_timestamp_ms != expected.queue_slot.timestamp_ms
        || settled.queue_control_seq != expected.queue_slot.control_seq
        || settled.root_session_id != expected.root_session_id.as_str()
        || settled.message_source != super::append::message_source_name(&expected.message.source)
        || settled.has_turn_options != expected_has_options
        || settled.target != expected.target
    {
        return Err(StoreError::Corrupt(
            "mailbox settled projection differs from canonical controls".into(),
        ));
    }
    Ok(())
}

#[derive(Default)]
struct ActivationProjection {
    expected: BTreeMap<SessionId, StoreActiveActivation>,
}

impl ActivationProjection {
    #[allow(clippy::too_many_lines)]
    fn apply(&mut self, header: &SessionHeader, record: &AgentControlRecord) -> Result<()> {
        let session_id = header.session_id().clone();
        let Self { expected } = self;
        match record.body() {
            AgentControlRecordBody::ProgramCompletionReserved {
                activation_id,
                run_id,
                ordinal,
            } => {
                rsi_agent_store_protocol::validate_program_completion_sink(
                    header, run_id, *ordinal,
                )
                .map_err(|error| StoreError::Corrupt(error.to_string()))?;
                let active = expected
                    .get_mut(&session_id)
                    .ok_or_else(|| StoreError::Corrupt("program sink has no activation".into()))?;
                if active.activation_id != *activation_id
                    || active.completion_reserved_bytes.is_some()
                    || active.completion_to_program
                {
                    return Err(StoreError::Corrupt(
                        "program sink is already reserved or mismatched".into(),
                    ));
                }
                active.completion_to_program = true;
            }
            AgentControlRecordBody::ActivationStarted {
                activation_id,
                parent_session_id,
                root_session_id,
                path,
            } => {
                rsi_agent_store_protocol::validate_activation_lineage(
                    header,
                    root_session_id,
                    parent_session_id.as_ref(),
                    path,
                )
                .map_err(|error| StoreError::Corrupt(error.to_string()))?;
                if expected
                    .insert(
                        session_id,
                        StoreActiveActivation {
                            activation_id: activation_id.clone(),
                            parent_session_id: parent_session_id.clone(),
                            turn_id: None,
                            phase: StoreActivationPhase::Running,
                            completion_reserved_bytes: None,
                            completion_to_program: false,
                        },
                    )
                    .is_some()
                {
                    return Err(StoreError::Corrupt(
                        "canonical activation start overlaps an active activation".into(),
                    ));
                }
            }
            AgentControlRecordBody::MessageClaimed {
                activation_id,
                turn_id,
                ..
            } => {
                let active = expected.get_mut(&session_id).ok_or_else(|| {
                    StoreError::Corrupt("canonical claim has no active activation".into())
                })?;
                if active.activation_id != *activation_id
                    || active
                        .turn_id
                        .as_ref()
                        .is_some_and(|active_turn| active_turn != turn_id)
                {
                    return Err(StoreError::Corrupt(
                        "canonical claim disagrees with active activation".into(),
                    ));
                }
                active.turn_id.get_or_insert_with(|| turn_id.clone());
            }
            AgentControlRecordBody::ActivationWaitingForDescendants { activation_id } => {
                let active = expected.get_mut(&session_id).ok_or_else(|| {
                    StoreError::Corrupt("canonical wait has no active activation".into())
                })?;
                if active.activation_id != *activation_id
                    || active.phase != StoreActivationPhase::Running
                {
                    return Err(StoreError::Corrupt(
                        "canonical wait disagrees with active activation".into(),
                    ));
                }
                active.phase = StoreActivationPhase::WaitingForDescendants;
            }
            AgentControlRecordBody::CompletionReserved {
                activation_id,
                parent_session_id,
                maximum_bytes,
            } => {
                let active = expected.get_mut(&session_id).ok_or_else(|| {
                    StoreError::Corrupt("canonical reservation has no active activation".into())
                })?;
                if active.activation_id != *activation_id
                    || active.parent_session_id.as_ref() != Some(parent_session_id)
                    || active.completion_reserved_bytes.is_some()
                    || active.completion_to_program
                {
                    return Err(StoreError::Corrupt(
                        "canonical reservation disagrees with active activation".into(),
                    ));
                }
                active.completion_reserved_bytes = Some(*maximum_bytes);
            }
            AgentControlRecordBody::ActivationSettled { activation_id, .. } => {
                let active = expected.get(&session_id).ok_or_else(|| {
                    StoreError::Corrupt("canonical settlement has no active activation".into())
                })?;
                if active.activation_id != *activation_id {
                    return Err(StoreError::Corrupt(
                        "canonical settlement disagrees with active activation".into(),
                    ));
                }
                expected.remove(&session_id);
            }
            AgentControlRecordBody::WaitParked {
                activation_id,
                turn_id,
                ..
            } => {
                let active = expected.get_mut(&session_id).ok_or_else(|| {
                    StoreError::Corrupt("canonical parked wait has no activation".into())
                })?;
                if active.activation_id != *activation_id
                    || active.turn_id.as_ref() != Some(turn_id)
                    || active.phase != StoreActivationPhase::Running
                {
                    return Err(StoreError::Corrupt(
                        "canonical parked wait disagrees with its activation".into(),
                    ));
                }
                active.phase = StoreActivationPhase::Parked;
            }
            AgentControlRecordBody::WaitResumed {
                activation_id,
                turn_id,
                ..
            } => {
                let active = expected.get_mut(&session_id).ok_or_else(|| {
                    StoreError::Corrupt("canonical resumed wait has no activation".into())
                })?;
                if active.activation_id != *activation_id
                    || active.turn_id.as_ref() != Some(turn_id)
                    || active.phase != StoreActivationPhase::Parked
                {
                    return Err(StoreError::Corrupt(
                        "canonical resumed wait disagrees with its activation".into(),
                    ));
                }
                active.phase = StoreActivationPhase::Running;
            }
            AgentControlRecordBody::MessageAccepted {
                bound_turn_id: Some(bound),
                ..
            } => {
                if !expected.get(&session_id).is_some_and(|active| {
                    active.turn_id.as_ref() == Some(bound)
                        && matches!(
                            active.phase,
                            StoreActivationPhase::Running | StoreActivationPhase::Parked
                        )
                }) {
                    return Err(StoreError::Corrupt(
                        "canonical steering binding has no current activation Turn".into(),
                    ));
                }
            }
            AgentControlRecordBody::MessageAccepted {
                bound_turn_id: None,
                ..
            }
            | AgentControlRecordBody::MessagePromoted { .. }
            | AgentControlRecordBody::MessageDiscarded { .. }
            | AgentControlRecordBody::TurnBoundaryRecorded { .. }
            | AgentControlRecordBody::DomainStateCommitted { .. }
            | AgentControlRecordBody::MessageSuccessor { .. }
            | AgentControlRecordBody::QueueMutationRecorded { .. }
            | AgentControlRecordBody::ProgramRun { .. }
            | AgentControlRecordBody::WorkspaceChangesRecorded { .. }
            | AgentControlRecordBody::MessageFeedbackChanged { .. }
            | AgentControlRecordBody::WorkingDirectoryChanged { .. }
            | AgentControlRecordBody::InboxPaused
            | AgentControlRecordBody::InboxResumed => {}
        }
        Ok(())
    }

    fn finish(self, connection: &Connection, selected: &SessionId) -> Result<()> {
        let Self { expected } = self;
        let mut actual = BTreeMap::new();
        let raw = {
            let mut stmt = connection
                .prepare_cached(
                    "SELECT CASE WHEN octet_length(payload) <= ?2 THEN payload END
                     FROM store_records WHERE record_key = ?1",
                )
                .map_err(sql_error)?;
            stmt.query_row(
                params![
                    catalog_records::aa_key(selected.as_str()),
                    i64::try_from(catalog_records::MAXIMUM_RECORD_PAYLOAD_BYTES)
                        .expect("bounded active activation payload")
                ],
                |row| optional_text(row, 0, catalog_records::MAXIMUM_RECORD_PAYLOAD_BYTES),
            )
            .optional()
            .map_err(sql_error)?
        };
        if let Some(raw) = raw {
            let rec = catalog_records::ActiveActivationRecord::decode(raw.as_deref())?;
            let phase = match rec.ph.as_str() {
                "running" => StoreActivationPhase::Running,
                "parked" => StoreActivationPhase::Parked,
                "waiting" => StoreActivationPhase::WaitingForDescendants,
                _ => {
                    return Err(StoreError::Corrupt(
                        "active activation phase is invalid".into(),
                    ));
                }
            };
            let active = StoreActiveActivation {
                activation_id: rsi_agent_session_protocol::ActivationId::new(rec.a)
                    .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                parent_session_id: rec
                    .p
                    .map(SessionId::new)
                    .transpose()
                    .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                turn_id: rec
                    .t
                    .map(TurnId::new)
                    .transpose()
                    .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                phase,
                completion_to_program: rec.prog,
                completion_reserved_bytes: rec.rb,
            };
            actual.insert(selected.clone(), active);
        }
        if actual != expected {
            return Err(StoreError::Corrupt(
                "active activation index differs from canonical controls".into(),
            ));
        }
        Ok(())
    }
}

#[allow(clippy::too_many_lines)]
fn validate_canonical_facts(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    observer: &mut impl CanonicalObserver,
) -> Result<u64> {
    session_log::verify_session_log_file(
        root,
        connection,
        session_id,
        state.log_bytes,
        &state.index.segments,
    )?;

    let session_meta = catalog_records::read_session_meta(connection, session_id.as_str())?
        .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
    if let Some(ck) = &session_meta.ck {
        let path = session_log::session_checkpoint_path(root, session_id, ck.generation);
        let (_, meta) = cas::open_cas_file(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                StoreError::Corrupt("missing session checkpoint file".into())
            } else if error.kind() == std::io::ErrorKind::InvalidData {
                StoreError::Corrupt(error.to_string())
            } else {
                io_error(error)
            }
        })?;
        if meta.len() != ck.enc {
            return Err(StoreError::Corrupt(
                "session checkpoint file length differs from catalog metadata".into(),
            ));
        }
    }
    let indexed_title = session_meta.t;

    let mut activity = rsi_agent_store_protocol::ActivityProjection::default();
    let mut prompt_title = None;
    let mut next_sequence = 1_u64;
    let mut previous_command = None;
    let mut observed_commands = Vec::new();
    let mut observed_turn_effects: BTreeMap<usize, BTreeMap<String, u8>> = BTreeMap::new();
    let mut observed_conv_intents = Vec::new();
    let mut observed_comp_intents = Vec::new();

    session_log::stream_merged_facts(root, connection, session_id, state, |fact| {
        observer.checkpoint()?;
        if fact.seq() != next_sequence {
            return Err(StoreError::Corrupt(
                "session Fact sequence differs from its contiguous durable row".into(),
            ));
        }
        if let Some((role, turn_id)) = rsi_agent_store_protocol::store_fact_turn_role(fact.body()) {
            let (turn_ord, turn) = state.index.find_turn(turn_id.as_str()).ok_or_else(|| {
                StoreError::Corrupt("canonical Fact references unindexed Turn".into())
            })?;
            match role {
                StoreFactTurnRole::Acceptance if turn.accepted_seq != fact.seq() => {
                    return Err(StoreError::Corrupt(
                        "TurnAccepted disagrees with turn index".into(),
                    ));
                }
                StoreFactTurnRole::Terminal if turn.terminal_seq != Some(fact.seq()) => {
                    return Err(StoreError::Corrupt(
                        "TurnTerminal disagrees with turn index".into(),
                    ));
                }
                StoreFactTurnRole::Event
                    if fact.seq() <= turn.accepted_seq
                        || turn.terminal_seq.is_some_and(|tseq| fact.seq() >= tseq) =>
                {
                    return Err(StoreError::Corrupt(
                        "Turn event lies outside its indexed Turn interval".into(),
                    ));
                }
                _ => {}
            }
            if let Some((bit, effect_id)) = session_log::model_effect_bit(fact.body()) {
                let slot = observed_turn_effects
                    .entry(turn_ord)
                    .or_default()
                    .entry(effect_id.to_owned())
                    .or_insert(0);
                if (*slot & bit) != 0 {
                    return Err(StoreError::Corrupt(
                        "duplicate model effect coordinate in Fact stream".into(),
                    ));
                }
                *slot |= bit;
            }
        }
        match session_log::intent_purpose(fact.body()) {
            Some("conversation") => observed_conv_intents.push(fact.seq()),
            Some("context_compaction") => observed_comp_intents.push(fact.seq()),
            _ => {}
        }
        previous_command = match fact.body() {
            SessionFactBody::ManualCompaction {
                command_id,
                effect_id,
                event,
            } => {
                let valid = match event {
                    rsi_agent_session_protocol::ManualCompactionEvent::Prepared(prepared) => {
                        &prepared.plan.session == session_id
                    }
                    _ => previous_command.as_ref().is_some_and(
                        |(command, effect, stage): &(
                            rsi_agent_session_protocol::DomainRequestId,
                            rsi_agent_session_protocol::EffectId,
                            &'static str,
                        )| {
                            command == command_id
                                && effect == effect_id
                                && Some(*stage) == event.predecessor()
                        },
                    ),
                };
                if !valid {
                    return Err(StoreError::Corrupt(
                        "invalid standalone compaction boundary".into(),
                    ));
                }
                observed_commands.push(session_log::IndexedCommandFact {
                    command_id: command_id.to_string(),
                    stage: event.stage().to_owned(),
                    effect_id: effect_id.to_string(),
                    seq: fact.seq(),
                });
                Some((command_id.clone(), effect_id.clone(), event.stage()))
            }
            _ => None,
        };
        observer.fact(session_id, &fact)?;
        if prompt_title.is_none() {
            prompt_title = rsi_agent_store_protocol::prompt_title(fact.body());
        }
        activity.observe_fact(&fact);
        next_sequence = next_sequence.checked_add(1).ok_or_else(|| {
            StoreError::Corrupt("session Fact sequence overflowed during audit".into())
        })?;
        Ok(())
    })?;
    if next_sequence - 1 != state.durable_seq {
        return Err(StoreError::Corrupt(
            "session Fact stream length differs from durable_seq".into(),
        ));
    }
    if observed_commands != state.index.command_facts {
        return Err(StoreError::Corrupt(
            "command_facts index differs from canonical Fact stream".into(),
        ));
    }
    if observed_conv_intents != state.index.conversation_intents
        || observed_comp_intents != state.index.compaction_intents
    {
        return Err(StoreError::Corrupt(
            "model intent purpose index differs from canonical Fact stream".into(),
        ));
    }
    for (ord, turn) in state.index.turns.iter().enumerate() {
        let observed = observed_turn_effects.remove(&ord).unwrap_or_default();
        if observed != turn.model_effects {
            return Err(StoreError::Corrupt(
                "turn model_effects index differs from canonical Fact stream".into(),
            ));
        }
    }
    if indexed_title != prompt_title {
        return Err(StoreError::Corrupt(
            "prompt title differs from the canonical Fact stream".into(),
        ));
    }
    Ok(activity.latest())
}

/// Canonical replay results consumed by online projection and offline audit.
#[derive(Debug)]
pub(super) struct ControlReplaySummary {
    pub(super) activity_ms: u64,
}

#[allow(clippy::too_many_lines)]
fn validate_agent_indexes_observed(
    root: &Path,
    connection: &Connection,
    session: &StoreRecentSession,
    state: &SessionLogState,
    observer: &mut impl CanonicalObserver,
) -> Result<ControlReplaySummary> {
    let header = &session.header;
    let selected = header.session_id();
    let mut mailbox = MailboxProjection::default();
    let mut activation = ActivationProjection::default();
    let mut domains = super::domain::Projection::default();
    let mut programs = super::program::Projection::default();
    let mut decoded = 0_u64;
    let mut previous_anchor = 0_u64;
    let mut activity = rsi_agent_store_protocol::ActivityProjection::default();
    let mut terminals = 0_u64;
    let mut queue_receipts = 0_usize;
    let mut feedback_changes = 0_usize;
    let mut last_settled_control_seq = 0_u64;
    let mut inbox_paused = false;
    let mut directory_control_seq = None;
    let mut working_directory = None;
    let mut successor_link: Option<AgentControlRecord> = None;
    let mut expected_activation_controls: BTreeMap<String, Vec<u64>> = BTreeMap::new();

    for seg in &state.index.segments {
        for meta in &seg.controls {
            if meta.encoded_bytes() == 0 || meta.encoded_bytes() > MAXIMUM_STORE_CONTROL_PAGE_BYTES
            {
                return Err(StoreError::Corrupt(
                    "Agent control exceeds encoded bytes bound".into(),
                ));
            }
        }
    }
    for meta in &state.index.tail.controls {
        if meta.encoded_bytes() == 0 || meta.encoded_bytes() > MAXIMUM_STORE_CONTROL_PAGE_BYTES {
            return Err(StoreError::Corrupt(
                "Agent control exceeds encoded bytes bound".into(),
            ));
        }
    }

    session_log::stream_merged_controls(
        root,
        connection,
        selected,
        state,
        |record, anchor, bytes| {
            if !matches!(
                record.body(),
                AgentControlRecordBody::DomainStateCommitted { .. }
            ) && bytes > MAXIMUM_SESSION_FACT_BYTES
            {
                return Err(StoreError::Corrupt(format!(
                    "Agent control record exceeds {MAXIMUM_SESSION_FACT_BYTES} encoded bytes"
                )));
            }
            observer.checkpoint()?;
            decoded += 1;
            activity.observe_control(&record);
            match record.body() {
                AgentControlRecordBody::InboxPaused => inbox_paused = true,
                AgentControlRecordBody::WorkingDirectoryChanged { cwd } => {
                    if header.coordinates().location()
                        != &rsi_agent_session_protocol::ExecutionLocation::Local
                    {
                        return Err(StoreError::Corrupt(
                            "working-directory change in a remote Session".into(),
                        ));
                    }
                    directory_control_seq = std::num::NonZeroU64::new(record.seq());
                    working_directory = Some(cwd.clone());
                }
                AgentControlRecordBody::InboxResumed => inbox_paused = false,
                _ => {}
            }
            #[cfg(test)]
            CONTROL_DECODES.set(CONTROL_DECODES.get() + 1);
            #[cfg(any(test, feature = "test-support"))]
            CONTROL_OBSERVER.with(|scope| {
                if let Some(counter) = &*scope.borrow() {
                    counter.fetch_add(1, Ordering::Relaxed);
                }
            });
            if decoded > session.durable_control_seq || record.seq() != decoded {
                return Err(StoreError::Corrupt(
                    "control sequence differs from its canonical row or durable watermark".into(),
                ));
            }
            if anchor < previous_anchor || anchor > session.durable_fact_seq {
                return Err(StoreError::Corrupt(
                    "control Fact anchors are inconsistent".into(),
                ));
            }
            previous_anchor = anchor;
            if let AgentControlRecordBody::MessageFeedbackChanged { change } = record.body() {
                feedback_changes += 1;
                super::feedback::validate_change_replay(
                    root, connection, selected, state, change, decoded, anchor,
                )
                .map_err(|error| StoreError::Corrupt(error.to_string()))?;
            }
            if validate_terminal_control(&state.index, &record)? {
                terminals += 1;
            }
            if rsi_agent_store_protocol::needs_program_graph(record.body()) {
                rsi_agent_store_protocol::validate_program_graph(
                    &super::program_graph::Graph { root, connection },
                    selected,
                    &record,
                )
                .map_err(|error| StoreError::Corrupt(error.to_string()))?;
            }
            if let AgentControlRecordBody::QueueMutationRecorded { receipt } = record.body() {
                queue_receipts += 1;
                if super::queue::receipt_position(&state.index, &receipt.operation_id)
                    != Some(record.seq())
                {
                    return Err(StoreError::Corrupt(
                        "queue receipt index differs from canonical controls".into(),
                    ));
                }
                super::queue::validate_receipt_boundary(
                    root, connection, selected, state, &record,
                )?;
            }
            let slot = if matches!(
                record.body(),
                AgentControlRecordBody::MessageAccepted { .. }
            ) {
                Some(super::queue::acceptance_slot_from_link(
                    &record,
                    successor_link.as_ref(),
                )?)
            } else {
                None
            };
            mailbox.apply(root, connection, state, header, &record, slot.as_ref())?;
            match record.body() {
                AgentControlRecordBody::ProgramCompletionReserved { activation_id, .. } => {
                    expected_activation_controls
                        .entry(activation_id.as_str().to_owned())
                        .or_default()
                        .push(record.seq());
                }
                AgentControlRecordBody::ActivationSettled { activation_id, .. } => {
                    last_settled_control_seq = record.seq();
                    expected_activation_controls
                        .entry(activation_id.as_str().to_owned())
                        .or_default()
                        .push(record.seq());
                }
                _ => {}
            }
            activation.apply(header, &record)?;
            domains.apply(root, connection, selected, state, &record)?;
            programs.apply(selected, &record)?;
            observer.control(selected, &record)?;
            successor_link = matches!(
                record.body(),
                AgentControlRecordBody::MessageSuccessor { .. }
            )
            .then_some(record);
            Ok(())
        },
    )?;

    if decoded != session.durable_control_seq {
        return Err(StoreError::Corrupt(
            "session control watermark differs from its contiguous control stream".into(),
        ));
    }
    if state.index.activation_controls != expected_activation_controls {
        return Err(StoreError::Corrupt(
            "activation counterpart index differs from canonical controls".into(),
        ));
    }
    let session_meta = catalog_records::read_session_meta(connection, selected.as_str())?
        .ok_or_else(|| StoreError::NotFound(selected.to_string()))?;
    if session_meta.p != inbox_paused {
        return Err(StoreError::Corrupt(
            "inbox pause state differs from canonical controls".into(),
        ));
    }
    let expected_working_directory = match (directory_control_seq, working_directory) {
        (Some(seq), Some(cwd)) => Some(
            rsi_agent_store_protocol::WorkingDirectoryChange::new(
                header.coordinates().location(),
                seq.get(),
                cwd,
            )
            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
        ),
        (None, None) => None,
        _ => {
            return Err(StoreError::Corrupt(
                "working-directory projection differs from canonical controls".into(),
            ));
        }
    };
    if expected_working_directory != session.working_directory {
        return Err(StoreError::Corrupt(
            "working-directory projection differs from canonical controls".into(),
        ));
    }
    if last_settled_control_seq != session_meta.ls {
        return Err(StoreError::Corrupt(
            "last settlement sequence differs from canonical controls".into(),
        ));
    }
    let indexed_terminals = state
        .index
        .turns
        .iter()
        .filter(|turn| turn.terminal_seq.is_some())
        .count() as u64;
    if terminals != indexed_terminals {
        return Err(StoreError::Corrupt(
            "terminal index has no unique canonical control marker".into(),
        ));
    }
    if queue_receipts != super::queue::count(&state.index) {
        return Err(StoreError::Corrupt(
            "queue receipt index count differs".into(),
        ));
    }
    let indexed_feedback: usize = state.index.message_feedback.values().map(Vec::len).sum();
    if feedback_changes != indexed_feedback {
        return Err(StoreError::Corrupt(
            "message feedback index count differs".into(),
        ));
    }
    mailbox.finish(connection, selected, state)?;
    activation.finish(connection, selected)?;
    domains.finish(connection, selected, &state.index)?;
    programs.finish(connection, selected, state)?;
    Ok(ControlReplaySummary {
        activity_ms: activity.latest(),
    })
}

fn validate_terminal_control(index: &SessionIndex, record: &AgentControlRecord) -> Result<bool> {
    let AgentControlRecordBody::TurnBoundaryRecorded {
        turn_id,
        terminal_fact_seq,
    } = record.body()
    else {
        return Ok(false);
    };
    let matches = index.find_turn(turn_id.as_str()).is_some_and(|(_, turn)| {
        turn.terminal_seq == Some(*terminal_fact_seq)
            && turn.terminal_control_seq == Some(record.seq())
    });
    if !matches {
        return Err(StoreError::Corrupt(
            "terminal index differs from the canonical Fact/control boundary".into(),
        ));
    }
    Ok(true)
}
