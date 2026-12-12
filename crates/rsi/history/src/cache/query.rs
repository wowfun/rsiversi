use super::*;
use rsi_agent_session_protocol::{MAXIMUM_REFERENCE_TEXT_BYTES, ReferenceSelection};
use rsi_history_api::{Match, QueryCursor, QueryProgress, QueryScope, SourceCoverage};
use rusqlite::Row;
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

fn quoted(word: &str) -> String {
    format!("\"{}\"", word.replace('"', "\"\""))
}

fn excerpt(text: &str, at: usize) -> &str {
    let start = text.ceil_char_boundary(at.saturating_sub(24));
    let passage = &text[start..];
    match passage.char_indices().nth(240) {
        Some((end, _)) => &passage[..end],
        None => passage,
    }
}

pub(super) struct Candidate<'a> {
    connection: &'a Connection,
    row: &'a Row<'a>,
    term: &'a str,
    expression: &'a str,
}

impl Candidate<'_> {
    fn preview(&self, len: usize) -> Result<String> {
        let bytes = self
            .row
            .get_ref(3)
            .map_err(sql)?
            .as_bytes()
            .map_err(invalid)?;
        if bytes.len() != len || len > MAXIMUM_REFERENCE_TEXT_BYTES {
            return Err(invalid("invalid cached body length"));
        }
        let text = std::str::from_utf8(bytes).map_err(invalid)?;
        if text.len() <= 240 {
            return Ok(text.to_owned());
        }
        let term = self.term;
        if let Some((at, _)) = text.match_indices(term).find(|(at, _)| {
            !text[..*at].ends_with(char::is_alphanumeric)
                && !text[at + term.len()..].starts_with(char::is_alphanumeric)
        }) {
            return Ok(excerpt(text, at).to_owned());
        }
        // Only the tokenizer can locate a match after Unicode folding. Limit
        // retokenization to this admitted row, never the whole candidate list.
        let id: i64 = self.row.get(0).map_err(sql)?;
        let mut statement = self
            .connection
            .prepare_cached(
                "SELECT snippet(documents,0,char(31),'','…',10)
             FROM documents WHERE rowid=?1 AND documents MATCH ?2",
            )
            .map_err(sql)?;
        let mut rows = statement.query(params![id, self.expression]).map_err(sql)?;
        let matched = rows
            .next()
            .map_err(sql)?
            .ok_or_else(|| invalid("invalid cached match"))?;
        let marked = matched.get_ref(0).map_err(sql)?.as_str().map_err(invalid)?;
        let at = marked.find('\u{1f}').unwrap_or_default();
        let mut preview = excerpt(marked, at).replace('\u{1f}', "");
        preview.truncate(preview.floor_char_boundary(len));
        Ok(preview)
    }

    pub(super) fn read(&self, expected: &ReferenceSource) -> Result<(Hit, usize)> {
        let metadata = self
            .row
            .get_ref(2)
            .map_err(sql)?
            .as_bytes()
            .map_err(invalid)?;
        if metadata.len() > 16384 {
            return Err(invalid("invalid cached hit length"));
        }
        let (source, original): (ReferenceSource, ReferenceSelection) =
            serde_json::from_slice(metadata).map_err(invalid)?;
        if &source != expected {
            return Err(invalid("cached source identity mismatch"));
        }
        let preview = self.preview(original.end)?;
        // A JSON control character expands to at most six bytes. The remaining
        // fields are already encoded, apart from the fixed Hit object keys.
        let charge = metadata.len() + 64 + preview.len() * 6;
        let hit = Hit {
            source,
            original,
            preview,
        };
        hit.validate()?;
        Ok((hit, charge))
    }
}

pub(super) fn scan_hits<'a, T>(
    connection: &Connection,
    keys: impl ExactSizeIterator<Item = &'a str>,
    query: &str,
    start: i64,
    mut read: impl FnMut(&str, Candidate<'_>) -> Result<Option<(T, usize)>>,
) -> Result<(Vec<T>, bool, i64)> {
    // Only source keys and quoted user terms enter the FTS expression.
    let words = query.split_whitespace();
    let first = words
        .clone()
        .next()
        .expect("validated nonempty history query");
    let terms = words.map(quoted).collect::<Vec<_>>().join(" AND ");
    let expression = if keys.len() <= 16 {
        let keys = keys
            .map(|k| format!("\"{k}\""))
            .collect::<Vec<_>>()
            .join(" OR ");
        format!("source : ({keys}) AND body : ({terms})")
    } else {
        format!("body : ({terms})")
    };
    let mut statement = connection
        .prepare_cached(
            "SELECT rowid,source,metadata,body FROM documents
             WHERE documents MATCH ?1 AND rowid>?2 ORDER BY rowid",
        )
        .map_err(sql)?;
    let mut rows = statement.query(params![expression, start]).map_err(sql)?;
    let mut retained = 32 * 1024;
    let mut items = Vec::new();
    let mut last = start;
    while let Some(row) = rows.next().map_err(sql)? {
        let key = row.get_ref(1).map_err(sql)?.as_str().map_err(invalid)?;
        let candidate = Candidate {
            connection,
            row,
            term: first,
            expression: &expression,
        };
        let Some((item, charge)) = read(key, candidate)? else {
            continue;
        };
        if items.len() == 64 || retained + charge > 256 * 1024 {
            return Ok((items, true, last));
        }
        retained += charge;
        items.push(item);
        last = row.get(0).map_err(sql)?;
    }
    Ok((items, false, last))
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
            let admitted: BTreeMap<_, _> = sources
                .iter()
                .filter(|(_, s)| s.coverage.indexed_through != "0")
                .map(|(key, source)| (key.as_str(), source))
                .collect();
            if admitted.is_empty() {
                return Ok(Reply::Matches {
                    progress,
                    matches: vec![],
                    next: None,
                });
            }
            let (matches, more, last_id) = scan_hits(
                &db.connection,
                admitted.keys().copied(),
                &query,
                start,
                |key, candidate| {
                    let Some(entry) = admitted.get(key) else {
                        return Ok(None);
                    };
                    let (hit, charge) = candidate.read(&entry.coverage.source)?;
                    let cost = charge + 6 * entry.label.len() + 384;
                    Ok(Some((
                        Match {
                            label: entry.label.clone(),
                            scope: entry.scope.clone(),
                            hit,
                            reference_allowed: entry.reference_allowed,
                        },
                        cost,
                    )))
                },
            )?;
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
            db.connection.execute("INSERT INTO documents(body,source,metadata) VALUES('needle','denied','{}')",[]).map_err(sql)?;
            let body = format!("{} needle tail", "other ".repeat(700));
            insert_text(db,&key(&selected.scope),&selected.coverage.source,1,&body)?;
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
        let hit = &matches[0].hit;
        assert!(hit.preview.contains("needle"));
        assert!(hit.preview.len() <= 240);
        assert_eq!(hit.original.end, 4212);
        assert_eq!(hit.original.start, 0);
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
            cache
                .run(CancellationToken::new(), move |db| {
                    for sequence in 1..=70 {
                        insert_text(db, &source_key, &source, sequence, "needle")?;
                    }
                    Ok(())
                })
                .await
                .unwrap();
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
