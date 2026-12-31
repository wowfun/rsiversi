use super::blanks::BlankStore;
use super::catalog_records::{BorrowedSessionMeta, MAXIMUM_SESSION_META_BYTES};
use super::session_store::session_id_from_row;
use super::text::{borrowed_bytes, decoded_text, optional_borrowed_bytes};
use super::{
    Connection, Result, SessionId, SqliteStore, StoreError, decode_json, decode_u64, encode_json,
    sql_error, sqlite_u64,
};
use rsi_agent_session_protocol::{
    ExecutionCoordinates, ExecutionLocation, ExecutionTargetId, MAXIMUM_AGENT_IDENTIFIER_BYTES,
};
use rsi_agent_store_protocol::{
    ActivityScope, ExecutionLocations, MAXIMUM_ACTIVITY_SELECTION, MAXIMUM_ORDER_MEMBERS,
    StoreActivityCursor, StoreActivityCut, StoreActivityPage, StoreActivityRow, StoreOrderSeed,
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    fmt::{Arguments, Write},
    sync::LazyLock,
};

static CUT_SQL: LazyLock<String> = LazyLock::new(|| {
    selected_activity_sql(format_args!(
        "CASE WHEN sessions.session_id IS NOT NULL AND octet_length(sessions.meta_json) <= {MAXIMUM_SESSION_META_BYTES} THEN sessions.meta_json END,
         sessions.session_id IS NOT NULL,
         EXISTS(SELECT 1 FROM store_records WHERE record_key >= 'ot:' || requested.id || char(1) AND record_key < 'ot:' || requested.id || char(2))"
    ))
});
static SUMMARY_SQL: LazyLock<String> = LazyLock::new(|| {
    selected_activity_sql(format_args!(
        "sessions.session_id, sessions.coordinates_key,
         sessions.created_at_ms, sessions.last_activity_ms,
         CASE WHEN octet_length(sessions.meta_json) <= {MAXIMUM_SESSION_META_BYTES} THEN sessions.meta_json END"
    ))
});

fn selected_activity_sql(columns: Arguments<'_>) -> String {
    let mut sql = String::from("WITH requested(ordinal, id) AS (SELECT * FROM (VALUES (0,?2)");
    for ordinal in 1..MAXIMUM_ACTIVITY_SELECTION {
        write!(sql, ",({ordinal},?)").unwrap();
    }
    write!(
        sql,
        ") LIMIT +?1) SELECT {columns}
        FROM requested LEFT JOIN sessions ON sessions.session_id=requested.id
        AND NOT EXISTS(SELECT 1 FROM store_records WHERE record_key = 'st:' || requested.id)
        ORDER BY requested.ordinal"
    )
    .unwrap();
    sql
}

// The limit precedes the join, so unbound positions are never read.
fn activity_rows<'s, 'a>(
    statement: &'s mut rusqlite::Statement<'_>,
    ids: impl ExactSizeIterator<Item = &'a SessionId>,
) -> Result<rusqlite::Rows<'s>> {
    statement
        .raw_bind_parameter(
            1,
            i64::try_from(ids.len()).expect("bounded activity selection"),
        )
        .map_err(sql_error)?;
    for (i, id) in ids.enumerate() {
        statement
            .raw_bind_parameter(i + 2, id.as_str())
            .map_err(sql_error)?;
    }
    Ok(statement.raw_query())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactCoordinates<'a> {
    #[serde(borrow)]
    l: Cow<'a, str>,
    #[serde(borrow)]
    p: Cow<'a, str>,
}

fn location_key(location: &ExecutionLocation) -> Cow<'_, str> {
    match location {
        ExecutionLocation::Local => Cow::Borrowed("L"),
        ExecutionLocation::Ssh { target } => Cow::Owned(["S:", target.as_str()].concat()),
    }
}

pub(super) fn coordinates_key(coordinates: &ExecutionCoordinates) -> Result<String> {
    encode_json(
        "execution coordinates",
        &CompactCoordinates {
            l: location_key(coordinates.location()),
            p: Cow::Borrowed(coordinates.path()),
        },
    )
}

