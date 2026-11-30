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
    let mut version = pragma_user_version(connection)?;
    if may_initialize && version == 0 && user_tables(connection)?.is_empty() {
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let mut schema = EXPECTED_TABLES
            .iter()
            .map(|(_, sql)| *sql)
            .collect::<Vec<_>>()
            .join(";\n");
        for (_, sql) in EXPECTED_INDEXES {
            schema.push_str(";\n");
            schema.push_str(sql);
        }
        write!(
            &mut schema,
            ";\nPRAGMA user_version = {AGENT_STORE_SCHEMA_VERSION};"
        )
        .expect("writing to a String cannot fail");
        transaction.execute_batch(&schema).map_err(sql_error)?;
        transaction.commit().map_err(sql_error)?;
        version = AGENT_STORE_SCHEMA_VERSION;
    } else if version != AGENT_STORE_SCHEMA_VERSION {
        return Err(StoreError::SchemaMismatch {
            expected: AGENT_STORE_SCHEMA_VERSION,
            actual: version,
        });
    }
    validate_schema_shape(connection)?;
    Ok(version)
}

pub(super) fn validate_schema_shape(connection: &Connection) -> Result<()> {
    let expected = EXPECTED_TABLES
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect::<BTreeSet<_>>();
    let actual = user_tables(connection)?;
    if actual != expected {
        return Err(StoreError::Corrupt(
            "Store table set differs from its declared schema".into(),
        ));
    }
    for (table, expected_sql) in EXPECTED_TABLES {
        let observed_sql = connection
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |row| bounded_text(row, 0, expected_sql.len()),
            )
            .map_err(sql_error)?;
        if observed_sql != expected_sql {
            return Err(StoreError::Corrupt(format!(
                "SQLite table `{table}` does not match the exact schema"
            )));
        }
    }
    let expected_indexes = EXPECTED_INDEXES
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect::<BTreeSet<_>>();
    if user_indexes(connection)? != expected_indexes {
        return Err(StoreError::Corrupt(
            "SQLite schema contains missing or unexpected indexes".into(),
        ));
    }
    for (index, expected_sql) in EXPECTED_INDEXES {
        let observed_sql = connection
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'index' AND name = ?1",
                [index],
                |row| bounded_text(row, 0, expected_sql.len()),
            )
            .map_err(sql_error)?;
        if observed_sql != *expected_sql {
            return Err(StoreError::Corrupt(format!(
                "SQLite index `{index}` does not match the exact schema"
            )));
        }
    }
    let unexpected_triggers_or_views = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type IN ('trigger', 'view')",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map_err(sql_error)?;
    if unexpected_triggers_or_views != 0 {
        return Err(StoreError::Corrupt(
            "SQLite schema contains unexpected triggers or views".into(),
        ));
    }
    Ok(())
}

pub(super) fn pragma_user_version(connection: &Connection) -> Result<u32> {
    let version = connection
        .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
        .map_err(sql_error)?;
    u32::try_from(version).map_err(|_| StoreError::Corrupt("negative user_version".into()))
}

