use super::catalog_records::{MAXIMUM_SESSION_META_BYTES, SessionCatalogMeta};
use super::text::{borrowed_text, optional_borrowed_text};
use super::{
    Connection, Result, SessionId, SqliteStore, StoreError, TransactionBehavior, bounded_text,
    decode_json, decode_u64, encode_json, sql_error, sqlite_u64,
};
use rsi_agent_session_protocol::{ExecutionCoordinates, ExecutionLocation, ExecutionTargetId};
use rsi_agent_store_protocol::{
    ActivityScope, ExecutionLocations, MAXIMUM_ORDER_MEMBERS, StoreActivityCursor,
    StoreActivityPage, StoreActivityRow, StoreOrderSeed,
};
use serde::{Deserialize, Serialize};
use std::fmt::Write;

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

#[derive(Serialize)]
struct CompactCoordinatesRef<'a> {
    l: String,
    p: &'a str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactCoordinatesOwned {
    l: String,
    p: String,
}

pub(super) fn location_key(location: &ExecutionLocation) -> String {
    match location {
        ExecutionLocation::Local => "L".to_owned(),
        ExecutionLocation::Ssh { target } => ["S:", target.as_str()].concat(),
    }
}

pub(super) fn coordinates_key(coordinates: &ExecutionCoordinates) -> Result<String> {
    encode_json(
        "execution coordinates",
        &CompactCoordinatesRef {
            l: location_key(coordinates.location()),
            p: coordinates.path(),
        },
    )
}

