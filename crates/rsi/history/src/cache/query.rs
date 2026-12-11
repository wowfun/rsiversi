use super::*;
use rsi_history_api::{Match, QueryCursor, QueryProgress, QueryScope, SourceCoverage};
use std::collections::BTreeMap;

fn compute_visibility(sources: &[(String, SourceCoverage)]) -> Result<String> {
    let mut hasher = Sha256::new();
    let visible = sources.iter().map(|(_, source)| {
        (
            &source.scope,
            &source.coverage.source,
            source.reference_allowed,
        )
    });
    serde::Serializer::collect_seq(&mut serde_json::Serializer::new(&mut hasher), visible)
        .map_err(invalid)?;
    Ok(hex::encode(hasher.finalize()))
}

fn scan_query_matches(
    connection: &Connection,
    admitted: &BTreeMap<&str, usize>,
    sources: &[(String, SourceCoverage)],
    lexical: &str,
    start: i64,
) -> Result<(Vec<Match>, bool, i64)> {
    let mut more = false;
    let mut retained = 32 * 1024;
    let mut matches = Vec::new();
    let mut last_id = 0i64;
    let mut collect_row =
        |id: i64, source: &str, length: i64, bytes: Option<String>| -> Result<bool> {
            let Some(&source_idx) = admitted.get(source) else {
                return Ok(true);
            };
            if matches.len() == 64 {
                more = true;
                return Ok(false);
            }
            let length = usize::try_from(length).map_err(invalid)?;
            if id <= 0 || length == 0 || length > 16384 {
                return Err(invalid("invalid query candidate"));
            }
            let entry = &sources[source_idx].1;
            let charge = length + entry.label.len() * 2 + 384;
            if retained + charge > 256 * 1024 {
                more = true;
                return Ok(false);
            }
            let bytes = bytes.ok_or_else(|| invalid("invalid query candidate"))?;
            let hit: Hit = serde_json::from_str(&bytes).map_err(invalid)?;
            hit.validate()?;
            if hit.source != entry.coverage.source {
                return Err(invalid("cached source identity mismatch"));
            }
            retained += charge;
            last_id = id;
            matches.push(Match {
                label: entry.label.clone(),
                scope: entry.scope.clone(),
                hit,
                reference_allowed: entry.reference_allowed,
            });
            Ok(true)
        };
    let (sql_text, expression) = if admitted.len() <= 16 {
        let keys = admitted
            .keys()
            .map(|k| format!("\"{k}\""))
            .collect::<Vec<_>>()
            .join(" OR ");
        (
            "SELECT rowid,source,length(CAST(metadata AS BLOB)),CASE WHEN length(CAST(metadata AS BLOB)) BETWEEN 1 AND 16384 THEN metadata END FROM documents WHERE documents MATCH ?1 AND rowid>?2 ORDER BY rowid LIMIT 65",
            format!("source : ({keys}) AND body : ({lexical})"),
        )
    } else {
        (
            "SELECT rowid,source,length(CAST(metadata AS BLOB)),CASE WHEN length(CAST(metadata AS BLOB)) BETWEEN 1 AND 16384 THEN metadata END FROM documents WHERE documents MATCH ?1 AND rowid>?2 ORDER BY rowid",
            format!("body : ({lexical})"),
        )
    };
    let mut statement = connection.prepare_cached(sql_text).map_err(sql)?;
    let mut rows = statement.query(params![expression, start]).map_err(sql)?;
    while let Some(r) = rows.next().map_err(sql)? {
        let source: String = r.get(1).map_err(sql)?;
        if !admitted.contains_key(source.as_str()) {
            continue;
        }
        let id: i64 = r.get(0).map_err(sql)?;
        let length: i64 = r.get(2).map_err(sql)?;
        let bytes: Option<String> = r.get(3).map_err(sql)?;
        if !collect_row(id, &source, length, bytes)? {
            break;
        }
    }
    Ok((matches, more, last_id))
}

