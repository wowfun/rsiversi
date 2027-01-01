use super::source::Batch;
use super::{
    ApiError, Arc, CancellationToken, Coverage, Hit, Mutex, PathBuf, Reply, Result, Scope, check,
    invalid,
};
use rsi_agent_session_protocol::ReferenceSource;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use sha2::{Digest as _, Sha256};
use std::{borrow::Cow, collections::BTreeMap, fs::File, path::Path};
mod query;

const MAXIMUM_DATABASE_BYTES: u32 = 1024 * 1024 * 1024;
const MAXIMUM_PAGES: u32 = MAXIMUM_DATABASE_BYTES / 4096;
const DATABASE: &str = "history.sqlite3";
const SIDECARS: [&str; 3] = [
    "history.sqlite3-journal",
    "history.sqlite3-wal",
    "history.sqlite3-shm",
];
pub(super) type CatalogEntry = (Arc<str>, Arc<Scope>, Option<Arc<Coverage>>);
type Registered = (Arc<Scope>, Option<Arc<Coverage>>);
type Advance = (Arc<str>, Arc<Coverage>, Batch);
struct Database {
    connection: Connection,
    meta: CacheMeta,
}

#[derive(Debug)]
struct LeasedCache {
    database: Option<Database>,
    path: PathBuf,
    _lease: File,
    #[cfg(windows)]
    directory: rsi_files_native_fs::Directory,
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
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let (tag, id) = match &scope.conversation {
        rsi_history_api::ConversationIdentity::Native(id) => ('n', id.as_str()),
        rsi_history_api::ConversationIdentity::External(id) => ('e', id.as_str()),
    };
    let workspace = scope.workspace.as_str();
    let mut encoded = String::with_capacity(1 + workspace.len() + id.len() * 2);
    encoded.push(tag);
    encoded.push_str(workspace);
    for byte in id.as_bytes() {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded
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
        indexed_through: 0,
        observed_through: 0,
        omissions: 0,
        has_more: true,
    }
}
const STATE_META_KEY: &str = "m";
const UPSERT_STATE: &str = "INSERT INTO state(key,value) VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value";

fn catalog_key(source_key: &str) -> String {
    ["c:", source_key].concat()
}

fn source_state_key(source_key: &str) -> String {
    ["s:", source_key].concat()
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CacheMeta {
    generation: String,
    revision: i64,
    catalog: Option<Catalog>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Catalog {
    entries: BTreeMap<Arc<str>, Registered>,
    bytes: usize,
}

impl CacheMeta {
    fn registered(&self, key: &str) -> Option<&Registered> {
        self.catalog.as_ref()?.entries.get(key)
    }

    fn position<'a>(
        &'a self,
        connection: &Connection,
        key: &str,
    ) -> Result<Option<Cow<'a, Coverage>>> {
        if let Some((_, coverage)) = self.registered(key) {
            return Ok(coverage.as_deref().map(Cow::Borrowed));
        }
        Ok(read_position(connection, key)?.map(Cow::Owned))
    }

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

    fn commit_positions<'a>(
        &mut self,
        tx: rusqlite::Transaction<'_>,
        generation: Option<String>,
        changes: impl Iterator<Item = (&'a str, Option<&'a Arc<Coverage>>)>,
    ) -> Result<()> {
        self.commit(tx, generation)?;
        if let Some(catalog) = &mut self.catalog {
            for (key, position) in changes {
                if let Some((_, stored)) = catalog.entries.get_mut(key) {
                    *stored = position.cloned();
                }
            }
        }
        Ok(())
    }
}

fn read_position(connection: &Connection, key: &str) -> Result<Option<Coverage>> {
    let mut stmt = connection
        .prepare_cached("SELECT value FROM state WHERE key=?1")
        .map_err(sql)?;
    let mut rows = stmt.query([source_state_key(key)]).map_err(sql)?;
    let Some(row) = rows.next().map_err(sql)? else {
        return Ok(None);
    };
    let text = row
        .get_ref(0)
        .map_err(sql)?
        .as_str()
        .map_err(|_| invalid("invalid history coverage"))?;
    Ok(Some(decode_coverage(text)?))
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
    rsi_counters::observe!(Serialization);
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
    Ok(CacheMeta {
        catalog: None,
        generation,
        revision,
    })
}

fn write_meta(connection: &Connection, generation: &str, revision: i64) -> Result<()> {
    rsi_counters::observe!(Serialization);
    let encoded = serde_json::to_string(&(generation, revision)).map_err(invalid)?;
    connection
        .prepare_cached(UPSERT_STATE)
        .map_err(sql)?
        .execute(params![STATE_META_KEY, encoded])
        .map_err(sql)?;
    Ok(())
}

pub(super) fn encode_scope(scope: &Scope) -> String {
    let (kind, id) = match &scope.conversation {
        rsi_history_api::ConversationIdentity::Native(id) => ("n", id.as_str()),
        rsi_history_api::ConversationIdentity::External(id) => ("e", id.as_str()),
    };
    let ws = scope.workspace.as_str();
    let mut out = String::with_capacity(6 + ws.len() + id.len());
    out.push_str("v1\n");
    out.push_str(kind);
    out.push('\n');
    out.push_str(ws);
    out.push('\n');
    out.push_str(id);
    out
}

pub(super) fn decode_scope(text: &str) -> Result<Scope> {
    if let Some(rest) = text.strip_prefix("v1\n") {
        let mut parts = rest.split('\n');
        let (Some(kind), Some(ws), Some(id), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(invalid("invalid history scope"));
        };
        let workspace = rsi_workspace_protocol::WorkspaceKey::parse(ws).map_err(invalid)?;
        let conversation = match kind {
            "n" => rsi_history_api::ConversationIdentity::Native(
                rsi_agent_session_protocol::SessionId::new(id).map_err(invalid)?,
            ),
            "e" => rsi_history_api::ConversationIdentity::External(
                rsi_acp_protocol::observation::ConversationId::new(id)
                    .map_err(|_| invalid("invalid external conversation identity"))?,
            ),
            _ => return Err(invalid("invalid history scope")),
        };
        return Ok(Scope {
            workspace,
            conversation,
        });
    }
    Err(invalid("obsolete history scope encoding"))
}

