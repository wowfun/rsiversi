//! Explicit offline operations retain the namespace and exclusive writer lease.

use super::{
    Connection, OpenFlags, Path, Result, Serialize, SqliteStore, StoreError, TransactionBehavior,
    filesystem, fs, io_error, reference_index, session_log, sql_error, validate_database,
    validate_schema_shape,
};

/// Physical database size before and after an explicit exclusive compact.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CompactReceipt {
    /// Original database file size, excluding WAL.
    pub before_bytes: u64,
    /// Final checkpointed database file size.
    pub after_bytes: u64,
}

pub(super) fn require_settled(connection: &Connection) -> Result<()> {
    let pending = connection
        .query_row(
            concat!(
                "SELECT EXISTS(SELECT 1 FROM store_records INDEXED BY pending_records WHERE ", pending_record!(),
                " AND record_key > 'po:' AND record_key < 'po;')
                 OR EXISTS(SELECT 1 FROM store_records INDEXED BY pending_records WHERE ", pending_record!(),
                " AND record_key > 'cd:' AND record_key < 'cd;')
                 OR EXISTS(SELECT 1 FROM store_records WHERE record_key >= 'fr:' AND record_key < 'fr;')",
            ),
            [],
            |row| row.get::<_, bool>(0),
        )
        .map_err(sql_error)?;
    if pending {
        return Err(StoreError::Unsupported(
            "finish pending retirements before offline maintenance".into(),
        ));
    }
    Ok(())
}

fn writable(offline: &mut filesystem::OfflineStore) -> Result<Connection> {
    if offline.writer_lock.is_none() {
        offline.writer_lock = Some(filesystem::acquire_writer_lock(&offline.root)?);
    }
    require_settled(&offline.connection)?;
    validate_database(&offline.root, &offline.connection)?;
    let connection = Connection::open_with_flags(
        offline.root.join("sessions.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(sql_error)?;
    filesystem::configure_writer(&connection)?;
    Ok(connection)
}

impl SqliteStore {
    /// Rebuilds derived reference coverage from valid canonical history offline.
    pub fn rebuild_reference_index(root: impl AsRef<Path>) -> Result<u64> {
        let Some(mut offline) = filesystem::open_offline_catalog(root.as_ref())? else {
            return Ok(0);
        };
        let mut connection = writable(&mut offline)?;
        rsi_counters::observe!(Locking);
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let count = reference_index::rebuild(&offline.root, &transaction)?;
        transaction.commit().map_err(sql_error)?;
        connection
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .map_err(sql_error)?;
        Ok(count)
    }

    /// Compacts an existing Store under its exclusive offline writer lease.
    pub fn compact(root: impl AsRef<Path>) -> Result<CompactReceipt> {
        let Some(mut offline) = filesystem::open_offline_catalog(root.as_ref())? else {
            return Ok(CompactReceipt {
                before_bytes: 0,
                after_bytes: 0,
            });
        };
        if offline.writer_lock.is_none() {
            offline.writer_lock = Some(filesystem::acquire_writer_lock(&offline.root)?);
        }
        require_settled(&offline.connection)?;
        session_log::reconcile_staged_log_intents(&offline.root, &offline.connection)?;
        let mut connection = writable(&mut offline)?;
        let path = offline.root.join("sessions.sqlite3");
        let before_bytes = fs::metadata(&path).map_err(io_error)?.len();
        session_log::seal_all_open_tails(&mut connection, &offline.root)?;
        connection
            .execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE)")
            .map_err(sql_error)?;
        validate_schema_shape(&connection)?;
        validate_database(&offline.root, &connection)?;
        let after_bytes = fs::metadata(path).map_err(io_error)?.len();
        Ok(CompactReceipt {
            before_bytes,
            after_bytes,
        })
    }
}