fn indexed_path<'a>(location: &ExecutionLocation, raw: &'a [u8]) -> Option<&'a [u8]> {
    let value = match location {
        ExecutionLocation::Local => raw.strip_prefix(br#"{"l":"L","p":""#),
        ExecutionLocation::Ssh { target } => raw
            .strip_prefix(br#"{"l":"S:"#)
            .and_then(|key| key.strip_prefix(target.as_str().as_bytes()))
            .and_then(|key| key.strip_prefix(br#"","p":""#)),
    };
    value?.strip_suffix(br#""}"#)
}

fn unescaped(path: &[u8]) -> bool {
    path.iter().all(|&b| b != b'\\' && b != b'"' && b >= 0x20)
}

// The index uses the canonical JSON text for equality. A reordered or
// whitespace-padded object would be missing from coordinate-filtered reads.
pub(super) fn coordinates_match(expected: &ExecutionCoordinates, raw: &[u8]) -> Result<bool> {
    let Some(path) = indexed_path(expected.location(), raw) else {
        return Ok(false);
    };
    let expected = expected.path();
    if unescaped(expected.as_bytes()) {
        return Ok(path == expected.as_bytes());
    }
    let quoted = encode_json("coordinate path", &expected)?;
    Ok(&quoted.as_bytes()[1..quoted.len() - 1] == path)
}

fn decode_coordinates_key(raw: &str) -> Result<ExecutionCoordinates> {
    let compact: CompactCoordinates<'_> = decode_json("indexed execution coordinates", raw)?;
    let location = if compact.l == "L" {
        ExecutionLocation::Local
    } else if let Some(target) = compact.l.strip_prefix("S:") {
        let target = ExecutionTargetId::parse(target)
            .map_err(|error| StoreError::Corrupt(format!("indexed execution location: {error}")))?;
        ExecutionLocation::Ssh { target }
    } else {
        return Err(StoreError::Corrupt(
            "indexed execution location has unsupported tag".into(),
        ));
    };
    ExecutionCoordinates::new(location, compact.p)
        .map_err(|error| StoreError::Corrupt(format!("indexed execution coordinates: {error}")))
}
fn compact_cut(blanks: &super::blanks::BlankView<'_>, id: SessionId) -> Result<StoreActivityCut> {
    if blanks.contains(&id) {
        Ok(StoreActivityCut {
            session_id: id,
            durable_fact_seq: 0,
            has_open_turn: false,
        })
    } else {
        Err(StoreError::NotFound(id.to_string()))
    }
}

impl SqliteStore {
    pub(super) async fn activity_cuts(
        &self,
        sessions: &[SessionId],
    ) -> Result<Vec<Result<StoreActivityCut>>> {
        rsi_agent_store_protocol::validate_activity_cut_selection(sessions)?;
        if let Some(blanks) = self.compact_selection(sessions.iter()) {
            return Ok(sessions
                .iter()
                .map(|id| compact_cut(&blanks, id.clone()))
                .collect());
        }
        let selected = self.validated_activity_selection(sessions).await;
        let owner = std::sync::Arc::clone(&self.inner);
        #[cfg(test)]
        let pause = self.inner.activity_cut_pause.lock().unwrap().take();
        self.with_reader_named(super::StoreOperation::ActivityCuts, move |connection| {
            #[cfg(test)]
            if let Some((entered, release)) = pause {
                let _ = entered.send(());
                let _ = release.recv();
            }
            let mut statement = connection.prepare_cached(&CUT_SQL).map_err(sql_error)?;
            let mut rows = activity_rows(&mut statement, selected.iter().map(|(id, _)| id))?;
            let blanks = owner.blanks.view();
            let mut result = Vec::with_capacity(selected.len());
            for (session, validation) in selected {
                let row = rows
                    .next()
                    .map_err(sql_error)?
                    .ok_or_else(|| StoreError::Corrupt("missing activity cut slot".into()))?;
                let present = row.get::<_, bool>(1).map_err(sql_error)?;
                let has_open_turn = row.get::<_, bool>(2).map_err(sql_error)?;
                result.push(match validation {
                    Err(error) => Err(error),
                    Ok(()) if !present => compact_cut(&blanks, session),
                    Ok(()) => {
                        let meta_raw = optional_borrowed_bytes(row, 0, MAXIMUM_SESSION_META_BYTES)
                            .map_err(sql_error)?;
                        BorrowedSessionMeta::decode_bytes(meta_raw).map(|meta| StoreActivityCut {
                            session_id: session,
                            durable_fact_seq: meta.fs,
                            has_open_turn,
                        })
                    }
                });
            }
            Ok(result)
        })
        .await
    }

    pub(super) async fn activity_summaries(
        &self,
        sessions: &[SessionId],
    ) -> Result<Vec<Option<StoreActivityRow>>> {
        rsi_agent_store_protocol::validate_activity_summaries(sessions)?;
        if sessions.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(blanks) = self.compact_selection(sessions.iter()) {
            return Ok(sessions
                .iter()
                .map(|id| blanks.get(id).map(super::blanks::blank_activity_row))
                .collect());
        }
        let sessions = sessions.to_vec();
        let owner = std::sync::Arc::clone(&self.inner);
        self.with_reader(move |connection| {
            let mut statement = connection.prepare_cached(&SUMMARY_SQL).map_err(sql_error)?;
            let mut rows = activity_rows(&mut statement, sessions.iter())?;
            let blanks = owner.blanks.view();
            let mut result = Vec::with_capacity(sessions.len());
            for session in sessions {
                let raw = rows
                    .next()
                    .map_err(sql_error)?
                    .ok_or_else(|| StoreError::Corrupt("missing activity summary slot".into()))?;
                let Some(key) = optional_borrowed_bytes(raw, 0, MAXIMUM_AGENT_IDENTIFIER_BYTES)
                    .map_err(sql_error)?
                else {
                    result.push(blanks.get(&session).map(super::blanks::blank_activity_row));
                    continue;
                };
                if rsi_counters::observe!(Verification, key != session.as_str().as_bytes()) {
                    return Err(StoreError::Corrupt(
                        "activity summary identity differs".into(),
                    ));
                }
                let cursor = StoreActivityCursor {
                    session_id: session,
                    last_activity_ms: activity_timestamp(raw, 3)?,
                };
                let row = activity_row(raw, cursor, None, result.last().and_then(Option::as_ref))?;
                if row.created_at_ms == 0 || row.last_activity_ms < row.created_at_ms {
                    return Err(StoreError::Corrupt("invalid activity summary".into()));
                }
                result.push(Some(row));
            }
            Ok(result)
        })
        .await
    }
    pub(super) async fn activity_page(
        &self,
        locations: &ExecutionLocations,
        scope: ActivityScope<'_>,
        after: Option<&StoreActivityCursor>,
        limit: usize,
    ) -> Result<StoreActivityPage> {
        rsi_agent_store_protocol::validate_session_read_limit(limit)?;
        if let Some(blanks) = self.compact_catalog() {
            let (mut sessions, newest) =
                blanks.matching_activity_rows(locations, scope.coordinates(), after, limit + 1);
            let has_more = sessions.len() > limit;
            sessions.truncate(limit);
            let page = StoreActivityPage {
                after: after.cloned(),
                sessions,
                newest,
                has_more,
            };
            page.validate(scope.coordinates(), limit)?;
            return Ok(page);
        }
        let locations = locations.clone();
        let coordinates = scope.coordinates().cloned();
        let without_facts = matches!(scope, ActivityScope::WorkspaceWithoutFacts(_));
        let after = after.cloned();
        let owner = std::sync::Arc::clone(&self.inner);
        self.with_reader(move |connection| {
            let key = coordinates.as_ref().map(coordinates_key).transpose()?;
            let workspace = coordinates.as_ref().zip(key.as_deref());
            let page = read_page(
                connection,
                &owner.blanks,
                &locations,
                workspace,
                without_facts,
                after,
                limit,
            )?;
            page.validate(coordinates.as_ref(), limit)?;
            Ok(page)
        })
        .await
    }
    pub(super) async fn order_seed(
        &self,
        locations: &ExecutionLocations,
        coordinates: Option<&ExecutionCoordinates>,
    ) -> Result<StoreOrderSeed> {
        if let Some(blanks) = self.compact_catalog() {
            return blanks.order_seed(Vec::new(), locations, coordinates);
        }
        let coordinates = coordinates.cloned();
        let locations = locations.clone();
        let owner = std::sync::Arc::clone(&self.inner);
        self.with_reader(move |connection| {
            let (sql, parameters) =
                membership_query(&locations, coordinates.as_ref(), MAXIMUM_ORDER_MEMBERS + 1)?;
            let mut statement = connection.prepare_cached(&sql).map_err(sql_error)?;
            rsi_counters::observe!(Budgets);
            let mut rows = statement
                .query(rusqlite::params_from_iter(parameters))
                .map_err(sql_error)?;
            let blanks = owner.blanks.view();
            let mut members = Vec::new();
            while let Some(row) = rows.next().map_err(sql_error)? {
                members.push((
                    session_id_from_row(row)?,
                    row_coordinates(row, coordinates.as_ref(), None)?,
                    decode_u64("member creation", row.get(2).map_err(sql_error)?)?,
                    decode_u64("member activity", row.get(3).map_err(sql_error)?)?,
                ));
            }
            blanks.order_seed(members, &locations, coordinates.as_ref())
        })
        .await
    }
}
fn read_page(
    connection: &Connection,
    blanks: &BlankStore,
    locations: &ExecutionLocations,
    workspace: Option<(&ExecutionCoordinates, &str)>,
    without_facts: bool,
    after: Option<StoreActivityCursor>,
    limit: usize,
) -> Result<StoreActivityPage> {
    let (sql, parameters) = ordered_query(
        locations,
        workspace,
        Ordering::Activity { without_facts },
        after
            .as_ref()
            .map(|cursor| (cursor.last_activity_ms, &cursor.session_id)),
        limit + 1,
    )?;
    let mut statement = connection.prepare_cached(&sql).map_err(sql_error)?;
    rsi_counters::observe!(Budgets);
    let mut rows = statement
        .query(rusqlite::params_from_iter(parameters))
        .map_err(sql_error)?;
    let coordinates = workspace.map(|(coordinates, _)| coordinates);
    let view;
    let (mut current, head) = if after.is_none() {
        view = blanks.view();
        (rows.next().map_err(sql_error)?, None)
    } else {
        let (sql, parameters) = ordered_query(
            locations,
            workspace,
            Ordering::ActivityHead { without_facts },
            None,
            1,
        )?;
        let mut statement = connection.prepare_cached(&sql).map_err(sql_error)?;
        rsi_counters::observe!(Budgets);
        let mut heads = statement
            .query(rusqlite::params_from_iter(parameters))
            .map_err(sql_error)?;
        // Keep the head SELECT active through the first page step to share its snapshot.
        view = blanks.view();
        match heads.next().map_err(sql_error)? {
            Some(row) => (
                rows.next().map_err(sql_error)?,
                Some(activity_cursor(row, 1)?),
            ),
            None => (None, None),
        }
    };
    let (compact, compact_newest) =
        view.matching_activity_rows(locations, coordinates, after.as_ref(), limit + 1);
    drop(view);

    let mut compact = compact.into_iter().peekable();
    let mut sessions = Vec::new();
    'catalog: while sessions.len() < limit
        && let Some(row) = current
    {
        let cursor = activity_cursor(row, 3)?;
        while let Some(blank) = compact.next_if(|blank| {
            (blank.last_activity_ms, &blank.session_id)
                > (cursor.last_activity_ms, &cursor.session_id)
        }) {
            sessions.push(blank);
            if sessions.len() == limit {
                break 'catalog;
            }
        }
        sessions.push(activity_row(row, cursor, coordinates, sessions.last())?);
        current = rows.next().map_err(sql_error)?;
    }
    sessions.extend(compact.by_ref().take(limit - sessions.len()));
    let has_more = current.is_some() || compact.peek().is_some();
    let newest = if after.is_none() {
        sessions.first().map(StoreActivityRow::cursor)
    } else {
        head.max(compact_newest)
    };
    Ok(StoreActivityPage {
        after,
        sessions,
        newest,
        has_more,
    })
}

fn activity_cursor(row: &rusqlite::Row<'_>, timestamp: usize) -> Result<StoreActivityCursor> {
    Ok(StoreActivityCursor {
        session_id: session_id_from_row(row)?,
        last_activity_ms: activity_timestamp(row, timestamp)?,
    })
}

fn activity_timestamp(row: &rusqlite::Row<'_>, column: usize) -> Result<u64> {
    decode_u64(
        "indexed activity timestamp",
        row.get(column).map_err(sql_error)?,
    )
}

fn row_coordinates<'a>(
    row: &rusqlite::Row<'_>,
    coordinates: Option<&'a ExecutionCoordinates>,
    previous: Option<&'a ExecutionCoordinates>,
) -> Result<Cow<'a, ExecutionCoordinates>> {
    if let Some(exact) = coordinates {
        return Ok(Cow::Borrowed(exact));
    }
    let raw = borrowed_bytes(row, 1, 128 * 1024).map_err(sql_error)?;
    if let Some(prior) = previous
        && rsi_counters::observe!(
            Verification,
            indexed_path(prior.location(), raw)
                .is_some_and(|path| path == prior.path().as_bytes() && unescaped(path))
        )
    {
        return Ok(Cow::Borrowed(prior));
    }
    decode_coordinates_key(decoded_text(1, raw).map_err(sql_error)?).map(Cow::Owned)
}

fn activity_row(
    row: &rusqlite::Row<'_>,
    cursor: StoreActivityCursor,
    coordinates: Option<&ExecutionCoordinates>,
    previous: Option<&StoreActivityRow>,
) -> Result<StoreActivityRow> {
    let coordinates =
        row_coordinates(row, coordinates, previous.map(|item| &item.coordinates))?.into_owned();
    let meta = BorrowedSessionMeta::decode_bytes(
        optional_borrowed_bytes(row, 4, MAXIMUM_SESSION_META_BYTES).map_err(sql_error)?,
    )?;
    let working_directory = super::validation::indexed_working_directory(
        &coordinates,
        meta.cs,
        sqlite_u64("directory change", meta.ds)?,
        meta.wd.map(|path| path.0.into_owned()),
    )?;
    Ok(StoreActivityRow {
        prompt_title: meta.t.map(|title| title.0.into_owned()),
        session_id: cursor.session_id,
        coordinates,
        working_directory,
        created_at_ms: decode_u64("indexed creation timestamp", row.get(2).map_err(sql_error)?)?,
        last_activity_ms: cursor.last_activity_ms,
        durable_fact_seq: meta.fs,
        durable_control_seq: meta.cs,
    })
}

#[derive(Clone, Copy)]
pub(super) enum Ordering<'a> {
    Activity { without_facts: bool },
    ActivityHead { without_facts: bool },
    Created { edited_domain: Option<&'a str> },
}

static RECENT_COLUMNS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT session_id, {}",
        crate::validation::header_projection()
    )
});