fn encode_coverage(coverage: &Coverage) -> String {
    use std::fmt::Write as _;
    let mut out = super::source::encode_source(&coverage.source, 0);
    let _ = write!(
        out,
        "\n{}\n{}\n{}\n{}",
        coverage.indexed_through,
        coverage.observed_through,
        coverage.omissions,
        u8::from(coverage.has_more)
    );
    out
}

fn decode_coverage(text: &str) -> Result<Coverage> {
    if !(1..=8192).contains(&text.len()) {
        return Err(invalid("history coverage exceeds limit"));
    }
    if let Some(rest) = text.strip_prefix("v1\n") {
        let mut parts = rest.split('\n');
        let source = match parts.next() {
            Some("n") => {
                let (Some(sid), Some(sha)) = (parts.next(), parts.next()) else {
                    return Err(invalid("invalid history coverage"));
                };
                ReferenceSource::Native {
                    binding: rsi_agent_session_protocol::ReferenceBinding {
                        session_id: rsi_agent_session_protocol::SessionId::new(sid)
                            .map_err(invalid)?,
                        header_sha256: sha.to_owned(),
                    },
                }
            }
            Some("o") => {
                let (Some(owner), Some(id), Some(epoch_str)) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    return Err(invalid("invalid history coverage"));
                };
                let epoch = rsi_history_api::decimal(epoch_str)?;
                ReferenceSource::Observed {
                    owner: owner.to_owned(),
                    id: id.to_owned(),
                    epoch,
                }
            }
            _ => return Err(invalid("invalid history coverage")),
        };
        let (Some(indexed), Some(observed), Some(omissions), Some(more_str), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return Err(invalid("invalid history coverage"));
        };
        let has_more = match more_str {
            "1" => true,
            "0" => false,
            _ => return Err(invalid("invalid history coverage")),
        };
        let coverage = Coverage {
            source,
            indexed_through: rsi_history_api::decimal(indexed)?,
            observed_through: rsi_history_api::decimal(observed)?,
            omissions: rsi_history_api::decimal(omissions)?,
            has_more,
        };
        coverage.validate()?;
        return Ok(coverage);
    }
    Err(invalid("obsolete history coverage encoding"))
}

impl Database {
    fn load(&self, key: &str, source: ReferenceSource) -> Result<Coverage> {
        Ok(self
            .meta
            .position(&self.connection, key)?
            .filter(|current| current.source == source)
            .map_or_else(|| initial(source), Cow::into_owned))
    }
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
    // The exclusive directory lease lasts longer than this connection.
    // Select EXCLUSIVE before touching the WAL so its index stays in memory.
    connection
        .execute_batch(
            "PRAGMA locking_mode=EXCLUSIVE;
         PRAGMA synchronous=NORMAL;
         PRAGMA page_size=4096;
         PRAGMA journal_mode=WAL;
         PRAGMA wal_autocheckpoint=1024;
         PRAGMA journal_size_limit=4194304;
         PRAGMA temp_store=FILE;
         PRAGMA cache_size=-1024;",
        )
        .map_err(sql)?;
    rsi_counters::observe!(Budgets);
    connection
        .pragma_update(None, "max_page_count", MAXIMUM_PAGES)
        .map_err(sql)?;
    Ok(connection)
}
const SCHEMA: &str = "CREATE TABLE state(key TEXT PRIMARY KEY NOT NULL,value TEXT NOT NULL CHECK(length(CAST(value AS BLOB))<=8192)) STRICT,WITHOUT ROWID;CREATE VIRTUAL TABLE documents USING fts5(body,source,metadata UNINDEXED,tokenize='unicode61');PRAGMA user_version=8;";

#[derive(Clone, Copy, Eq, PartialEq)]
enum Schema {
    New,
    Installed,
}

impl Schema {
    fn begin(self, connection: &mut Connection) -> Result<rusqlite::Transaction<'_>> {
        rsi_counters::observe!(Locking);
        let tx = connection.transaction().map_err(sql)?;
        if self == Self::New {
            tx.execute_batch(SCHEMA).map_err(sql)?;
        }
        Ok(tx)
    }

    fn ensure(self, db: &mut Database) -> Result<()> {
        if self == Self::New {
            let tx = self.begin(&mut db.connection)?;
            write_meta(&tx, &db.meta.generation, db.meta.revision)?;
            tx.commit().map_err(sql)?;
        }
        Ok(())
    }
}

fn empty_meta() -> Result<CacheMeta> {
    Ok(CacheMeta {
        catalog: Some(Catalog::default()),
        generation: generation()?,
        revision: 0,
    })
}