pub(super) fn user_tables(connection: &Connection) -> Result<BTreeSet<String>> {
    let mut statement = connection
        .prepare(
            "SELECT name FROM sqlite_master
             WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .map_err(sql_error)?;
    statement
        .query_map([], |row| bounded_text(row, 0, 256))
        .map_err(sql_error)?
        .collect::<std::result::Result<BTreeSet<_>, _>>()
        .map_err(sql_error)
}

pub(super) fn user_indexes(connection: &Connection) -> Result<BTreeSet<String>> {
    let mut statement = connection
        .prepare(
            "SELECT name FROM sqlite_master
             WHERE type = 'index' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .map_err(sql_error)?;
    statement
        .query_map([], |row| bounded_text(row, 0, 256))
        .map_err(sql_error)?
        .collect::<std::result::Result<BTreeSet<_>, _>>()
        .map_err(sql_error)
}

pub(super) fn validate_session(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
) -> Result<ControlReplaySummary> {
    validate_session_observed(root, connection, session_id, &mut Unobserved)
}

pub(super) fn validate_session_observed(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    observer: &mut impl CanonicalObserver,
) -> Result<ControlReplaySummary> {
    let session = read_session_summary(connection, session_id)?;
    let header = &session.header;
    observer.header(header)?;
    let mut state = session_log::load_any_session_log_state(connection, session_id)?;
    state.index = super::session_index_pages::load_merged_session_index(
        connection,
        session_id,
        &state.index,
    )?;
    rsi_agent_store_protocol::validate_program_header(
        &super::program_graph::Graph { root, connection },
        header,
    )
    .map_err(|error| StoreError::Corrupt(error.to_string()))?;

    validate_sha256("Fact-prefix digest", &state.fact_prefix_sha256)?;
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
    validate_agent_indexes_observed(root, connection, &session, &state, observer)
}

fn validate_session_lineage(connection: &Connection, header: &SessionHeader) -> Result<()> {
    let session_id = header.session_id();
    let node = connection
        .query_row(
            "SELECT root_session_id, parent_session_id, path_json, task_name, execution_owner_json
             FROM agent_nodes WHERE session_id = ?1",
            [session_id.as_str()],
            |row| {
                Ok((
                    bounded_text(row, 0, 256)?,
                    bounded_text(row, 1, 256)?,
                    bounded_text(
                        row,
                        2,
                        rsi_agent_session_protocol::AgentPath::MAXIMUM_JSON_BYTES,
                    )?,
                    bounded_text(row, 3, 256)?,
                    bounded_text(row, 4, super::MAXIMUM_INDEXED_EXECUTION_OWNER_BYTES)?,
                ))
            },
        )
        .optional()
        .map_err(sql_error)?;
    match (header.fork_origin(), node) {
        (None, None) => {}
        (Some(origin), Some((root, parent, path, task_name, owner)))
            if root == origin.root_session_id.as_str()
                && parent == origin.parent.session_id().as_str()
                && decode_json::<rsi_agent_session_protocol::AgentPath>("Agent path", &path)?
                    == origin.path
                && task_name == origin.task_name
                && Some(&decode_json::<rsi_agent_session_protocol::ExecutionOwner>(
                    "execution owner",
                    &owner,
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
    let active_parent = connection
        .query_row(
            "SELECT parent_session_id FROM active_activations WHERE session_id = ?1",
            [session_id.as_str()],
            |row| optional_text(row, 0, 256),
        )
        .optional()
        .map_err(sql_error)?;
    if let Some(parent) = active_parent
        && parent.as_deref()
            != header
                .fork_origin()
                .map(|origin| origin.parent.session_id().as_str())
    {
        return Err(StoreError::Corrupt(
            "active activation parent disagrees with Header lineage".into(),
        ));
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
    pub(super) static READY_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static CONTROL_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static HEADER_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn header_projection() -> String {
    format!(
        "created_at_ms, durable_seq,
         length(CAST(header_json AS BLOB)),
         CASE WHEN length(CAST(header_json AS BLOB)) <= {MAXIMUM_SESSION_HEADER_BYTES}
              THEN header_json END,
         control_seq, coordinates_key, last_activity_ms, directory_control_seq,
         working_directory"
    )
}

pub(super) struct HeaderRow {
    directory_control_seq: i64,
    working_directory: Option<String>,
    created_at_ms: i64,
    durable_seq: i64,
    header_encoded_len: i64,
    header_json: Option<String>,
    control_seq: i64,
    coordinates_key: String,
    last_activity_ms: i64,
}

pub(super) fn read_header_projection(
    row: &rusqlite::Row<'_>,
    offset: usize,
) -> rusqlite::Result<HeaderRow> {
    Ok(HeaderRow {
        directory_control_seq: row.get(offset + 7)?,
        working_directory: optional_text(
            row,
            offset + 8,
            rsi_agent_session_protocol::MAXIMUM_WORKSPACE_PATH_BYTES,
        )?,
        created_at_ms: row.get(offset)?,
        durable_seq: row.get(offset + 1)?,
        header_encoded_len: row.get(offset + 2)?,
        header_json: row.get(offset + 3)?,
        control_seq: row.get(offset + 4)?,
        coordinates_key: bounded_text(row, offset + 5, 128 * 1024)?,
        last_activity_ms: row.get(offset + 6)?,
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
    let mut statement = connection
        .prepare(&format!(
            "SELECT {} FROM sessions WHERE session_id = ?1",
            header_projection()
        ))
        .map_err(sql_error)?;
    read_selected_header(&mut statement, session_id)
}

pub(super) fn live_headers(connection: &Connection) -> Result<rusqlite::CachedStatement<'_>> {
    static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!(
            "SELECT {} FROM sessions WHERE session_id = ?1
         AND NOT EXISTS (SELECT 1 FROM session_tombstones WHERE session_id = ?1)",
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
        directory_control_seq,
        working_directory,
        created_at_ms,
        durable_seq,
        header_encoded_len,
        header_json,
        control_seq,
        coordinates_key,
        last_activity_ms,
    } = row;
    let durable_seq = decode_u64("durable sequence", durable_seq)?;
    let control_seq = decode_u64("durable control sequence", control_seq)?;
    let directory_control_seq = decode_u64("directory change", directory_control_seq)?;
    let last_activity_ms = decode_u64("activity timestamp", last_activity_ms)?;
    let header: SessionHeader = super::cas::decode_projected_json(
        "session header",
        (header_encoded_len, header_json),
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
    if directory_control_seq > control_seq
        || (directory_control_seq == 0) != working_directory.is_none()
    {
        return Err(StoreError::Corrupt(
            "invalid working-directory control position".into(),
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
        working_directory: working_directory
            .map(|cwd| {
                rsi_agent_store_protocol::WorkingDirectoryChange::new(
                    &header,
                    directory_control_seq,
                    cwd,
                )
            })
            .transpose()
            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
        header,
        last_activity_ms,
        durable_fact_seq: durable_seq,
        durable_control_seq: control_seq,
    })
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
        match (
            turn.terminal_seq,
            turn.terminal_prefix_sha256.as_deref(),
            turn.terminal_control_seq,
        ) {
            (None, None, None) => {
                expected_open.push((turn.accepted_seq, turn.turn_id.clone()));
            }
            (Some(tseq), Some(digest), Some(cseq)) => {
                validate_sha256("terminal-prefix digest", digest)?;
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

    let mut stmt = connection
        .prepare(
            "SELECT accepted_seq, turn_id FROM open_turns WHERE session_id = ?1 ORDER BY accepted_seq",
        )
        .map_err(sql_error)?;
    let actual_open: Vec<(u64, String)> = stmt
        .query_map([session_id.as_str()], |row| {
            Ok((row.get::<_, i64>(0)?, bounded_text(row, 1, 256)?))
        })
        .map_err(sql_error)?
        .map(|row| {
            let (seq, id) = row.map_err(sql_error)?;
            Ok((decode_u64("open-turn acceptance", seq)?, id))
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
            "SELECT 1 FROM agent_nodes
             GROUP BY root_session_id HAVING COUNT(*) >= ?1 LIMIT 1",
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
            let controls = validate_session_observed(root, connection, session_id, observer)?;
            let facts = validate_canonical_fact_prefix(root, connection, session_id, observer)?;
            let (created, activity) = connection
                .query_row(
                    "SELECT created_at_ms, last_activity_ms FROM sessions WHERE session_id = ?1",
                    [session_id.as_str()],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
                )
                .map_err(sql_error)?;
            if decode_u64("activity timestamp", activity)?
                != decode_u64("creation timestamp", created)?
                    .max(facts)
                    .max(controls.activity_ms)
            {
                return Err(StoreError::Corrupt(
                    "activity index differs from canonical records".into(),
                ));
            }
        }
        cursor = page.last().cloned();
    }
    let mut expected_total_pages = 0_u64;
    {
        let mut stmt = connection
            .prepare(
                "SELECT CASE WHEN octet_length(session_index) <= ?1 THEN session_index END
                 FROM sessions",
            )
            .map_err(sql_error)?;
        let mut rows = stmt
            .query([i64::try_from(session_log::MAXIMUM_SESSION_INDEX_BLOB_BYTES)
                .expect("bounded session_index")])
            .map_err(sql_error)?;
        while let Some(row) = rows.next().map_err(sql_error)? {
            let blob = row
                .get::<_, Option<Vec<u8>>>(0)
                .map_err(sql_error)?
                .ok_or_else(|| StoreError::Corrupt("session_index exceeds byte bound".into()))?;
            let idx = session_log::decode_session_index(&blob)?;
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

pub(super) fn session_id_page(
    connection: &Connection,
    after: Option<&SessionId>,
) -> Result<Vec<SessionId>> {
    let projection =
        "SELECT CASE WHEN length(CAST(session_id AS BLOB)) <= ?1 THEN session_id END FROM sessions";
    let sql = if after.is_some() {
        format!(
            "{projection} WHERE NOT EXISTS(SELECT 1 FROM session_tombstones t WHERE t.session_id=sessions.session_id) AND session_id > ?2 ORDER BY session_id LIMIT 256"
        )
    } else {
        format!(
            "{projection} WHERE NOT EXISTS(SELECT 1 FROM session_tombstones t WHERE t.session_id=sessions.session_id) ORDER BY session_id LIMIT 256"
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
    accepted_messages: u64,
    settled_checked: usize,
    expected_messages: BTreeMap<(SessionId, MessageId), StoreAgentMessage>,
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
            accepted_messages,
            settled_checked,
            expected_messages,
        } = self;
        match record.body() {
            AgentControlRecordBody::MessageSuccessor { predecessor_id, .. } => {
                let mut predecessor = expected_messages
                    .remove(&(session_id.clone(), predecessor_id.clone()))
                    .ok_or_else(|| {
                        StoreError::Corrupt("queue predecessor is not pending".into())
                    })?;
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
                validate_indexed_message(root, connection, session_id, state, &predecessor)?;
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
                *accepted_messages = accepted_messages.checked_add(1).ok_or_else(|| {
                    StoreError::Corrupt("canonical mailbox count overflowed".into())
                })?;
                if expected_messages
                    .insert(
                        (session_id.clone(), message.message_id.clone()),
                        StoreAgentMessage {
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
                    )
                    .is_some()
                {
                    return Err(StoreError::Corrupt(
                        "canonical controls repeat a mailbox message identity".into(),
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
                let expected = expected_messages
                    .get_mut(&(session_id.clone(), message_id.clone()))
                    .ok_or_else(|| {
                        StoreError::Corrupt("canonical claim has no accepted message".into())
                    })?;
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
                let expected = expected_messages
                    .get_mut(&(session_id.clone(), message_id.clone()))
                    .ok_or_else(|| {
                        StoreError::Corrupt("canonical promotion has no accepted message".into())
                    })?;
                if !matches!(expected.state, StoreAgentMessageState::Pending)
                    || expected.target != MessageTarget::NextStep
                    || expected.wake_required
                    || !expected.permits_promotion()
                {
                    return Err(StoreError::Corrupt(
                        "canonical promotion requires eligible pending next-Step input".into(),
                    ));
                }
                expected.target = MessageTarget::NextTurn;
                expected.wake_required = true;
            }
            AgentControlRecordBody::MessageDiscarded { message_id, reason } => {
                let expected = expected_messages
                    .get_mut(&(session_id.clone(), message_id.clone()))
                    .ok_or_else(|| {
                        StoreError::Corrupt("canonical discard has no accepted message".into())
                    })?;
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
                .remove(&(session_id.clone(), message_id.clone()))
                .expect("validated closing message");
            validate_indexed_message(root, connection, session_id, state, &expected)?;
            *settled_checked += 1;
        }
        if expected_messages.len() > rsi_agent_session_protocol::MAXIMUM_PENDING_AGENT_MESSAGES {
            return Err(StoreError::Corrupt(
                "canonical pending mailbox exceeds its count bound".into(),
            ));
        }
        Ok(())
    }

    fn finish(
        self,
        root: &Path,
        connection: &Connection,
        selected: &SessionId,
        state: &SessionLogState,
    ) -> Result<()> {
        let Self {
            accepted_messages,
            settled_checked,
            expected_messages,
        } = self;

        for ((session_id, _), expected) in expected_messages {
            validate_indexed_message(root, connection, &session_id, state, &expected)?;
        }
        if state.index.settled_messages.len() != settled_checked {
            return Err(StoreError::Corrupt(
                "settled mailbox index cardinality differs from canonical controls".into(),
            ));
        }
        let pending_count = connection
            .query_row(
                "SELECT COUNT(*) FROM pending_messages WHERE session_id = ?1",
                [selected.as_str()],
                |row| row.get::<_, i64>(0),
            )
            .map_err(sql_error)
            .and_then(|count| decode_u64("indexed pending mailbox count", count))?;
        let total = pending_count
            .checked_add(state.index.settled_messages.len() as u64)
            .ok_or_else(|| StoreError::Corrupt("mailbox count overflow".into()))?;
        if total != accepted_messages {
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
    _root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    expected: &StoreAgentMessage,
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
        let matches: Option<bool> = connection
            .query_row(
                "SELECT message_source = ?3 AND root_session_id = ?4 AND target = ?5
                    AND wake_required = ?6 AND accepted_control_seq = ?7
                    AND delivery = ?8 AND bound_turn_id IS ?9
                    AND accepted_timestamp_ms = ?10 AND queue_slot_id = ?11
                    AND queue_timestamp_ms = ?12 AND queue_control_seq = ?13
                    AND has_turn_options = ?14 AND command_key IS ?15
                 FROM pending_messages WHERE session_id = ?1 AND message_id = ?2",
                params![
                    session_id.as_str(),
                    expected.message.message_id.as_str(),
                    super::append::message_source_name(&expected.message.source),
                    expected.root_session_id.as_str(),
                    message_target_name(expected.target),
                    expected.wake_required,
                    sqlite_u64("acceptance control", expected.accepted_control_seq)?,
                    super::append::message_delivery_name(expected.delivery),
                    expected.bound_turn_id.as_ref().map(TurnId::as_str),
                    sqlite_u64("acceptance timestamp", expected.accepted_timestamp_ms)?,
                    expected.queue_slot.id.as_str(),
                    sqlite_u64("queue timestamp", expected.queue_slot.timestamp_ms)?,
                    sqlite_u64("queue control", expected.queue_slot.control_seq)?,
                    expected_has_options,
                    command_key,
                ],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        if matches != Some(true) {
            return Err(StoreError::Corrupt(
                "mailbox pending index projection differs from canonical controls".into(),
            ));
        }
        return Ok(());
    }

    let pending_exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pending_messages WHERE session_id = ?1 AND message_id = ?2)",
            params![session_id.as_str(), expected.message.message_id.as_str()],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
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
        || settled.target != message_target_name(expected.target)
        || settled.wake_required != expected.wake_required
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
        let mut statement = connection
            .prepare(
                "SELECT session_id, activation_id, parent_session_id, turn_id, phase,
                    completion_reserved_bytes, completion_to_program
             FROM active_activations WHERE session_id = ?1",
            )
            .map_err(sql_error)?;
        let rows = statement
            .query_map([selected.as_str()], |row| {
                Ok((
                    bounded_text(row, 0, 256)?,
                    bounded_text(row, 1, 256)?,
                    optional_text(row, 2, 256)?,
                    optional_text(row, 3, 256)?,
                    bounded_text(row, 4, 32)?,
                    row.get::<_, Option<i64>>(5)?,
                    row.get::<_, bool>(6)?,
                ))
            })
            .map_err(sql_error)?;
        for row in rows {
            let row = row.map_err(sql_error)?;
            let session_id =
                SessionId::new(row.0).map_err(|error| StoreError::Corrupt(error.to_string()))?;
            let phase = match row.4.as_str() {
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
                activation_id: rsi_agent_session_protocol::ActivationId::new(row.1)
                    .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                parent_session_id: row
                    .2
                    .map(SessionId::new)
                    .transpose()
                    .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                turn_id: row
                    .3
                    .map(TurnId::new)
                    .transpose()
                    .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                phase,
                completion_to_program: row.6,
                completion_reserved_bytes: row
                    .5
                    .map(|value| decode_u64("completion reservation", value))
                    .transpose()?,
            };
            if actual.insert(session_id, active).is_some() {
                return Err(StoreError::Corrupt(
                    "active activation index repeats a session".into(),
                ));
            }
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
pub(super) fn validate_canonical_fact_prefix(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    observer: &mut impl CanonicalObserver,
) -> Result<u64> {
    let mut state = session_log::load_any_session_log_state(connection, session_id)?;
    state.index = super::session_index_pages::load_merged_session_index(
        connection,
        session_id,
        &state.index,
    )?;
    session_log::verify_session_log_file(
        root,
        session_id,
        &state.header_json,
        state.log_bytes,
        &state.index.segments,
    )?;

    let (ckpt_gen, ckpt_encoded_bytes) = connection
        .query_row(
            "SELECT ckpt_gen, ckpt_encoded_bytes FROM sessions WHERE session_id = ?1",
            [session_id.as_str()],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?)),
        )
        .map_err(sql_error)?;
    let ckpt_gen = decode_u64("checkpoint generation", ckpt_gen)?;
    if ckpt_gen > 0 {
        let expected_len = ckpt_encoded_bytes
            .ok_or_else(|| StoreError::Corrupt("missing checkpoint encoded length".into()))
            .and_then(|v| decode_u64("checkpoint encoded length", v))?;
        let path = session_log::session_checkpoint_path(root, session_id, ckpt_gen);
        let (_, meta) = cas::open_cas_file(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                StoreError::Corrupt("missing session checkpoint file".into())
            } else if error.kind() == std::io::ErrorKind::InvalidData {
                StoreError::Corrupt(error.to_string())
            } else {
                io_error(error)
            }
        })?;
        if meta.len() != expected_len {
            return Err(StoreError::Corrupt(
                "session checkpoint file length differs from catalog metadata".into(),
            ));
        }
    }

    let mut activity = rsi_agent_store_protocol::ActivityProjection::default();
    let mut digest = EMPTY_FACT_PREFIX_DIGEST;
    let mut next_sequence = 1_u64;
    let mut previous_command = None;
    let mut observed_commands = Vec::new();
    let mut observed_turn_effects: BTreeMap<usize, BTreeMap<String, u8>> = BTreeMap::new();
    let mut observed_conv_intents = Vec::new();
    let mut observed_comp_intents = Vec::new();

    session_log::stream_facts(
        root,
        connection,
        session_id,
        &state,
        |fact| {
            observer.checkpoint()?;
            if fact.seq() != next_sequence {
                return Err(StoreError::Corrupt(
                    "session Fact sequence differs from its contiguous durable row".into(),
                ));
            }
            if let Some((role, turn_id)) =
                rsi_agent_store_protocol::store_fact_turn_role(fact.body())
            {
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
            activity.observe_fact(&fact);
            digest = advance_fact_prefix_digest(digest, &fact).map_err(|error| {
                StoreError::Corrupt(format!("stored session Fact is invalid: {error}"))
            })?;
            if let SessionFactBody::TurnTerminal { turn_id, .. } = fact.body() {
                let (_, turn) = state.index.find_turn(turn_id.as_str()).ok_or_else(|| {
                    StoreError::Corrupt("terminal turn missing from index".into())
                })?;
                if turn.terminal_prefix_sha256.as_deref() != Some(&hex::encode(digest)) {
                    return Err(StoreError::Corrupt(
                        "terminal-prefix digest differs from the canonical Fact stream".into(),
                    ));
                }
            }
            next_sequence = next_sequence.checked_add(1).ok_or_else(|| {
                StoreError::Corrupt("session Fact sequence overflowed during audit".into())
            })?;
            Ok(())
        },
    )?;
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
    if hex::encode(digest) != state.fact_prefix_sha256 {
        return Err(StoreError::Corrupt(
            "Fact-prefix digest differs from the canonical Fact stream".into(),
        ));
    }
    Ok(activity.latest())
}

#[derive(Default)]
struct ReadyProjection {
    expected: BTreeMap<(String, String), (String, u64, u64, String)>,
    accepted_roots: BTreeMap<
        (String, String),
        (
            String,
            rsi_agent_session_protocol::MessageDelivery,
            u64,
            u64,
        ),
    >,
}

impl ReadyProjection {
    #[allow(clippy::too_many_lines)]
    fn apply(
        &mut self,
        selected: &SessionId,
        record: &AgentControlRecord,
        slot: Option<&rsi_agent_session_protocol::QueueSlot>,
    ) -> Result<()> {
        let session_id = selected.as_str();
        let Self {
            expected,
            accepted_roots,
        } = self;
        match record.body() {
            AgentControlRecordBody::MessageAccepted {
                message,
                delivery,
                bound_turn_id: _,
                root_session_id,
                target,
                wake_required,
            } => {
                let slot = slot.expect("canonical acceptance slot");
                let key = (session_id.to_owned(), message.message_id.to_string());
                if accepted_roots
                    .insert(
                        key.clone(),
                        (
                            root_session_id.to_string(),
                            *delivery,
                            slot.control_seq,
                            slot.timestamp_ms,
                        ),
                    )
                    .is_some()
                {
                    return Err(StoreError::Corrupt(
                        "ready-message source repeats one accepted identity".into(),
                    ));
                }
                if !wake_required {
                    return Ok(());
                }
                if expected
                    .insert(
                        key,
                        (
                            root_session_id.to_string(),
                            slot.control_seq,
                            slot.timestamp_ms,
                            message_target_name(*target).into(),
                        ),
                    )
                    .is_some()
                {
                    return Err(StoreError::Corrupt(
                        "ready-message source repeats one pending identity".into(),
                    ));
                }
            }
            AgentControlRecordBody::MessagePromoted { message_id } => {
                let key = (session_id.to_owned(), message_id.to_string());
                let root_session_id = accepted_roots.get(&key).ok_or_else(|| {
                    StoreError::Corrupt("ready promotion has no accepted message".into())
                })?;
                let (control_seq, timestamp_ms) =
                    if root_session_id.1 == rsi_agent_session_protocol::MessageDelivery::Steer {
                        (root_session_id.2, root_session_id.3)
                    } else {
                        (record.seq(), record.timestamp_ms())
                    };
                if expected
                    .insert(
                        key,
                        (
                            root_session_id.0.clone(),
                            control_seq,
                            timestamp_ms,
                            message_target_name(MessageTarget::NextTurn).into(),
                        ),
                    )
                    .is_some()
                {
                    return Err(StoreError::Corrupt(
                        "ready promotion repeats a waking message identity".into(),
                    ));
                }
            }
            AgentControlRecordBody::MessageSuccessor {
                predecessor_id: message_id,
                ..
            }
            | AgentControlRecordBody::MessageClaimed { message_id, .. }
            | AgentControlRecordBody::MessageDiscarded { message_id, .. } => {
                let key = (session_id.to_owned(), message_id.to_string());
                expected.remove(&key);
                accepted_roots.remove(&key);
            }
            AgentControlRecordBody::ActivationStarted { .. }
            | AgentControlRecordBody::ActivationWaitingForDescendants { .. }
            | AgentControlRecordBody::ActivationSettled { .. }
            | AgentControlRecordBody::WaitParked { .. }
            | AgentControlRecordBody::WaitResumed { .. }
            | AgentControlRecordBody::CompletionReserved { .. }
            | AgentControlRecordBody::TurnBoundaryRecorded { .. }
            | AgentControlRecordBody::DomainStateCommitted { .. }
            | AgentControlRecordBody::ProgramRun { .. }
            | AgentControlRecordBody::QueueMutationRecorded { .. }
            | AgentControlRecordBody::ProgramCompletionReserved { .. }
            | AgentControlRecordBody::WorkspaceChangesRecorded { .. }
            | AgentControlRecordBody::MessageFeedbackChanged { .. }
            | AgentControlRecordBody::WorkingDirectoryChanged { .. }
            | AgentControlRecordBody::InboxPaused
            | AgentControlRecordBody::InboxResumed => {}
        }
        Ok(())
    }

    fn finish(self, connection: &Connection, selected: &SessionId) -> Result<()> {
        let Self { expected, .. } = self;
        let mut statement = connection
            .prepare(
                "SELECT session_id, message_id, root_session_id, ready_control_seq, timestamp_ms, target
                 FROM ready_messages WHERE session_id = ?1 ORDER BY message_id COLLATE BINARY LIMIT ?2",
            )
            .map_err(sql_error)?;
        let lookahead = i64::try_from(expected.len() + 1).expect("ready projection is bounded");
        let mut rows = statement
            .query(params![selected.as_str(), lookahead])
            .map_err(sql_error)?;
        let mut expected = expected.into_iter();
        while let Some(row) = rows.next().map_err(sql_error)? {
            #[cfg(test)]
            READY_ROWS.set(READY_ROWS.get() + 1);
            let key = (
                bounded_text(row, 0, 256).map_err(sql_error)?,
                bounded_text(row, 1, 256).map_err(sql_error)?,
            );
            let value = (
                bounded_text(row, 2, 256).map_err(sql_error)?,
                decode_u64("ready control sequence", row.get(3).map_err(sql_error)?)?,
                decode_u64("ready timestamp", row.get(4).map_err(sql_error)?)?,
                bounded_text(row, 5, 16).map_err(sql_error)?,
            );
            if expected.next() != Some((key, value)) {
                return Err(StoreError::Corrupt(
                    "ready-message index differs from the canonical control streams".into(),
                ));
            }
        }
        if expected.next().is_some() {
            return Err(StoreError::Corrupt(
                "ready-message index differs from the canonical control streams".into(),
            ));
        }
        Ok(())
    }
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
    let mut ready = ReadyProjection::default();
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

    session_log::stream_controls(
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
                super::queue::validate_receipt_boundary(root, connection, selected, state, &record)?;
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
            ready.apply(selected, &record, slot.as_ref())?;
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
    let (indexed_settlement, indexed_pause) = connection
        .query_row(
            "SELECT last_settled_control_seq, inbox_paused FROM sessions WHERE session_id = ?1",
            [selected.as_str()],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?)),
        )
        .map_err(sql_error)?;
    if indexed_pause != inbox_paused {
        return Err(StoreError::Corrupt(
            "inbox pause state differs from canonical controls".into(),
        ));
    }
    let expected_working_directory = match (directory_control_seq, working_directory) {
        (Some(seq), Some(cwd)) => Some(
            rsi_agent_store_protocol::WorkingDirectoryChange::new(header, seq.get(), cwd)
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
    if last_settled_control_seq != decode_u64("last settlement sequence", indexed_settlement)? {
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
    mailbox.finish(root, connection, selected, state)?;
    ready.finish(connection, selected)?;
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