// Keep the same column positions when WHERE has already matched the workspace key.
fn member_columns(scoped: bool) -> &'static str {
    if scoped {
        "SELECT session_id, NULL, created_at_ms, last_activity_ms"
    } else {
        "SELECT session_id, coordinates_key, created_at_ms, last_activity_ms"
    }
}

const LIVE_SESSIONS: &str = " FROM sessions WHERE NOT EXISTS(SELECT 1 FROM store_records WHERE record_key = 'st:' || sessions.session_id)";
// Equivalent to `SessionHeader::is_delegated_subagent()`: only delegated subagents persist an `an:` record.
const NON_SUBAGENT_SESSIONS: &str =
    " AND NOT EXISTS(SELECT 1 FROM store_records WHERE record_key = 'an:' || sessions.session_id)";

// Only the complete set is observable. A single extra row rules it out.
fn membership_query(
    locations: &ExecutionLocations,
    workspace: Option<&ExecutionCoordinates>,
    limit: usize,
) -> Result<(String, Vec<rusqlite::types::Value>)> {
    let columns = member_columns(workspace.is_some());
    let mut sql = format!("{columns}{LIVE_SESSIONS}{NON_SUBAGENT_SESSIONS}");
    let mut parameters = Vec::new();
    if let Some(exact) = workspace {
        if locations.contains(exact.location()) {
            sql.push_str(" AND coordinates_key=?");
            parameters.push(coordinates_key(exact)?.into());
        } else {
            sql.push_str(" AND 0");
        }
    } else if let Some(selected) = locations.selected() {
        sql.push_str(" AND json_extract(coordinates_key,'$.l') IN (");
        parameters.reserve(selected.len());
        for location in selected {
            if !parameters.is_empty() {
                sql.push(',');
            }
            sql.push('?');
            parameters.push(location_key(location).into_owned().into());
        }
        sql.push(')');
    }
    write!(sql, " LIMIT {limit}").unwrap();
    Ok((sql, parameters))
}