fn decode_coordinates_key(raw: &str) -> Result<ExecutionCoordinates> {
    let compact: CompactCoordinatesOwned = decode_json("indexed execution coordinates", raw)?;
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
    ExecutionCoordinates::new(location, compact.p)
        .map_err(|error| StoreError::Corrupt(format!("indexed execution coordinates: {error}")))
}
impl SqliteStore {
    pub(super) async fn activity_cuts(
        &self,
        sessions: &[SessionId],
    ) -> Result<Vec<Result<rsi_agent_store_protocol::StoreActivityCut>>> {
        rsi_agent_store_protocol::validate_activity_cut_selection(sessions)?;
        if self.inner.connections.get().is_none() {
            return Ok(sessions
                .iter()
                .map(|id| {
                    if self.inner.blanks.contains(id) {
                        Ok(rsi_agent_store_protocol::StoreActivityCut {
                            session_id: id.clone(),
                            durable_fact_seq: 0,
                            has_open_turn: false,
                        })
                    } else {
                        Err(StoreError::NotFound(id.to_string()))
                    }
                })
                .collect());
        }
        // Keep the proofs alive through the reader job, independently of LRU eviction.
        // Acquiring multiple bounded pin leases here could wait on our own permits.
        let mut proofs = Vec::with_capacity(sessions.len());
        for session in sessions {
            proofs.push(self.session_proof(session).await);
        }
        let sessions = sessions.to_vec();
        let owner = std::sync::Arc::clone(&self.inner);
        #[cfg(test)]
        let pause = self.inner.activity_cut_pause.lock().unwrap().take();
        self.with_reader_named(super::StoreOperation::ActivityCuts, move |connection| {
            #[cfg(test)]
            if let Some((entered, release)) = pause {
                let _ = entered.send(());
                let _ = release.recv();
            }
            let sql = selected_activity_sql(
                sessions.len(),
                &format!(
                    "CASE WHEN sessions.session_id IS NOT NULL AND octet_length(sessions.meta_json) <= {MAXIMUM_SESSION_META_BYTES} THEN sessions.meta_json END,
                     sessions.session_id IS NOT NULL,
                     EXISTS(SELECT 1 FROM store_records WHERE record_key >= 'ot:' || requested.id || char(1) AND record_key < 'ot:' || requested.id || char(2))"
                ),
            );
            let mut statement = connection.prepare(&sql).map_err(sql_error)?;
            let mut rows = statement
                .query(rusqlite::params_from_iter(
                    sessions.iter().map(SessionId::as_str),
                ))
                .map_err(sql_error)?;
            let mut result = Vec::with_capacity(sessions.len());
            for (session, proof) in sessions.into_iter().zip(&proofs) {
                let row = rows
                    .next()
                    .map_err(sql_error)?
                    .ok_or_else(|| StoreError::Corrupt("missing activity cut slot".into()))?;
                let present = row.get::<_, bool>(1).map_err(sql_error)?;
                let has_open_turn = row.get::<_, bool>(2).map_err(sql_error)?;
                result.push(match proof {
                    Err(error) => Err(error.clone()),
                    Ok(_) if !present => {
                        if owner.blanks.contains(&session) {
                            Ok(rsi_agent_store_protocol::StoreActivityCut {
                                session_id: session,
                                durable_fact_seq: 0,
                                has_open_turn: false,
                            })
                        } else {
                            Err(StoreError::NotFound(session.to_string()))
                        }
                    }
                    Ok(_) => {
                        let meta_raw = optional_borrowed_text(row, 0, MAXIMUM_SESSION_META_BYTES)
                            .map_err(sql_error)?;
                        SessionCatalogMeta::decode(meta_raw).map(|meta| {
                            rsi_agent_store_protocol::StoreActivityCut {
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
        if self.inner.connections.get().is_none() {
            return Ok(sessions
                .iter()
                .map(|id| self.inner.blanks.activity_row(id))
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
            let mut result = Vec::with_capacity(sessions.len());
            for session in &sessions {
                let raw = rows.next().map_err(sql_error)?.ok_or_else(|| StoreError::Corrupt("missing activity summary slot".into()))?;
                if matches!(raw.get_ref(0).map_err(sql_error)?, rusqlite::types::ValueRef::Null) {
                    result.push(owner.blanks.activity_row(session));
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
        if self.inner.connections.get().is_none() {
            let (mut sessions, newest) =
                self.inner
                    .blanks
                    .matching_activity_rows(locations, scope.coordinates(), after);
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
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let key = coordinates.as_ref().map(coordinates_key).transpose()?;
            let workspace = coordinates.as_ref().zip(key.as_deref());
            let mut sessions = read_rows(
                &transaction,
                &locations,
                workspace,
                ordering,
                after.as_ref(),
                limit + 1,
            )?;
            let sql_has_more = sessions.len() > limit;
            let sql_newest = if after.is_none() {
                sessions.first().map(StoreActivityRow::cursor)
            } else {
                read_rows(&transaction, &locations, workspace, ordering, None, 1)?
                    .first()
                    .map(StoreActivityRow::cursor)
            };
            let (blank_rows, blank_newest) = owner.blanks.matching_activity_rows(
                &locations,
                coordinates.as_ref(),
                after.as_ref(),
            );
            let newest = match (sql_newest, blank_newest) {
                (Some(a), Some(b)) => Some(if a >= b { a } else { b }),
                (a, b) => a.or(b),
            };
            if !blank_rows.is_empty() {
                let mut seen: std::collections::BTreeSet<SessionId> =
                    sessions.iter().map(|row| row.session_id.clone()).collect();
                for blank in blank_rows {
                    if seen.insert(blank.session_id.clone()) {
                        sessions.push(blank);
                    }
                }
                sessions.sort_unstable_by(|left, right| {
                    right
                        .last_activity_ms
                        .cmp(&left.last_activity_ms)
                        .then_with(|| right.session_id.cmp(&left.session_id))
                });
            }
            let has_more = sql_has_more || sessions.len() > limit;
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
        if self.inner.connections.get().is_none() {
            let mut members = self
                .inner
                .blanks
                .matching_order_members(locations, coordinates);
            members.sort_unstable_by(|left, right| left.0.cmp(&right.0));
            members.truncate(MAXIMUM_ORDER_MEMBERS + 1);
            return StoreOrderSeed::from_members(members);
        }
        let coordinates = coordinates.cloned();
        let locations = locations.clone();
        let owner = std::sync::Arc::clone(&self.inner);
        self.with_reader(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let seed = {
                let key = coordinates.as_ref().map(coordinates_key).transpose()?;
                let (sql, parameters) = ordered_query(
                    &locations,
                    coordinates.as_ref().zip(key.as_deref()),
                    Ordering::Identity,
                    None,
                    MAXIMUM_ORDER_MEMBERS + 1,
                )?;
                let mut statement = transaction.prepare_cached(&sql).map_err(sql_error)?;
                let mut rows = statement
                    .query(rusqlite::params_from_iter(parameters))
                    .map_err(sql_error)?;
                let mut members = Vec::new();
                while let Some(row) = rows.next().map_err(sql_error)? {
                    members.push((
                        SessionId::new(bounded_text(row, 0, 256).map_err(sql_error)?)
                            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                        row_coordinates(row, coordinates.as_ref())?,
                        decode_u64("member creation", row.get(2).map_err(sql_error)?)?,
                        decode_u64("member activity", row.get(3).map_err(sql_error)?)?,
                    ));
                }
                let blanks = owner
                    .blanks
                    .matching_order_members(&locations, coordinates.as_ref());
                if !blanks.is_empty() {
                    let mut seen: std::collections::BTreeSet<SessionId> =
                        members.iter().map(|entry| entry.0.clone()).collect();
                    for blank in blanks {
                        if seen.insert(blank.0.clone()) {
                            members.push(blank);
                        }
                    }
                    members.sort_unstable_by(|left, right| left.0.cmp(&right.0));
                    members.truncate(MAXIMUM_ORDER_MEMBERS + 1);
                }
                StoreOrderSeed::from_members(members)?
            };
            transaction.commit().map_err(sql_error)?;
            Ok(seed)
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

fn row_coordinates(
    row: &rusqlite::Row<'_>,
    coordinates: Option<&ExecutionCoordinates>,
) -> Result<ExecutionCoordinates> {
    match coordinates {
        Some(exact) => Ok(exact.clone()),
        None => decode_coordinates_key(borrowed_text(row, 1, 128 * 1024).map_err(sql_error)?),
    }
}

fn activity_row(
    row: &rusqlite::Row<'_>,
    coordinates: Option<&ExecutionCoordinates>,
) -> Result<StoreActivityRow> {
    let coordinates = row_coordinates(row, coordinates)?;
    let meta = SessionCatalogMeta::decode(
        optional_borrowed_text(row, 4, MAXIMUM_SESSION_META_BYTES).map_err(sql_error)?,
    )?;
    let working_directory = super::validation::indexed_working_directory(
        &coordinates,
        meta.cs,
        sqlite_u64("directory change", meta.ds)?,
        meta.wd,
    )?;
    Ok(StoreActivityRow {
        prompt_title: meta.t,
        session_id: SessionId::new(bounded_text(row, 0, 256).map_err(sql_error)?)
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
    Identity,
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
        Ordering::Identity => ("session_id", "session_id ASC"),
    };
    let limit = i64::try_from(limit).map_err(|_| StoreError::Invalid("page limit".into()))?;
    let mut parameters = Vec::with_capacity(4);
    parameters.push(limit.into());
    let mut query =
        String::from("SELECT session_id, coordinates_key, created_at_ms, last_activity_ms");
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
    query.push_str(" FROM sessions WHERE NOT EXISTS(SELECT 1 FROM store_records WHERE record_key = 'st:' || sessions.session_id)");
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
                parameters.push(location_key(location).into());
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
            parameters.push(location_key(location).into());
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
    use rusqlite::params;
    #[test]
    fn activity_directory_uses_the_same_control_cut_as_the_original_workspace() {
        let connection = Connection::open_in_memory().unwrap();
        let mut statement = connection.prepare("SELECT 'one', '{\"l\":\"L\",\"p\":\"/original\"}', 1, 2, ?1").unwrap();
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
                    | "sessions_by_location_id"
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
        let (sql, parameters) = ordered_query(&scope, None, Ordering::Identity, None, 17).unwrap();
        let mut statement = connection.prepare_cached(&sql).unwrap();
        let ids = statement
            .query_map(rusqlite::params_from_iter(parameters), |row| {
                row.get::<_, String>(0)
            })
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(ids.len(), 17);
        assert_eq!(ids[0], "s-0-00001");
        assert_eq!(ids[16], "s-0-00017");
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
