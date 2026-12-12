use super::source::Batch;
use super::{
    ApiError, Arc, CancellationToken, Coverage, Hit, Mutex, PathBuf, Reply, Result, Scope, check,
    invalid,
};
use rsi_agent_session_protocol::ReferenceSource;
use rsi_history_api::Cursor;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use sha2::{Digest as _, Sha256};
use std::{
    fs::{File, OpenOptions},
    path::Path,
};
mod query;

const MAXIMUM_PAGES: i64 = 1024 * 1024 * 1024 / 4096;
type CatalogSnapshot = (i64, Vec<(String, Scope, Option<Coverage>)>);
struct Database {
    connection: Connection,
    meta: CacheMeta,
    catalog_snapshot: Option<CatalogSnapshot>,
}

#[derive(Debug)]
struct LeasedCache {
    database: Option<Database>,
    path: PathBuf,
    _lease: File,
}

impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HistoryDatabase").finish_non_exhaustive()
    }
}

/// The directory lease and any open `SQLite` connection outlive retained work.
#[derive(Debug)]
pub(super) struct Cache {
    inner: Arc<Mutex<Option<LeasedCache>>>,
}
pub(super) fn key(scope: &Scope) -> String {
    let mut hasher = Sha256::new();
    serde_json::to_writer(&mut hasher, scope).expect("typed scope");
    hex::encode(hasher.finalize())
}
fn sql(error: rusqlite::Error) -> ApiError {
    match &error {
        rusqlite::Error::SqliteFailure(code, _)
            if matches!(
                code.code,
                rusqlite::ErrorCode::DiskFull
                    | rusqlite::ErrorCode::OperationInterrupted
                    | rusqlite::ErrorCode::DatabaseBusy
                    | rusqlite::ErrorCode::DatabaseLocked
            ) =>
        {
            ApiError::Capacity
        }
        rusqlite::Error::SqliteFailure(code, _)
            if matches!(
                code.code,
                rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
            ) =>
        {
            invalid(error)
        }
        _ => ApiError::Backend(error.to_string()),
    }
}
fn generation() -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(invalid)?;
    Ok(hex::encode(bytes))
}
pub(super) fn initial(source: ReferenceSource) -> Coverage {
    Coverage {
        source,
        indexed_through: "0".into(),
        observed_through: "0".into(),
        omissions: "0".into(),
        has_more: true,
    }
}
const STATE_META_KEY: &str = "m";

fn catalog_key(source_key: &str) -> String {
    format!("c:{source_key}")
}

fn source_state_key(source_key: &str) -> String {
    format!("s:{source_key}")
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CacheMeta {
    generation: String,
    revision: i64,
}

impl CacheMeta {
    fn commit(&mut self, tx: rusqlite::Transaction<'_>, generation: Option<String>) -> Result<()> {
        let revision = self.revision.checked_add(1).ok_or(ApiError::Capacity)?;
        write_meta(
            &tx,
            generation.as_deref().unwrap_or(&self.generation),
            revision,
        )?;
        tx.commit().map_err(sql)?;
        self.revision = revision;
        if let Some(generation) = generation {
            self.generation = generation;
        }
        Ok(())
    }
}

fn read_meta(connection: &Connection) -> Result<CacheMeta> {
    let mut statement = connection
        .prepare_cached(
            "SELECT CASE WHEN length(CAST(value AS BLOB))<=128 THEN value END FROM state WHERE key=?1",
        )
        .map_err(sql)?;
    let encoded: Option<String> = statement
        .query_row([STATE_META_KEY], |row| row.get(0))
        .optional()
        .map_err(sql)?
        .flatten();
    let Some(encoded) = encoded else {
        return Err(invalid("invalid cache generation record"));
    };
    let (generation, revision): (String, i64) = serde_json::from_str(&encoded).map_err(invalid)?;
    if revision < 0 {
        return Err(invalid("invalid cache revision"));
    }
    if generation.len() != 32
        || !generation
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(invalid("invalid cache generation"));
    }
    Ok(CacheMeta { generation, revision })
}

fn write_meta(connection: &Connection, generation: &str, revision: i64) -> Result<()> {
    let encoded = serde_json::to_string(&(generation, revision)).map_err(invalid)?;
    connection
        .execute(
            "INSERT INTO state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![STATE_META_KEY, encoded],
        )
        .map_err(sql)?;
    Ok(())
}

pub(super) fn decode_coverage(bytes: &str, source: ReferenceSource) -> Result<Coverage> {
    let coverage: Coverage = serde_json::from_str(bytes).map_err(invalid)?;
    coverage.validate()?;
    Ok(if coverage.source == source {
        coverage
    } else {
        initial(source)
    })
}

