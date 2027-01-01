use super::*;
use crate::{authority::Principal, discovery::AdmittedSource};
use rsi_agent_session_protocol::MAXIMUM_REFERENCE_TEXT_BYTES;
use rsi_history_api::{Highlight, Match, QueryCursor, QueryProgress, QueryScope};
use rusqlite::Row;

fn compute_visibility(sources: &[(Arc<str>, AdmittedSource)]) -> String {
    rsi_counters::observe!(Hashing);
    let mut hasher = Sha256::new();
    hasher.update((sources.len() as u64).to_le_bytes());
    for (key, source) in sources {
        hasher.update((key.len() as u64).to_le_bytes());
        hasher.update(key.as_bytes());
        match &source.coverage.source {
            ReferenceSource::Native { binding } => {
                hasher.update([0]);
                hasher.update((binding.session_id.as_str().len() as u64).to_le_bytes());
                hasher.update(binding.session_id.as_str().as_bytes());
                hasher.update(binding.header_sha256.as_bytes());
            }
            ReferenceSource::Observed { owner, id, epoch } => {
                hasher.update([1]);
                hasher.update((owner.len() as u64).to_le_bytes());
                hasher.update(owner.as_bytes());
                hasher.update((id.len() as u64).to_le_bytes());
                hasher.update(id.as_bytes());
                hasher.update(epoch.to_le_bytes());
            }
        }
        hasher.update([u8::from(source.reference_allowed)]);
    }
    hex::encode(hasher.finalize())
}

fn excerpt(text: &str, at: usize) -> (&str, usize) {
    let start = text[..at]
        .char_indices()
        .rev()
        .nth(59)
        .map_or(0, |(index, _)| index);
    let passage = &text[start..];
    let end = passage
        .char_indices()
        .nth(240)
        .map_or(passage.len(), |(index, _)| index);
    (&passage[..end], start)
}

fn literal_excerpt(text: &str, query: &str, anchor: usize) -> (String, Vec<Highlight>) {
    let (preview, start) = excerpt(text, anchor);
    let mut spans = Vec::new();
    let mut cursor = 0;
    let mut offset = 0;
    for (at, word) in preview.match_indices(query) {
        offset += preview[cursor..at].encode_utf16().count();
        let end = offset + word.encode_utf16().count();
        spans.push(Highlight { start: offset, end });
        offset = end;
        cursor = at + word.len();
    }
    if spans.is_empty() && anchor >= start {
        // A long phrase can cross the right edge of its own excerpt.
        let start = preview[..anchor - start].encode_utf16().count();
        spans.push(Highlight {
            start,
            end: preview.encode_utf16().count(),
        });
    }
    (preview.to_owned(), spans)
}

fn marked_excerpt(marked: &str, maximum: usize) -> (String, Vec<Highlight>) {
    let anchor = marked.find('\u{1f}').unwrap_or_default();
    let (fragment, _) = excerpt(marked, anchor);
    let mut text = String::with_capacity(fragment.len());
    let mut spans = Vec::new();
    let mut start = None;
    let mut offset = 0;
    for c in fragment.chars() {
        match c {
            '\u{1f}' => start = Some(offset),
            '\u{1e}' => {
                if let Some(begin) = start.take()
                    && begin < offset
                {
                    spans.push(Highlight {
                        start: begin,
                        end: offset,
                    });
                }
            }
            _ => {
                if text.len() + c.len_utf8() > maximum {
                    break;
                }
                text.push(c);
                offset += c.len_utf16();
            }
        }
    }
    if let Some(begin) = start
        && begin < offset
    {
        spans.push(Highlight {
            start: begin,
            end: offset,
        });
    }
    (text, spans)
}

pub(super) struct Candidate<'a> {
    connection: &'a Connection,
    row: &'a Row<'a>,
    term: &'a str,
    expression: &'a str,
}