#[cfg(test)]
fn test_database() -> Database {
    let mut db = Database {
        connection: Connection::open_in_memory().unwrap(),
        meta: empty_meta().unwrap(),
    };
    Schema::New.ensure(&mut db).unwrap();
    db.meta = read_meta(&db.connection).unwrap();
    db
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
    if version != 8 {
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
fn clear_documents(db: &mut Database, filter: &str, stop: &CancellationToken) -> Result<()> {
    loop {
        check(stop)?;
        budget(&mut db.connection, stop.clone())?;
        rsi_counters::observe!(Locking);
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
#[cfg(not(windows))]
fn private_file(path: &Path) -> Result<(File, u64)> {
    let mut options = std::fs::OpenOptions::new();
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
    Ok((file, metadata.len()))
}

fn lease_cache(root: &Path) -> Result<LeasedCache> {
    if !root.is_absolute() {
        return Err(invalid("history cache directory must be absolute"));
    }
    #[cfg(any(unix, windows))]
    let directory =
        rsi_files_native_fs::create_absolute_directory_no_follow(root).map_err(invalid)?;
    #[cfg(windows)]
    directory.verify_private().map_err(invalid)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let metadata = directory.dir_metadata().map_err(invalid)?;
        if metadata.uid() != rustix::process::geteuid().as_raw() || metadata.mode() & 0o077 != 0 {
            return Err(invalid("history directory must be private"));
        }
    }
    #[cfg(not(any(unix, windows)))]
    std::fs::create_dir_all(root).map_err(invalid)?;
    let mut recover = false;
    for item in std::fs::read_dir(root).map_err(invalid)? {
        let item = item.map_err(invalid)?;
        let name = item.file_name();
        if !item.file_type().map_err(invalid)?.is_file() {
            return Err(invalid("history directory requires regular files"));
        }
        if name == DATABASE || SIDECARS.iter().any(|known| name == *known) {
            recover = true;
        } else if name != ".writer.lock" {
            return Err(invalid("history directory contains unrelated files"));
        }
    }
    #[cfg(windows)]
    let (lease, directory) = directory
        .open_pinned_private_lock_file(Path::new(".writer.lock"))
        .map_err(invalid)?;
    #[cfg(not(windows))]
    let (lease, _) = private_file(&root.join(".writer.lock"))?;
    rsi_counters::observe!(Locking, lease.try_lock()).map_err(|_| ApiError::Capacity)?;
    let mut owner = LeasedCache {
        database: None,
        path: root.join(DATABASE),
        _lease: lease,
        #[cfg(windows)]
        directory,
    };
    // A previous owner can finish creating the index before we take the lock.
    if recover || owner.path.try_exists().map_err(invalid)? {
        let (mut db, schema) = owner.open_database()?;
        schema.ensure(&mut db)?;
        owner.database = Some(db);
    }
    Ok(owner)
}

impl LeasedCache {
    fn file_size(&self, path: &Path) -> Result<u64> {
        #[cfg(windows)]
        let size = {
            use rsi_files_native_fs as fs;
            let name = Path::new(path.file_name().expect("known History file name"));
            let file = if path == self.path {
                match fs::open_relative_private_file_no_follow(&self.directory, name) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        fs::create_relative_private_file_no_follow(&self.directory, name)
                    }
                    result => result,
                }
            } else {
                // Journals created by SQLite inherit the private parent's ACL.
                fs::open_relative_file_read_write_no_follow(&self.directory, name)
            }
            .map_err(invalid)?;
            let (size, links) = fs::file_length_and_links(&file).map_err(invalid)?;
            if links != 1 {
                return Err(invalid("history cache requires a single link"));
            }
            size
        };
        #[cfg(not(windows))]
        let (_, size) = private_file(path)?;
        if size > u64::from(MAXIMUM_DATABASE_BYTES) && path == self.path {
            return Err(invalid("history cache exceeds 1 GiB"));
        }
        Ok(size)
    }

    fn open_database(&self) -> Result<(Database, Schema)> {
        let path = &self.path;
        let mut recovery = false;
        for name in SIDECARS {
            let entry = path.with_file_name(name);
            if entry.try_exists().map_err(invalid)? {
                self.file_size(&entry)?;
                recovery = true;
            }
        }
        let fresh = self.file_size(path)? == 0 && !recovery;
        let result = open(path).and_then(|connection| {
            let (meta, schema) = if fresh {
                (empty_meta()?, Schema::New)
            } else {
                (valid(&connection)?, Schema::Installed)
            };
            Ok((Database { connection, meta }, schema))
        });
        match result {
            Err(ApiError::Invalid(_)) if !fresh => {
                // Recovery may already have consumed one or more side files.
                for name in SIDECARS {
                    if let Err(error) = std::fs::remove_file(path.with_file_name(name))
                        && error.kind() != std::io::ErrorKind::NotFound
                    {
                        return Err(invalid(error));
                    }
                }
                std::fs::remove_file(path).map_err(invalid)?;
                self.file_size(path)?;
                let connection = open(path)?;
                let meta = empty_meta()?;
                Ok((Database { connection, meta }, Schema::New))
            }
            other => other,
        }
    }
}

#[derive(Clone, Copy)]
enum Baseline {
    Exact,
    RefreshedHorizon,
}

impl Baseline {
    /// A new source or a changed binding has no indexed history. Compare
    /// the positions without duplicating the incoming binding for that case.
    fn matches(self, prior: Option<&Coverage>, position: &Coverage) -> bool {
        let (indexed, omissions, observed, more) = match prior {
            Some(row) => (
                row.indexed_through,
                row.omissions,
                row.observed_through,
                row.has_more,
            ),
            None => (0, 0, 0, true),
        };
        position.indexed_through == indexed
            && position.omissions == omissions
            && (matches!(self, Self::RefreshedHorizon)
                || (position.observed_through == observed && position.has_more == more))
    }
}

fn pending_cleanup(tx: &Connection, starts: &[&str]) -> Result<Vec<String>> {
    let mut filters = Vec::new();
    if starts.is_empty()
        || !tx
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM documents_content LIMIT 1)")
            .map_err(sql)?
            .query_row([], |row| row.get::<_, bool>(0))
            .map_err(sql)?
    {
        return Ok(filters);
    }
    let mut find = tx
        .prepare_cached("SELECT rowid FROM documents WHERE documents MATCH ?1 LIMIT 1")
        .map_err(sql)?;
    for group in starts.chunks(64) {
        let filter = source_filter(group.iter().copied());
        if find.exists([&filter]).map_err(sql)? {
            filters.push(filter);
        }
    }
    Ok(filters)
}