fn load_with_exists(
    connection: &Connection,
    key: &str,
    source: ReferenceSource,
) -> Result<(Coverage, bool)> {
    let state_key = source_state_key(key);
    let row: Option<(i64, Option<String>)> = {
        let mut stmt = connection
            .prepare_cached(
                "SELECT length(CAST(value AS BLOB)),CASE WHEN length(CAST(value AS BLOB)) BETWEEN 1 AND 8192 THEN value END FROM state WHERE key=?1",
            )
            .map_err(sql)?;
        stmt.query_row([&state_key], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .map_err(sql)?
    };
    let Some((length, bytes)) = row else {
        return Ok((initial(source), false));
    };
    if !(1..=8192).contains(&length) {
        return Err(invalid("history coverage exceeds limit"));
    }
    let bytes = bytes.ok_or_else(|| invalid("invalid history coverage"))?;
    Ok((decode_coverage(&bytes, source)?, true))
}

fn load(connection: &Connection, key: &str, source: ReferenceSource) -> Result<Coverage> {
    load_with_exists(connection, key, source).map(|(coverage, _)| coverage)
}
fn budget(connection: &mut Connection, stop: CancellationToken) -> Result<()> {
    let mut steps = 0;
    connection
        .progress_handler(
            1000,
            Some(move || {
                steps += 1000;
                stop.is_cancelled() || steps > 40_000_000
            }),
        )
        .map_err(invalid)
}
fn open(path: &Path) -> Result<Connection> {
    let mut connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(sql)?;
    budget(&mut connection, CancellationToken::new())?;
    connection.execute_batch("PRAGMA journal_mode=DELETE;PRAGMA synchronous=NORMAL;PRAGMA temp_store=MEMORY;PRAGMA cache_size=-16384;PRAGMA page_size=4096;").map_err(sql)?;
    connection
        .pragma_update(None, "max_page_count", MAXIMUM_PAGES)
        .map_err(sql)?;
    Ok(connection)
}
const SCHEMA: &str = "CREATE TABLE state(key TEXT PRIMARY KEY NOT NULL,value TEXT NOT NULL CHECK(length(CAST(value AS BLOB))<=8192)) STRICT,WITHOUT ROWID;CREATE VIRTUAL TABLE documents USING fts5(body,source,metadata UNINDEXED,tokenize='unicode61');PRAGMA user_version=5;";

fn schema(connection: &Connection) -> Result<CacheMeta> {
    let transaction = connection.unchecked_transaction().map_err(sql)?;
    transaction.execute_batch(SCHEMA).map_err(sql)?;
    let generation = generation()?;
    write_meta(&transaction, &generation, 0)?;
    transaction.commit().map_err(sql)?;
    Ok(CacheMeta {
        generation,
        revision: 0,
    })
}
fn expected_schema_layout() -> Result<&'static [(String, String)]> {
    static EXPECTED: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
    if let Some(layout) = EXPECTED.get() {
        return Ok(layout.as_slice());
    }
    let expected = Connection::open_in_memory().map_err(sql)?;
    expected.execute_batch(SCHEMA).map_err(sql)?;
    let layout = expected
        .prepare("SELECT name,coalesce(sql,'') FROM sqlite_master ORDER BY name LIMIT 32")
        .map_err(sql)?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(sql)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sql)?;
    Ok(EXPECTED.get_or_init(|| layout).as_slice())
}
fn valid(connection: &Connection) -> Result<CacheMeta> {
    let page_size: u32 = connection
        .pragma_query_value(None, "page_size", |row| row.get(0))
        .map_err(sql)?;
    if page_size != 4096 {
        return Err(invalid("unsupported cache page size"));
    }
    let version: u32 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(sql)?;
    if version != 5 {
        return Err(invalid("obsolete history cache"));
    }
    // Inspect only bounded schema metadata, never the FTS contents on startup.
    let actual: Vec<(String, String)> = connection
        .prepare("SELECT name,coalesce(sql,'') FROM sqlite_master ORDER BY name LIMIT 32")
        .map_err(sql)?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(sql)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sql)?;
    if actual.as_slice() != expected_schema_layout()? {
        return Err(invalid("obsolete history cache schema"));
    }
    read_meta(connection)
}
fn source_match(key: &str) -> String {
    format!("source : \"{}\"", key.replace('"', "\"\""))
}
fn clear_documents(db: &mut Database, filter: &str, stop: &CancellationToken) -> Result<()> {
    loop {
        check(stop)?;
        budget(&mut db.connection, stop.clone())?;
        let tx = db.connection.transaction().map_err(sql)?;
        let deleted = tx.execute(
            "DELETE FROM documents WHERE rowid IN (SELECT rowid FROM documents WHERE documents MATCH ?1 LIMIT 128)",
            [filter],
        ).map_err(sql)?;
        tx.commit().map_err(sql)?;
        if deleted < 128 {
            return Ok(());
        }
    }
}
fn private_file(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options
            .mode(0o600)
            .custom_flags(i32::try_from(rustix::fs::OFlags::NOFOLLOW.bits()).expect("native flag"));
    }
    if std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_file() || m.file_type().is_symlink()) {
        return Err(invalid("history cache file is not private regular storage"));
    }
    let file = options.open(path).map_err(invalid)?;
    let metadata = file.metadata().map_err(invalid)?;
    if !metadata.is_file() {
        return Err(invalid("history cache requires regular files"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let named = std::fs::symlink_metadata(path).map_err(invalid)?;
        if metadata.uid() != rustix::process::geteuid().as_raw()
            || metadata.nlink() != 1
            || metadata.mode() & 0o077 != 0
            || named.dev() != metadata.dev()
            || named.ino() != metadata.ino()
        {
            return Err(invalid("history cache file ownership mismatch"));
        }
    }
    Ok(file)
}
fn directory(root: &Path) -> Result<File> {
    if !root.is_absolute() {
        return Err(invalid("history cache directory must be absolute"));
    }
    #[cfg(unix)]
    let _directory =
        rsi_files_native_fs::create_absolute_directory_no_follow(root).map_err(invalid)?;
    #[cfg(not(unix))]
    std::fs::create_dir_all(root).map_err(invalid)?;
    let metadata = std::fs::symlink_metadata(root).map_err(invalid)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(invalid("history cache must be a dedicated directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if metadata.uid() != rustix::process::geteuid().as_raw() || metadata.mode() & 0o077 != 0 {
            return Err(invalid("history directory must be private"));
        }
    }
    for item in std::fs::read_dir(root).map_err(invalid)? {
        let item = item.map_err(invalid)?;
        if ![".writer.lock", "history.sqlite3", "history.sqlite3-journal"]
            .iter()
            .any(|name| item.file_name() == *name)
            || !item.file_type().map_err(invalid)?.is_file()
        {
            return Err(invalid("history directory contains unrelated files"));
        }
    }
    let lease = private_file(&root.join(".writer.lock"))?;
    lease.try_lock().map_err(|_| ApiError::Capacity)?;
    Ok(lease)
}
fn open_database(path: &Path) -> Result<Database> {
    let size = private_file(path)?.metadata().map_err(invalid)?.len();
    if size > 1024 * 1024 * 1024 {
        return Err(invalid("history cache exceeds 1 GiB"));
    }
    let journal = path.with_file_name("history.sqlite3-journal");
    let fresh = size == 0 && !journal.try_exists().map_err(invalid)?;
    let result = open(path).and_then(|connection| {
        let meta = if fresh {
            schema(&connection)?
        } else {
            valid(&connection)?
        };
        Ok(Database {
            connection,
            meta,
            catalog_snapshot: None,
        })
    });
    match result {
        Err(ApiError::Invalid(_)) if !fresh => {
            // The cache directory lease covers reconstruction of these two derived files.
            for entry in [&journal, path] {
                if entry.try_exists().map_err(invalid)? {
                    drop(private_file(entry)?);
                    std::fs::remove_file(entry).map_err(invalid)?;
                }
            }
            drop(private_file(path)?);
            let connection = open(path)?;
            let meta = schema(&connection)?;
            Ok(Database {
                connection,
                meta,
                catalog_snapshot: None,
            })
        }
        other => other,
    }
}

impl Cache {
    pub async fn open(directory_path: PathBuf) -> Result<Self> {
        let owner = tokio::task::spawn_blocking(move || {
            #[cfg(unix)]
            let directory_path =
                rsi_files_native_fs::resolve_absolute_root_alias(&directory_path, true)
                    .map_err(invalid)?;
            let lease = directory(&directory_path)?;
            let path = directory_path.join("history.sqlite3");
            let exists = path.try_exists().map_err(invalid)?;
            let recover = exists
                || directory_path
                    .join("history.sqlite3-journal")
                    .try_exists()
                    .map_err(invalid)?;
            let database = recover.then(|| open_database(&path)).transpose()?;
            Ok::<_, ApiError>(LeasedCache {
                database,
                path,
                _lease: lease,
            })
        })
        .await
        .map_err(invalid)??;
        Ok(Self {
            inner: Arc::new(Mutex::new(Some(owner))),
        })
    }
    async fn run<T: Send + 'static>(
        &self,
        stop: CancellationToken,
        work: impl FnOnce(&mut Database) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            check(&stop)?;
            let mut guard = inner.lock().expect("history cache");
            let owner = guard.as_mut().ok_or(ApiError::ShuttingDown)?;
            let database = match owner.database {
                Some(ref mut db) => db,
                None => owner.database.insert(open_database(&owner.path)?),
            };
            budget(&mut database.connection, stop.clone())?;
            let result = work(database);
            database
                .connection
                .progress_handler(0, None::<fn() -> bool>)
                .map_err(invalid)?;
            check(&stop)?;
            result
        })
        .await
        .map_err(invalid)?
    }
    pub async fn close(&self) {
        let inner = self.inner.clone();
        let _ =
            tokio::task::spawn_blocking(move || drop(inner.lock().expect("history cache").take()))
                .await;
    }
    pub async fn coverage(
        &self,
        key: String,
        source: ReferenceSource,
        stop: CancellationToken,
    ) -> Result<Coverage> {
        self.run(stop, move |db| load(&db.connection, &key, source))
            .await
    }
    pub async fn advance(
        &self,
        key: String,
        previous: Coverage,
        batch: Batch,
        stop: CancellationToken,
    ) -> Result<Reply> {
        self.run(stop.clone(),move|db|{
        let actual=load(&db.connection,&key,previous.source.clone())?;if actual!=previous{return Err(invalid("history progress changed"));}
        if previous.indexed_through=="0" && db.connection.query_row("SELECT rowid FROM documents WHERE documents MATCH ?1 LIMIT 1",[source_match(&key)],|row|row.get::<_,i64>(0)).optional().map_err(sql)?.is_some() {clear_documents(db,&source_match(&key),&stop)?;budget(&mut db.connection,stop.clone())?;}
        let has_documents = !batch.documents.is_empty();
        let tx=db.connection.transaction().map_err(sql)?;
        for document in batch.documents {tx.execute("INSERT INTO documents(body,source,metadata) VALUES (?1,?2,?3)",params![document.text,key,document.metadata_json]).map_err(sql)?;}
        let coverage=Coverage{source:previous.source.clone(),indexed_through:batch.through.to_string(),observed_through:batch.horizon.to_string(),omissions:rsi_history_api::decimal(&previous.omissions)?.checked_add(batch.omissions).ok_or_else(||invalid("history omission count exhausted"))?.to_string(),has_more:batch.has_more};coverage.validate()?;
        if !has_documents && coverage == previous { return Ok(Reply::Coverage { coverage }); }
        let state_key = source_state_key(&key);
        let count:i64=tx.query_row("SELECT count(*) FROM state WHERE key>='s:' AND key<'s;'",[],|row|row.get(0)).map_err(invalid)?;
        if count>=4096 && tx.query_row("SELECT 1 FROM state WHERE key=?1",[&state_key],|_|Ok(())).optional().map_err(invalid)?.is_none(){return Err(ApiError::Capacity);}
        tx.execute("INSERT INTO state(key,value) VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",params![state_key,serde_json::to_string(&coverage).map_err(invalid)?]).map_err(sql)?;
        db.meta.commit(tx, Some(generation()?))?;
        Ok(Reply::Coverage{coverage})
    }).await
    }
    #[expect(
        clippy::too_many_lines,
        reason = "Batched multi-source advance validates persisted watermarks, runs deferred reset cleanup, and commits all documents in one transaction."
    )]
    pub async fn advance_batch(
        &self,
        items: Vec<(String, Coverage, Batch)>,
        stop: CancellationToken,
    ) -> Result<Vec<Coverage>> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        self.run(stop.clone(), move |db| {
            // Fast O(1) check: if `documents` is completely empty, no deferred reset cleanup can exist.
            let has_any_documents: bool = db
                .connection
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM documents_content LIMIT 1)")
                .map_err(sql)?
                .query_row([], |row| row.get(0))
                .map_err(sql)?;
            if has_any_documents
                && items
                    .iter()
                    .any(|(_, previous, _)| previous.indexed_through == "0")
            {
                let mut dirty_keys = Vec::new();
                {
                    let read_tx = db.connection.transaction().map_err(sql)?;
                    let mut find_doc = read_tx
                        .prepare_cached(
                            "SELECT rowid FROM documents WHERE documents MATCH ?1 LIMIT 1",
                        )
                        .map_err(sql)?;
                    for (source_key, previous, _) in &items {
                        check(&stop)?;
                        if previous.indexed_through != "0" {
                            continue;
                        }
                        let (actual, _) =
                            load_with_exists(&read_tx, source_key, previous.source.clone())?;
                        if actual.source != previous.source
                            || actual.indexed_through != previous.indexed_through
                            || actual.omissions != previous.omissions
                        {
                            return Err(invalid("history progress changed"));
                        }
                        if find_doc
                            .query_row([source_match(source_key)], |row| row.get::<_, i64>(0))
                            .optional()
                            .map_err(sql)?
                            .is_some()
                        {
                            dirty_keys.push(source_key.clone());
                        }
                    }
                    drop(find_doc);
                    read_tx.commit().map_err(sql)?;
                }
                for source_key in dirty_keys {
                    clear_documents(db, &source_match(&source_key), &stop)?;
                    budget(&mut db.connection, stop.clone())?;
                }
            }
            let tx = db.connection.transaction().map_err(sql)?;
            let mut actuals = Vec::with_capacity(items.len());
            for (source_key, previous, _) in &items {
                check(&stop)?;
                let (actual, existed) =
                    load_with_exists(&tx, source_key, previous.source.clone())?;
                if actual.source != previous.source
                    || actual.indexed_through != previous.indexed_through
                    || actual.omissions != previous.omissions
                {
                    return Err(invalid("history progress changed"));
                }
                actuals.push((actual, existed));
            }
            let mut state_count: i64 = tx
                .prepare_cached("SELECT count(*) FROM state WHERE key>='s:' AND key<'s;'")
                .map_err(invalid)?
                .query_row([], |row| row.get(0))
                .map_err(invalid)?;
            let mut insert_doc = tx
                .prepare_cached("INSERT INTO documents(body,source,metadata) VALUES (?1,?2,?3)")
                .map_err(sql)?;
            let mut upsert_state = tx
                .prepare_cached(
                    "INSERT INTO state(key,value) VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                )
                .map_err(sql)?;
            let mut updated = Vec::with_capacity(items.len());
            let mut changed_any = false;
            for ((source_key, previous, batch), (actual, existed)) in items.into_iter().zip(actuals)
            {
                check(&stop)?;
                let has_documents = !batch.documents.is_empty();
                for document in batch.documents {
                    insert_doc
                        .execute(params![
                            document.text,
                            source_key,
                            document.metadata_json
                        ])
                        .map_err(sql)?;
                }
                let coverage = Coverage {
                    source: previous.source.clone(),
                    indexed_through: batch.through.to_string(),
                    observed_through: batch.horizon.to_string(),
                    omissions: rsi_history_api::decimal(&previous.omissions)?
                        .checked_add(batch.omissions)
                        .ok_or_else(|| invalid("history omission count exhausted"))?
                        .to_string(),
                    has_more: batch.has_more,
                };
                coverage.validate()?;
                if !has_documents && coverage == actual {
                    updated.push(coverage);
                    continue;
                }
                let state_key = source_state_key(&source_key);
                if !existed {
                    if state_count >= 4096 {
                        return Err(ApiError::Capacity);
                    }
                    state_count += 1;
                }
                upsert_state
                    .execute(params![
                        state_key,
                        serde_json::to_string(&coverage).map_err(invalid)?
                    ])
                    .map_err(sql)?;
                changed_any = true;
                updated.push(coverage);
            }
            drop(insert_doc);
            drop(upsert_state);
            if changed_any {
                db.meta.commit(tx, Some(generation()?))?;
            } else {
                tx.commit().map_err(sql)?;
            }
            Ok(updated)
        })
        .await
    }
    pub async fn rebuild(
        &self,
        key: String,
        source: ReferenceSource,
        stop: CancellationToken,
    ) -> Result<Reply> {
        self.rebuild_sources(vec![key], stop).await?;
        Ok(Reply::Coverage {
            coverage: initial(source),
        })
    }

    pub async fn rebuild_sources(&self, keys: Vec<String>, stop: CancellationToken) -> Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        self.run(stop.clone(), move |db| {
            let tx = db.connection.transaction().map_err(sql)?;
            {
                let mut delete = tx
                    .prepare_cached("DELETE FROM state WHERE key=?1")
                    .map_err(sql)?;
                for key in &keys {
                    delete.execute([source_state_key(key)]).map_err(sql)?;
                }
            }
            db.meta.commit(tx, Some(generation()?))?;
            let filter = keys
                .iter()
                .map(|key| source_match(key))
                .collect::<Vec<_>>()
                .join(" OR ");
            clear_documents(db, &filter, &stop)
        })
        .await
    }
    pub async fn search(
        &self,
        key: String,
        scope: Scope,
        query: String,
        after: Option<Cursor>,
        coverage: Coverage,
        stop: CancellationToken,
    ) -> Result<Reply> {
        self.run(stop, move |db| {
            let start = if let Some(after) = after {
                if after.generation != db.meta.generation {
                    return Err(invalid("history cursor expired after rebuild"));
                }
                i64::try_from(rsi_history_api::decimal(&after.after)?).map_err(invalid)?
            } else {
                0
            };
            if coverage.indexed_through == "0" {
                return Ok(Reply::Hits {
                    coverage,
                    hits: Vec::new(),
                    next: None,
                });
            }
            let (hits, more, last) = query::scan_hits(
                &db.connection,
                std::iter::once(key.as_str()),
                &query,
                start,
                |source, candidate| {
                    if source != key {
                        return Err(invalid("cached source key mismatch"));
                    }
                    candidate.read(&coverage.source).map(Some)
                },
            )?;
            let next = more.then(|| Cursor {
                generation: db.meta.generation.clone(),
                query,
                scope,
                after: last.to_string(),
            });
            Ok(Reply::Hits {
                coverage,
                hits,
                next,
            })
        })
        .await
    }
}

