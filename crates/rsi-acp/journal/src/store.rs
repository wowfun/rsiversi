use crate::{
    Capabilities, Completion, ConversationId, Error, Limits, Page, Record, RecordKind, Result,
    Snapshot, Status,
    types::{self, MAX_SESSIONS, METADATA_BYTES, PAGE_BYTES},
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::path::Path;

const ID: u32 = 0x5253_4143;
const DATABASE_PAGE_BYTES: usize = 4096;
const SCHEMA: [(&str, &str); 3] = [
    (
        "sessions",
        "CREATE TABLE sessions (id TEXT PRIMARY KEY, metadata BLOB NOT NULL CHECK(length(metadata)=16384), generation INTEGER NOT NULL CHECK(generation>=0), visible_epoch INTEGER NOT NULL CHECK(visible_epoch>0), write_epoch INTEGER NOT NULL CHECK(write_epoch>0), epoch_counter INTEGER NOT NULL CHECK(epoch_counter>=visible_epoch AND epoch_counter>=write_epoch), sequence INTEGER NOT NULL CHECK(sequence>=0), bytes INTEGER NOT NULL CHECK(bytes>=16384)) STRICT",
    ),
    (
        "observations",
        "CREATE TABLE observations (session TEXT NOT NULL REFERENCES sessions(id), seq INTEGER NOT NULL CHECK(seq>0), epoch INTEGER NOT NULL CHECK(epoch>0), kind TEXT NOT NULL CHECK(kind IN ('user','update','permission')), payload BLOB NOT NULL CHECK(length(payload)<=1048576), PRIMARY KEY(session,seq)) STRICT",
    ),
    (
        "observations_epoch",
        "CREATE INDEX observations_epoch ON observations(session,epoch,seq)",
    ),
];

pub(super) fn sql(error: &rusqlite::Error) -> Error {
    match error {
        rusqlite::Error::SqliteFailure(code, _) if code.code == rusqlite::ErrorCode::DiskFull => {
            Error::Quota
        }
        rusqlite::Error::SqliteFailure(code, _)
            if matches!(
                code.code,
                rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
            ) =>
        {
            Error::Corrupt
        }
        rusqlite::Error::FromSqlConversionFailure(..)
        | rusqlite::Error::InvalidColumnType(..)
        | rusqlite::Error::IntegralValueOutOfRange(..) => Error::Corrupt,
        _ => Error::Io,
    }
}

pub(super) fn open(path: &Path, limits: Limits) -> Result<(Connection, bool)> {
    let private_file = crate::filesystem::open_private(path)?;
    let empty = private_file.metadata().map_err(|_| Error::Io)?.len() == 0;
    let mut connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(|error| sql(&error))?;
    connection
        .busy_timeout(std::time::Duration::ZERO)
        .map_err(|error| sql(&error))?;
    let version: u32 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|error| sql(&error))?;
    let identity: u32 = connection
        .pragma_query_value(None, "application_id", |row| row.get(0))
        .map_err(|error| sql(&error))?;
    let fresh = empty && version == 0 && identity == 0;
    if !fresh && (version != 1 || identity != ID) {
        return Err(Error::Corrupt);
    }
    if !fresh {
        validate_schema(&connection)?;
    }
    validate_geometry(&connection, path, fresh, limits)?;
    connection
        .execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA journal_mode=TRUNCATE; PRAGMA synchronous=FULL; PRAGMA cache_size=-256;",
        )
        .map_err(|error| sql(&error))?;
    if !fresh {
        recover(&mut connection, limits)?;
    }
    Ok((connection, !fresh))
}

pub(super) fn initialize(connection: &mut Connection) -> Result<()> {
    let transaction = connection.transaction().map_err(|error| sql(&error))?;
    for (_, definition) in SCHEMA {
        transaction
            .execute(definition, [])
            .map_err(|error| sql(&error))?;
    }
    transaction
        .pragma_update(None, "application_id", ID)
        .map_err(|error| sql(&error))?;
    transaction
        .pragma_update(None, "user_version", 1)
        .map_err(|error| sql(&error))?;
    install_accounting(&transaction, 0, 0)?;
    transaction.commit().map_err(|error| sql(&error))
}

fn validate_geometry(
    connection: &Connection,
    path: &Path,
    empty: bool,
    limits: Limits,
) -> Result<()> {
    if empty {
        connection
            .pragma_update(None, "page_size", integer(DATABASE_PAGE_BYTES)?)
            .map_err(|error| sql(&error))?;
    }
    let page_size: i64 = connection
        .pragma_query_value(None, "page_size", |row| row.get(0))
        .map_err(|error| sql(&error))?;
    if page_size != integer(DATABASE_PAGE_BYTES)? {
        return Err(Error::Corrupt);
    }
    let maximum_pages = limits.owner_bytes / (3 * DATABASE_PAGE_BYTES);
    let pages: i64 = connection
        .pragma_query_value(None, "page_count", |row| row.get(0))
        .map_err(|error| sql(&error))?;
    if pages > integer(maximum_pages)?
        || std::fs::metadata(path).map_err(|_| Error::Io)?.len()
            > (maximum_pages * DATABASE_PAGE_BYTES) as u64
    {
        return Err(Error::Quota);
    }
    connection
        .pragma_update(None, "max_page_count", integer(maximum_pages)?)
        .map_err(|error| sql(&error))?;
    let effective: i64 = connection
        .pragma_query_value(None, "max_page_count", |row| row.get(0))
        .map_err(|error| sql(&error))?;
    if effective != integer(maximum_pages)? {
        return Err(Error::Quota);
    }
    Ok(())
}