impl Candidate<'_> {
    fn preview(&self, text: &str) -> Result<(String, Vec<Highlight>)> {
        let term = self.term;
        if let Some((at, _)) = text
            .match_indices(term)
            .find(|(at, _)| !text[..*at].ends_with(char::is_alphanumeric))
        {
            return Ok(literal_excerpt(text, term, at));
        }
        // Only FTS knows how its tokenizer folded each matched token.
        let id: i64 = self.row.get(0).map_err(sql)?;
        let mut statement = self
            .connection
            .prepare_cached(
                "SELECT snippet(documents,0,char(31),char(30),'',32)
             FROM documents WHERE rowid=?1 AND documents MATCH ?2",
            )
            .map_err(sql)?;
        let mut rows = statement.query(params![id, self.expression]).map_err(sql)?;
        let matched = rows
            .next()
            .map_err(sql)?
            .ok_or_else(|| invalid("invalid cached match"))?;
        let marked = matched.get_ref(0).map_err(sql)?.as_str().map_err(invalid)?;
        Ok(marked_excerpt(marked, text.len()))
    }
    pub(super) fn read(&self, expected: &ReferenceSource) -> Result<(Hit, Vec<Highlight>, usize)> {
        let metadata = self
            .row
            .get_ref(2)
            .map_err(sql)?
            .as_bytes()
            .map_err(invalid)?;
        if metadata.len() > 16384 {
            return Err(invalid("invalid cached hit length"));
        }
        let bytes = self
            .row
            .get_ref(3)
            .map_err(sql)?
            .as_bytes()
            .map_err(invalid)?;
        if bytes.len() > MAXIMUM_REFERENCE_TEXT_BYTES {
            return Err(invalid("invalid cached body length"));
        }
        rsi_counters::observe!(Encoding);
        let text = std::str::from_utf8(bytes).map_err(invalid)?;
        let (source, original) = crate::source::indexed_selection(metadata, text, expected)?;
        let (preview, highlights) = self.preview(text)?;
        // Allow for the full digest, Hit and selection keys, and JSON escaping.
        let charge = metadata.len() + 256 + preview.len() * 6 + highlights.len() * 26;
        let hit = Hit {
            source,
            original,
            preview,
        };
        Ok((hit, highlights, charge))
    }
}

pub(super) fn scan_hits<'a, S, T>(
    connection: &Connection,
    keys: impl Iterator<Item = &'a str> + Clone,
    query: &str,
    start: i64,
    mut admit: impl FnMut(&str) -> Result<Option<S>>,
    mut read: impl FnMut(S, Candidate<'_>) -> Result<(T, usize)>,
) -> Result<(Vec<T>, bool, i64)> {
    let mut keys = keys.peekable();
    if keys.peek().is_none() {
        return Ok((Vec::new(), false, start));
    }
    // Only source keys and quoted user terms enter the FTS expression.
    let words = query.split_whitespace();
    let mut expression = String::new();
    if keys.clone().nth(16).is_none() {
        expression = source_filter(keys);
        expression.push_str(" AND ");
    }
    expression.push_str("body : (");
    append_terms(&mut expression, words, " AND ");
    // Only the last body token may still be in progress while typing.
    expression.push_str("*)");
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
        let Some(source) = admit(key)? else { continue };
        if items.len() == 64 {
            return Ok((items, true, last));
        }
        let candidate = Candidate {
            connection,
            row,
            term: query.trim(),
            expression: &expression,
        };
        let (item, charge) = read(source, candidate)?;
        if retained + charge > 256 * 1024 {
            return Ok((items, true, last));
        }
        retained += charge;
        items.push(item);
        last = row.get(0).map_err(sql)?;
    }
    Ok((items, false, last))
}

fn register<K: AsRef<str>>(
    db: &mut Database,
    schema: Schema,
    scopes: impl Iterator<Item = (K, Scope)>,
) -> Result<()> {
    let mut scopes = scopes
        .filter(|(key, _)| db.meta.registered(key.as_ref()).is_none())
        .peekable();
    if scopes.peek().is_none() {
        return schema.ensure(db);
    }

    let tx = schema.begin(&mut db.connection)?;
    let mut totals = None;
    let mut additions = Vec::new();
    {
        let mut insert = tx
            .prepare_cached(
                "INSERT INTO state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO NOTHING",
            )
            .map_err(sql)?;
        for (source_key, scope) in scopes {
            let encoded = super::encode_scope(&scope);
            if insert
                .execute(params![catalog_key(source_key.as_ref()), encoded])
                .map_err(sql)?
                == 0
            {
                continue;
            }
            // Without a snapshot, the first count already includes this insert.
            let prior =
                totals.or_else(|| db.meta.catalog.as_ref().map(|c| (c.entries.len(), c.bytes)));
            let (count, bytes) = match prior {
                Some((count, bytes)) => (count + 1, bytes + encoded.len()),
                None => tx.query_row(
                    "SELECT count(*),sum(length(CAST(value AS BLOB))) FROM state WHERE key>='c:' AND key<'c;'",
                    [],
                    |row| Ok((row.get::<_, u32>(0)? as usize, row.get::<_, u32>(1)? as usize)),
                ).map_err(sql)?,
            };
            if count > 4096 || bytes > 1024 * 1024 {
                return Err(ApiError::Capacity);
            }
            totals = Some((count, bytes));
            if db.meta.catalog.is_some() {
                let position = if schema == Schema::New {
                    None
                } else {
                    read_position(&tx, source_key.as_ref())?
                };
                additions.push((
                    Arc::from(source_key.as_ref()),
                    (Arc::new(scope), position.map(Arc::new)),
                ));
            }
        }
    }
    let Some((_, bytes)) = totals else {
        return tx.commit().map_err(sql);
    };
    db.meta.commit(tx, None)?;
    if let Some(catalog) = &mut db.meta.catalog {
        catalog.bytes = bytes;
        catalog.entries.extend(additions);
    }
    Ok(())
}