fn append_terms<'a>(
    expression: &mut String,
    values: impl Iterator<Item = &'a str>,
    separator: &str,
) {
    for (i, value) in values.enumerate() {
        if i != 0 {
            expression.push_str(separator);
        }
        expression.push('"');
        for part in value.split_inclusive('"') {
            expression.push_str(part);
            if part.ends_with('"') {
                expression.push('"');
            }
        }
        expression.push('"');
    }
}

fn source_filter<'a>(keys: impl Iterator<Item = &'a str>) -> String {
    let mut expression = String::from("source : (");
    append_terms(&mut expression, keys, " OR ");
    expression.push(')');
    expression
}

fn publish_index(
    db: &mut Database,
    items: &mut [Advance],
    baseline: Baseline,
    stop: &CancellationToken,
) -> Result<()> {
    rsi_counters::observe!(Locking);
    let mut tx = db.connection.transaction().map_err(sql)?;
    let mut changes = Vec::new();
    let mut starts: Vec<&str> = Vec::new();
    let mut added = 0i64;
    for (i, (key, position, batch)) in items.iter_mut().enumerate() {
        check(stop)?;
        let stored = db.meta.position(&tx, key)?;
        let exists = stored.is_some();
        let current = stored
            .as_deref()
            .filter(|prior| prior.source == position.source);
        if !baseline.matches(current, position) {
            return Err(invalid("history progress changed"));
        }
        if position.indexed_through == 0 {
            starts.push(key);
        }
        let position = Arc::make_mut(position);
        position.indexed_through = batch.through;
        position.observed_through = batch.horizon;
        position.omissions = position
            .omissions
            .checked_add(batch.omissions)
            .ok_or_else(|| invalid("history omission count exhausted"))?;
        position.has_more = batch.has_more;
        if !batch.documents.is_empty() || !Baseline::Exact.matches(current, position) {
            changes.push(i);
            added += i64::from(!exists);
        }
    }
    if added != 0 {
        let current: i64 = tx
            .prepare_cached("SELECT count(*) FROM state WHERE key>='s:' AND key<'s;'")
            .map_err(sql)?
            .query_row([], |row| row.get(0))
            .map_err(sql)?;
        if current + added > 4096 {
            return Err(ApiError::Capacity);
        }
    }
    let stale = pending_cleanup(&tx, &starts)?;
    if !stale.is_empty() || changes.is_empty() {
        // The worker retains the only connection while cancellable deletion batches commit.
        // They remove documents without changing any of the positions just checked.
        tx.commit().map_err(sql)?;
        for filter in stale {
            clear_documents(db, &filter, stop)?;
        }
        if changes.is_empty() {
            return Ok(());
        }
        budget(&mut db.connection, stop.clone())?;
        rsi_counters::observe!(Locking);
        tx = (db.connection.transaction()).map_err(sql)?;
    }
    {
        let mut insert_doc = tx
            .prepare_cached("INSERT INTO documents(body,source,metadata) VALUES (?1,?2,?3)")
            .map_err(sql)?;
        let mut upsert = tx.prepare_cached(UPSERT_STATE).map_err(sql)?;
        for &index in &changes {
            check(stop)?;
            let (key, coverage, batch) = &mut items[index];
            for document in batch.documents.drain(..) {
                insert_doc
                    .execute(params![document.text, key.as_ref(), document.metadata_json])
                    .map_err(sql)?;
            }
            upsert
                .execute(params![source_state_key(key), encode_coverage(coverage)])
                .map_err(sql)?;
        }
    }
    db.meta.commit_positions(
        tx,
        None,
        changes.into_iter().map(|index| {
            let (key, position, _) = &items[index];
            (key.as_ref(), Some(position))
        }),
    )
}