fn recover(connection: &mut Connection, limits: Limits) -> Result<()> {
    let transaction = connection.transaction().map_err(|error| sql(&error))?;
    if let Err(error) = recover_conversations(&transaction, limits) {
        transaction.rollback().map_err(|error| sql(&error))?;
        return Err(error);
    }
    transaction.commit().map_err(|error| sql(&error))
}

// Temporary triggers keep the exclusive connection's totals in the row transaction.
fn install_accounting(connection: &Connection, sessions: usize, bytes: usize) -> Result<()> {
    connection
        .execute_batch(
            "CREATE TEMP TABLE accounting(sessions INTEGER NOT NULL, bytes INTEGER NOT NULL);
         CREATE TEMP TRIGGER account_insert AFTER INSERT ON main.sessions BEGIN
           UPDATE accounting SET sessions=sessions+1, bytes=bytes+new.bytes;
         END;
         CREATE TEMP TRIGGER account_update AFTER UPDATE OF bytes ON main.sessions BEGIN
           UPDATE accounting SET bytes=bytes+new.bytes-old.bytes;
         END;",
        )
        .map_err(|error| sql(&error))?;
    connection
        .execute(
            "INSERT INTO accounting VALUES(?,?)",
            params![integer(sessions)?, integer(bytes)?],
        )
        .map_err(|error| sql(&error))?;
    Ok(())
}

fn recover_conversations(connection: &rusqlite::Transaction<'_>, limits: Limits) -> Result<()> {
    let (mut remaining, replays) = restore_accounting(connection, limits)?;
    for id in replays {
        discard_replay(connection, &id)?;
    }
    let mut after = None;
    while remaining != 0 {
        let mut page = list(connection, after.as_ref())?;
        for snapshot in &mut page {
            if matches!(
                snapshot.status,
                Status::Starting | Status::Running | Status::Loading | Status::Ready
            ) {
                snapshot.status = Status::Unknown;
                save(connection, snapshot)?;
            }
        }
        remaining -= page.len();
        // The ordered scan must cover every validated row, including its first key.
        after = Some(page.pop().ok_or(Error::Corrupt)?.id);
    }
    Ok(())
}

fn restore_accounting(
    connection: &Connection,
    limits: Limits,
) -> Result<(usize, Vec<ConversationId>)> {
    let mut statement = connection.prepare("SELECT s.sequence,s.bytes,s.epoch_counter,count(o.seq),coalesce(max(o.seq),0),16384+coalesce(sum(length(o.payload)+128),0),coalesce(max(o.epoch),1),coalesce(max(length(o.payload)),0),CASE WHEN s.write_epoch!=s.visible_epoch THEN s.id END FROM sessions s LEFT JOIN observations o ON o.session=s.id GROUP BY s.id LIMIT 4097").map_err(|error| sql(&error))?;
    let mut rows = statement.query([]).map_err(|error| sql(&error))?;
    let mut total = 0_usize;
    let mut sessions = 0;
    let mut replays = Vec::new();
    while let Some(row) = rows.next().map_err(|error| sql(&error))? {
        sessions += 1;
        if sessions > MAX_SESSIONS {
            return Err(Error::Corrupt);
        }
        if let Some(id) = row
            .get::<_, Option<String>>(8)
            .map_err(|error| sql(&error))?
        {
            replays.push(ConversationId::new(id).map_err(|_| Error::Corrupt)?);
        }
        let sequence = unsigned(row, 0).map_err(|error| sql(&error))?;
        let retained = size(row, 1).map_err(|error| sql(&error))?;
        if sequence < unsigned(row, 3).map_err(|error| sql(&error))?
            || sequence < unsigned(row, 4).map_err(|error| sql(&error))?
            || retained != size(row, 5).map_err(|error| sql(&error))?
            || unsigned(row, 2).map_err(|error| sql(&error))?
                < unsigned(row, 6).map_err(|error| sql(&error))?
            || size(row, 7).map_err(|error| sql(&error))? > rsi_acp_protocol::MAX_FRAME_BYTES
        {
            return Err(Error::Corrupt);
        }
        total = total.checked_add(retained).ok_or(Error::Corrupt)?;
        if retained > limits.session_bytes || total > limits.owner_bytes {
            return Err(Error::Quota);
        }
    }
    let orphan: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM observations o LEFT JOIN sessions s ON s.id=o.session WHERE s.id IS NULL)", [], |row| row.get(0)).map_err(|error| sql(&error))?;
    if orphan {
        return Err(Error::Corrupt);
    }
    install_accounting(connection, sessions, total)?;
    Ok((sessions, replays))
}

fn validate_schema(connection: &Connection) -> Result<()> {
    use rusqlite::types::ValueRef;

    let mut missing = SCHEMA.map(|(name, ddl)| Some((ValueRef::from(name), ValueRef::from(ddl))));
    let mut statement = connection
        .prepare("SELECT name, sql FROM sqlite_schema WHERE sql IS NOT NULL")
        .map_err(|error| sql(&error))?;
    let mut rows = statement.query([]).map_err(|error| sql(&error))?;
    while let Some(row) = rows.next().map_err(|error| sql(&error))? {
        let entry = Some((
            row.get_ref(0).map_err(|error| sql(&error))?,
            row.get_ref(1).map_err(|error| sql(&error))?,
        ));
        let slot = missing
            .iter_mut()
            .find(|expected| **expected == entry)
            .ok_or(Error::Corrupt)?;
        *slot = None;
    }
    if missing.iter().any(Option::is_some) {
        return Err(Error::Corrupt);
    }
    Ok(())
}