#[cfg(test)]
fn insert_text(
    db: &Database,
    key: &str,
    source: &ReferenceSource,
    seq: u64,
    text: &str,
) -> Result<()> {
    use rsi_agent_session_protocol::{ReferenceContentKind, ReferenceRecord};
    let record = ReferenceRecord {
        sequence: seq,
        kind: ReferenceContentKind::Human,
        content_index: 0,
    };
    let document = super::source::document(source, record, text, seq, text.len() + 128)?;
    db.connection
        .execute(
            "INSERT INTO documents(body,source,metadata) VALUES(?1,?2,?3)",
            params![document.text, key, document.metadata_json],
        )
        .map_err(sql)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snippets_locate_folded_words_and_reject_mismatched_metadata() {
        let connection = Connection::open_in_memory().unwrap();
        let meta = schema(&connection).unwrap();
        let db = Database {
            connection,
            meta,
            catalog_snapshot: None,
        };
        let source = ReferenceSource::Observed {
            owner: "acp".into(),
            id: "saved".into(),
            epoch: 1,
        };
        let body = format!("{} Café résumé {}", "🫖".repeat(1600), "故事".repeat(400));
        insert_text(&db, "abc", &source, 1, &body).unwrap();
        let lookup = |term: &str, expected: &ReferenceSource| {
            query::scan_hits(
                &db.connection,
                std::iter::once("abc"),
                term,
                0,
                |_, candidate| candidate.read(expected).map(Some),
            )
        };
        for term in ["cafe resume", "CAFÉ", "Café"] {
            let (hits, more, _) = lookup(term, &source).unwrap();
            assert_eq!(hits.len(), 1);
            assert!(!more);
            assert!(hits[0].preview.contains("Café"));
            assert!(hits[0].preview.chars().count() <= 240);
            assert_eq!(hits[0].original.end, body.len());
        }
        let other = ReferenceSource::Observed {
            owner: "acp".into(),
            id: "saved".into(),
            epoch: 2,
        };
        assert!(lookup("Café", &other).is_err());
        db.connection
            .execute("UPDATE documents SET body='Café'", [])
            .unwrap();
        assert!(lookup("Café", &source).is_err());
    }

    #[tokio::test]
    async fn source_search_and_rebuild_do_not_scan_unrelated_documents() {
        let root = tempfile::tempdir().unwrap();
        let cache = Cache::open(root.path().join("cache")).await.unwrap();
        let source = ReferenceSource::Observed {
            owner: "acp".into(),
            id: "history".into(),
            epoch: 1,
        };
        let scope:Scope=serde_json::from_value(serde_json::json!({"workspace":"b".repeat(64),"conversation":{"kind":"external","id":"history"}})).unwrap();
        let key = key(&scope);
        cache.run(CancellationToken::new(),{let key=key.clone();let source=source.clone();move |db| {
            db.connection.progress_handler(0,None::<fn()->bool>).unwrap();
            db.connection.execute("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<500000) INSERT INTO documents(body,source,metadata) SELECT 'needle','unrelated','{}' FROM n",[]).map_err(sql)?;
            let text = format!("{} needle trailing words", "前文".repeat(750));
            insert_text(db, &key, &source, 1, &text)

        }}).await.unwrap();
        let coverage = Coverage {
            source: source.clone(),
            indexed_through: "1".into(),
            observed_through: "1".into(),
            omissions: "0".into(),
            has_more: false,
        };
        let searched = cache
            .search(
                key.clone(),
                scope,
                "needle".into(),
                None,
                coverage,
                CancellationToken::new(),
            )
            .await;
        let rebuilt = cache.rebuild(key, source, CancellationToken::new()).await;
        assert!(
            matches!(searched,Ok(Reply::Hits{ref hits,..}) if hits.len()==1 && hits[0].preview.contains("needle") && hits[0].original.end>4000),
            "source query: {searched:?}"
        );
        rebuilt.expect("one-source reset cannot scan unrelated sources");
        cache
            .run(CancellationToken::new(), |db| {
                db.connection
                    .progress_handler(0, None::<fn() -> bool>)
                    .unwrap();
                let count: i64 = db
                    .connection
                    .query_row("SELECT count(*) FROM documents", [], |row| row.get(0))
                    .map_err(sql)?;
                assert_eq!(count, 500_000);
                Ok(())
            })
            .await
            .unwrap();
        cache.close().await;
    }

    #[tokio::test]
    async fn interrupted_reset_keeps_committed_cleanup_and_can_finish_on_retry() {
        let root = tempfile::tempdir().unwrap();
        let cache = Cache::open(root.path().join("cache")).await.unwrap();
        let source = ReferenceSource::Observed {
            owner: "acp".into(),
            id: "history".into(),
            epoch: 1,
        };
        let stop = CancellationToken::new();
        let cancelled = stop.clone();
        cache.run(CancellationToken::new(),move |db| {
            db.connection.execute("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<10000) INSERT INTO documents(body,source,metadata) SELECT 'text','target','{}' FROM n",[]).map_err(sql)?;
            let mut deletes=0;
            db.connection.update_hook(Some(move |action:rusqlite::hooks::Action,_:&str,table:&str,_:i64| {
                if action==rusqlite::hooks::Action::SQLITE_DELETE && table=="documents_content" {deletes+=1;if deletes==256 {cancelled.cancel();}}
            })).map_err(sql)?;
            Ok(())
        }).await.unwrap();
        assert!(
            cache
                .rebuild("target".into(), source.clone(), stop)
                .await
                .is_err()
        );
        cache
            .run(CancellationToken::new(), |db| {
                db.connection
                    .update_hook(None::<fn(rusqlite::hooks::Action, &str, &str, i64)>)
                    .map_err(sql)?;
                let count: i64 = db
                    .connection
                    .query_row("SELECT count(*) FROM documents", [], |row| row.get(0))
                    .map_err(sql)?;
                assert!(
                    count > 0 && count < 10000,
                    "a cancelled reset preserves completed deletion batches: {count}"
                );
                Ok(())
            })
            .await
            .unwrap();
        cache
            .rebuild("target".into(), source, CancellationToken::new())
            .await
            .unwrap();
        cache
            .run(CancellationToken::new(), |db| {
                assert_eq!(
                    db.connection
                        .query_row("SELECT count(*) FROM documents", [], |row| row
                            .get::<_, i64>(0))
                        .map_err(sql)?,
                    0
                );
                Ok(())
            })
            .await
            .unwrap();
        cache.close().await;
    }
    #[tokio::test]
    async fn escaped_previews_page_without_losing_later_hits() {
        use serde_json::json;
        let root = tempfile::tempdir().unwrap();
        let cache = Cache::open(root.path().join("cache")).await.unwrap();
        let source = ReferenceSource::Observed {
            owner: "acp".into(),
            id: "history".into(),
            epoch: 1,
        };
        let scope: Scope = serde_json::from_value(
            json!({"workspace":"b".repeat(64),"conversation":{"kind":"external","id":"history"}}),
        )
        .unwrap();
        let key = key(&scope);
        cache
            .run(CancellationToken::new(), {
                let key = key.clone();
                let source = source.clone();
                move |db| {
                    let text = format!("needle{}", "\u{1}".repeat(2042));
                    for sequence in 1..=70 {
                        insert_text(db, &key, &source, sequence, &text)?;
                    }
                    Ok(())
                }
            })
            .await
            .unwrap();
        let coverage = Coverage {
            source,
            indexed_through: "70".into(),
            observed_through: "70".into(),
            omissions: "0".into(),
            has_more: false,
        };
        let mut cursor = None;
        let mut sequences = Vec::new();
        let mut pages = 0;
        loop {
            let request = rsi_history_api::Request::Search {
                scope: scope.clone(),
                query: "needle".into(),
                after: cursor.clone(),
            };
            let reply = cache
                .search(
                    key.clone(),
                    scope.clone(),
                    "needle".into(),
                    cursor,
                    coverage.clone(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            rsi_history_api::validate_reply(&request, &reply).unwrap();
            let Reply::Hits { hits, next, .. } = reply else {
                panic!("hits")
            };
            assert!(!hits.is_empty());
            sequences.extend(hits.into_iter().map(|hit| hit.original.record.sequence));
            pages += 1;
            cursor = next;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(sequences, (1..=70).collect::<Vec<_>>());
        assert!(pages > 1);
        cache.close().await;
    }
    #[test]
    fn memory_revision_changes_only_after_the_database_commits() {
        let mut connection = Connection::open_in_memory().unwrap();
        let mut meta = schema(&connection).unwrap();
        connection
            .execute_batch(
                "PRAGMA foreign_keys=ON;
             CREATE TABLE parent(id INTEGER PRIMARY KEY);
             CREATE TABLE child(id INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED);",
            )
            .unwrap();
        let original = meta.clone();
        let tx = connection.transaction().unwrap();
        tx.execute("INSERT INTO child VALUES(1)", []).unwrap();
        assert!(meta.commit(tx, Some(generation().unwrap())).is_err());
        assert_eq!(meta, original);
        assert_eq!(read_meta(&connection).unwrap(), original);

        meta.commit(connection.transaction().unwrap(), None)
            .unwrap();
        assert_eq!(meta.generation, original.generation);
        assert_eq!(meta.revision, original.revision + 1);
        meta.commit(
            connection.transaction().unwrap(),
            Some(generation().unwrap()),
        )
        .unwrap();
        assert_ne!(meta.generation, original.generation);
        assert_eq!(meta.revision, original.revision + 2);
        assert_eq!(read_meta(&connection).unwrap(), meta);
    }

    #[test]
    fn startup_validation_does_not_scan_indexed_documents() {
        let mut connection = Connection::open_in_memory().unwrap();
        let generation = schema(&connection).unwrap();
        connection.execute("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<10000) INSERT INTO documents(body,source,metadata) SELECT 'searchable text', 's', '{}' FROM n", []).unwrap();
        let steps = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = steps.clone();
        connection
            .progress_handler(
                100,
                Some(move || observed.fetch_add(100, std::sync::atomic::Ordering::Relaxed) >= 2000),
            )
            .unwrap();
        assert_eq!(valid(&connection).unwrap(), generation);
        assert!(steps.load(std::sync::atomic::Ordering::Relaxed) <= 2000);
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropped_waiter_keeps_dispatched_sqlite_work_and_lease_until_actual_completion() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("cache");
        let cache = Arc::new(Cache::open(path.clone()).await.unwrap());
        let (entered, ready) = tokio::sync::oneshot::channel();
        let (release, blocked) = std::sync::mpsc::sync_channel(1);
        let worker = tokio::spawn({
            let cache = cache.clone();
            async move {
                cache
                    .run(CancellationToken::new(), move |_| {
                        entered.send(()).unwrap();
                        blocked.recv().unwrap();
                        Ok(())
                    })
                    .await
            }
        });
        ready.await.unwrap();
        worker.abort();
        assert!(worker.await.unwrap_err().is_cancelled());
        let close = tokio::spawn({
            let cache = cache.clone();
            async move { cache.close().await }
        });
        assert!(
            Cache::open(path.clone()).await.is_err(),
            "actual blocking work still owns the database lease"
        );
        assert!(!close.is_finished());
        release.send(()).unwrap();
        close.await.unwrap();
        Cache::open(path).await.unwrap().close().await;
    }
    #[tokio::test]
    async fn sqlite_work_is_interrupted_and_failed_transactions_keep_coverage() {
        let root = tempfile::tempdir().unwrap();
        let cache = Cache::open(root.path().join("cache")).await.unwrap();
        let error = cache.run(CancellationToken::new(), |db| {
            db.connection.query_row("WITH RECURSIVE work(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM work WHERE n<1000000000) SELECT sum(n) FROM work", [], |row| row.get::<_,i64>(0)).map_err(invalid)
        }).await.unwrap_err();
        assert!(error.to_string().contains("interrupted"), "{error}");
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(matches!(
            cache
                .run(cancelled, |_| -> Result<()> {
                    panic!("cancelled work entered SQLite")
                })
                .await,
            Err(ApiError::ShuttingDown)
        ));
        cache.run(CancellationToken::new(), |db| {
            let pages:i64=db.connection.pragma_query_value(None,"page_count",|row|row.get(0)).map_err(invalid)?;
            db.connection.pragma_update(None,"max_page_count",pages+2).map_err(invalid)?;
            let tx=db.connection.transaction().map_err(sql)?;
            tx.execute("INSERT INTO state VALUES('s:quota','pending')",[]).map_err(invalid)?;
            assert!(tx.execute("INSERT INTO documents(body,source,metadata) VALUES(hex(zeroblob(1048576)),'quota','{}')",[]).is_err());
            drop(tx);
            let count:i64=db.connection.query_row("SELECT count(*) FROM state WHERE key='s:quota'",[],|row|row.get(0)).map_err(invalid)?;
            assert_eq!(count,0,"failed index mutation must not advance durable coverage");
            Ok(())
        }).await.unwrap();
        cache.close().await;
    }
    #[tokio::test]
    async fn unused_cache_stays_empty_and_first_read_materializes_one_generation() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("cache");
        let file = path.join("history.sqlite3");
        let cache = Cache::open(path.clone()).await.unwrap();
        assert!(Cache::open(path.clone()).await.is_err());
        cache.close().await;
        assert!(!file.exists());
        let cache = Cache::open(path.clone()).await.unwrap();
        let first = cache
            .run(CancellationToken::new(), |db| valid(&db.connection))
            .await
            .unwrap();
        cache.close().await;
        assert!(std::fs::metadata(&file).unwrap().len() > 0);
        let reopened = Cache::open(path).await.unwrap();
        let second = reopened
            .run(CancellationToken::new(), |db| {
                Ok(db.meta.clone())
            })
            .await
            .unwrap();
        assert_eq!(first, second);
        reopened.close().await;
    }

    #[tokio::test]
    async fn corrupt_cache_rebuilds_under_exclusive_lease() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("cache");
        let cache = Cache::open(path.clone()).await.unwrap();
        assert!(Cache::open(path.clone()).await.is_err());
        cache
            .run(CancellationToken::new(), |db| valid(&db.connection))
            .await
            .unwrap();
        cache.close().await;
        std::fs::write(path.join("history.sqlite3"), b"broken database").unwrap();
        let rebuilt = Cache::open(path.clone()).await.unwrap();
        rebuilt.close().await;
        let connection = Connection::open(path.join("history.sqlite3")).unwrap();
        assert!(valid(&connection).is_ok());
    }

    #[tokio::test]
    async fn schema_uses_20_total_sqlite_columns_and_rebuilds_previous_document_layout() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("cache");
        // Establish the private 0o700 cache directory and 0o600 database file first.
        let initial = Cache::open(path.clone()).await.unwrap();
        initial
            .run(CancellationToken::new(), |db| valid(&db.connection))
            .await
            .unwrap();
        initial.close().await;
        // Version 4 has the same tables but stores a full Hit as metadata.
        {
            let legacy = Connection::open(path.join("history.sqlite3")).unwrap();
            legacy.execute_batch("PRAGMA user_version=4;").unwrap();
        }
        let cache = Cache::open(path.clone()).await.unwrap();
        let (version, visible_cols, total_cols) = cache
            .run(CancellationToken::new(), |db| {
                let version: u32 = db
                    .connection
                    .pragma_query_value(None, "user_version", |row| row.get(0))
                    .map_err(sql)?;
                let mut stmt = db
                    .connection
                    .prepare(
                        "SELECT type, ncol FROM pragma_table_list WHERE type IN ('table','virtual','shadow') AND name NOT LIKE 'sqlite_%'",
                    )
                    .map_err(sql)?;
                let (mut visible, mut total) = (0_i64, 0_i64);
                let mut rows = stmt.query([]).map_err(sql)?;
                while let Some(row) = rows.next().map_err(sql)? {
                    let kind: String = row.get(0).map_err(sql)?;
                    let ncol: i64 = row.get(1).map_err(sql)?;
                    total += ncol;
                    if kind != "shadow" {
                        visible += ncol;
                    }
                }
                Ok((version, visible, total))
            })
            .await
            .unwrap();
        assert_eq!(version, 5);
        assert_eq!(
            visible_cols, 7,
            "history.sqlite3 must have 7 table/virtual columns (state=2 + documents FTS5=5)"
        );
        assert_eq!(
            total_cols, 20,
            "history.sqlite3 must have 20 total columns including FTS5 shadow tables"
        );
        cache.close().await;
    }
}