impl Cache {
    pub async fn open(directory_path: PathBuf) -> Result<Self> {
        let owner = tokio::task::spawn_blocking(move || {
            #[cfg(unix)]
            let directory_path =
                rsi_files_native_fs::resolve_absolute_root_alias(&directory_path, true)
                    .map_err(invalid)?;
            lease_cache(&directory_path)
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
        self.run_initial(stop, move |db, schema| {
            schema.ensure(db)?;
            work(db)
        })
        .await
    }

    /// The first operation installs the schema, optionally with its initial scopes.
    /// Keep the connection private until that transaction succeeds.
    async fn run_initial<T: Send + 'static>(
        &self,
        stop: CancellationToken,
        work: impl FnOnce(&mut Database, Schema) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            check(&stop)?;
            let mut guard = inner.lock().expect("history cache");
            let owner = guard.as_mut().ok_or(ApiError::ShuttingDown)?;
            let apply = |db: &mut Database, schema| {
                budget(&mut db.connection, stop.clone())?;
                let result = work(db, schema);
                db.connection
                    .progress_handler(0, None::<fn() -> bool>)
                    .map_err(invalid)?;
                result
            };
            let result = if let Some(db) = &mut owner.database {
                apply(db, Schema::Installed)
            } else {
                let (mut db, schema) = owner.open_database()?;
                let result = apply(&mut db, schema);
                if result.is_ok() {
                    owner.database = Some(db);
                }
                result
            };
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
    #[cfg(test)]
    pub async fn coverage(
        &self,
        key: String,
        source: ReferenceSource,
        stop: CancellationToken,
    ) -> Result<Coverage> {
        self.run(stop, move |db| db.load(&key, source)).await
    }
    pub async fn advance(
        &self,
        key: String,
        previous: Coverage,
        batch: Batch,
        stop: CancellationToken,
    ) -> Result<Reply> {
        self.run(stop.clone(), move |db| {
            let mut item = (Arc::from(key), Arc::new(previous), batch);
            publish_index(db, std::slice::from_mut(&mut item), Baseline::Exact, &stop)?;
            Ok(Reply::Coverage {
                coverage: Arc::unwrap_or_clone(item.1),
            })
        })
        .await
    }

    pub async fn advance_batch(
        &self,
        mut items: Vec<Advance>,
        stop: CancellationToken,
    ) -> Result<Vec<Arc<Coverage>>> {
        self.run(stop.clone(), move |db| {
            publish_index(db, &mut items, Baseline::RefreshedHorizon, &stop)?;
            Ok(items.into_iter().map(|(_, position, _)| position).collect())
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
            rsi_counters::observe!(Locking);
            let tx = db.connection.transaction().map_err(sql)?;
            {
                let mut delete = tx
                    .prepare_cached("DELETE FROM state WHERE key=?1")
                    .map_err(sql)?;
                for key in &keys {
                    delete.execute([source_state_key(key)]).map_err(sql)?;
                }
            }
            db.meta.commit_positions(
                tx,
                Some(generation()?),
                keys.iter().map(|key| (key.as_str(), None)),
            )?;
            let filter = source_filter(keys.iter().map(String::as_str));
            clear_documents(db, &filter, &stop)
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
    let document = super::source::document(source, &record, text, seq, text.len() + 128);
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
    fn progress_batch(through: u64) -> Batch {
        Batch {
            documents: Vec::new(),
            through,
            horizon: through,
            omissions: 0,
            has_more: false,
            retained: 0,
        }
    }

    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn observe_catalog_writes(cache: &Cache, stop: &CancellationToken) -> Arc<AtomicUsize> {
        use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
        let prepared = Arc::new(AtomicUsize::new(0));
        let observed = prepared.clone();
        cache
            .run(stop.clone(), move |db| {
                db.connection.flush_prepared_statement_cache();
                db.connection
                    .authorizer(Some(move |ctx: AuthContext<'_>| match ctx.action {
                        AuthAction::Insert {
                            table_name: "state",
                        } => {
                            observed.fetch_add(1, Ordering::Relaxed);
                            Authorization::Allow
                        }
                        AuthAction::Read {
                            table_name: "state",
                            column_name: "value",
                            ..
                        } => Authorization::Deny,
                        _ => Authorization::Allow,
                    }))
                    .map_err(sql)
            })
            .await
            .unwrap();
        prepared
    }

    #[tokio::test]
    async fn publication_and_reset_keep_the_warm_catalog_and_reject_stale_progress() {
        use rsi_history_api::QueryScope;
        let root = tempfile::tempdir().unwrap();
        let cache = Cache::open(root.path().join("cache")).await.unwrap();
        let stop = CancellationToken::new();
        let scope: Scope = serde_json::from_value(serde_json::json!({
            "workspace": "a".repeat(64), "conversation": {"kind":"external","id":"one"},
        }))
        .unwrap();
        let source = ReferenceSource::Observed {
            owner: "acp".into(),
            id: "one".into(),
            epoch: 1,
        };
        let (key, mut current) = cache
            .prepare_advance(scope, source.clone(), stop.clone())
            .await
            .unwrap();
        let read = || cache.known_and_coverages(QueryScope::AccessibleHost, stop.clone());
        let catalog = read().await.unwrap();
        assert_eq!(catalog[0].2, None);
        let prepared = observe_catalog_writes(&cache, &stop).await;
        let stamp = || {
            cache.run(stop.clone(), |db| {
                Ok((db.meta.generation.clone(), db.meta.revision))
            })
        };
        let (generation, revision) = stamp().await.unwrap();
        for through in 1..=2 {
            let next = cache
                .advance_batch(
                    vec![(
                        key.as_str().into(),
                        Arc::new(current.clone()),
                        progress_batch(through),
                    )],
                    stop.clone(),
                )
                .await
                .unwrap();
            let catalog = read().await.unwrap();
            assert!(Arc::ptr_eq(catalog[0].2.as_ref().unwrap(), &next[0]));
            let (current_generation, current_revision) = stamp().await.unwrap();
            assert_eq!(prepared.load(Ordering::Relaxed), 1);
            assert_eq!(current_generation, generation);
            assert_eq!(current_revision, revision + i64::try_from(through).unwrap());
            assert!(matches!(
                cache
                    .advance(key.clone(), current, progress_batch(through), stop.clone())
                    .await,
                Err(ApiError::Invalid(_))
            ));
            current = (*next[0]).clone();
        }
        let direct = cache
            .coverage(key.clone(), source.clone(), stop.clone())
            .await
            .unwrap();
        assert_eq!(direct, current);
        let pinned = read().await.unwrap();
        let warm = read().await.unwrap();
        assert!(Arc::ptr_eq(&pinned[0].0, &warm[0].0));
        assert!(Arc::ptr_eq(&pinned[0].1, &warm[0].1));
        assert!(Arc::ptr_eq(
            pinned[0].2.as_ref().unwrap(),
            warm[0].2.as_ref().unwrap()
        ));
        cache
            .rebuild_sources(vec![key.clone()], stop.clone())
            .await
            .unwrap();
        let reset = read().await.unwrap();
        assert_eq!(reset, catalog);
        let (new_generation, new_revision) = stamp().await.unwrap();
        assert_ne!(new_generation, generation);
        assert_eq!(new_revision, revision + 3);
        assert_eq!(pinned[0].2.as_ref().unwrap().indexed_through, 2);
        assert_eq!(
            cache.coverage(key, source.clone(), stop).await.unwrap(),
            initial(source)
        );
    }

    #[tokio::test]
    async fn only_discovery_allows_a_refreshed_horizon_and_each_batch_is_atomic() {
        let root = tempfile::tempdir().unwrap();
        let cache = Cache::open(root.path().join("cache")).await.unwrap();
        let stop = CancellationToken::new();
        let source = ReferenceSource::Observed {
            owner: "acp".into(),
            id: "one".into(),
            epoch: 1,
        };
        let mut position = initial(source.clone());
        position.observed_through = 2;
        assert!(matches!(
            cache
                .advance(
                    "a".into(),
                    position.clone(),
                    progress_batch(2),
                    stop.clone()
                )
                .await,
            Err(ApiError::Invalid(_))
        ));
        let positions = cache
            .advance_batch(
                vec![("a".into(), Arc::new(position), progress_batch(2))],
                stop.clone(),
            )
            .await
            .unwrap();
        assert_eq!(positions[0].indexed_through, 2);
        let mut stale = Arc::clone(&positions[0]);
        Arc::make_mut(&mut stale).omissions = 1;
        let other = ReferenceSource::Observed {
            owner: "acp".into(),
            id: "two".into(),
            epoch: 1,
        };
        let initial_other = initial(other.clone());
        assert!(matches!(
            cache
                .advance_batch(
                    vec![
                        (
                            "b".into(),
                            Arc::new(initial_other.clone()),
                            progress_batch(3)
                        ),
                        ("a".into(), stale, progress_batch(3))
                    ],
                    stop.clone()
                )
                .await,
            Err(ApiError::Invalid(_))
        ));
        assert_eq!(
            cache
                .coverage("b".into(), other, stop.clone())
                .await
                .unwrap(),
            initial_other
        );
        assert_eq!(
            cache.coverage("a".into(), source, stop).await.unwrap(),
            *positions[0]
        );
    }

    #[tokio::test]
    async fn changed_binding_cannot_inherit_the_old_epochs_position() {
        let root = tempfile::tempdir().unwrap();
        let cache = Cache::open(root.path().join("cache")).await.unwrap();
        let stop = CancellationToken::new();
        let epoch = |epoch| ReferenceSource::Observed {
            owner: "acp".into(),
            id: "one".into(),
            epoch,
        };
        let Reply::Coverage { mut coverage } = cache
            .advance(
                "a".into(),
                initial(epoch(1)),
                progress_batch(3),
                stop.clone(),
            )
            .await
            .unwrap()
        else {
            panic!("expected the first committed position");
        };
        coverage.source = epoch(2);
        assert!(matches!(
            cache
                .advance("a".into(), coverage, progress_batch(4), stop.clone())
                .await,
            Err(ApiError::Invalid(_))
        ));
        assert_eq!(
            cache
                .coverage("a".into(), epoch(1), stop.clone())
                .await
                .unwrap()
                .indexed_through,
            3
        );
        let next = cache
            .advance_batch(
                vec![("a".into(), Arc::new(initial(epoch(2))), progress_batch(1))],
                stop,
            )
            .await
            .unwrap();
        assert_eq!(next[0].source, epoch(2));
        assert_eq!(next[0].indexed_through, 1);
    }

    #[tokio::test]
    async fn resumed_advance_cleans_only_restarted_sources_even_without_publication() {
        let root = tempfile::tempdir().unwrap();
        let cache = Cache::open(root.path().join("cache")).await.unwrap();
        let stop = CancellationToken::new();
        cache.run(stop.clone(), |db| {
            db.connection.execute("INSERT INTO documents(body,source,metadata) VALUES('old','s0','{}'),('keep','other','{}'),('old','s64','{}')",[]).map_err(sql)?;
            Ok(())
        }).await.unwrap();
        let restarts = (0..65)
            .map(|n| {
                let key = format!("s{n}");
                let previous = initial(ReferenceSource::Observed {
                    owner: "acp".into(),
                    id: key.clone(),
                    epoch: 1,
                });
                let mut batch = progress_batch(0);
                batch.has_more = true;
                (key.into(), Arc::new(previous), batch)
            })
            .collect();
        let unchanged = cache.advance_batch(restarts, stop.clone()).await.unwrap();
        assert_eq!(unchanged.len(), 65);
        cache
            .run(stop, |db| {
                let survivors: String = db
                    .connection
                    .query_row("SELECT group_concat(body) FROM documents", [], |row| {
                        row.get(0)
                    })
                    .map_err(sql)?;
                assert_eq!(survivors, "keep");
                assert_eq!(db.meta.revision, 0);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn source_capacity_allows_existing_positions_and_rejects_new_ones() {
        let root = tempfile::tempdir().unwrap();
        let cache = Cache::open(root.path().join("cache")).await.unwrap();
        let stop = CancellationToken::new();
        let previous = initial(ReferenceSource::Observed {
            owner: "acp".into(),
            id: "first".into(),
            epoch: 1,
        });
        let payload = encode_coverage(&previous);
        cache.run(stop.clone(),move|db| {
            db.connection.execute(
                "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<4096) INSERT INTO state SELECT 's:'||i,?1 FROM n",
                [payload]).map_err(sql)?;
            Ok(())
        }).await.unwrap();
        cache
            .advance(
                "1".into(),
                previous.clone(),
                progress_batch(1),
                stop.clone(),
            )
            .await
            .unwrap();
        let other = initial(ReferenceSource::Observed {
            owner: "acp".into(),
            id: "next".into(),
            epoch: 1,
        });
        assert!(matches!(
            cache
                .advance_batch(
                    vec![("extra".into(), Arc::new(other), progress_batch(1))],
                    stop
                )
                .await,
            Err(ApiError::Capacity)
        ));
    }

    #[test]
    fn search_connection_keeps_the_index_private_and_bounds_reused_wal_space() {
        let dir = tempfile::tempdir().unwrap();
        let connection = open(&dir.path().join("index.db")).unwrap();
        for (name, expected) in [
            ("cache_size", -1024),
            ("synchronous", 1),
            ("page_size", 4096),
            ("wal_autocheckpoint", 1024),
            ("journal_size_limit", 4 * 1024 * 1024),
        ] {
            let value: i64 = connection
                .pragma_query_value(None, name, |row| row.get(0))
                .unwrap();
            assert_eq!(value, expected, "{name}");
        }
        for (name, expected) in [("journal_mode", "wal"), ("locking_mode", "exclusive")] {
            let value: String = connection
                .pragma_query_value(None, name, |row| row.get(0))
                .unwrap();
            assert_eq!(value, expected, "{name}");
        }
    }

    #[test]
    fn snippets_locate_folded_words_and_reject_mismatched_metadata() {
        let db = test_database();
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
                |_| Ok(Some(expected)),
                |source, candidate| {
                    candidate.read(source).map(|(hit, highlights, charge)| {
                        assert!(!highlights.is_empty());
                        (hit, charge)
                    })
                },
            )
        };
        assert!(lookup("Caf résumé", &source).unwrap().0.is_empty());
        for term in ["cafe resume", "CAFÉ", "Café", "Café rés", "cafe res"] {
            let (hits, more, _) = lookup(term, &source).unwrap();
            assert_eq!(hits.len(), 1);
            assert!(!more);
            assert!(hits[0].preview.contains("Café"));
            assert!(hits[0].preview.chars().count() <= 240);
            let original = &hits[0].original;
            assert_eq!(original.end, body.len());
            assert_eq!(
                original.text_sha256,
                hex::encode(Sha256::digest(body.as_bytes()))
            );
            assert_eq!(original.scanned_bytes, body.len() + 128);
            assert_eq!((original.record.sequence, original.through_seq), (1, 1));
        }
        let other = ReferenceSource::Observed {
            owner: "acp".into(),
            id: "saved".into(),
            epoch: 2,
        };
        assert!(lookup("Café", &other).is_err());
        let metadata: String = db
            .connection
            .query_row("SELECT metadata FROM documents", [], |row| row.get(0))
            .unwrap();
        assert!(metadata.contains(&hex::encode(Sha256::digest(body.as_bytes()))));
        let short = "a".repeat(4096);
        let field = crate::source::document(
            &source,
            &rsi_agent_session_protocol::ReferenceRecord {
                sequence: 2,
                kind: rsi_agent_session_protocol::ReferenceContentKind::Assistant,
                content_index: 1,
            },
            &short,
            3,
            4567,
        );
        let digest = hex::encode(Sha256::digest(short.as_bytes()));
        assert!(!field.metadata_json.contains(&digest));
        let (_, selected) =
            crate::source::indexed_selection(field.metadata_json.as_bytes(), &field.text, &source)
                .unwrap();
        assert_eq!(selected.text_sha256, digest);
        assert_eq!((selected.through_seq, selected.scanned_bytes), (3, 4567));
        db.connection
            .execute("UPDATE documents SET body='Café'", [])
            .unwrap();
        assert!(lookup("Café", &source).is_err());
    }

    async fn search(
        cache: &Cache,
        scope: Scope,
        query: String,
        after: Option<rsi_history_api::QueryCursor>,
        coverage: Coverage,
    ) -> Result<Reply> {
        cache
            .query(
                rsi_history_api::QueryScope::Conversation {
                    source: scope.clone(),
                },
                query,
                after,
                crate::authority::Principal::Local,
                vec![(
                    key(&scope).into(),
                    crate::discovery::AdmittedSource {
                        label: "project".into(),
                        scope: Arc::new(scope),
                        coverage: Arc::new(coverage),
                        reference_allowed: true,
                        unavailable: false,
                    },
                )],
                rsi_history_api::QueryProgress {
                    visible_sources: 1,
                    ..Default::default()
                },
                CancellationToken::new(),
            )
            .await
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
            indexed_through: 1,
            observed_through: 1,
            omissions: 0,
            has_more: false,
        };
        let searched = search(&cache, scope, "needle".into(), None, coverage).await;
        let rebuilt = cache.rebuild(key, source, CancellationToken::new()).await;
        assert!(
            matches!(searched,Ok(Reply::Matches{ref matches,..}) if matches.len()==1 && matches[0].hit.preview.contains("needle") && matches[0].hit.original.end>4000),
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
            indexed_through: 70,
            observed_through: 70,
            omissions: 0,
            has_more: false,
        };
        let mut cursor = None;
        let mut sequences = Vec::new();
        let mut pages = 0;
        loop {
            let request = rsi_history_api::Request::Query {
                scope: rsi_history_api::QueryScope::Conversation {
                    source: scope.clone(),
                },
                query: "needle".into(),
                after: cursor.clone(),
            };
            let reply = search(
                &cache,
                scope.clone(),
                "needle".into(),
                cursor,
                coverage.clone(),
            )
            .await
            .unwrap();
            rsi_history_api::validate_reply(&request, &reply).unwrap();
            let Reply::Matches {
                matches: hits,
                next,
                ..
            } = reply
            else {
                panic!("hits")
            };
            assert!(!hits.is_empty());
            sequences.extend(hits.into_iter().map(|hit| hit.hit.original.record.sequence));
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
        let Database {
            mut connection,
            mut meta,
        } = test_database();
        connection
            .execute_batch(
                "PRAGMA foreign_keys=ON;
             CREATE TABLE parent(id INTEGER PRIMARY KEY);
             CREATE TABLE child(id INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED);",
            )
            .unwrap();
        let original = meta.clone();
        meta.catalog = Some(Catalog::default());
        let tx = connection.transaction().unwrap();
        tx.execute("INSERT INTO child VALUES(1)", []).unwrap();
        assert!(meta.commit(tx, Some(generation().unwrap())).is_err());
        assert!(meta.catalog.is_some());
        assert_eq!(meta.revision, original.revision);
        assert_eq!(meta.generation, original.generation);
        assert_eq!(read_meta(&connection).unwrap(), original);

        meta.commit(connection.transaction().unwrap(), None)
            .unwrap();
        assert_eq!(meta.generation, original.generation);
        assert_eq!(meta.catalog, Some(Catalog::default()));
        assert_eq!(meta.revision, original.revision + 1);
        meta.commit(
            connection.transaction().unwrap(),
            Some(generation().unwrap()),
        )
        .unwrap();
        assert_ne!(meta.generation, original.generation);
        assert_eq!(meta.revision, original.revision + 2);
        assert_eq!(meta.catalog.take(), Some(Catalog::default()));
        assert_eq!(read_meta(&connection).unwrap(), meta);
    }

    #[test]
    fn startup_validation_does_not_scan_indexed_documents() {
        let Database {
            mut connection,
            meta,
        } = test_database();
        connection.execute("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<10000) INSERT INTO documents(body,source,metadata) SELECT 'searchable text', 's', '{}' FROM n", []).unwrap();
        let steps = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = steps.clone();
        connection
            .progress_handler(
                100,
                Some(move || observed.fetch_add(100, std::sync::atomic::Ordering::Relaxed) >= 2000),
            )
            .unwrap();
        assert_eq!(valid(&connection).unwrap(), meta);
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
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_cache_lease_keeps_a_private_directory_in_place_until_close() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("cache");
        let other = root.path().join("moved");
        let cache = Cache::open(path.clone()).await.unwrap();
        rsi_files_native_fs::open_absolute_directory_no_follow(&path)
            .unwrap()
            .verify_private()
            .unwrap();
        assert!(std::fs::rename(&path, &other).is_err());
        assert!(std::fs::remove_file(path.join(".writer.lock")).is_err());
        cache.close().await;
        std::fs::rename(&path, &other).unwrap();
        Cache::open(other).await.unwrap().close().await;
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_cache_rejects_an_unprotected_parent_before_creating_the_lock() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("unprotected");
        std::fs::create_dir(&path).unwrap();
        assert!(Cache::open(path.clone()).await.is_err());
        assert!(std::fs::read_dir(path).unwrap().next().is_none());
    }

    #[tokio::test]
    async fn cache_rejects_a_linked_database_before_recovery() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("cache");
        let cache = Cache::open(path.clone()).await.unwrap();
        cache
            .run(CancellationToken::new(), |_| Ok(()))
            .await
            .unwrap();
        cache.close().await;
        let sibling = root.path().join("other");
        let database = path.join("history.sqlite3");
        std::fs::write(&database, b"keep").unwrap();
        std::fs::hard_link(&database, &sibling).unwrap();
        assert!(Cache::open(path.clone()).await.is_err());
        assert_eq!(std::fs::read(&sibling).unwrap(), b"keep");
        assert_eq!(
            std::fs::read(path.join("history.sqlite3")).unwrap(),
            b"keep"
        );
    }

    #[tokio::test]
    async fn linked_side_files_cannot_trigger_database_creation_or_reconstruction() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("cache");
        Cache::open(path.clone()).await.unwrap().close().await;
        let sibling = root.path().join("sibling");
        std::fs::write(&sibling, b"keep").unwrap();
        for name in SIDECARS {
            let entry = path.join(name);
            std::fs::hard_link(&sibling, &entry).unwrap();
            assert!(Cache::open(path.clone()).await.is_err(), "{name}");
            assert!(!path.join(DATABASE).exists(), "{name}");
            assert_eq!(std::fs::read(&entry).unwrap(), b"keep");
            std::fs::remove_file(entry).unwrap();
        }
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
            .run(CancellationToken::new(), |db| Ok(db.meta.clone()))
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
        // Version 5 has the same tables but stores a full selection as metadata.
        {
            let legacy = Connection::open(path.join("history.sqlite3")).unwrap();
            legacy.execute_batch("PRAGMA user_version=7;").unwrap();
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
        assert_eq!(version, 8);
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

    #[test]
    fn compact_scope_and_coverage_roundtrip_and_reject_obsolete_encodings() {
        let ws = rsi_workspace_protocol::WorkspaceKey::parse("a".repeat(64)).unwrap();
        let native_scope = Scope {
            workspace: ws.clone(),
            conversation: rsi_history_api::ConversationIdentity::Native(
                rsi_agent_session_protocol::SessionId::new("sess_1").unwrap(),
            ),
        };
        assert_eq!(
            decode_scope(&encode_scope(&native_scope)).unwrap(),
            native_scope
        );
        assert!(decode_scope(&serde_json::to_string(&native_scope).unwrap()).is_err());

        let ext_scope = Scope {
            workspace: ws,
            conversation: rsi_history_api::ConversationIdentity::External(
                rsi_acp_protocol::observation::ConversationId::new("ext_conv-1").unwrap(),
            ),
        };
        assert_eq!(decode_scope(&encode_scope(&ext_scope)).unwrap(), ext_scope);

        let native_cov = Coverage {
            source: ReferenceSource::Native {
                binding: rsi_agent_session_protocol::ReferenceBinding {
                    session_id: rsi_agent_session_protocol::SessionId::new("sess_1").unwrap(),
                    header_sha256: "b".repeat(64),
                },
            },
            indexed_through: 12,
            observed_through: 12,
            omissions: 0,
            has_more: false,
        };
        assert_eq!(
            decode_coverage(&encode_coverage(&native_cov)).unwrap(),
            native_cov
        );
        assert!(decode_coverage(&serde_json::to_string(&native_cov).unwrap()).is_err());

        let obs_cov = Coverage {
            source: ReferenceSource::Observed {
                owner: "acp".into(),
                id: "conv_1".into(),
                epoch: 7,
            },
            indexed_through: 3,
            observed_through: 9,
            omissions: 1,
            has_more: true,
        };
        let expected = "v1\no\nacp\nconv_1\n7\n3\n9\n1\n1";
        assert_eq!(encode_coverage(&obs_cov), expected);
        for invalid in ["07\n3\n9\n1", "7\n03\n9\n1", "7\n3\n-9\n1", "7\n3\n9\n+1"] {
            assert!(decode_coverage(&expected.replace("7\n3\n9\n1", invalid)).is_err());
        }
        assert_eq!(
            decode_coverage(&encode_coverage(&obs_cov)).unwrap(),
            obs_cov
        );
    }
}