fn metadata(snapshot: &Snapshot) -> Result<Vec<u8>> {
    snapshot.validate()?;
    let mut bytes = types::encode(snapshot, METADATA_BYTES)?;
    bytes.resize(METADATA_BYTES, b' ');
    Ok(bytes)
}
fn save(connection: &Connection, snapshot: &Snapshot) -> Result<()> {
    connection
        .execute(
            "UPDATE sessions SET metadata=? WHERE id=?",
            params![metadata(snapshot)?, snapshot.id.as_str()],
        )
        .map_err(|error| sql(&error))?;
    Ok(())
}
fn snapshot(row: &rusqlite::Row<'_>) -> Result<Snapshot> {
    let id = row
        .get_ref(0)
        .map_err(|error| sql(&error))?
        .as_str()
        .map_err(|_| Error::Corrupt)?;
    let bytes = row
        .get_ref(1)
        .map_err(|error| sql(&error))?
        .as_blob()
        .map_err(|_| Error::Corrupt)?;
    let snapshot: Snapshot = serde_json::from_slice(bytes).map_err(|_| Error::Corrupt)?;
    snapshot.validate().map_err(|_| Error::Corrupt)?;
    if snapshot.id.as_str() != id
        || snapshot.generation != unsigned(row, 2).map_err(|error| sql(&error))?
        || snapshot.epoch != unsigned(row, 3).map_err(|error| sql(&error))?
    {
        return Err(Error::Corrupt);
    }
    Ok(snapshot)
}

pub(super) fn get(connection: &Connection, id: &ConversationId) -> Result<Snapshot> {
    let mut query = connection.prepare_cached(
        "SELECT id,CASE WHEN length(metadata)=16384 THEN metadata END,generation,visible_epoch FROM sessions WHERE id=?"
    ).map_err(|error| sql(&error))?;
    let mut rows = query.query([id.as_str()]).map_err(|error| sql(&error))?;
    snapshot(
        rows.next()
            .map_err(|error| sql(&error))?
            .ok_or(Error::NotFound)?,
    )
}
fn current(connection: &Connection, id: &ConversationId, generation: u64) -> Result<Snapshot> {
    let snapshot = get(connection, id)?;
    if generation == 0 || snapshot.generation != generation {
        return Err(Error::Stale);
    }
    Ok(snapshot)
}
pub(super) fn create(
    connection: &mut Connection,
    limits: Limits,
    id: ConversationId,
    endpoint: String,
    cwd: String,
) -> Result<Snapshot> {
    let snapshot = Snapshot {
        id,
        endpoint,
        cwd,
        remote: None,
        generation: 0,
        epoch: 1,
        status: Status::Starting,
        completion: None,
        capabilities: Capabilities::default(),
    };
    let bytes = metadata(&snapshot)?;
    let transaction = connection.transaction().map_err(|error| sql(&error))?;
    let (count, retained) = transaction
        .query_row("SELECT sessions, bytes FROM accounting", [], |row| {
            Ok((size(row, 0)?, size(row, 1)?))
        })
        .map_err(|error| sql(&error))?;
    if count >= MAX_SESSIONS || retained + METADATA_BYTES > limits.owner_bytes {
        return Err(Error::Quota);
    }
    let inserted = transaction
        .execute(
            "INSERT INTO sessions VALUES(?,?,0,1,1,1,0,16384) ON CONFLICT(id) DO NOTHING",
            params![snapshot.id.as_str(), bytes],
        )
        .map_err(|error| sql(&error))?;
    if inserted == 0 {
        return Err(Error::Input);
    }
    transaction.commit().map_err(|error| sql(&error))?;
    Ok(snapshot)
}
pub(super) fn list(
    connection: &Connection,
    after: Option<&ConversationId>,
) -> Result<Vec<Snapshot>> {
    let mut query = connection.prepare_cached(
        "SELECT id,CASE WHEN length(metadata)=16384 THEN metadata END,generation,visible_epoch FROM sessions WHERE id>? ORDER BY id LIMIT 64"
    ).map_err(|error| sql(&error))?;
    let mut rows = query
        .query([after.map_or("", ConversationId::as_str)])
        .map_err(|error| sql(&error))?;
    let mut page = Vec::new();
    while let Some(row) = rows.next().map_err(|error| sql(&error))? {
        page.push(snapshot(row)?);
    }
    Ok(page)
}
pub(super) fn connect(connection: &mut Connection, id: &ConversationId) -> Result<Snapshot> {
    let transaction = connection.transaction().map_err(|error| sql(&error))?;
    discard_replay(&transaction, id)?;
    let mut snapshot = get(&transaction, id)?;
    snapshot.generation = snapshot
        .generation
        .checked_add(1)
        .filter(|value| i64::try_from(*value).is_ok())
        .ok_or(Error::Quota)?;
    snapshot.status = Status::Starting;
    snapshot.completion = None;
    transaction
        .execute(
            "UPDATE sessions SET generation=?,write_epoch=visible_epoch WHERE id=?",
            params![integer(snapshot.generation)?, id.as_str()],
        )
        .map_err(|error| sql(&error))?;
    save(&transaction, &snapshot)?;
    transaction.commit().map_err(|error| sql(&error))?;
    Ok(snapshot)
}
pub(super) fn bind(
    connection: &mut Connection,
    id: &ConversationId,
    generation: u64,
    remote: String,
    capabilities: Capabilities,
) -> Result<Snapshot> {
    let transaction = connection.transaction().map_err(|error| sql(&error))?;
    let mut snapshot = current(&transaction, id, generation)?;
    if snapshot
        .remote
        .as_ref()
        .is_some_and(|existing| existing != &remote)
    {
        return Err(Error::Input);
    }
    snapshot.remote = Some(remote);
    snapshot.capabilities = capabilities;
    if snapshot.status == Status::Loading {
        snapshot.epoch = transaction
            .query_row(
                "SELECT write_epoch FROM sessions WHERE id=?",
                [id.as_str()],
                |row| unsigned(row, 0),
            )
            .map_err(|error| sql(&error))?;
        transaction
            .execute(
                "UPDATE sessions SET visible_epoch=write_epoch WHERE id=?",
                [id.as_str()],
            )
            .map_err(|error| sql(&error))?;
    }
    snapshot.status = Status::Ready;
    save(&transaction, &snapshot)?;
    transaction.commit().map_err(|error| sql(&error))?;
    Ok(snapshot)
}
pub(super) fn append_batch(
    connection: &mut Connection,
    limits: Limits,
    id: &ConversationId,
    generation: u64,
    batch: &crate::RecordBatch,
) -> Result<std::ops::RangeInclusive<u64>> {
    let transaction = connection.transaction().map_err(|error| sql(&error))?;
    let (sequence, epoch, retained, actual, total) = transaction
        .prepare_cached(
            "SELECT sequence,write_epoch,s.bytes,generation,accounting.bytes
             FROM sessions s CROSS JOIN accounting WHERE s.id=?",
        )
        .map_err(|error| sql(&error))?
        .query_row([id.as_str()], |row| {
            Ok((
                unsigned(row, 0)?,
                unsigned(row, 1)?,
                size(row, 2)?,
                unsigned(row, 3)?,
                size(row, 4)?,
            ))
        })
        .optional()
        .map_err(|error| sql(&error))?
        .ok_or(Error::NotFound)?;
    if generation == 0 || actual != generation {
        return Err(Error::Stale);
    }
    // Both retained totals are bounded by the 1 GiB owner limit. A batch adds
    // at most 1 MiB and 64 identity/index charges.
    let records = &batch.records;
    let charged = batch.payload_bytes + 128 * records.len();
    if retained + charged > limits.session_bytes || total + charged > limits.owner_bytes {
        return Err(Error::Quota);
    }
    let last = sequence + records.len() as u64;
    let through = i64::try_from(last).map_err(|_| Error::Quota)?;
    let sequences = sequence + 1..=last;
    {
        let mut insert = transaction
            .prepare_cached("INSERT INTO observations VALUES(?,?,?,?,?)")
            .map_err(|error| sql(&error))?;
        let epoch = integer(epoch)?;
        for (seq, (kind, bytes)) in (integer(sequence)? + 1..=through).zip(records) {
            insert
                .execute(params![id.as_str(), seq, epoch, kind.name(), bytes])
                .map_err(|error| sql(&error))?;
        }
    }
    transaction
        .prepare_cached("UPDATE sessions SET sequence=?, bytes=bytes+? WHERE id=?")
        .map_err(|error| sql(&error))?
        .execute(params![through, integer(charged)?, id.as_str()])
        .map_err(|error| sql(&error))?;
    transaction.commit().map_err(|error| sql(&error))?;
    Ok(sequences)
}