impl Cache {
    pub(crate) async fn remember(&self, scope: Scope, stop: CancellationToken) -> Result<()> {
        self.run(stop, move |db| {
            let source_key = key(&scope);
            let state_key = catalog_key(&source_key);
            if db
                .connection
                .query_row("SELECT 1 FROM state WHERE key=?1", [&state_key], |_| {
                    Ok(())
                })
                .optional()
                .map_err(sql)?
                .is_some()
            {
                return Ok(());
            }
            let encoded = serde_json::to_string(&scope).map_err(invalid)?;
            let (count, bytes): (i64, i64) = db
                .connection
                .query_row(
                    "SELECT count(*),coalesce(sum(length(CAST(value AS BLOB))),0) FROM state WHERE key>='c:' AND key<'c;'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(sql)?;
            if count >= 4096
                || bytes < 0
                || usize::try_from(bytes).map_err(invalid)? + encoded.len() > 1024 * 1024
            {
                return Err(ApiError::Capacity);
            }
            let tx = db.connection.transaction().map_err(sql)?;
            tx.execute(
                "INSERT INTO state(key,value) VALUES(?1,?2)",
                params![state_key, encoded],
            )
            .map_err(sql)?;
            db.meta.commit(tx, None)?;
            Ok(())
        })
        .await
    }
    pub(crate) async fn remember_batch(
        &self,
        scopes: Vec<Scope>,
        stop: CancellationToken,
    ) -> Result<()> {
        if scopes.is_empty() {
            return Ok(());
        }
        self.run(stop, move |db| {
            let mut count: i64 = 0;
            let mut bytes: i64 = 0;
            let mut loaded_totals = false;
            let tx = db.connection.transaction().map_err(sql)?;
            let mut check_stmt = tx
                .prepare("SELECT 1 FROM state WHERE key=?1")
                .map_err(sql)?;
            let mut insert_stmt = tx
                .prepare("INSERT INTO state(key,value) VALUES(?1,?2)")
                .map_err(sql)?;
            let mut inserted_any = false;
            let mut seen = std::collections::BTreeSet::new();
            for scope in scopes {
                let source_key = key(&scope);
                if !seen.insert(source_key.clone()) {
                    continue;
                }
                let state_key = catalog_key(&source_key);
                if check_stmt
                    .query_row([&state_key], |_| Ok(()))
                    .optional()
                    .map_err(sql)?
                    .is_some()
                {
                    continue;
                }
                if !loaded_totals {
                    let (c, b): (i64, i64) = tx
                        .query_row(
                            "SELECT count(*),coalesce(sum(length(CAST(value AS BLOB))),0) FROM state WHERE key>='c:' AND key<'c;'",
                            [],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .map_err(sql)?;
                    count = c;
                    bytes = b;
                    loaded_totals = true;
                }
                let encoded = serde_json::to_string(&scope).map_err(invalid)?;
                if count >= 4096
                    || bytes < 0
                    || usize::try_from(bytes).map_err(invalid)? + encoded.len() > 1024 * 1024
                {
                    return Err(ApiError::Capacity);
                }
                insert_stmt
                    .execute(params![state_key, encoded])
                    .map_err(sql)?;
                count += 1;
                bytes += i64::try_from(encoded.len()).map_err(invalid)?;
                inserted_any = true;
            }
            drop(check_stmt);
            drop(insert_stmt);
            if inserted_any {
                db.meta.commit(tx, None)?;
            } else {
                tx.commit().map_err(sql)?;
            }
            Ok(())
        })
        .await
    }
    pub(crate) async fn known_and_coverages(
        &self,
        range: QueryScope,
        stop: CancellationToken,
    ) -> Result<Vec<(String, Scope, Option<Coverage>)>> {
        self.run(stop, move |db| {
            if let QueryScope::Conversation { source } = range {
                let source_key = key(&source);
                let state_key = source_state_key(&source_key);
                let row: Option<(i64, Option<String>)> = db
                    .connection
                    .query_row(
                        "SELECT length(CAST(value AS BLOB)),CASE WHEN length(CAST(value AS BLOB)) BETWEEN 1 AND 8192 THEN value END FROM state WHERE key=?1",
                        [&state_key],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .map_err(sql)?;
                let cov = match row {
                    None => None,
                    Some((length, Some(bytes))) if (1..=8192).contains(&length) => {
                        let parsed: Coverage = serde_json::from_str(&bytes).map_err(invalid)?;
                        parsed.validate()?;
                        Some(parsed)
                    }
                    Some(_) => return Err(invalid("history coverage exceeds limit")),
                };
                return Ok(vec![(source_key, source, cov)]);
            }
            let snapshot = match &mut db.catalog_snapshot {
                Some((revision, entries)) if *revision == db.meta.revision => entries,
                slot => {
                    let mut retained = 0usize;
                    let mut count = 0usize;
                    let mut scopes: Vec<(String, Scope)> = Vec::new();
                    let mut coverages: BTreeMap<String, Coverage> = BTreeMap::new();
                    {
                        let mut stmt = db
                            .connection
                            .prepare_cached(
                                "SELECT key,length(CAST(value AS BLOB)),CASE WHEN length(CAST(value AS BLOB))<=8192 THEN value END FROM state WHERE (key>='c:' AND key<'c;') OR (key>='s:' AND key<'s;') ORDER BY key",
                            )
                            .map_err(sql)?;
                        let mut rows = stmt.query([]).map_err(sql)?;
                        while let Some(row) = rows.next().map_err(sql)? {
                            let row_key: String = row.get(0).map_err(sql)?;
                            let length =
                                usize::try_from(row.get::<_, i64>(1).map_err(sql)?).map_err(invalid)?;
                            if let Some(source_key) = row_key.strip_prefix("c:") {
                                retained = retained.checked_add(length).ok_or(ApiError::Capacity)?;
                                count += 1;
                                if length == 0
                                    || length > 8192
                                    || retained > 2 * 1024 * 1024
                                    || count > 4096
                                {
                                    return Err(ApiError::Capacity);
                                }
                                let encoded: String = row.get(2).map_err(sql)?;
                                let scope: Scope = serde_json::from_str(&encoded).map_err(invalid)?;
                                scopes.push((source_key.to_owned(), scope));
                            } else if let Some(source_key) = row_key.strip_prefix("s:") {
                                if !(1..=8192).contains(&length) {
                                    return Err(invalid("history coverage exceeds limit"));
                                }
                                let encoded: String = row.get(2).map_err(sql)?;
                                let parsed: Coverage =
                                    serde_json::from_str(&encoded).map_err(invalid)?;
                                parsed.validate()?;
                                coverages.insert(source_key.to_owned(), parsed);
                            }
                        }
                    }
                    let entries = scopes.into_iter().map(|(key, scope)| {
                        let coverage = coverages.remove(&key);
                        (key, scope, coverage)
                    }).collect();
                    &mut slot.insert((db.meta.revision, entries)).1
                }
            };
            Ok(snapshot
                .iter()
                .filter(|(_, scope, _)| range.contains(scope))
                .cloned()
                .collect())
        })
        .await
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "The cache boundary receives query/cursor separately from the product-admitted principal, sources and progress."
    )]
    pub(crate) async fn query(
        &self,
        range: QueryScope,
        query: String,
        after: Option<QueryCursor>,
        caller: String,
        sources: Vec<(String, SourceCoverage)>,
        progress: QueryProgress,
        stop: CancellationToken,
    ) -> Result<Reply> {
        self.run(stop, move |db| {
            let revision = db.meta.revision;
            let mut cached_visibility: Option<String> = None;
            let start = if let Some(cursor) = after {
                if cursor.generation != db.meta.generation
                    || cursor.revision != revision.to_string()
                    || cursor.caller != caller
                    || cursor.visibility != compute_visibility(&sources)?
                {
                    return Ok(Reply::Stale {
                        reason: "History content or visibility changed; search again".into(),
                    });
                }
                cached_visibility = Some(cursor.visibility);
                i64::try_from(rsi_history_api::decimal(&cursor.after)?).map_err(invalid)?
            } else {
                0
            };
            let admitted: BTreeMap<&str, usize> = sources
                .iter()
                .enumerate()
                .filter(|(_, (_, s))| s.coverage.indexed_through != "0")
                .map(|(idx, (source_key, _))| (source_key.as_str(), idx))
                .collect();
            if admitted.is_empty() {
                return Ok(Reply::Matches {
                    progress,
                    matches: vec![],
                    next: None,
                });
            }
            let lexical = query
                .split_whitespace()
                .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
                .collect::<Vec<_>>()
                .join(" AND ");
            let (matches, more, last_id) =
                scan_query_matches(&db.connection, &admitted, &sources, &lexical, start)?;
            let next = if more {
                if last_id <= 0 {
                    return Err(invalid("empty query continuation"));
                }
                let visibility = match cached_visibility {
                    Some(v) => v,
                    None => compute_visibility(&sources)?,
                };
                Some(QueryCursor {
                    generation: db.meta.generation.clone(),
                    revision: revision.to_string(),
                    query,
                    scope: range,
                    caller,
                    visibility,
                    after: last_id.to_string(),
                })
            } else {
                None
            };
            Ok(Reply::Matches {
                progress,
                matches,
                next,
            })
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn warm_catalog_and_search_do_not_reread_state() {
        use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
        let directory = tempfile::tempdir().unwrap();
        let cache = Cache::open(directory.path().join("cache")).await.unwrap();
        let stop = CancellationToken::new();
        let scope: Scope = serde_json::from_value(json!({
            "workspace": "a".repeat(64), "conversation": {"kind": "external", "id": "one"},
        }))
        .unwrap();
        cache.remember(scope.clone(), stop.clone()).await.unwrap();
        let first = cache
            .known_and_coverages(QueryScope::AccessibleHost, stop.clone())
            .await
            .unwrap();
        assert_eq!(first.len(), 1);
        cache
            .run(stop.clone(), |db| {
                db.connection.flush_prepared_statement_cache();
                db.connection
                    .authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
                        AuthAction::Read {
                            table_name: "state",
                            ..
                        } => Authorization::Deny,
                        _ => Authorization::Allow,
                    }))
                    .map_err(sql)
            })
            .await
            .unwrap();
        let second = cache
            .known_and_coverages(QueryScope::AccessibleHost, stop.clone())
            .await
            .unwrap();
        assert_eq!(second[0].1, scope);
        let reply = cache
            .query(
                QueryScope::AccessibleHost,
                "needle".into(),
                None,
                "caller".into(),
                vec![],
                QueryProgress::default(),
                stop,
            )
            .await
            .unwrap();
        assert!(matches!(reply, Reply::Matches { matches, next: None, .. } if matches.is_empty()));
        cache.close().await;
    }

    #[tokio::test]
    async fn maximum_catalog_query_keeps_admitted_hits_and_excludes_other_sources() {
        let directory = tempfile::tempdir().unwrap();
        let cache = Cache::open(directory.path().join("cache")).await.unwrap();
        let mut sources = Vec::new();
        for index in 0..4096 {
            let id = format!("saved-{index}");
            let scope: Scope = serde_json::from_value(json!({"workspace":format!("{index:064x}"),"conversation":{"kind":"external","id":id}})).unwrap();
            let source = ReferenceSource::Observed {
                owner: "acp".into(),
                id,
                epoch: 1,
            };
            sources.push(SourceCoverage {
                label: "saved".into(),
                scope,
                unavailable: false,
                reference_allowed: true,
                coverage: Coverage {
                    source,
                    indexed_through: "1".into(),
                    observed_through: "1".into(),
                    omissions: "0".into(),
                    has_more: false,
                },
            });
        }
        let selected = sources[2048].clone();
        let keyed_sources: Vec<_> = sources.into_iter().map(|s| (key(&s.scope), s)).collect();
        cache.run(CancellationToken::new(), move |db| {
            let hit: Hit = serde_json::from_value(json!({"source":selected.coverage.source,"original":{"record":{"sequence":"1","kind":"human","content_index":0},"through_seq":"1","start":0,"end":6,"text_sha256":"a".repeat(64),"scanned_bytes":128},"preview":"needle"})).unwrap();
            db.connection.execute("INSERT INTO documents(body,source,metadata) VALUES('needle','denied','{}')",[]).map_err(sql)?;
            db.connection.execute("INSERT INTO documents(body,source,metadata) VALUES('needle',?1,?2)", params![key(&selected.scope),serde_json::to_string(&hit).unwrap()]).map_err(sql)?;
            Ok(())
        }).await.unwrap();
        let Reply::Matches { matches, next, .. } = cache
            .query(
                QueryScope::AccessibleHost,
                "needle".into(),
                None,
                "a".repeat(64),
                keyed_sources,
                QueryProgress::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap()
        else {
            panic!("maximum catalog page")
        };
        assert_eq!(matches.len(), 1);
        assert_eq!(
            serde_json::to_value(&matches[0].scope.conversation).unwrap()["id"],
            "saved-2048"
        );
        assert!(next.is_none());
        cache.close().await;
    }

    #[tokio::test]
    async fn global_query_pages_only_admitted_sources_and_fences_revision_caller_and_visibility() {
        let directory = tempfile::tempdir().unwrap();
        let cache = Cache::open(directory.path().join("cache")).await.unwrap();
        let mut sources = Vec::new();
        for (index, id) in ["first", "second", "denied"].into_iter().enumerate() {
            let scope:Scope=serde_json::from_value(json!({"workspace":format!("{:064x}",index+1),"conversation":{"kind":"external","id":id}})).unwrap();
            cache
                .remember(scope.clone(), CancellationToken::new())
                .await
                .unwrap();
            let source = ReferenceSource::Observed {
                owner: "acp".into(),
                id: id.into(),
                epoch: 1,
            };
            let coverage = Coverage {
                source: source.clone(),
                indexed_through: "70".into(),
                observed_through: "70".into(),
                omissions: "0".into(),
                has_more: false,
            };
            let source_key = key(&scope);
            cache.run(CancellationToken::new(),move|db|{
                for sequence in 1..=70 {
                    let hit:Hit=serde_json::from_value(json!({"source":source,"original":{"record":{"sequence":sequence.to_string(),"kind":"human","content_index":0},"through_seq":"70","start":0,"end":6,"text_sha256":"a".repeat(64),"scanned_bytes":128},"preview":"needle"})).unwrap();
                    db.connection.execute("INSERT INTO documents(body,source,metadata) VALUES('needle',?1,?2)",params![source_key,serde_json::to_string(&hit).unwrap()]).map_err(sql)?;
                }
                Ok(())
            }).await.unwrap();
            if id != "denied" {
                sources.push(SourceCoverage {
                    label: id.into(),
                    unavailable: false,
                    scope,
                    coverage,
                    reference_allowed: true,
                });
            }
        }
        let query = |after, caller, sources: Vec<SourceCoverage>| {
            let keyed = sources.into_iter().map(|s| (key(&s.scope), s)).collect();
            cache.query(
                QueryScope::AccessibleHost,
                "needle".into(),
                after,
                caller,
                keyed,
                QueryProgress::default(),
                CancellationToken::new(),
            )
        };
        let caller = "a".repeat(64);
        let Reply::Matches {
            matches,
            next: Some(cursor),
            ..
        } = query(None, caller.clone(), sources.clone()).await.unwrap()
        else {
            panic!("first bounded page")
        };
        assert_eq!(matches.len(), 64);
        assert!(matches.iter().all(|m| m.label == "first"));
        let Reply::Matches { matches, .. } =
            query(Some(cursor.clone()), caller.clone(), sources.clone())
                .await
                .unwrap()
        else {
            panic!("stable next page")
        };
        assert_eq!(matches.len(), 64);
        assert!(matches.iter().all(|m| m.label != "denied"));
        assert!(matches!(
            query(Some(cursor.clone()), "b".repeat(64), sources.clone())
                .await
                .unwrap(),
            Reply::Stale { .. }
        ));
        assert!(matches!(
            query(Some(cursor.clone()), caller.clone(), sources[..1].to_vec())
                .await
                .unwrap(),
            Reply::Stale { .. }
        ));
        let mut withdrawn = sources.clone();
        withdrawn[0].reference_allowed = false;
        assert!(matches!(
            query(Some(cursor.clone()), caller.clone(), withdrawn)
                .await
                .unwrap(),
            Reply::Stale { .. }
        ));
        cache
            .rebuild(
                key(&sources[0].scope),
                sources[0].coverage.source.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(matches!(
            query(Some(cursor), caller, sources).await.unwrap(),
            Reply::Stale { .. }
        ));
        cache.close().await;
    }
}
