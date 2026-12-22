use super::catalog_records::{ActivityMeta, MAXIMUM_SESSION_META_BYTES};
use super::text::{borrowed_text, optional_borrowed_text};
use super::{
    Connection, Result, SessionId, SqliteStore, StoreError, TransactionBehavior, decode_json,
    decode_u64, encode_json, sql_error, sqlite_u64,
};
use rsi_agent_session_protocol::{ExecutionCoordinates, ExecutionLocation, ExecutionTargetId};
use rsi_agent_store_protocol::{
    ActivityScope, ExecutionLocations, MAXIMUM_ORDER_MEMBERS, StoreActivityCursor,
    StoreActivityCut, StoreActivityPage, StoreActivityRow, StoreOrderSeed,
};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, fmt::Write};

fn selected_activity_sql(count: usize, columns: &str) -> String {
    const START: &str = "WITH requested(ordinal, id) AS (VALUES (0,?)";
    const SELECT: &str = ") SELECT ";
    const JOIN: &str = " FROM requested LEFT JOIN sessions ON sessions.session_id=requested.id
        AND NOT EXISTS(SELECT 1 FROM store_records WHERE record_key = 'st:' || requested.id)
        ORDER BY requested.ordinal";
    let mut sql = String::with_capacity(
        START.len() + count * ",(63,?)".len() + SELECT.len() + columns.len() + JOIN.len(),
    );
    sql.push_str(START);
    for ordinal in 1..count {
        write!(sql, ",({ordinal},?)").unwrap();
    }
    sql.push_str(SELECT);
    sql.push_str(columns);
    sql.push_str(JOIN);
    sql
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

// The index uses the canonical JSON text for equality. A reordered or
// whitespace-padded object would be missing from coordinate-filtered reads.
pub(super) fn coordinates_match(expected: &ExecutionCoordinates, raw: &str) -> Result<bool> {
    let Some((location, path)) = raw
        .strip_prefix(r#"{"l":""#)
        .and_then(|key| key.strip_suffix(r#""}"#))
        .and_then(|key| key.split_once(r#"","p":""#))
    else {
        return Ok(false);
    };
    let matches = match expected.location() {
        ExecutionLocation::Local => location == "L",
        ExecutionLocation::Ssh { target } => location.strip_prefix("S:") == Some(target.as_str()),
    };
    if !matches {
        return Ok(false);
    }
    let expected = expected.path();
    if expected
        .bytes()
        .any(|b| b == b'\\' || b == b'"' || b < 0x20)
    {
        let quoted = encode_json("coordinate path", &expected)?;
        return Ok(&quoted[1..quoted.len() - 1] == path);
    }
    Ok(path == expected)
}

fn decode_coordinates_key(raw: &str) -> Result<ExecutionCoordinates> {
    let compact: CompactCoordinates<'_> = decode_json("indexed execution coordinates", raw)?;
    let location = if compact.l == "L" {
        ExecutionLocation::Local
    } else if let Some(target) = compact.l.strip_prefix("S:") {
        let target = ExecutionTargetId::parse(target.to_owned())
            .map_err(|error| StoreError::Corrupt(format!("indexed execution location: {error}")))?;
        ExecutionLocation::Ssh { target }
    } else {
        return Err(StoreError::Corrupt(
            "indexed execution location has unsupported tag".into(),
        ));
    };
    ExecutionCoordinates::new(location, compact.p.into_owned())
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
        let mut selected = Vec::with_capacity(sessions.len());
        for id in sessions {
            selected.push((id.clone(), self.ensure_session_validated(id).await));
        }
        let owner = std::sync::Arc::clone(&self.inner);
        #[cfg(test)]
        let pause = rsi_counters::observe!(Locking, self.inner.activity_cut_pause.lock())
            .unwrap()
            .take();
        self.with_reader_named(super::StoreOperation::ActivityCuts, move |connection| {
            #[cfg(test)]
            if let Some((entered, release)) = pause {
                let _ = entered.send(());
                let _ = release.recv();
            }
            let sql = selected_activity_sql(
                selected.len(),
                &format!(
                    "CASE WHEN sessions.session_id IS NOT NULL AND octet_length(sessions.meta_json) <= {MAXIMUM_SESSION_META_BYTES} THEN sessions.meta_json END,
                     sessions.session_id IS NOT NULL,
                     EXISTS(SELECT 1 FROM store_records WHERE record_key >= 'ot:' || requested.id || char(1) AND record_key < 'ot:' || requested.id || char(2))"
                ),
            );
            let mut statement = connection.prepare(&sql).map_err(sql_error)?;
            let mut rows = statement
                .query(rusqlite::params_from_iter(
                    selected.iter().map(|(id, _)| id.as_str()),
                ))
                .map_err(sql_error)?;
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
                        let meta_raw = optional_borrowed_text(row, 0, MAXIMUM_SESSION_META_BYTES)
                            .map_err(sql_error)?;
                        ActivityMeta::decode(meta_raw).map(|meta| {
                            StoreActivityCut {
                                session_id: session,
                                durable_fact_seq: meta.fs,
                                has_open_turn,
                            }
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
            let sql = selected_activity_sql(
                sessions.len(),
                &format!(
                    "sessions.session_id, sessions.coordinates_key,
                     sessions.created_at_ms, sessions.last_activity_ms,
                     CASE WHEN octet_length(sessions.meta_json) <= {MAXIMUM_SESSION_META_BYTES} THEN sessions.meta_json END"
                ),
            );
            let mut statement = connection.prepare(&sql).map_err(sql_error)?;
            let mut rows = statement.query(rusqlite::params_from_iter(sessions.iter().map(SessionId::as_str))).map_err(sql_error)?;
            let blanks = owner.blanks.view();
            let mut result = Vec::with_capacity(sessions.len());
            for session in &sessions {
                let raw = rows.next().map_err(sql_error)?.ok_or_else(|| StoreError::Corrupt("missing activity summary slot".into()))?;
                if matches!(raw.get_ref(0).map_err(sql_error)?, rusqlite::types::ValueRef::Null) {
                    result.push(blanks.get(session).map(super::blanks::blank_activity_row));
                    continue;
                }
                let row = activity_row(raw, None)?;
                if row.session_id != *session || row.created_at_ms == 0 || row.last_activity_ms < row.created_at_ms {
                    return Err(StoreError::Corrupt("invalid activity summary".into()));
                }
                result.push(Some(row));
            }
            Ok(result)
        }).await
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
            rsi_counters::observe!(Budgets);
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
        let ordering = if matches!(scope, ActivityScope::WorkspaceWithoutFacts(_)) {
            Ordering::ActivityWithoutFacts
        } else {
            Ordering::Activity
        };
        let after = after.cloned();
        let owner = std::sync::Arc::clone(&self.inner);
        self.with_reader(move |connection| {
            rsi_counters::observe!(Locking);
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let key = coordinates.as_ref().map(coordinates_key).transpose()?;
            let workspace = coordinates.as_ref().zip(key.as_deref());
            let view = owner.blanks.view();
            let mut sessions = read_rows(
                &transaction,
                &locations,
                workspace,
                ordering,
                after.as_ref(),
                limit + 1,
            )?;
            let (blank_rows, blank_newest) = view.matching_activity_rows(
                &locations,
                coordinates.as_ref(),
                after.as_ref(),
                limit + 1,
            );
            drop(view);
            let sql_newest = if after.is_none() {
                sessions.first().map(StoreActivityRow::cursor)
            } else {
                read_rows(&transaction, &locations, workspace, ordering, None, 1)?
                    .first()
                    .map(StoreActivityRow::cursor)
            };
            let newest = sql_newest.max(blank_newest);
            if !blank_rows.is_empty() {
                sessions.extend(blank_rows);
                sessions.sort_unstable_by(|left, right| {
                    right
                        .last_activity_ms
                        .cmp(&left.last_activity_ms)
                        .then_with(|| right.session_id.cmp(&left.session_id))
                });
            }
            rsi_counters::observe!(Budgets);
            let has_more = sessions.len() > limit;
            sessions.truncate(limit);
            let page = StoreActivityPage {
                after,
                sessions,
                has_more,
                newest,
            };
            page.validate(coordinates.as_ref(), limit)?;
            transaction.commit().map_err(sql_error)?;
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
            let mut rows = statement
                .query(rusqlite::params_from_iter(parameters))
                .map_err(sql_error)?;
            let blanks = owner.blanks.view();
            let mut members = Vec::new();
            while let Some(row) = rows.next().map_err(sql_error)? {
                members.push((
                    SessionId::new(
                        borrowed_text(
                            row,
                            0,
                            rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES,
                        )
                        .map_err(sql_error)?,
                    )
                    .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                    row_coordinates(row, coordinates.as_ref())?,
                    decode_u64("member creation", row.get(2).map_err(sql_error)?)?,
                    decode_u64("member activity", row.get(3).map_err(sql_error)?)?,
                ));
            }
            blanks.order_seed(members, &locations, coordinates.as_ref())
        })
        .await
    }
}
fn read_rows(
    connection: &Connection,
    locations: &ExecutionLocations,
    workspace: Option<(&ExecutionCoordinates, &str)>,
    ordering: Ordering<'_>,
    after: Option<&StoreActivityCursor>,
    limit: usize,
) -> Result<Vec<StoreActivityRow>> {
    let (sql, parameters) = ordered_query(
        locations,
        workspace,
        ordering,
        after.map(|cursor| (cursor.last_activity_ms, &cursor.session_id)),
        limit,
    )?;
    let mut statement = connection.prepare_cached(&sql).map_err(sql_error)?;
    let mut rows = statement
        .query(rusqlite::params_from_iter(parameters))
        .map_err(sql_error)?;
    let mut result = Vec::new();
    let coordinates = workspace.map(|(coordinates, _)| coordinates);
    while let Some(row) = rows.next().map_err(sql_error)? {
        result.push(activity_row(row, coordinates)?);
    }
    Ok(result)
}

fn row_coordinates<'a>(
    row: &rusqlite::Row<'_>,
    coordinates: Option<&'a ExecutionCoordinates>,
) -> Result<Cow<'a, ExecutionCoordinates>> {
    match coordinates {
        Some(exact) => Ok(Cow::Borrowed(exact)),
        None => decode_coordinates_key(borrowed_text(row, 1, 128 * 1024).map_err(sql_error)?)
            .map(Cow::Owned),
    }
}

fn activity_row(
    row: &rusqlite::Row<'_>,
    coordinates: Option<&ExecutionCoordinates>,
) -> Result<StoreActivityRow> {
    let coordinates = row_coordinates(row, coordinates)?.into_owned();
    let meta = ActivityMeta::decode(
        optional_borrowed_text(row, 4, MAXIMUM_SESSION_META_BYTES).map_err(sql_error)?,
    )?;
    let working_directory = super::validation::indexed_working_directory(
        &coordinates,
        meta.cs,
        sqlite_u64("directory change", meta.ds)?,
        meta.wd.map(|path| path.0.into_owned()),
    )?;
    Ok(StoreActivityRow {
        prompt_title: meta.t.map(|title| title.0.into_owned()),
        session_id: SessionId::new(
            borrowed_text(
                row,
                0,
                rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES,
            )
            .map_err(sql_error)?,
        )
        .map_err(|error| StoreError::Corrupt(error.to_string()))?,
        coordinates,
        working_directory,
        created_at_ms: decode_u64("indexed creation timestamp", row.get(2).map_err(sql_error)?)?,
        last_activity_ms: decode_u64("indexed activity timestamp", row.get(3).map_err(sql_error)?)?,
        durable_fact_seq: meta.fs,
        durable_control_seq: meta.cs,
        protected: meta.p,
    })
}

#[derive(Clone, Copy)]
pub(super) enum Ordering<'a> {
    Activity,
    ActivityWithoutFacts,
    Created { edited_domain: Option<&'a str> },
}

const MEMBER_COLUMNS: &str = "SELECT session_id, coordinates_key, created_at_ms, last_activity_ms";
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
    let mut sql = format!("{MEMBER_COLUMNS}{LIVE_SESSIONS}{NON_SUBAGENT_SESSIONS}");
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
        Ordering::Activity | Ordering::ActivityWithoutFacts => {
            ("last_activity_ms", "last_activity_ms DESC, session_id DESC")
        }
        Ordering::Created { .. } => ("created_at_ms", "created_at_ms DESC, session_id DESC"),
    };
    let limit = i64::try_from(limit).map_err(|_| StoreError::Invalid("page limit".into()))?;
    let mut parameters = Vec::with_capacity(4);
    parameters.push(limit.into());
    let mut query = String::from(MEMBER_COLUMNS);
    if matches!(
        ordering,
        Ordering::Activity | Ordering::ActivityWithoutFacts
    ) {
        write!(
            query,
            ", CASE WHEN octet_length(meta_json) <= {MAXIMUM_SESSION_META_BYTES} THEN meta_json END"
        )
        .unwrap();
    }
    query.push_str(LIVE_SESSIONS);
    if matches!(
        ordering,
        Ordering::Activity | Ordering::ActivityWithoutFacts
    ) {
        query.push_str(NON_SUBAGENT_SESSIONS);
    }
    if matches!(ordering, Ordering::ActivityWithoutFacts) {
        query.push_str(" AND COALESCE(json_extract(meta_json, '$.fs'), 0) = 0");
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
            " AND ({column}, session_id) < (?{}, ?{})",
            parameters.len() - 1,
            parameters.len()
        )
        .unwrap();
    }

    if let Some((coordinates, key)) = workspace {
        if locations.contains(coordinates.location()) {
            parameters.push(key.to_owned().into());
            write!(query, " AND coordinates_key = ?{}", parameters.len()).unwrap();
        } else {
            query.push_str(" AND 0");
        }
    } else if let Some(selected) = locations.selected() {
        const FILTER: &str = " AND json_extract(coordinates_key,'$.l') = ";
        rsi_counters::observe!(Budgets);
        if selected.len() > 1 {
            let tail = format!(" ORDER BY {order} LIMIT ?1");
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
            return Ok((sql, parameters));
        }
        if let Some(location) = selected.first() {
            parameters.push(location_key(location).into_owned().into());
            write!(query, "{FILTER}?{}", parameters.len()).unwrap();
        } else {
            query.push_str(" AND 0");
        }
    }
    write!(query, " ORDER BY {order} LIMIT ?1").unwrap();
    Ok((query, parameters))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog_records::SessionCatalogMeta;
    use rusqlite::params;
    #[test]
    fn activity_metadata_borrows_plain_strings_and_decodes_escaped_values() {
        let meta = ActivityMeta::decode(Some(r#"{"t":"讨论","wd":"C:\\work","ck":{"gen":1,"fp":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","seq":1,"enc":1}}"#)).unwrap();
        assert!(matches!(meta.t.unwrap().0, Cow::Borrowed("讨论")));
        assert!(matches!(meta.ck.unwrap().fp.0, Cow::Borrowed(_)));
        assert_eq!(meta.wd.unwrap().0, r"C:\work");
        assert!(
            ActivityMeta::decode(Some(r#"{"ck":{"gen":1,"fp":"short","seq":1,"enc":1}}"#)).is_err()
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
            assert!(coordinates_match(&coordinates, &key).unwrap());
            assert!(!coordinates_match(&coordinates, &format!(" {key}")).unwrap());
            assert!(!coordinates_match(&coordinates, &key.replace(r#""p":"#, r#""p": "#)).unwrap());
            assert_eq!(decode_coordinates_key(&key).unwrap(), coordinates);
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
            activity_row(rows.next().unwrap().unwrap(), None)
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
        let connection = Connection::open_in_memory().unwrap();
        for (_, sql) in crate::EXPECTED_TABLES
            .iter()
            .chain(&crate::EXPECTED_INDEXES)
        {
            connection.execute_batch(sql).unwrap();
        }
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
        let selected = |scope| {
            read_rows(
                &connection,
                scope,
                Some((&ssh, &key)),
                Ordering::Activity,
                None,
                2,
            )
            .unwrap()
        };
        assert!(selected(&local_only).is_empty());
        let rows = selected(&both);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].session_id.as_str(), "second");
        assert_eq!(rows[0].coordinates, ssh);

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
        let connection = Connection::open_in_memory().unwrap();
        for (_, sql) in crate::EXPECTED_TABLES
            .iter()
            .chain(&crate::EXPECTED_INDEXES)
        {
            connection.execute_batch(sql).unwrap();
        }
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
        let activity = read_rows(&connection, &all, None, Ordering::Activity, None, 10).unwrap();
        assert_eq!(
            activity
                .iter()
                .map(|row| row.session_id.as_str())
                .collect::<Vec<_>>(),
            ["root"]
        );
        let without_facts = read_rows(
            &connection,
            &all,
            Some((&local, &key)),
            Ordering::ActivityWithoutFacts,
            None,
            10,
        )
        .unwrap();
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
    fn maximum_location_union_preserves_all_rows_across_continuation_pages() {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch("CREATE TABLE store_records(record_key TEXT PRIMARY KEY NOT NULL, payload TEXT NOT NULL) STRICT, WITHOUT ROWID; CREATE TABLE sessions(session_id TEXT PRIMARY KEY NOT NULL, coordinates_key TEXT NOT NULL, created_at_ms INTEGER NOT NULL, last_activity_ms INTEGER NOT NULL, header_json TEXT NOT NULL, meta_json TEXT NOT NULL, log_blob BLOB NOT NULL DEFAULT X'') STRICT, WITHOUT ROWID;").unwrap();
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
                        i64::try_from(index).unwrap() + 1
                    ],
                )
                .unwrap();
        }
        let scope = ExecutionLocations::only(locations).unwrap();
        for ordering in [
            Ordering::Activity,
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
                        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(2)?))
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
        let mut connection = Connection::open_in_memory().unwrap();
        connection.execute_batch("CREATE TABLE store_records(record_key TEXT PRIMARY KEY NOT NULL, payload TEXT NOT NULL) STRICT, WITHOUT ROWID; CREATE TABLE sessions(session_id TEXT PRIMARY KEY NOT NULL, coordinates_key TEXT NOT NULL, created_at_ms INTEGER NOT NULL, last_activity_ms INTEGER NOT NULL, header_json TEXT NOT NULL, meta_json TEXT NOT NULL, log_blob BLOB NOT NULL DEFAULT X'') STRICT, WITHOUT ROWID;").unwrap();
        for (name, sql) in crate::EXPECTED_INDEXES {
            if matches!(
                name,
                "sessions_by_location_activity"
                    | "sessions_by_location_created"
                    | "sessions_by_coordinates_activity"
            ) {
                connection.execute_batch(sql).unwrap();
            }
        }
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
            Ordering::Activity,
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