pub(super) fn settle(
    connection: &Connection,
    id: &ConversationId,
    generation: u64,
    status: Status,
) -> Result<Snapshot> {
    let mut snapshot = current(connection, id, generation)?;
    snapshot.status = status;
    if matches!(
        status,
        Status::Running | Status::Starting | Status::Loading | Status::Discarded
    ) {
        snapshot.completion = None;
    }
    save(connection, &snapshot)?;
    Ok(snapshot)
}
pub(super) fn complete(
    connection: &Connection,
    id: &ConversationId,
    generation: u64,
    completion: Completion,
) -> Result<Snapshot> {
    let mut snapshot = current(connection, id, generation)?;
    snapshot.status = if completion == Completion::Cancelled {
        Status::Cancelled
    } else {
        Status::Completed
    };
    snapshot.completion = Some(completion);
    save(connection, &snapshot)?;
    Ok(snapshot)
}

pub(super) fn begin_replay(
    connection: &mut Connection,
    id: &ConversationId,
    generation: u64,
) -> Result<Snapshot> {
    let transaction = connection.transaction().map_err(|error| sql(&error))?;
    let mut snapshot = current(&transaction, id, generation)?;
    if snapshot.status == Status::Loading {
        return Err(Error::Busy);
    }
    discard_replay(&transaction, id)?;
    let epoch: u64 = transaction
        .query_row(
            "SELECT epoch_counter FROM sessions WHERE id=?",
            [id.as_str()],
            |row| unsigned(row, 0),
        )
        .map_err(|error| sql(&error))?;
    let next = epoch
        .checked_add(1)
        .filter(|epoch| i64::try_from(*epoch).is_ok())
        .ok_or(Error::Quota)?;
    transaction
        .execute(
            "UPDATE sessions SET write_epoch=?,epoch_counter=? WHERE id=?",
            params![integer(next)?, integer(next)?, id.as_str()],
        )
        .map_err(|error| sql(&error))?;
    snapshot.status = Status::Loading;
    save(&transaction, &snapshot)?;
    transaction.commit().map_err(|error| sql(&error))?;
    Ok(snapshot)
}
fn discard_replay(connection: &Connection, id: &ConversationId) -> Result<()> {
    let charged: usize = connection.query_row(
        "SELECT coalesce(sum(length(payload)+128),0) FROM observations WHERE session=?1 AND epoch=(SELECT write_epoch FROM sessions WHERE id=?1 AND write_epoch!=visible_epoch)",
        [id.as_str()], |row| size(row, 0)).map_err(|error| sql(&error))?;
    connection.execute("DELETE FROM observations WHERE session=?1 AND epoch=(SELECT write_epoch FROM sessions WHERE id=?1 AND write_epoch!=visible_epoch)", [id.as_str()]).map_err(|error| sql(&error))?;
    connection
        .execute(
            "UPDATE sessions SET bytes=bytes-?,write_epoch=visible_epoch WHERE id=? AND write_epoch!=visible_epoch",
            params![integer(charged)?, id.as_str()],
        )
        .map_err(|error| sql(&error))?;
    Ok(())
}
pub(super) fn finish_replay(
    connection: &mut Connection,
    id: &ConversationId,
    generation: u64,
    complete: bool,
) -> Result<Snapshot> {
    let transaction = connection.transaction().map_err(|error| sql(&error))?;
    let mut snapshot = current(&transaction, id, generation)?;
    if snapshot.status != Status::Loading {
        return Err(Error::Input);
    }
    if complete {
        snapshot.epoch = transaction
            .query_row(
                "SELECT write_epoch FROM sessions WHERE id=?",
                [id.as_str()],
                |row| unsigned(row, 0),
            )
            .map_err(|error| sql(&error))?;
        snapshot.status = Status::Ready;
    } else {
        discard_replay(&transaction, id)?;
        snapshot.status = Status::Unknown;
    }
    transaction
        .execute(
            "UPDATE sessions SET visible_epoch=?,write_epoch=? WHERE id=?",
            params![
                integer(snapshot.epoch)?,
                integer(snapshot.epoch)?,
                id.as_str()
            ],
        )
        .map_err(|error| sql(&error))?;
    save(&transaction, &snapshot)?;
    transaction.commit().map_err(|error| sql(&error))?;
    Ok(snapshot)
}
pub(super) fn page(
    connection: &Connection,
    id: &ConversationId,
    epoch: u64,
    after: u64,
) -> Result<(Page, usize)> {
    if epoch == 0 {
        return Err(Error::Input);
    }
    let mut statement = connection.prepare_cached("SELECT seq,kind,length(payload) FROM observations WHERE session=? AND epoch=? AND seq>? ORDER BY seq LIMIT 65").map_err(|error| sql(&error))?;
    let mut rows = statement
        .query(params![id.as_str(), integer(epoch)?, integer(after)?])
        .map_err(|error| sql(&error))?;
    let mut records = Vec::new();
    let mut remaining = PAGE_BYTES;
    let mut inline_start = 0;
    let mut has_more = false;
    while let Some(row) = rows.next().map_err(|error| sql(&error))? {
        if records.len() == 64 {
            has_more = true;
            break;
        }
        let sequence = unsigned(row, 0).map_err(|error| sql(&error))?;
        let kind = record_kind(row, 1)?;
        let bytes = size(row, 2).map_err(|error| sql(&error))?;
        if bytes > rsi_acp_protocol::MAX_FRAME_BYTES {
            return Err(Error::Corrupt);
        }
        if bytes <= remaining {
            remaining -= bytes;
        } else {
            read_inline(connection, id, &mut records[inline_start..])?;
            inline_start = records.len() + 1;
        }
        records.push(Record {
            sequence,
            epoch,
            kind,
            bytes,
            value: None,
        });
    }
    if records.is_empty() {
        connection
            .prepare_cached("SELECT 1 FROM sessions WHERE id=?")
            .map_err(|error| sql(&error))?
            .query_row([id.as_str()], |_| Ok(()))
            .optional()
            .map_err(|error| sql(&error))?
            .ok_or(Error::NotFound)?;
    } else {
        read_inline(connection, id, &mut records[inline_start..])?;
    }
    Ok((Page { records, has_more }, PAGE_BYTES - remaining))
}

