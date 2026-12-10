use super::{
    Connection, Result, SessionId, SqliteStore, StoreError, TransactionBehavior, bounded_text,
    decode_json, decode_u64, encode_json, params, sql_error, sqlite_u64,
};
use rsi_agent_session_protocol::ExecutionCoordinates;
use rsi_agent_store_protocol::{
    ActivityScope, ExecutionLocations, MAXIMUM_ORDER_MEMBERS, StoreActivityCursor,
    StoreActivityPage, StoreActivityRow, StoreOrderSeed,
};
use std::fmt::Write;

fn selected_activity_sql(count: usize, columns: &str) -> String {
    const START: &str = "WITH requested(ordinal, id) AS (VALUES (0,?)";
    const SELECT: &str = ") SELECT ";
    const JOIN: &str = " FROM requested LEFT JOIN sessions ON sessions.session_id=requested.id
        AND NOT EXISTS(SELECT 1 FROM session_tombstones WHERE session_id=requested.id)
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

pub(super) fn coordinates_key(coordinates: &ExecutionCoordinates) -> Result<String> {
    encode_json("execution coordinates", coordinates)
}
pub(super) fn advance_activity(
    connection: &Connection,
    session: &SessionId,
    timestamp: u64,
) -> Result<()> {
    if timestamp != 0 {
        connection.execute("UPDATE sessions SET last_activity_ms = max(last_activity_ms, ?2) WHERE session_id = ?1",
            params![session.as_str(), sqlite_u64("activity timestamp", timestamp)?]).map_err(sql_error)?;
    }
    Ok(())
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
                "sessions.durable_seq,
                EXISTS(SELECT 1 FROM open_turns WHERE open_turns.session_id=requested.id)",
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
                let has_open_turn = row.get::<_, bool>(1).map_err(sql_error)?;
                result.push(match proof {
                    Err(error) => Err(error.clone()),
                    Ok(_)
                        if matches!(
                            row.get_ref(0).map_err(sql_error)?,
                            rusqlite::types::ValueRef::Null
                        ) =>
                    {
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
                    Ok(_) => decode_u64("durable sequence", row.get(0).map_err(sql_error)?).map(
                        |durable_fact_seq| rsi_agent_store_protocol::StoreActivityCut {
                            session_id: session,
                            durable_fact_seq,
                            has_open_turn,
                        },
                    ),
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
            let sql = selected_activity_sql(sessions.len(), "sessions.session_id, sessions.coordinates_key,
                sessions.created_at_ms, sessions.last_activity_ms, sessions.durable_seq, sessions.control_seq,
                sessions.directory_control_seq, sessions.working_directory, sessions.prompt_title");
            let mut statement = connection.prepare(&sql).map_err(sql_error)?;
            let mut rows = statement.query(rusqlite::params_from_iter(sessions.iter().map(SessionId::as_str))).map_err(sql_error)?;
            let mut result = Vec::with_capacity(sessions.len());
            for session in &sessions {
                let raw = rows.next().map_err(sql_error)?.ok_or_else(|| StoreError::Corrupt("missing activity summary slot".into()))?;
                if matches!(raw.get_ref(0).map_err(sql_error)?, rusqlite::types::ValueRef::Null) {
                    result.push(owner.blanks.activity_row(session));
                    continue;
                }
                let row = activity_row(raw)?;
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
            let mut sessions = read_rows(
                &transaction,
                &locations,
                key.as_deref(),
                ordering,
                after.as_ref(),
                limit + 1,
            )?;
            let sql_has_more = sessions.len() > limit;
            let sql_newest = if after.is_none() {
                sessions.first().map(StoreActivityRow::cursor)
            } else {
                read_rows(&transaction, &locations, key.as_deref(), ordering, None, 1)?
                    .first()
                    .map(StoreActivityRow::cursor)
            };
            let (blank_rows, blank_newest) =
                owner
                    .blanks
                    .matching_activity_rows(&locations, coordinates.as_ref(), after.as_ref());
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
        let key = coordinates.map(coordinates_key).transpose()?;
        let coordinates = coordinates.cloned();
        let locations = locations.clone();
        let owner = std::sync::Arc::clone(&self.inner);
        self.with_reader(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let seed = {
                let (sql, parameters) = ordered_query(
                    &locations,
                    key.as_deref(),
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
                        decode_json(
                            "order coordinates",
                            &bounded_text(row, 1, 128 * 1024).map_err(sql_error)?,
                        )?,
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
    key: Option<&str>,
    ordering: Ordering<'_>,
    after: Option<&StoreActivityCursor>,
    limit: usize,
) -> Result<Vec<StoreActivityRow>> {
    let (sql, parameters) = ordered_query(
        locations,
        key,
        ordering,
        after.map(|cursor| (cursor.last_activity_ms, &cursor.session_id)),
        limit,
    )?;
    let mut statement = connection.prepare_cached(&sql).map_err(sql_error)?;
    let mut rows = statement
        .query(rusqlite::params_from_iter(parameters))
        .map_err(sql_error)?;
    let mut result = Vec::new();
    while let Some(row) = rows.next().map_err(sql_error)? {
        result.push(activity_row(row)?);
    }
    Ok(result)
}

fn activity_row(row: &rusqlite::Row<'_>) -> Result<StoreActivityRow> {
    let coordinates = decode_json(
        "indexed execution coordinates",
        &bounded_text(row, 1, 128 * 1024).map_err(sql_error)?,
    )?;
    let durable_control_seq = decode_u64("control sequence", row.get(5).map_err(sql_error)?)?;
    let working_directory = super::validation::indexed_working_directory(
        &coordinates,
        durable_control_seq,
        row.get(6).map_err(sql_error)?,
        super::optional_text(
            row,
            7,
            rsi_agent_session_protocol::MAXIMUM_WORKSPACE_PATH_BYTES,
        )
        .map_err(sql_error)?,
    )?;
    Ok(StoreActivityRow {
        prompt_title: super::optional_text(
            row,
            8,
            rsi_agent_store_protocol::MAXIMUM_PROMPT_TITLE_BYTES,
        )
        .map_err(sql_error)?,
        session_id: SessionId::new(bounded_text(row, 0, 256).map_err(sql_error)?)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
        coordinates,
        working_directory,
        created_at_ms: decode_u64("indexed creation timestamp", row.get(2).map_err(sql_error)?)?,
        last_activity_ms: decode_u64("indexed activity timestamp", row.get(3).map_err(sql_error)?)?,
        durable_fact_seq: decode_u64("durable sequence", row.get(4).map_err(sql_error)?)?,
        durable_control_seq,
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
    key: Option<&str>,
    ordering: Ordering<'_>,
    after: Option<(u64, &SessionId)>,
    limit: usize,
) -> Result<(String, Vec<rusqlite::types::Value>)> {
    let column = match ordering {
        Ordering::Activity | Ordering::ActivityWithoutFacts => "last_activity_ms",
        Ordering::Created { .. } => "created_at_ms",
        Ordering::Identity => "session_id",
    };
    let order = if matches!(ordering, Ordering::Identity) {
        "session_id ASC".to_owned()
    } else {
        format!("{column} DESC, session_id DESC")
    };
    let watermark = if matches!(
        ordering,
        Ordering::Activity | Ordering::ActivityWithoutFacts
    ) {
        ", durable_seq, control_seq, directory_control_seq, working_directory, prompt_title"
    } else {
        ""
    };
    let mut parameters = Vec::new();
    let mut query = |scope: &ExecutionLocations| -> Result<String> {
        let (mut conditions, values) = selection(scope, key)?;
        conditions.push("session_id NOT IN (SELECT session_id FROM session_tombstones)".into());
        if matches!(ordering, Ordering::ActivityWithoutFacts) {
            conditions.push("durable_seq = 0".into());
        }
        parameters.extend(values);
        if let Ordering::Created {
            edited_domain: Some(domain),
        } = ordering
        {
            conditions.push("session_id IN (SELECT session_id FROM domain_heads WHERE domain_id = ? AND revision > 1)".into());
            parameters.push(domain.to_owned().into());
        }
        if let Some((timestamp, id)) = after {
            conditions.push(format!("({column}, session_id) < (?, ?)"));
            parameters.push(sqlite_u64("page cursor", timestamp)?.into());
            parameters.push(id.as_str().to_owned().into());
        }
        parameters.push(
            i64::try_from(limit)
                .map_err(|_| StoreError::Invalid("page limit".into()))?
                .into(),
        );
        Ok(format!(
            "SELECT session_id, coordinates_key, created_at_ms, last_activity_ms{watermark} FROM sessions {} ORDER BY {order} LIMIT ?",
            predicate(&conditions)
        ))
    };
    let sql = if let Some(selected) = locations
        .selected()
        .filter(|selected| selected.len() > 1 && key.is_none())
    {
        let queries = selected
            .iter()
            .map(|location| {
                let scope =
                    ExecutionLocations::only(std::collections::BTreeSet::from([location.clone()]))
                        .expect("one location");
                query(&scope).map(|query| format!("SELECT * FROM ({query})"))
            })
            .collect::<Result<Vec<_>>>()?;
        parameters.push(
            i64::try_from(limit)
                .map_err(|_| StoreError::Invalid("page limit".into()))?
                .into(),
        );
        format!(
            "SELECT * FROM ({}) ORDER BY {order} LIMIT ?",
            queries.join(" UNION ALL ")
        )
    } else {
        query(locations)?
    };
    Ok((sql, parameters))
}

fn selection(
    locations: &ExecutionLocations,
    key: Option<&str>,
) -> Result<(Vec<String>, Vec<rusqlite::types::Value>)> {
    let mut conditions = Vec::new();
    let mut parameters = Vec::new();
    if let Some(key) = key {
        conditions.push("coordinates_key = ?".into());
        parameters.push(key.to_owned().into());
    }
    if let Some(selected) = locations.selected() {
        if selected.is_empty() {
            conditions.push("0".into());
        } else {
            let placeholders = vec!["?"; selected.len()].join(",");
            conditions.push(format!(
                "json_extract(coordinates_key, '$.location') IN ({placeholders})"
            ));
            for location in selected {
                parameters.push(encode_json("execution location filter", location)?.into());
            }
        }
    }
    Ok((conditions, parameters))
}
fn predicate(conditions: &[String]) -> String {
    if conditions.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conditions.join(" AND "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activity_directory_uses_the_same_control_cut_as_the_original_workspace() {
        let connection = Connection::open_in_memory().unwrap();
        let mut statement = connection.prepare("SELECT 'one', '{\"location\":{\"kind\":\"local\"},\"path\":\"/original\"}', 1, 2, 1, 5, ?1, ?2, 'Discuss costs'").unwrap();
        let mut read = |seq: i64, path: Option<&str>| {
            let mut rows = statement.query(params![seq, path]).unwrap();
            activity_row(rows.next().unwrap().unwrap())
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
    fn maximum_location_union_preserves_all_rows_across_continuation_pages() {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch("CREATE TABLE session_tombstones(session_id TEXT PRIMARY KEY); CREATE TABLE sessions(session_id TEXT PRIMARY KEY, coordinates_key TEXT, created_at_ms INTEGER, last_activity_ms INTEGER, durable_seq INTEGER, control_seq INTEGER, directory_control_seq INTEGER, working_directory TEXT, prompt_title TEXT);").unwrap();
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
                    "INSERT INTO sessions VALUES(?1,?2,?3,?3,0,0,0,NULL,NULL)",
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
        connection.execute_batch("CREATE TABLE session_tombstones(session_id TEXT PRIMARY KEY); CREATE TABLE sessions(session_id TEXT PRIMARY KEY, coordinates_key TEXT, created_at_ms INTEGER, last_activity_ms INTEGER, durable_seq INTEGER, control_seq INTEGER, directory_control_seq INTEGER, working_directory TEXT, prompt_title TEXT);").unwrap();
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
                .prepare("INSERT INTO sessions VALUES(?1,?2,?3,?3,0,0,0,NULL,NULL)")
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