// Each selected index contributes at most `limit` candidates to the global merge.
pub(super) fn ordered_query(
    locations: &ExecutionLocations,
    workspace: Option<(&ExecutionCoordinates, &str)>,
    ordering: Ordering<'_>,
    after: Option<(u64, &SessionId)>,
    limit: usize,
) -> Result<(String, Vec<rusqlite::types::Value>)> {
    let (column, order) = match ordering {
        Ordering::Activity { .. } | Ordering::ActivityHead { .. } => {
            ("last_activity_ms", "last_activity_ms DESC, session_id DESC")
        }
        Ordering::Created { .. } => ("created_at_ms", "created_at_ms DESC, session_id DESC"),
    };
    let limit = i64::try_from(limit).map_err(|_| StoreError::Invalid("page limit".into()))?;
    let mut parameters = Vec::with_capacity(4);
    parameters.push(limit.into());
    let merge = workspace.is_none() && locations.selected().is_some_and(|set| set.len() > 1);
    let mut query = match ordering {
        Ordering::Activity { .. } => format!(
            "{}, CASE WHEN octet_length(meta_json) <= {MAXIMUM_SESSION_META_BYTES} THEN meta_json END",
            member_columns(workspace.is_some())
        ),
        Ordering::ActivityHead { .. } => String::from("SELECT session_id, last_activity_ms"),
        Ordering::Created { .. } if merge => String::from("SELECT session_id, created_at_ms"),
        Ordering::Created { .. } => RECENT_COLUMNS.clone(),
    };
    query.push_str(LIVE_SESSIONS);
    if let Ordering::Activity { without_facts } | Ordering::ActivityHead { without_facts } =
        ordering
    {
        query.push_str(NON_SUBAGENT_SESSIONS);
        if without_facts {
            query.push_str(" AND COALESCE(json_extract(meta_json, '$.fs'), 0) = 0");
        }
    }
    if let Ordering::Created {
        edited_domain: Some(domain),
    } = ordering
    {
        parameters.push(domain.to_owned().into());
        query.push_str(" AND EXISTS(SELECT 1 FROM store_records WHERE record_key = 'dh:' || sessions.session_id || char(1) || ?2 AND json_extract(payload, '$[0]') > 1)");
    }
    if let Some((timestamp, id)) = after {
        parameters.push(sqlite_u64("page cursor", timestamp)?.into());
        parameters.push(id.as_str().to_owned().into());
        write!(
            query,
            " AND ({column}, session_id) < (+?{}, +?{})",
            parameters.len() - 1,
            parameters.len()
        )
        .unwrap();
    }

    if let Some((coordinates, key)) = workspace {
        if locations.contains(coordinates.location()) {
            parameters.push(key.to_owned().into());
            write!(query, " AND coordinates_key = +?{}", parameters.len()).unwrap();
        } else {
            query.push_str(" AND 0");
        }
    } else if let Some(selected) = locations.selected() {
        const FILTER: &str = " AND json_extract(coordinates_key,'$.l') = +";
        if merge {
            let tail = format!(" ORDER BY {order} LIMIT +?1");
            let mut sql = String::with_capacity(
                (query.len() + FILTER.len() + tail.len() + " UNION ALL SELECT * FROM (?000)".len())
                    * selected.len()
                    + tail.len(),
            );
            parameters.reserve(selected.len());
            for location in selected {
                if !sql.is_empty() {
                    sql.push_str(" UNION ALL ");
                }
                parameters.push(location_key(location).into_owned().into());
                write!(
                    sql,
                    "SELECT * FROM ({query}{FILTER}?{}{tail})",
                    parameters.len()
                )
                .unwrap();
            }
            sql.push_str(&tail);
            if matches!(ordering, Ordering::Created { .. }) {
                sql = format!(
                    "{} FROM sessions WHERE session_id IN (SELECT session_id FROM ({sql})) ORDER BY {order}",
                    *RECENT_COLUMNS
                );
            }
            return Ok((sql, parameters));
        }
        if let Some(location) = selected.first() {
            parameters.push(location_key(location).into_owned().into());
            write!(query, "{FILTER}?{}", parameters.len()).unwrap();
        } else {
            query.push_str(" AND 0");
        }
    }
    write!(query, " ORDER BY {order} LIMIT +?1").unwrap();
    Ok((query, parameters))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog_records::SessionCatalogMeta;
    use rusqlite::params;

    fn activity_catalog() -> Connection {
        let mut db = Connection::open_in_memory().unwrap();
        crate::initialize_or_validate_schema(&mut db, true).unwrap();
        db
    }

    #[test]
    fn exact_queries_keep_missing_ids_and_omit_unused_slots_when_rebound() {
        let connection = activity_catalog();
        let ids = (0..MAXIMUM_ACTIVITY_SELECTION)
            .map(|n| SessionId::new(format!("missing-{n}")).unwrap())
            .collect::<Vec<_>>();
        for query in [&CUT_SQL, &SUMMARY_SQL] {
            let mut steps = Vec::new();
            for len in [ids.len(), 1, 8, ids.len()] {
                let mut statement = connection.prepare_cached(query).unwrap();
                let mut rows = activity_rows(&mut statement, ids[..len].iter()).unwrap();
                for _ in 0..len {
                    let row = rows.next().unwrap().unwrap();
                    assert!(matches!(
                        row.get_ref(0).unwrap(),
                        rusqlite::types::ValueRef::Null
                    ));
                }
                assert!(rows.next().unwrap().is_none());
                drop(rows);
                assert_eq!(
                    statement.get_status(rusqlite::StatementStatus::RePrepare),
                    0
                );
                steps.push(statement.reset_status(rusqlite::StatementStatus::VmStep));
            }
            assert!(
                steps[1] * 2 < steps[2],
                "one identity must skip unused slots, VM steps {steps:?}"
            );
        }
    }

    #[test]
    fn activity_metadata_borrows_plain_strings_and_decodes_escaped_values() {
        let meta = BorrowedSessionMeta::decode(Some(r#"{"t":"讨论","wd":"C:\\work","ck":{"gen":1,"fp":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","seq":1,"enc":1}}"#)).unwrap();
        assert!(matches!(meta.t.unwrap().0, Cow::Borrowed("讨论")));
        assert!(matches!(meta.ck.unwrap().fp.0, Cow::Borrowed(_)));
        assert_eq!(meta.wd.unwrap().0, r"C:\work");
        assert!(
            BorrowedSessionMeta::decode(Some(r#"{"ck":{"gen":1,"fp":"short","seq":1,"enc":1}}"#))
                .is_err()
        );
    }

    #[test]
    fn coordinate_comparison_preserves_the_exact_index_spelling() {
        let ssh = ExecutionLocation::Ssh {
            target: ExecutionTargetId::parse("a".repeat(32)).unwrap(),
        };
        for (location, path) in [
            (ExecutionLocation::Local, "/文档"),
            (ssh, "/repo"),
            (ExecutionLocation::Local, r"C:\repo"),
        ] {
            let coordinates = ExecutionCoordinates::new(location, path).unwrap();
            let key = coordinates_key(&coordinates).unwrap();
            assert!(coordinates_match(&coordinates, key.as_bytes()).unwrap());
            assert!(!coordinates_match(&coordinates, format!(" {key}").as_bytes()).unwrap());
            assert!(
                !coordinates_match(&coordinates, key.replace(r#""p":"#, r#""p": "#).as_bytes())
                    .unwrap()
            );
            let mut malformed = key.as_bytes().to_vec();
            let end = malformed.len();
            malformed[end - 3] = 0xff;
            assert!(!coordinates_match(&coordinates, &malformed).unwrap());
            assert_eq!(decode_coordinates_key(&key).unwrap(), coordinates);
        }
    }

    #[test]
    fn repeated_coordinates_require_a_complete_unescaped_key() {
        let db = Connection::open_in_memory().unwrap();
        let mut query = db.prepare("SELECT NULL, ?1").unwrap();
        let ssh = ExecutionLocation::Ssh {
            target: ExecutionTargetId::parse("a".repeat(32)).unwrap(),
        };
        for location in [ExecutionLocation::Local, ssh] {
            let prior = ExecutionCoordinates::new(location.clone(), "/文档").unwrap();
            let key = coordinates_key(&prior).unwrap();
            for raw in [&key, &format!(" {key}"), &key.replace("文档", "other")] {
                let mut rows = query.query([raw]).unwrap();
                let row = rows.next().unwrap().unwrap();
                let result = row_coordinates(row, None, Some(&prior)).unwrap();
                assert_eq!(matches!(result, Cow::Borrowed(_)), raw == &key);
                assert_eq!(*result, decode_coordinates_key(raw).unwrap());
            }
            let quoted = ExecutionCoordinates::new(location, "/a\"b").unwrap();
            let malformed = key.replace("文档", "a\"b");
            let mut rows = query.query([malformed]).unwrap();
            let row = rows.next().unwrap().unwrap();
            assert!(row_coordinates(row, None, Some(&quoted)).is_err());
        }
    }

    #[test]
    fn activity_directory_uses_the_same_control_cut_as_the_original_workspace() {
        let connection = Connection::open_in_memory().unwrap();
        let mut statement = connection
            .prepare("SELECT 'one', '{\"l\":\"L\",\"p\":\"/original\"}', 1, 2, ?1")
            .unwrap();
        let mut read = |seq: u64, path: Option<&str>| {
            let meta = SessionCatalogMeta {
                fs: 1,
                cs: 5,
                t: Some("Discuss costs".into()),
                ds: seq,
                wd: path.map(str::to_owned),
                ..SessionCatalogMeta::default()
            };
            let encoded = meta.encode().unwrap();
            let mut rows = statement.query([encoded]).unwrap();
            let row = rows.next().unwrap().unwrap();
            activity_row(row, activity_cursor(row, 3)?, None, None)
        };
        let row = read(3, Some("/moved/文档")).unwrap();
        assert_eq!(row.coordinates.path(), "/original");
        assert_eq!(row.prompt_title.as_deref(), Some("Discuss costs"));
        let change = row.working_directory.unwrap();
        assert_eq!(change.coordinates.path(), "/moved/文档");
        assert_eq!(change.seq.get(), 3);
        assert!(read(0, None).unwrap().working_directory.is_none());
        for (seq, path) in [
            (0, Some("/moved")),
            (6, Some("/moved")),
            (3, None),
            (3, Some("relative")),
        ] {
            assert!(matches!(read(seq, path), Err(StoreError::Corrupt(_))));
        }
    }

    #[test]
    fn coordinate_selection_and_edited_domains_respect_the_location_boundary() {
        let connection = activity_catalog();
        let remote = ExecutionLocation::Ssh {
            target: ExecutionTargetId::parse("a".repeat(32)).unwrap(),
        };
        let local = ExecutionCoordinates::new(ExecutionLocation::Local, "/same").unwrap();
        let ssh = ExecutionCoordinates::new(remote.clone(), "/same").unwrap();
        let local_only = ExecutionLocations::only([ExecutionLocation::Local].into()).unwrap();
        let both = ExecutionLocations::only([ExecutionLocation::Local, remote].into()).unwrap();
        for (id, coordinates, created) in [
            ("first", &local, 1),
            ("second", &ssh, 2),
            ("third", &local, 3),
        ] {
            connection.execute(
                "INSERT INTO sessions(session_id, coordinates_key, created_at_ms, last_activity_ms,
                    header_json, meta_json, log_blob) VALUES(?1,?2,?3,?3,'{}','{}',X'')",
                params![id, coordinates_key(coordinates).unwrap(), created],
            ).unwrap();
            connection
                .execute(
                    "INSERT INTO store_records VALUES('dh:'||?1||char(1)||'name',json_array(?2))",
                    params![id, created],
                )
                .unwrap();
        }
        let members = |scope: &ExecutionLocations, workspace: Option<&ExecutionCoordinates>| {
            let (query, parameters) = membership_query(scope, workspace, 17).unwrap();
            connection
                .prepare(&query)
                .unwrap()
                .query_map(rusqlite::params_from_iter(parameters), |row| {
                    row.get::<_, String>(0)
                })
                .unwrap()
                .collect::<rusqlite::Result<std::collections::BTreeSet<_>>>()
                .unwrap()
        };
        assert!(members(&local_only, Some(&ssh)).is_empty());
        assert!(
            members(
                &ExecutionLocations::only(std::collections::BTreeSet::new()).unwrap(),
                None
            )
            .is_empty()
        );
        assert_eq!(
            members(&local_only, None),
            ["first".to_owned(), "third".to_owned()].into()
        );
        assert_eq!(members(&both, Some(&ssh)), ["second".to_owned()].into());
        assert_eq!(
            members(&both, None),
            members(&ExecutionLocations::all(), None)
        );
        let key = coordinates_key(&ssh).unwrap();
        let workspace = Some((&ssh, key.as_str()));
        let blanks = BlankStore::disabled();
        let selected =
            |scope, at, after| read_page(&connection, &blanks, scope, at, false, after, 2).unwrap();
        assert!(selected(&local_only, workspace, None).sessions.is_empty());
        let rows = selected(&both, workspace, None).sessions;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].session_id.as_str(), "second");
        assert_eq!(rows[0].coordinates, ssh);

        let last = selected(&both, None, Some(rows[0].cursor()));
        assert_eq!(last.newest.unwrap().session_id.as_str(), "third");
        assert_eq!(last.sessions[0].session_id.as_str(), "first");
        assert!(!last.has_more);

        let cursor = SessionId::new("third").unwrap();
        let (sql, parameters) = ordered_query(
            &both,
            None,
            Ordering::Created {
                edited_domain: Some("name"),
            },
            Some((3, &cursor)),
            2,
        )
        .unwrap();
        let ids = connection
            .prepare(&sql)
            .unwrap()
            .query_map(rusqlite::params_from_iter(&parameters), |row| {
                row.get::<_, String>(0)
            })
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(ids, ["second"]);
        // Two locations share the domain, cursor pair and limit.
        assert_eq!(parameters.len(), 6);
    }

    #[test]
    fn activity_and_membership_queries_exclude_subagents_while_created_includes_them() {
        let connection = activity_catalog();
        let local = ExecutionCoordinates::new(ExecutionLocation::Local, "/workspace").unwrap();
        let key = coordinates_key(&local).unwrap();
        for (id, ts) in [("root", 10_i64), ("child", 20_i64)] {
            connection
                .execute(
                    "INSERT INTO sessions(session_id, coordinates_key, created_at_ms, last_activity_ms,
                        header_json, meta_json, log_blob) VALUES(?1,?2,?3,?3,'{}','{}',X'')",
                    params![id, &key, ts],
                )
                .unwrap();
        }
        connection
            .execute(
                "INSERT INTO store_records(record_key, payload) VALUES('an:child', '{\"r\":\"root\",\"p\":\"root\",\"path\":\"[1]\",\"t\":\"worker\",\"o\":\"{}\"}')",
                [],
            )
            .unwrap();
        let all = ExecutionLocations::all();
        let blanks = BlankStore::disabled();
        let activity = read_page(&connection, &blanks, &all, None, false, None, 10)
            .unwrap()
            .sessions;
        assert_eq!(
            activity
                .iter()
                .map(|row| row.session_id.as_str())
                .collect::<Vec<_>>(),
            ["root"]
        );
        let without_facts = read_page(
            &connection,
            &blanks,
            &all,
            Some((&local, &key)),
            true,
            None,
            10,
        )
        .unwrap()
        .sessions;
        assert_eq!(
            without_facts
                .iter()
                .map(|row| row.session_id.as_str())
                .collect::<Vec<_>>(),
            ["root"]
        );
        let (seed_sql, seed_params) = membership_query(&all, None, 10).unwrap();
        let seed_ids: Vec<String> = connection
            .prepare(&seed_sql)
            .unwrap()
            .query_map(rusqlite::params_from_iter(seed_params), |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(seed_ids, ["root"]);

        let (created_sql, created_params) = ordered_query(
            &all,
            None,
            Ordering::Created {
                edited_domain: None,
            },
            None,
            10,
        )
        .unwrap();
        let created_ids: Vec<String> = connection
            .prepare(&created_sql)
            .unwrap()
            .query_map(rusqlite::params_from_iter(created_params), |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(created_ids, ["child", "root"]);
    }

    #[test]
    fn scoped_rows_omit_the_matched_key_and_single_index_recent_pages_avoid_a_sort() {
        let db = activity_catalog();
        let at = ExecutionCoordinates::new(ExecutionLocation::Local, "/work").unwrap();
        let key = coordinates_key(&at).unwrap();
        db.execute(
            "INSERT INTO sessions VALUES('a',?1,7,7,'{}','{}',X'')",
            [&key],
        )
        .unwrap();
        let all = ExecutionLocations::all();
        for (sql, parameters) in [
            membership_query(&all, Some(&at), 1).unwrap(),
            ordered_query(
                &all,
                Some((&at, &key)),
                Ordering::Activity {
                    without_facts: false,
                },
                None,
                1,
            )
            .unwrap(),
        ] {
            let projected = db
                .query_row(&sql, rusqlite::params_from_iter(parameters), |row| {
                    row.get::<_, Option<String>>(1)
                })
                .unwrap();
            assert!(projected.is_none(), "exact workspace key projected again");
        }
        for scope in [
            all,
            ExecutionLocations::only([ExecutionLocation::Local].into()).unwrap(),
        ] {
            let (sql, parameters) = ordered_query(
                &scope,
                None,
                Ordering::Created {
                    edited_domain: None,
                },
                None,
                1,
            )
            .unwrap();
            let mut statement = db.prepare(&sql).unwrap();
            statement
                .query_row(rusqlite::params_from_iter(parameters), |row| {
                    crate::validation::read_header_projection(row, 1)?;
                    row.get::<_, String>(0)
                })
                .unwrap();
            assert_eq!(statement.get_status(rusqlite::StatementStatus::Sort), 0);
        }
    }

    #[test]
    fn maximum_location_union_preserves_all_rows_across_continuation_pages() {
        let connection = activity_catalog();
        let mut locations = std::collections::BTreeSet::from([
            rsi_agent_session_protocol::ExecutionLocation::Local,
        ]);
        for index in 0..256 {
            locations.insert(rsi_agent_session_protocol::ExecutionLocation::Ssh {
                target: rsi_agent_session_protocol::ExecutionTargetId::parse(format!(
                    "{index:032x}"
                ))
                .unwrap(),
            });
        }
        for (index, location) in locations.iter().enumerate() {
            let key = coordinates_key(
                &ExecutionCoordinates::new(location.clone(), "/workspace").unwrap(),
            )
            .unwrap();
            connection
                .execute(
                    "INSERT INTO sessions VALUES(?1,?2,?3,?3,'{}','{}',X'')",
                    params![
                        format!("session-{index:03}"),
                        key,
                        i64::try_from(index / 3).unwrap() + 1
                    ],
                )
                .unwrap();
        }
        let scope = ExecutionLocations::only(locations).unwrap();
        for ordering in [
            Ordering::Activity {
                without_facts: false,
            },
            Ordering::Created {
                edited_domain: None,
            },
        ] {
            let mut cursor: Option<(u64, SessionId)> = None;
            let mut seen = vec![];
            loop {
                let (sql, parameters) = ordered_query(
                    &scope,
                    None,
                    ordering,
                    cursor.as_ref().map(|(time, id)| (*time, id)),
                    64,
                )
                .unwrap();
                let page = connection
                    .prepare(&sql)
                    .unwrap()
                    .query_map(rusqlite::params_from_iter(parameters), |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, i64>("created_at_ms")?,
                        ))
                    })
                    .unwrap()
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .unwrap();
                let Some((id, time)) = page.last() else {
                    break;
                };
                cursor = Some((u64::try_from(*time).unwrap(), SessionId::new(id).unwrap()));
                seen.extend(page.into_iter().map(|(id, _)| id));
            }
            assert_eq!(
                seen,
                (0..257)
                    .rev()
                    .map(|index| format!("session-{index:03}"))
                    .collect::<Vec<_>>()
            );
        }
    }
    #[test]
    fn selected_location_pages_bound_physical_sort_work_before_merging() {
        let mut connection = activity_catalog();
        let locations = [
            rsi_agent_session_protocol::ExecutionLocation::Local,
            rsi_agent_session_protocol::ExecutionLocation::Ssh {
                target: rsi_agent_session_protocol::ExecutionTargetId::parse("a".repeat(32))
                    .unwrap(),
            },
        ];
        let transaction = connection.transaction().unwrap();
        {
            let mut insert = transaction
                .prepare("INSERT INTO sessions VALUES(?1,?2,?3,?3,'{}','{}',X'')")
                .unwrap();
            for (index, location) in locations.iter().enumerate() {
                let key = coordinates_key(
                    &ExecutionCoordinates::new(location.clone(), "/workspace").unwrap(),
                )
                .unwrap();
                for time in 1..=10_000 {
                    insert
                        .execute(params![format!("s-{index}-{time:05}"), key, time])
                        .unwrap();
                }
            }
        }
        transaction.commit().unwrap();
        let scope = ExecutionLocations::only(locations.into_iter().collect()).unwrap();
        let cursor = SessionId::new("s-1-05000").unwrap();
        let (sql, parameters) = membership_query(&scope, None, 17).unwrap();
        let mut statement = connection.prepare_cached(&sql).unwrap();
        let ids = statement
            .query_map(rusqlite::params_from_iter(parameters), |row| {
                row.get::<_, String>(0)
            })
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(ids.len(), 17);
        assert_eq!(
            ids.iter().collect::<std::collections::BTreeSet<_>>().len(),
            17
        );
        assert_eq!(statement.get_status(rusqlite::StatementStatus::Sort), 0);
        let steps = statement.get_status(rusqlite::StatementStatus::VmStep);
        assert!(
            steps < 3000,
            "bounded membership seed took {steps} VM steps"
        );

        for ordering in [
            Ordering::Activity {
                without_facts: false,
            },
            Ordering::Created {
                edited_domain: None,
            },
        ] {
            for after in [None, Some((5000, &cursor))] {
                let (sql, parameters) = ordered_query(&scope, None, ordering, after, 17).unwrap();
                let mut statement = connection.prepare_cached(&sql).unwrap();
                let ids = statement
                    .query_map(rusqlite::params_from_iter(parameters), |row| {
                        row.get::<_, String>(0)
                    })
                    .unwrap()
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .unwrap();
                assert_eq!(ids.len(), 17);
                assert_eq!(
                    ids[0],
                    if after.is_some() {
                        "s-0-05000"
                    } else {
                        "s-1-10000"
                    }
                );
                let steps = statement.get_status(rusqlite::StatementStatus::VmStep);
                assert!(
                    steps < 3000,
                    "bounded two-location page took {steps} VM steps"
                );
            }
        }
    }
}