// The same exclusive connection read the lengths. Gaps from other epochs
// and discarded replays do not change the order within this interval.
fn read_inline(connection: &Connection, id: &ConversationId, records: &mut [Record]) -> Result<()> {
    let (Some(first), Some(last)) = (records.first(), records.last()) else {
        return Ok(());
    };
    let mut statement = connection
        .prepare_cached(
            "SELECT payload FROM observations
         WHERE session=? AND epoch=? AND seq BETWEEN ? AND ? ORDER BY seq",
        )
        .map_err(|error| sql(&error))?;
    let mut rows = statement
        .query(params![
            id.as_str(),
            integer(first.epoch)?,
            integer(first.sequence)?,
            integer(last.sequence)?
        ])
        .map_err(|error| sql(&error))?;
    for record in records {
        let row = rows
            .next()
            .map_err(|error| sql(&error))?
            .ok_or(Error::Corrupt)?;
        record.value = Some(decode_payload(row, 0)?.1);
    }
    Ok(())
}

pub(super) fn history_heads(
    connection: &Connection,
    ids: &[ConversationId],
) -> Result<Vec<(ConversationId, crate::ObservationHead)>> {
    let statement = format!(
        "SELECT id,CASE WHEN length(metadata)=16384 THEN metadata END,generation,visible_epoch,
                coalesce((SELECT max(seq) FROM observations WHERE session=s.id AND epoch=s.visible_epoch),0)
         FROM sessions s WHERE id IN ({}?)",
        "?,".repeat(ids.len()-1),
    );
    let mut query = connection
        .prepare_cached(&statement)
        .map_err(|error| sql(&error))?;
    let mut rows = query
        .query(rusqlite::params_from_iter(
            ids.iter().map(ConversationId::as_str),
        ))
        .map_err(|error| sql(&error))?;
    let mut heads = Vec::with_capacity(ids.len());
    while let Some(row) = rows.next().map_err(|error| sql(&error))? {
        let saved = snapshot(row)?;
        heads.push((
            saved.id,
            crate::ObservationHead {
                cwd: saved.cwd,
                epoch: saved.epoch,
                through: unsigned(row, 4).map_err(|error| sql(&error))?,
            },
        ));
    }
    Ok(heads)
}