impl Cache {
    pub(crate) async fn prepare_advance(
        &self,
        scope: Scope,
        source: ReferenceSource,
        stop: CancellationToken,
    ) -> Result<(String, Coverage)> {
        self.run_initial(stop, move |db, schema| {
            let key = key(&scope);
            register(db, schema, std::iter::once((&key, scope)))?;
            let coverage = db.load(&key, source)?;
            Ok((key, coverage))
        })
        .await
    }

    pub(crate) async fn known_and_coverages(
        &self,
        range: QueryScope,
        stop: CancellationToken,
    ) -> Result<Vec<CatalogEntry>> {
        let (entries, _) = self.catalog(range, Vec::new(), stop).await?;
        Ok(entries)
    }

    pub(crate) async fn catalog(
        &self,
        range: QueryScope,
        discovered: Vec<Scope>,
        stop: CancellationToken,
    ) -> Result<(Vec<CatalogEntry>, bool)> {
        self.run_initial(stop, move |db, schema| {
            let conversation_only = matches!(range, QueryScope::Conversation { .. });
            if !conversation_only && db.meta.catalog.is_none() {
                let mut retained = 0;
                let mut entries = BTreeMap::new();
                let mut stmt = db
                    .connection
                    .prepare_cached(
                        "SELECT substr(c.key,3),c.value,s.value
                         FROM state AS c LEFT JOIN state AS s ON s.key='s:'||substr(c.key,3)
                         WHERE c.key>='c:' AND c.key<'c;'",
                    )
                    .map_err(sql)?;
                let mut rows = stmt.query([]).map_err(sql)?;
                while let Some(row) = rows.next().map_err(sql)? {
                    let text = row.get_ref(1).map_err(sql)?.as_str().map_err(invalid)?;
                    retained += text.len();
                    if entries.len() >= 4096
                        || !(1..=8192).contains(&text.len())
                        || retained > 2 * 1024 * 1024
                    {
                        return Err(ApiError::Capacity);
                    }
                    let scope = super::decode_scope(text)?;
                    let coverage = row
                        .get_ref(2)
                        .map_err(sql)?
                        .as_str_or_null()
                        .map_err(invalid)?
                        .map(decode_coverage)
                        .transpose()?;
                    let key: Arc<str> = row
                        .get_ref(0)
                        .map_err(sql)?
                        .as_str()
                        .map_err(invalid)?
                        .into();
                    entries.insert(key, (Arc::new(scope), coverage.map(Arc::new)));
                }
                db.meta.catalog = Some(Catalog {
                    entries,
                    bytes: retained,
                });
            }
            let limited = match register(
                db,
                schema,
                discovered.into_iter().map(|scope| (key(&scope), scope)),
            ) {
                Ok(()) => false,
                Err(ApiError::Capacity) => {
                    schema.ensure(db)?;
                    true
                }
                Err(error) => return Err(error),
            };
            if let QueryScope::Conversation { source } = range {
                let source_key = key(&source);
                let cov = db
                    .meta
                    .position(&db.connection, &source_key)?
                    .map(|v| Arc::new(v.into_owned()));
                return Ok((vec![(source_key.into(), Arc::new(source), cov)], limited));
            }
            let snapshot = db.meta.catalog.as_ref().expect("catalog loaded");
            let mut selected = if matches!(range, QueryScope::AccessibleHost) {
                Vec::with_capacity(snapshot.entries.len())
            } else {
                Vec::new()
            };
            for (key, (scope, coverage)) in &snapshot.entries {
                if range.contains(scope) {
                    selected.push((Arc::clone(key), Arc::clone(scope), coverage.clone()));
                }
            }
            Ok((selected, limited))
        })
        .await
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "The cache boundary receives query/cursor separately from the product-admitted principal, sources and progress."
    )]
    /// Admission preserves catalog order by source key.
    pub(crate) async fn query(
        &self,
        range: QueryScope,
        query: String,
        after: Option<QueryCursor>,
        caller: Principal,
        sources: Vec<(Arc<str>, AdmittedSource)>,
        progress: QueryProgress,
        stop: CancellationToken,
    ) -> Result<Reply> {
        self.run(stop, move |db| {
            let revision = db.meta.revision;
            let start = if let Some(cursor) = &after {
                if cursor.generation != db.meta.generation
                    || cursor.revision != revision.to_string()
                    || cursor.caller != caller.digest()
                    || cursor.visibility != compute_visibility(&sources)
                {
                    return Ok(Reply::Stale {
                        reason: "History content or visibility changed; search again".into(),
                    });
                }
                i64::try_from(rsi_history_api::decimal(&cursor.after)?).map_err(invalid)?
            } else {
                0
            };
            let indexed = |source: &AdmittedSource| source.coverage.indexed_through != 0;
            let keys = sources
                .iter()
                .filter(|(_, s)| indexed(s))
                .map(|(key, _)| key.as_ref());
            let (matches, more, last_id) = scan_hits(
                &db.connection,
                keys,
                &query,
                start,
                |key| {
                    let Ok(i) = sources.binary_search_by(|(id, _)| id.as_ref().cmp(key)) else {
                        return Ok(None);
                    };
                    let entry = &sources[i].1;
                    Ok(indexed(entry).then_some(entry))
                },
                |entry, candidate| {
                    let (hit, highlights, charge) = candidate.read(&entry.coverage.source)?;
                    let cost = charge + 6 * entry.label.len() + 384;
                    Ok((
                        Match {
                            label: entry.label.to_string(),
                            scope: entry.scope.as_ref().clone(),
                            hit,
                            highlights,
                            reference_allowed: entry.reference_allowed,
                        },
                        cost,
                    ))
                },
            )?;
            let next = if more {
                if last_id <= 0 {
                    return Err(invalid("empty query continuation"));
                }
                let (caller, visibility) = match after {
                    Some(cursor) => (cursor.caller, cursor.visibility),
                    None => (caller.digest(), compute_visibility(&sources)),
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

    fn external(id: &str) -> Scope {
        serde_json::from_value(json!({
            "workspace":"a".repeat(64), "conversation":{"kind":"external","id":id},
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn first_registration_and_schema_are_one_commit() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cache");
        let cache = Cache::open(path.clone()).await.unwrap();
        let scope = external("first");
        let stop = CancellationToken::new();
        cache
            .run_initial(stop.clone(), move |db, schema| {
                let commits = Arc::new(AtomicUsize::new(0));
                let count = commits.clone();
                db.connection
                    .commit_hook(Some(move || {
                        count.fetch_add(1, Ordering::Relaxed);
                        false
                    }))
                    .unwrap();
                register(
                    db,
                    schema,
                    [scope.clone(), scope].into_iter().map(|s| (key(&s), s)),
                )?;
                assert_eq!(commits.load(Ordering::Relaxed), 1);
                Ok(())
            })
            .await
            .unwrap();
        let created = cache
            .known_and_coverages(QueryScope::AccessibleHost, stop.clone())
            .await
            .unwrap();
        assert_eq!(created.len(), 1);
        assert_eq!(*created[0].1, external("first"));
        cache.close().await;

        let reopened = Cache::open(path).await.unwrap();
        assert_eq!(
            reopened
                .known_and_coverages(QueryScope::AccessibleHost, stop)
                .await
                .unwrap(),
            created
        );
        reopened.close().await;
    }

    #[tokio::test]
    async fn committed_registration_reopens_from_the_wal_without_shared_memory() {
        use rusqlite::config::DbConfig;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("cache");
        let cache = Cache::open(path.clone()).await.unwrap();
        let stop = CancellationToken::new();
        let scope = external("registered");
        let (expected, limited) = cache
            .catalog(
                QueryScope::AccessibleHost,
                vec![scope.clone(), scope],
                stop.clone(),
            )
            .await
            .unwrap();
        assert!(!limited);
        assert_eq!(expected.len(), 1);
        let generation = cache
            .run(stop.clone(), |db| {
                db.connection
                    .set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
                    .map_err(sql)?;
                Ok(db.meta.generation.clone())
            })
            .await
            .unwrap();
        let shm = path.join("history.sqlite3-shm");
        let wal = path.join("history.sqlite3-wal");
        assert!(!shm.exists());
        cache.close().await;
        assert!(std::fs::metadata(&wal).unwrap().len() > 0);
        let reopened = Cache::open(path.clone()).await.unwrap();
        assert_eq!(
            reopened
                .known_and_coverages(QueryScope::AccessibleHost, stop.clone())
                .await
                .unwrap(),
            expected
        );
        assert_eq!(
            reopened
                .run(stop, |db| Ok(db.meta.generation.clone()))
                .await
                .unwrap(),
            generation
        );
        assert!(!shm.exists());
        reopened.close().await;
        assert!(!wal.exists());

        let inspection = Connection::open_with_flags(
            path.join("history.sqlite3"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        assert_eq!(valid(&inspection).unwrap().generation, generation);
        drop(inspection);
        let cache = Cache::open(path).await.unwrap();
        assert_eq!(
            cache
                .known_and_coverages(QueryScope::AccessibleHost, CancellationToken::new())
                .await
                .unwrap(),
            expected
        );
        cache.close().await;
    }

    #[tokio::test]
    async fn aborted_initial_commit_leaves_no_registration_and_can_retry() {
        let directory = tempfile::tempdir().unwrap();
        let cache = Cache::open(directory.path().join("cache")).await.unwrap();
        let stop = CancellationToken::new();
        cache
            .run_initial(stop.clone(), move |db, schema| {
                db.connection.commit_hook(Some(|| true)).unwrap();
                let scope = external("first");
                register(db, schema, std::iter::once((key(&scope), scope)))
            })
            .await
            .unwrap_err();
        let (existing, limited) = cache
            .catalog(QueryScope::AccessibleHost, Vec::new(), stop.clone())
            .await
            .unwrap();
        assert!(!limited);
        assert!(existing.is_empty());
        let (retry, limited) = cache
            .catalog(QueryScope::AccessibleHost, vec![external("first")], stop)
            .await
            .unwrap();
        assert!(!limited);
        assert_eq!(retry.len(), 1);
        cache.close().await;
    }

    #[tokio::test]
    async fn cancelled_first_page_rolls_back_schema_and_scopes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cache");
        let cache = Cache::open(path.clone()).await.unwrap();
        let stop = CancellationToken::new();
        let result = cache
            .run_initial(stop.clone(), move |db, schema| {
                let page = (0..512).map(|n| {
                    if n == 2 {
                        stop.cancel();
                    }
                    let scope = external(&n.to_string());
                    (key(&scope), scope)
                });
                register(db, schema, page)
            })
            .await;
        assert!(matches!(result, Err(ApiError::ShuttingDown)));
        cache.close().await;
        // WAL can persist page one before the first application transaction.
        let file = path.join("history.sqlite3");
        assert!(std::fs::metadata(&file).unwrap().len() <= 4096);
        let empty = Connection::open(file).unwrap();
        assert_eq!(
            empty
                .query_row("SELECT count(*) FROM sqlite_schema", [], |row| row
                    .get::<_, u32>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            empty
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            0
        );
        drop(empty);
        let cache = Cache::open(path).await.unwrap();
        let (created, limited) = cache
            .catalog(
                QueryScope::AccessibleHost,
                vec![external("retry")],
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!limited);
        assert_eq!(created.len(), 1);
        assert_eq!(*created[0].1, external("retry"));
        cache.close().await;
    }

    #[tokio::test]
    async fn extending_a_loaded_catalog_needs_only_the_new_position() {
        use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cache");
        let cache = Cache::open(path.clone()).await.unwrap();
        let stop = CancellationToken::new();
        let scope = |id: String| -> Scope {
            serde_json::from_value(json!({
                "workspace":"a".repeat(64), "conversation":{"kind":"external","id":id},
            }))
            .unwrap()
        };
        let first = (0..1_000).map(|n| scope(n.to_string())).collect();
        let (entries, limited) = cache
            .catalog(QueryScope::AccessibleHost, first, stop.clone())
            .await
            .unwrap();
        assert!(!limited);
        assert_eq!(entries.len(), 1_000);
        let new = scope("new".into());
        let state = source_state_key(&key(&new));
        let prior = initial(ReferenceSource::Observed {
            owner: "acp".into(),
            id: "new".into(),
            epoch: 17,
        });
        let encoded = encode_coverage(&prior);
        cache
            .run(stop.clone(), move |db| {
                db.connection
                    .execute("INSERT INTO state VALUES(?1,?2)", params![state, encoded])
                    .map_err(sql)?;
                db.connection.flush_prepared_statement_cache();
                db.connection
                    .authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
                        AuthAction::Function {
                            function_name: "sum" | "count" | "substr",
                        } => Authorization::Deny,
                        _ => Authorization::Allow,
                    }))
                    .map_err(sql)
            })
            .await
            .unwrap();
        let (updated, limited) = cache
            .catalog(
                QueryScope::AccessibleHost,
                vec![new.clone(), new.clone()],
                stop.clone(),
            )
            .await
            .unwrap();
        assert!(!limited);
        assert_eq!(updated.len(), 1_001);
        assert_eq!(
            updated
                .iter()
                .find(|(_, scope, _)| **scope == new)
                .unwrap()
                .2,
            Some(Arc::new(prior))
        );
        cache.close().await;
        let reopened = Cache::open(path).await.unwrap();
        assert_eq!(
            reopened
                .known_and_coverages(QueryScope::AccessibleHost, stop)
                .await
                .unwrap(),
            updated
        );
        reopened.close().await;
    }

    #[tokio::test]
    async fn mixed_registration_extends_the_catalog_only_after_the_whole_page_fits() {
        let directory = tempfile::tempdir().unwrap();
        let cache = Cache::open(directory.path().join("cache")).await.unwrap();
        let stop = CancellationToken::new();
        let scope = external;
        let page = |scopes| cache.catalog(QueryScope::AccessibleHost, scopes, stop.clone());
        let (initial, limited) = page(vec![scope("one")]).await.unwrap();
        assert!(!limited);
        assert_eq!(initial.len(), 1);
        let (current, limited) = page(vec![scope("one"), scope("two"), scope("two")])
            .await
            .unwrap();
        assert!(!limited);
        assert_eq!(current.len(), 2);
        assert!(current.iter().any(|(_, s, _)| **s == scope("two")));

        let (full, limited) = page((3..=4095).map(|n| scope(&n.to_string())).collect())
            .await
            .unwrap();
        assert!(!limited);
        assert_eq!(full.len(), 4095);
        let (unchanged, limited) = page(vec![scope("last"), scope("excess")]).await.unwrap();
        assert!(limited);
        assert_eq!(unchanged, full);
        let (complete, limited) = page(vec![scope("last")]).await.unwrap();
        assert!(!limited);
        assert_eq!(complete.len(), 4096);
        cache.close().await;
    }

    #[tokio::test]
    async fn long_native_ids_reach_the_byte_limit_before_the_row_limit() {
        let directory = tempfile::tempdir().unwrap();
        let cache = Cache::open(directory.path().join("cache")).await.unwrap();
        let stop = CancellationToken::new();
        let scope = |n: usize| -> Scope {
            serde_json::from_value(json!({
                "workspace": "a".repeat(64), "conversation": {"kind": "native", "id": format!("{n:0256}")},
            }))
            .unwrap()
        };
        let page = |scopes| cache.catalog(QueryScope::AccessibleHost, scopes, stop.clone());
        let fit = 1024 * 1024 / super::encode_scope(&scope(0)).len();
        assert!(fit < 4096);
        let (empty, limited) = page((0..=fit).map(scope).collect()).await.unwrap();
        assert!(limited);
        assert!(empty.is_empty());
        let (initial, limited) = page((1..fit).map(scope).collect()).await.unwrap();
        assert!(!limited);
        let (unchanged, limited) = page(vec![scope(fit), scope(fit + 1)]).await.unwrap();
        assert!(limited);
        assert_eq!(unchanged, initial);
        let (full, limited) = page(vec![scope(fit)]).await.unwrap();
        assert!(!limited);
        assert_eq!(full.len(), fit);
        assert!(page(vec![scope(fit + 1)]).await.unwrap().1);
        cache.close().await;
    }

    #[tokio::test]
    async fn catalog_pairs_positions_by_key_and_rejects_corrupt_progress() {
        let directory = tempfile::tempdir().unwrap();
        let cache = Cache::open(directory.path().join("cache")).await.unwrap();
        let stop = CancellationToken::new();
        let mut scopes = ["alpha", "beta", "gamma", "delta"].map(external);
        scopes.sort_by_cached_key(key);
        let registered = scopes[1..].to_vec();
        let position = |epoch| {
            initial(ReferenceSource::Observed {
                owner: "acp".into(),
                id: "observed".into(),
                epoch,
            })
        };
        let keys = scopes.each_ref().map(key);
        cache
            .run_initial(stop.clone(), move |db, schema| {
                register(
                    db,
                    schema,
                    registered.into_iter().map(|scope| (key(&scope), scope)),
                )?;
                for i in [0, 1, 3] {
                    db.connection
                        .execute(
                            "INSERT INTO state VALUES(?1,?2)",
                            params![
                                source_state_key(&keys[i]),
                                encode_coverage(&position(i as u64 + 1))
                            ],
                        )
                        .map_err(sql)?;
                }
                Ok(())
            })
            .await
            .unwrap();
        // Load the positions seeded directly in SQLite through the cold path.
        cache.close().await;
        let cache = Cache::open(directory.path().join("cache")).await.unwrap();
        assert_eq!(
            cache
                .known_and_coverages(QueryScope::AccessibleHost, stop.clone())
                .await
                .unwrap(),
            [Some(position(2)), None, Some(position(4))]
                .into_iter()
                .zip(&scopes[1..])
                .map(|(cov, scope)| (
                    key(scope).into(),
                    Arc::new(scope.clone()),
                    cov.map(Arc::new)
                ))
                .collect::<Vec<_>>()
        );
        let uncatalogued = cache
            .known_and_coverages(
                QueryScope::Conversation {
                    source: scopes[0].clone(),
                },
                stop.clone(),
            )
            .await
            .unwrap();
        assert_eq!(uncatalogued[0].2, Some(Arc::new(position(1))));
        cache
            .run(stop.clone(), move |db| {
                let tx = db.connection.transaction().map_err(sql)?;
                tx.execute(
                    "INSERT INTO state VALUES(?1,'{}')",
                    [source_state_key(&key(&scopes[2]))],
                )
                .map_err(sql)?;
                tx.commit().map_err(sql)
            })
            .await
            .unwrap();
        cache.close().await;
        let cache = Cache::open(directory.path().join("cache")).await.unwrap();
        assert!(
            cache
                .known_and_coverages(QueryScope::AccessibleHost, stop)
                .await
                .is_err()
        );
        cache.close().await;
    }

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
        let source = ReferenceSource::Observed {
            owner: "acp".into(),
            id: "one".into(),
            epoch: 1,
        };
        let (registered, position) = cache
            .prepare_advance(scope.clone(), source.clone(), stop.clone())
            .await
            .unwrap();
        assert_eq!(registered, key(&scope));
        assert_eq!(position, initial(source));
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
        let (second, limited) = cache
            .catalog(
                QueryScope::AccessibleHost,
                vec![scope.clone()],
                stop.clone(),
            )
            .await
            .unwrap();
        assert!(!limited);
        assert_eq!(*second[0].1, scope);
        let direct = cache
            .known_and_coverages(
                QueryScope::Conversation {
                    source: scope.clone(),
                },
                stop.clone(),
            )
            .await
            .unwrap();
        assert_eq!(direct, second);
        assert_eq!(
            cache
                .prepare_advance(scope, position.source.clone(), stop.clone())
                .await
                .unwrap(),
            (registered, position)
        );
        let reply = cache
            .query(
                QueryScope::AccessibleHost,
                "needle".into(),
                None,
                Principal::Local,
                vec![],
                QueryProgress::default(),
                stop,
            )
            .await
            .unwrap();
        assert!(matches!(reply, Reply::Matches { matches, next: None, .. } if matches.is_empty()));
        cache.close().await;
    }

    fn in_catalog_order(sources: Vec<AdmittedSource>) -> Vec<(Arc<str>, AdmittedSource)> {
        let mut keyed: Vec<_> = sources
            .into_iter()
            .map(|s| (Arc::<str>::from(key(&s.scope)), s))
            .collect();
        keyed.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        keyed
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
            sources.push(AdmittedSource {
                label: "saved".into(),
                scope: Arc::new(scope),
                unavailable: false,
                reference_allowed: true,
                coverage: Arc::new(Coverage {
                    source,
                    indexed_through: 1,
                    observed_through: 1,
                    omissions: 0,
                    has_more: false,
                }),
            });
        }
        let selected = sources[2048].clone();
        // An interrupted reset can leave matches in FTS after clearing coverage.
        let first = Arc::make_mut(&mut sources[0].coverage);
        first.indexed_through = 0;
        first.has_more = true;
        let reset = key(&sources[0].scope);
        let keyed_sources = in_catalog_order(sources);
        cache.run(CancellationToken::new(), move |db| {
            db.connection.execute(
                "INSERT INTO documents(body,source,metadata) VALUES('needle','denied','{}'),('needle',?1,'{}')",
                [reset],
            ).map_err(sql)?;
            let body = format!("{} needle tail", "other ".repeat(700));
            for sequence in 1..=64 {
                insert_text(db,&key(&selected.scope),&selected.coverage.source,sequence,&body)?;
            }
            db.connection.execute(
                "INSERT INTO documents(body,source,metadata) VALUES('needle','denied','{}')",
                [],
            ).map_err(sql)?;
            Ok(())
        }).await.unwrap();
        let Reply::Matches { matches, next, .. } = cache
            .query(
                QueryScope::AccessibleHost,
                "needle".into(),
                None,
                Principal::Local,
                keyed_sources,
                QueryProgress::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap()
        else {
            panic!("maximum catalog page")
        };
        assert_eq!(matches.len(), 64);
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

    #[test]
    fn a_damaged_next_hit_only_fails_its_own_page() {
        let db = test_database();
        let source = ReferenceSource::Observed {
            owner: "acp".into(),
            id: "saved".into(),
            epoch: 1,
        };
        for sequence in 1..=64 {
            insert_text(&db, "abc", &source, sequence, "needle").unwrap();
        }
        db.connection
            .execute(
                "INSERT INTO documents(body,source,metadata) VALUES('needle','abc','{}')",
                [],
            )
            .unwrap();
        let page = |start| {
            scan_hits(
                &db.connection,
                std::iter::once("abc"),
                "needle",
                start,
                |_| Ok(Some(&source)),
                |selected, candidate| {
                    candidate
                        .read(selected)
                        .map(|(hit, _, charge)| (hit, charge))
                },
            )
        };
        let (hits, more, last) = page(0).unwrap();
        assert_eq!((hits.len(), more, last), (64, true, 64));
        assert!(page(last).is_err());
    }

    #[tokio::test]
    async fn global_query_pages_only_admitted_sources_and_fences_revision_caller_and_visibility() {
        let directory = tempfile::tempdir().unwrap();
        let cache = Cache::open(directory.path().join("cache")).await.unwrap();
        let mut sources = Vec::new();
        for (index, id) in ["first", "second", "denied"].into_iter().enumerate() {
            let scope:Scope=serde_json::from_value(json!({"workspace":format!("{:064x}",index+1),"conversation":{"kind":"external","id":id}})).unwrap();
            let registered = scope.clone();
            let source = ReferenceSource::Observed {
                owner: "acp".into(),
                id: id.into(),
                epoch: 1,
            };
            let coverage = Coverage {
                source: source.clone(),
                indexed_through: 70,
                observed_through: 70,
                omissions: 0,
                has_more: false,
            };
            let source_key = key(&scope);
            cache
                .run_initial(CancellationToken::new(), move |db, schema| {
                    register(db, schema, std::iter::once((&source_key, registered)))?;
                    for sequence in 1..=70 {
                        insert_text(db, &source_key, &source, sequence, "needle")?;
                    }
                    Ok(())
                })
                .await
                .unwrap();
            if id != "denied" {
                sources.push(AdmittedSource {
                    label: id.into(),
                    unavailable: false,
                    scope: Arc::new(scope),
                    coverage: Arc::new(coverage),
                    reference_allowed: true,
                });
            }
        }
        let query = |after, caller, sources: Vec<AdmittedSource>| {
            let keyed = in_catalog_order(sources);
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
        let caller = Principal::Local;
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
        let mut withdrawn = sources.clone();
        withdrawn[0].reference_allowed = false;
        let foreign = Principal::Device(rsi_api_protocol::DeviceId::from_bytes([7; 16]));
        for (principal, visible) in [
            (foreign, sources.clone()),
            (caller.clone(), sources[..1].to_vec()),
            (caller.clone(), withdrawn),
        ] {
            let reply = query(Some(cursor.clone()), principal, visible)
                .await
                .unwrap();
            assert!(matches!(reply, Reply::Stale { .. }));
        }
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