pub(super) fn position(connection: &Connection, id: &ConversationId, epoch: u64) -> Result<u64> {
    let mut query = connection
        .prepare_cached(
            "SELECT visible_epoch,coalesce((SELECT max(seq) FROM observations
          WHERE session=s.id AND epoch=s.visible_epoch),0)
         FROM sessions s WHERE id=?",
        )
        .map_err(|error| sql(&error))?;
    let (visible, sequence) = query
        .query_row([id.as_str()], |row| {
            Ok((unsigned(row, 0)?, unsigned(row, 1)?))
        })
        .optional()
        .map_err(|error| sql(&error))?
        .ok_or(Error::NotFound)?;
    if visible != epoch {
        return Err(Error::Stale);
    }
    Ok(sequence)
}
pub(super) fn original(
    connection: &Connection,
    id: &ConversationId,
    epoch: u64,
    sequence: u64,
    through: u64,
) -> Result<crate::Original> {
    if epoch == 0 || sequence == 0 || through < sequence {
        return Err(Error::Input);
    }
    let mut query = connection
        .prepare_cached(
            "SELECT kind, CASE WHEN length(payload) BETWEEN 1 AND ?5 THEN payload END
             FROM observations WHERE session=?1 AND epoch=?2 AND seq=?3
             AND (?3=?4 OR EXISTS(
                 SELECT 1 FROM observations WHERE session=?1 AND epoch=?2 AND seq=?4))",
        )
        .map_err(|error| sql(&error))?;
    let mut rows = query
        .query(params![
            id.as_str(),
            integer(epoch)?,
            integer(sequence)?,
            integer(through)?,
            integer(rsi_acp_protocol::MAX_FRAME_BYTES)?
        ])
        .map_err(|error| sql(&error))?;
    let row = rows
        .next()
        .map_err(|error| sql(&error))?
        .ok_or(Error::NotFound)?;
    let kind = record_kind(row, 0)?;
    let (bytes, value) = decode_payload(row, 1)?;
    Ok(crate::Original { kind, bytes, value })
}

fn record_kind(row: &rusqlite::Row<'_>, index: usize) -> Result<RecordKind> {
    RecordKind::parse(
        row.get_ref(index)
            .map_err(|error| sql(&error))?
            .as_str()
            .map_err(|_| Error::Corrupt)?,
    )
}

fn decode_payload(row: &rusqlite::Row<'_>, index: usize) -> Result<(usize, serde_json::Value)> {
    let payload = row
        .get_ref(index)
        .map_err(|error| sql(&error))?
        .as_blob()
        .map_err(|_| Error::Corrupt)?;
    Ok((
        payload.len(),
        serde_json::from_slice(payload).map_err(|_| Error::Corrupt)?,
    ))
}

pub(super) fn window(
    connection: &Connection,
    id: &ConversationId,
    epoch: u64,
    sequence: u64,
    start: usize,
) -> Result<Vec<u8>> {
    if epoch == 0 || sequence == 0 || start > rsi_acp_protocol::MAX_FRAME_BYTES {
        return Err(Error::Input);
    }
    let mut query = connection
        .prepare_cached(
            "SELECT length(payload),substr(payload,?,65536) FROM observations
         WHERE session=? AND epoch=? AND seq=?",
        )
        .map_err(|error| sql(&error))?;
    let (length, bytes) = query
        .query_row(
            params![
                integer(start + 1)?,
                id.as_str(),
                integer(epoch)?,
                integer(sequence)?
            ],
            |row| Ok((size(row, 0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| sql(&error))?
        .ok_or(Error::NotFound)?;
    if length > rsi_acp_protocol::MAX_FRAME_BYTES || start > length {
        return Err(Error::Corrupt);
    }
    Ok(bytes)
}

fn integer(value: impl TryInto<i64>) -> Result<i64> {
    value.try_into().map_err(|_| Error::Input)
}
fn unsigned(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<u64> {
    let value: i64 = row.get(index)?;
    value.try_into().map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Integer,
            Box::new(error),
        )
    })
}
fn size(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<usize> {
    unsigned(row, index)?.try_into().map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Integer,
            Box::new(error),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use rusqlite::trace::{TraceEvent, TraceEventCodes};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn reopening_requires_every_declared_definition_and_no_others() {
        for mutation in [
            "DROP INDEX observations_epoch",
            "DROP INDEX observations_epoch;
             CREATE INDEX observations_epoch ON observations(session,seq)",
            "ALTER TABLE sessions ADD COLUMN other TEXT",
            "DROP TABLE observations",
            "CREATE TRIGGER extra AFTER INSERT ON sessions BEGIN SELECT 1; END",
        ] {
            let db = journal(0);
            validate_schema(&db).unwrap();
            db.execute_batch(mutation).unwrap();
            assert_eq!(validate_schema(&db), Err(Error::Corrupt), "{mutation}");
        }
    }

    fn journal(count: usize) -> Connection {
        let mut db = Connection::open_in_memory().unwrap();
        initialize(&mut db).unwrap();
        for i in 0..count {
            create(
                &mut db,
                Limits::default(),
                id(i),
                "fixture".into(),
                "/workspace".into(),
            )
            .unwrap();
        }
        db
    }

    fn id(i: usize) -> ConversationId {
        ConversationId::new(format!("saved-{i:03}")).unwrap()
    }

    fn count_selects(db: &mut Connection) -> Arc<AtomicUsize> {
        let selects = Arc::new(AtomicUsize::new(0));
        let count = selects.clone();
        db.trace_v2(
            TraceEventCodes::SQLITE_TRACE_STMT,
            Some(move |event: TraceEvent<'_>| {
                if let TraceEvent::Stmt(_, sql) = event
                    && sql.starts_with("SELECT")
                {
                    count.fetch_add(1, Ordering::Relaxed);
                }
            }),
        )
        .unwrap();
        selects
    }

    #[tokio::test]
    async fn one_admission_and_one_session_update_for_a_full_batch() {
        let root = tempfile::tempdir().unwrap();
        let owner = crate::Journal::open(root.path().to_owned(), Limits::default())
            .await
            .unwrap();
        owner
            .create(id(0), "fixture".into(), "/workspace".into())
            .await
            .unwrap();
        let generation = owner.connect(&id(0)).await.unwrap().generation;
        let (selects, writes) = owner
            .run(|storage, _| {
                let db = storage.connection.as_mut().unwrap();
                let writes = Arc::new(AtomicUsize::new(0));
                let counter = writes.clone();
                db.update_hook(Some(move |_, _: &str, table: &str, _| {
                    if table == "sessions" {
                        counter.fetch_add(1, Ordering::Relaxed);
                    }
                }))
                .unwrap();
                Ok((count_selects(db), writes))
            })
            .await
            .unwrap();
        let mut values =
            crate::RecordBatch::new(RecordKind::Update, &serde_json::json!(0)).unwrap();
        for n in 1..64 {
            assert!(
                values
                    .push_or_split(RecordKind::Update, &serde_json::json!(n))
                    .unwrap()
                    .is_none()
            );
        }
        let sequences = owner
            .append_batch(&id(0), generation, values)
            .await
            .unwrap();
        assert_eq!(
            (
                selects.load(Ordering::Relaxed),
                writes.load(Ordering::Relaxed)
            ),
            (1, 1)
        );
        assert_eq!(sequences, 1..=64);
        owner
            .run(|storage, _| {
                storage
                    .existing()?
                    .execute_batch(
                        "CREATE TEMP TRIGGER fail_counter BEFORE UPDATE OF sequence ON sessions
                 BEGIN SELECT raise(ABORT,'test rollback'); END;",
                    )
                    .unwrap();
                Ok(())
            })
            .await
            .unwrap();
        let value = serde_json::json!("next");
        assert_eq!(
            owner
                .append(&id(0), generation, RecordKind::Update, &value)
                .await,
            Err(Error::Io)
        );
        assert_eq!(owner.position(&id(0), 1).await.unwrap(), 64);
        owner
            .run(|storage, _| {
                storage
                    .existing()?
                    .execute_batch("DROP TRIGGER fail_counter")
                    .unwrap();
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(
            owner
                .append(&id(0), generation, RecordKind::Update, &value)
                .await
                .unwrap(),
            65
        );
        owner.close().await.unwrap();
    }

    #[test]
    fn page_reads_contiguous_payloads_and_skips_oversized_and_foreign_rows() {
        let mut db = journal(1);
        db.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<65)
             INSERT INTO observations SELECT 'saved-000',i*2,1,'update',cast(i as blob) FROM n;
             INSERT INTO observations VALUES('saved-000',5,2,'update',x'ff');",
        )
        .unwrap();
        let selects = count_selects(&mut db);
        let (first, inline) = page(&db, &id(0), 1, 0).unwrap();
        assert_eq!(inline, 119);
        assert!(first.has_more);
        assert_eq!(first.records.len(), 64);
        assert_eq!(selects.load(Ordering::Relaxed), 2);
        assert_eq!(first.records[63].value, Some(serde_json::json!(64)));
        let (last, inline) = page(&db, &id(0), 1, 128).unwrap();
        assert_eq!(inline, 2);
        assert!(!last.has_more);
        assert_eq!(last.records[0].value, Some(serde_json::json!(65)));
        db.execute(
            "UPDATE observations SET payload=zeroblob(262144) WHERE seq IN (4,6,128)",
            [],
        )
        .unwrap();
        let (mixed, inline) = page(&db, &id(0), 1, 0).unwrap();
        assert_eq!(inline, 115);
        for (index, record) in mixed.records.iter().enumerate() {
            let expected =
                (!matches!(record.sequence, 4 | 6 | 128)).then(|| serde_json::json!(index + 1));
            assert_eq!(record.value, expected);
        }
    }

    #[test]
    fn list_reads_one_ordered_page_and_rejects_a_crossed_snapshot() {
        let mut db = journal(65);
        let selects = count_selects(&mut db);
        let first = list(&db, None).unwrap();
        assert_eq!(first.len(), 64);
        assert_eq!(selects.load(Ordering::Relaxed), 1);
        assert_eq!(first[0], get(&db, &id(0)).unwrap());
        assert_eq!(
            list(&db, Some(&first[63].id)).unwrap(),
            [get(&db, &id(64)).unwrap()]
        );
        db.execute("UPDATE sessions SET metadata=(SELECT metadata FROM sessions WHERE id='saved-001') WHERE id='saved-000'", []).unwrap();
        assert_eq!(list(&db, None), Err(Error::Corrupt));
        assert_eq!(get(&db, &id(0)), Err(Error::Corrupt));
    }

    #[test]
    fn creation_uses_open_totals_through_duplicate_and_failed_reservations() {
        let mut db = journal(63);
        let limits = Limits {
            session_bytes: METADATA_BYTES,
            owner_bytes: 64 * METADATA_BYTES,
        };
        db.execute_batch(
            "DROP TRIGGER account_insert; DROP TRIGGER account_update; DROP TABLE accounting;",
        )
        .unwrap();
        recover(&mut db, limits).unwrap();
        let selects = count_selects(&mut db);
        let add = |db: &mut Connection, n| {
            create(db, limits, id(n), "fixture".into(), "/workspace".into())
        };
        assert_eq!(add(&mut db, 0), Err(Error::Input));
        assert_eq!(selects.load(Ordering::Relaxed), 1);
        db.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
            AuthAction::Read {
                table_name: "sessions",
                column_name: "bytes",
                ..
            } if ctx.accessor.is_none() => Authorization::Deny,
            _ => Authorization::Allow,
        }))
        .unwrap();
        assert_eq!(add(&mut db, 63).unwrap().id, id(63));
        assert_eq!(add(&mut db, 64), Err(Error::Quota));
        assert_eq!(add(&mut db, 0), Err(Error::Quota));
        assert_eq!(list(&db, None).unwrap().len(), 64);
    }

    #[test]
    fn settled_histories_reopen_without_any_session_writes() {
        fn reopen(db: &mut Connection) -> Result<()> {
            db.execute_batch(
                "DROP TRIGGER account_insert; DROP TRIGGER account_update; DROP TABLE accounting;",
            )
            .unwrap();
            recover(db, Limits::default())
        }
        let mut db = journal(65);
        reopen(&mut db).unwrap();
        assert_eq!(get(&db, &id(64)).unwrap().status, Status::Unknown);
        db.execute_batch(
            "CREATE TEMP TRIGGER unchanged BEFORE UPDATE ON sessions
            BEGIN SELECT RAISE(ABORT, 'unexpected recovery write'); END;",
        )
        .unwrap();
        reopen(&mut db).unwrap();
        assert_eq!(get(&db, &id(0)).unwrap().status, Status::Unknown);
        db.execute("INSERT INTO sessions SELECT '',metadata,generation,visible_epoch,write_epoch,epoch_counter,sequence,bytes FROM sessions WHERE id='saved-000'", []).unwrap();
        assert_eq!(reopen(&mut db), Err(Error::Corrupt));
    }

    #[test]
    fn original_reads_only_the_selected_body_and_checks_the_exact_cutoff() {
        let mut db = journal(1);
        let text = "A".repeat(300 * 1024);
        let bytes = serde_json::to_vec(&text).unwrap();
        db.execute(
            "INSERT INTO observations VALUES ('saved-000',1,1,'update',?1),
             ('saved-000',2,1,'user',?2),('saved-000',3,2,'update',?2),
             ('saved-000',5,1,'update',?2)",
            params![bytes, b"{"],
        )
        .unwrap();
        let selects = count_selects(&mut db);
        let record = original(&db, &id(0), 1, 1, 5).unwrap();
        assert_eq!(record.kind, RecordKind::Update);
        assert_eq!(record.bytes, bytes.len());
        assert_eq!(record.value.as_str(), Some(text.as_str()));
        assert_eq!(selects.load(Ordering::Relaxed), 1);
        assert!(original(&db, &id(0), 1, 1, 1).is_ok());
        assert_eq!(original(&db, &id(0), 1, 2, 5).unwrap_err(), Error::Corrupt);
        for (sequence, through) in [(1, 3), (1, 4), (4, 5)] {
            assert_eq!(
                original(&db, &id(0), 1, sequence, through).unwrap_err(),
                Error::NotFound
            );
        }
        assert_eq!(original(&db, &id(0), 1, 2, 1).unwrap_err(), Error::Input);
    }

    #[test]
    fn history_heads_skip_missing_ids_and_ignore_hidden_epochs_without_reading_bodies() {
        let mut db = journal(2);
        db.execute(
            "INSERT INTO observations VALUES ('saved-000',70,1,'update',?1),('saved-000',81,2,'update',?1)",
            [b"true"],
        ).unwrap();
        db.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
            AuthAction::Read {
                table_name: "observations",
                column_name: "payload",
                ..
            } => Authorization::Deny,
            _ => Authorization::Allow,
        }))
        .unwrap();
        let selects = count_selects(&mut db);
        let heads: std::collections::BTreeMap<_, _> = history_heads(&db, &[id(1), id(2), id(0)])
            .unwrap()
            .into_iter()
            .collect();
        assert_eq!(heads.len(), 2);
        assert_eq!(heads[&id(1)].through, 0);
        assert_eq!((heads[&id(0)].epoch, heads[&id(0)].through), (1, 70));
        assert_eq!(heads[&id(0)].cwd, "/workspace");
        assert_eq!(selects.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn position_page_and_window_do_not_read_settlement_metadata() {
        let mut db = journal(1);
        db.execute(
            "INSERT INTO observations VALUES ('saved-000',3,1,'update',?1)",
            [b"true"],
        )
        .unwrap();
        db.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
            AuthAction::Read {
                table_name: "sessions",
                column_name: "metadata",
                ..
            } => Authorization::Deny,
            _ => Authorization::Allow,
        }))
        .unwrap();
        assert_eq!(position(&db, &id(0), 1).unwrap(), 3);
        assert_eq!(position(&db, &id(0), 2), Err(Error::Stale));
        assert_eq!(position(&db, &id(1), 1), Err(Error::NotFound));
        assert_eq!(page(&db, &id(0), 1, 0).unwrap().0.records[0].sequence, 3);
        assert!(page(&db, &id(0), 2, 0).unwrap().0.records.is_empty());
        assert_eq!(page(&db, &id(1), 1, 0).unwrap_err(), Error::NotFound);
        assert_eq!(window(&db, &id(0), 1, 3, 1).unwrap(), b"rue");
        assert_eq!(window(&db, &id(0), 2, 3, 0), Err(Error::NotFound));
        assert_eq!(page(&db, &id(0), 1, u64::MAX).unwrap_err(), Error::Input);
        assert_eq!(page(&db, &id(0), u64::MAX, 0).unwrap_err(), Error::Input);
        assert_eq!(window(&db, &id(0), 1, u64::MAX, 0), Err(Error::Input));
        assert_eq!(window(&db, &id(0), u64::MAX, 3, 0), Err(Error::Input));
    }
}
