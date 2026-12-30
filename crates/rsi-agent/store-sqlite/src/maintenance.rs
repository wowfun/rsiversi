//! Bounded explicit retirement transactions. Live-owner policy belongs to Session.

use super::catalog_records::{
    self, AA_PREFIX, AN_PREFIX, CD_END, CD_PREFIX, DH_PREFIX, MAXIMUM_PURGE_RECORD_PAYLOAD_BYTES,
    MAXIMUM_RECORD_PAYLOAD_BYTES, OT_PREFIX, PM_PREFIX, PO_END, PO_PREFIX, PurgeOperationRecord,
    ReferenceSource, SessionTombstoneRecord, fr_key, parse_ref_source_session, pending_ids, po_key,
    ref_source_session_bounds, ref_target_session, st_key,
};
use super::session_index_pages::visit_fact_positions_forward;
use super::session_log;
use super::{
    BTreeSet, Connection, Digest, MAXIMUM_STORE_CONTROL_PAGE_BYTES, OptionalExtension, Path,
    Result, SessionId, Sha256, SqliteStore, StoreError, Transaction, async_trait, bounded_text,
    decode_u64, filesystem, params, read_session_header_row, reference_index, sql_error,
};
use rsi_agent_session_protocol::ExecutionLocation;
use rsi_agent_store_protocol::{
    MaintenanceOperationId, PurgeBlocker, PurgePreview, PurgeReceipt, PurgeRequest,
    StoreMaintenance,
};
use std::ops::ControlFlow;
use std::sync::Arc;

impl SqliteStore {
    async fn pending_operations(
        &self,
        after: Option<&str>,
        limit: usize,
        prefix: &'static str,
        end: &'static str,
    ) -> Result<Vec<String>> {
        if !(1..=256).contains(&limit) {
            return Err(StoreError::Invalid(
                "pending operation limit must be 1..=256".into(),
            ));
        }
        let after = after.map(MaintenanceOperationId::new).transpose()?;
        if self.inner.connections.get().is_none() {
            return Ok(Vec::new());
        }
        self.with_reader(move |connection| {
            pending_ids(
                connection,
                prefix,
                end,
                after.as_ref().map_or("", MaintenanceOperationId::as_str),
                i64::try_from(limit).expect("bounded pending operation page"),
                |id| {
                    MaintenanceOperationId::validate_str(id)
                        .map_err(|e| StoreError::Corrupt(e.to_string()))?;
                    Ok(id.to_owned())
                },
            )
        })
        .await
    }

    pub(super) async fn ensure_not_retired(&self, id: &SessionId) -> Result<()> {
        if self
            .inner
            .retirement_started
            .load(std::sync::atomic::Ordering::Acquire)
        {
            let id = id.clone();
            self.with_reader(move |connection| reference_index::available(connection, &id))
                .await?;
        }
        Ok(())
    }
}

fn preview(
    connection: &Connection,
    blanks: Option<&super::blanks::BlankStore>,
    request: &PurgeRequest,
) -> Result<(PurgePreview, Vec<ExecutionLocation>)> {
    let selected: BTreeSet<_> = request.targets.iter().map(|t| &t.session_id).collect();
    let mut blockers = Vec::new();
    let mut locations = Vec::with_capacity(request.targets.len());
    for target in &request.targets {
        let id = &target.session_id;
        let found = match read_session_header_row(connection, id) {
            Ok(value) => Some((value.0, value.1, false)),
            Err(StoreError::NotFound(_)) => blanks
                .and_then(|store| store.get(id))
                .map(|header| (header, 0_u64, true)),
            Err(error) => return Err(error),
        };
        let Some((header, fact_seq, from_blank)) = found else {
            blockers.push(PurgeBlocker::Changed {
                session_id: id.clone(),
            });
            continue;
        };
        locations.push(header.coordinates().location().clone());
        let (control, retired) = if from_blank {
            let retired: bool = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM store_records WHERE record_key=?1)",
                    [st_key(id.as_str())],
                    |row| row.get(0),
                )
                .map_err(sql_error)?;
            (0_u64, retired)
        } else {
            let meta = catalog_records::read_session_meta(connection, id.as_str())?
                .ok_or_else(|| StoreError::NotFound(id.to_string()))?;
            let retired: bool = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM store_records WHERE record_key=?1)",
                    [st_key(id.as_str())],
                    |row| row.get(0),
                )
                .map_err(sql_error)?;
            (meta.cs, retired)
        };
        if fact_seq != target.fact_seq
            || control != target.control_seq
            || header.fingerprint() != target.header_sha256
            || retired
        {
            blockers.push(PurgeBlocker::Changed {
                session_id: id.clone(),
            });
            continue;
        }
        if header.protection().is_some() {
            blockers.push(PurgeBlocker::ProductOwned {
                session_id: id.clone(),
            });
            continue;
        }
        if !from_blank {
            let busy = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM store_records WHERE record_key = 'aa:' || ?1)
                         OR EXISTS(SELECT 1 FROM store_records WHERE record_key >= 'ot:' || ?1 || char(1) AND record_key < 'ot:' || ?1 || char(2))
                         OR EXISTS(SELECT 1 FROM store_records WHERE record_key >= 'pm:' || ?1 || char(1) AND record_key < 'pm:' || ?1 || char(2))",
                    [id.as_str()],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(sql_error)?;
            if busy {
                blockers.push(PurgeBlocker::Busy {
                    session_id: id.clone(),
                });
                continue;
            }
        }
        let target_key = ref_target_session(id.as_str());
        let mut statement = connection
            .prepare(
                "SELECT source_key FROM reference_edges
                 WHERE target_key=?1 ORDER BY source_key",
            )
            .map_err(sql_error)?;
        let mut rows = statement.query([&target_key]).map_err(sql_error)?;
        while let Some(row) = rows.next().map_err(sql_error)? {
            let raw_source = bounded_text(row, 0, 280).map_err(sql_error)?;
            let source_str = parse_ref_source_session(&raw_source)?;
            let source = SessionId::new(source_str.to_owned())
                .map_err(|e| StoreError::Corrupt(e.to_string()))?;
            if !selected.contains(&source) {
                blockers.push(PurgeBlocker::Referenced {
                    source: Some(source),
                    target: id.clone(),
                });
                break;
            }
        }
    }
    Ok((PurgePreview { blockers }, locations))
}

fn location_digest(request: &str, locations: &str) -> String {
    rsi_counters::observe!(Fingerprinting);
    rsi_counters::observe!(Hashing);
    let mut digest = Sha256::new();
    digest.update(request.as_bytes());
    digest.update(locations.as_bytes());
    format!("{:x}", digest.finalize())
}

fn read_purge_operation(
    connection: &Connection,
    operation: &str,
) -> Result<Option<PurgeOperationRecord>> {
    let key = po_key(operation);
    connection
        .query_row(
            "SELECT CASE WHEN octet_length(payload) <= ?2 THEN payload END
             FROM store_records WHERE record_key=?1",
            params![
                &key,
                i64::try_from(MAXIMUM_PURGE_RECORD_PAYLOAD_BYTES).expect("bounded purge op")
            ],
            |row| {
                Ok(PurgeOperationRecord::decode(
                    super::text::optional_borrowed_text(
                        row,
                        0,
                        MAXIMUM_PURGE_RECORD_PAYLOAD_BYTES,
                    )?,
                ))
            },
        )
        .optional()
        .map_err(sql_error)?
        .transpose()
}

impl PurgeOperationRecord {
    fn admitted(request: &PurgeRequest, locations: &[ExecutionLocation]) -> Result<Self> {
        let req = rsi_counters::observe!(Serialization, serde_json::to_string(request))
            .map_err(|e| StoreError::Invalid(e.to_string()))?;
        let loc = rsi_counters::observe!(Serialization, serde_json::to_string(locations))
            .map_err(|e| StoreError::Invalid(e.to_string()))?;
        let sha = location_digest(&req, &loc);
        Ok(Self {
            req,
            loc,
            sha,
            c: 0,
            dr: 0,
            db: 0,
        })
    }
    fn request(&self, operation: &str) -> Result<PurgeRequest> {
        rsi_counters::observe!(Serialization);
        let request: PurgeRequest =
            serde_json::from_str(&self.req).map_err(|e| StoreError::Corrupt(e.to_string()))?;
        request
            .validate()
            .map_err(|e| StoreError::Corrupt(e.to_string()))?;
        if request.operation_id.as_str() != operation {
            return Err(StoreError::Corrupt("purge request identity differs".into()));
        }
        Ok(request)
    }

    pub(super) fn binding(
        &self,
        operation: &str,
    ) -> Result<(PurgeRequest, Vec<ExecutionLocation>)> {
        if location_digest(&self.req, &self.loc) != self.sha {
            return Err(StoreError::Corrupt(
                "purge location binding digest differs".into(),
            ));
        }
        let request = self.request(operation)?;
        rsi_counters::observe!(Serialization);
        let locations: Vec<ExecutionLocation> = serde_json::from_str(&self.loc)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        if locations.len() != request.targets.len() {
            return Err(StoreError::Corrupt(
                "purge location binding count differs".into(),
            ));
        }
        Ok((request, locations))
    }

    fn receipt(&self, connection: &Connection, operation: &str) -> Result<PurgeReceipt> {
        Ok(PurgeReceipt {
            operation_id: MaintenanceOperationId::new(operation)
                .map_err(|error| StoreError::Corrupt(error.to_string()))?,
            complete: self.c != 0,
            deleted_records: self.dr,
            deleted_payload_bytes: self.db,
            free_pages: decode_u64(
                "SQLite free pages",
                connection
                    .query_row("PRAGMA freelist_count", [], |row| row.get(0))
                    .map_err(sql_error)?,
            )?,
            retained_cas_objects: decode_u64(
                "CAS object count",
                connection
                    .query_row("SELECT COUNT(*) FROM cas_objects", [], |row| row.get(0))
                    .map_err(sql_error)?,
            )?,
        })
    }

    fn update(&self, tx: &Transaction<'_>, operation: &str) -> Result<()> {
        tx.execute(
            "UPDATE store_records SET payload=?2 WHERE record_key=?1",
            params![po_key(operation), self.encode()?],
        )
        .map_err(sql_error)?;
        if self.c != 0 {
            mark_operation_tombstones_purged(tx, operation)?;
        }
        Ok(())
    }
}

#[async_trait]
impl StoreMaintenance for SqliteStore {
    async fn pending_purges(&self, after: Option<&str>, limit: usize) -> Result<Vec<String>> {
        self.pending_operations(after, limit, PO_PREFIX, PO_END)
            .await
    }
    async fn pending_cas_collections(
        &self,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        self.pending_operations(after, limit, CD_PREFIX, CD_END)
            .await
    }
    async fn preview_cas_gc(
        &self,
        limit: usize,
    ) -> Result<Vec<rsi_agent_store_protocol::CasGcTarget>> {
        self.gc_preview(limit).await
    }
    async fn collect_cas(
        &self,
        operation_id: &str,
        target: rsi_agent_store_protocol::CasGcTarget,
    ) -> Result<rsi_agent_store_protocol::CasGcReceipt> {
        self.gc_collect(operation_id, target).await
    }
    async fn cas_gc_status(
        &self,
        operation_id: &str,
    ) -> Result<Option<rsi_agent_store_protocol::CasGcReceipt>> {
        self.gc_status(operation_id).await
    }

    async fn preview_purge(&self, request: &PurgeRequest) -> Result<PurgePreview> {
        request.validate()?;
        if self.inner.connections.get().is_none() {
            let mut blockers = Vec::new();
            for target in &request.targets {
                let Some(header) = self.inner.blanks.get(&target.session_id) else {
                    blockers.push(PurgeBlocker::Changed {
                        session_id: target.session_id.clone(),
                    });
                    continue;
                };
                if target.fact_seq != 0
                    || target.control_seq != 0
                    || header.fingerprint() != target.header_sha256
                {
                    blockers.push(PurgeBlocker::Changed {
                        session_id: target.session_id.clone(),
                    });
                } else if header.protection().is_some() {
                    blockers.push(PurgeBlocker::ProductOwned {
                        session_id: target.session_id.clone(),
                    });
                }
            }
            return Ok(PurgePreview { blockers });
        }
        self.validate_references().await?;
        let request = request.clone();
        let owner = Arc::clone(&self.inner);
        self.with_reader(move |connection| {
            let transaction = crate::read_snapshot(connection)?;
            preview(&transaction, Some(&owner.blanks), &request).map(|(preview, _)| preview)
        })
        .await
    }

    async fn begin_purge(
        &self,
        request: PurgeRequest,
    ) -> Result<std::result::Result<PurgeReceipt, PurgePreview>> {
        request.validate()?;
        let owner = self.inner.clone();
        let (outcome, promoted_any) = self
            .with_writer(move |connection| {
                let audit = owner.track_references(connection)?;
                let mut journal = session_log::LogRollbackJournal::default();
                let transaction = crate::begin_write(connection)?;
                let id = request.operation_id.as_str();
                if let Some(existing) = read_purge_operation(&transaction, id)? {
                    if existing.request(id)? != request {
                        return Err(StoreError::Invalid(
                            "purge operation identity reused with different selection".into(),
                        ));
                    }
                    return Ok((Ok(existing.receipt(&transaction, id)?), false));
                }
                audit.ensure(&owner, &transaction)?;
                let promoted = owner.blanks.promote(
                    &transaction,
                    request.targets.iter().map(|target| &target.session_id),
                )?;
                let (admission, locations) = preview(&transaction, None, &request)?;
                if !admission.blockers.is_empty() {
                    return Ok((Err(admission), false));
                }
                #[cfg(feature = "test-support")]
                if let Some((started, wait)) = owner.purge_admission_pause.lock().unwrap().take() {
                    let _ = started.send(());
                    let _ = wait.recv();
                }
                #[cfg(feature = "test-support")]
                let fault = owner.purge_admission_fault.lock().unwrap().take();
                #[cfg(feature = "test-support")]
                if fault == Some(false) {
                    owner
                        .purge_binding_fault
                        .store(true, std::sync::atomic::Ordering::Release);
                    return Err(StoreError::Io(
                        "injected pre-commit admission failure".into(),
                    ));
                }
                let purge_record = PurgeOperationRecord::admitted(&request, &locations)?;
                let tombstone = tombstone_payload(id, "retiring")?;
                {
                    let mut insert = transaction
                        .prepare_cached(
                            "INSERT INTO store_records(record_key, payload) VALUES(?1, ?2)",
                        )
                        .map_err(sql_error)?;
                    insert
                        .execute(params![po_key(id), purge_record.encode()?])
                        .map_err(sql_error)?;
                    for target in &request.targets {
                        session_log::seal_open_tail_in_tx(
                            &transaction,
                            &owner.root,
                            &target.session_id,
                            &mut journal,
                        )?;
                        insert
                            .execute(params![st_key(target.session_id.as_str()), &tombstone])
                            .map_err(sql_error)?;
                    }
                }
                let result = purge_record.receipt(&transaction, id)?;
                owner
                    .retirement_started
                    .store(true, std::sync::atomic::Ordering::Release);
                let promoted_any =
                    journal.commit(|| owner.blanks.commit(transaction, &promoted))?;
                #[cfg(feature = "test-support")]
                if fault == Some(true) {
                    owner
                        .purge_binding_fault
                        .store(true, std::sync::atomic::Ordering::Release);
                    return Err(StoreError::Io(
                        "injected post-commit acknowledgement failure".into(),
                    ));
                }
                Ok((Ok(result), promoted_any))
            })
            .await?;
        if promoted_any {
            self.inner.blanks.flush_prunes().await;
        }
        Ok(outcome)
    }

    async fn purge_binding(
        &self,
        operation_id: &str,
    ) -> Result<Option<(PurgeRequest, Vec<ExecutionLocation>)>> {
        #[cfg(feature = "test-support")]
        if self
            .inner
            .purge_binding_fault
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            return Err(StoreError::Io(
                "injected unavailable admission status".into(),
            ));
        }
        MaintenanceOperationId::validate_str(operation_id)?;
        if self.inner.connections.get().is_none() {
            return Ok(None);
        }
        let operation = operation_id.to_owned();
        self.with_reader(move |connection| {
            read_purge_operation(connection, &operation)?
                .map(|record| record.binding(&operation))
                .transpose()
        })
        .await
    }

    async fn purge_status(&self, operation_id: &str) -> Result<Option<PurgeReceipt>> {
        MaintenanceOperationId::validate_str(operation_id)?;
        if self.inner.connections.get().is_none() {
            return Ok(None);
        }
        let operation = operation_id.to_owned();
        self.with_reader(move |connection| {
            read_purge_operation(connection, &operation)?
                .map(|record| record.receipt(connection, &operation))
                .transpose()
        })
        .await
    }

    async fn purge_batch(&self, operation_id: &str) -> Result<PurgeReceipt> {
        MaintenanceOperationId::validate_str(operation_id)?;
        let operation = operation_id.to_owned();
        let owner = Arc::clone(&self.inner);
        let progress = self
            .with_writer(move |connection| {
                let mut sync = filesystem::SynchronousFullGuard::enter(connection)?;
                let transaction = crate::begin_write(&mut sync)?;
                let mut record = read_purge_operation(&transaction, &operation)?
                    .ok_or_else(|| StoreError::NotFound(operation.clone()))?;
                let has_sessions = reference_index::validate_retirement_binding(
                    &transaction,
                    &operation,
                    &record,
                )?;
                if record.c != 0 {
                    return Ok(ControlFlow::Break(
                        record.receipt(&transaction, &operation)?,
                    ));
                }
                if has_sessions {
                    let (records, bytes) = delete_batch(&owner.root, &transaction, &operation)?;
                    record.dr = record.dr.checked_add(u64::from(records)).ok_or_else(|| {
                        StoreError::Corrupt("purge deleted_records overflow".into())
                    })?;
                    record.db = record
                        .db
                        .checked_add(decode_u64("deleted payload bytes", bytes)?)
                        .ok_or_else(|| {
                            StoreError::Corrupt("purge deleted_payload_bytes overflow".into())
                        })?;
                }
                let files = session_log::pending_reclamations(&transaction, Some(&operation))?;
                record.c = u8::from(
                    files.is_empty()
                        && (!has_sessions || !retiring_sessions_remain(&transaction, &operation)?),
                );
                record.update(&transaction, &operation)?;
                if files.is_empty() {
                    let receipt = record.receipt(&transaction, &operation)?;
                    transaction.commit().map_err(sql_error)?;
                    return Ok(ControlFlow::Break(receipt));
                }
                transaction.commit().map_err(sql_error)?;
                Ok(ControlFlow::Continue((
                    operation,
                    files,
                    owner.advance_catalog_epoch(),
                )))
            })
            .await?;

        let (operation, files, epoch) = match progress {
            ControlFlow::Break(receipt) => return Ok(receipt),
            ControlFlow::Continue(next) => next,
        };
        let owner = Arc::clone(&self.inner);
        let files = tokio::task::spawn_blocking(move || -> Result<_> {
            owner.wait_for_readers_past(epoch);
            for (session_id, generation) in &files {
                session_log::reclaim_session_file(&owner.root, session_id, *generation)?;
            }
            Ok(files)
        })
        .await
        .map_err(|error| {
            StoreError::Io(format!("purge file reclamation worker failed: {error}"))
        })??;

        self.with_writer(move |connection| acknowledge_reclamations(connection, &operation, &files))
            .await
    }
}

fn retiring_sessions_remain(connection: &Connection, operation: &str) -> Result<bool> {
    connection
        .query_row(
            "SELECT EXISTS(
            SELECT 1 FROM store_records t
            JOIN sessions s ON s.session_id = substr(t.record_key, 4)
            WHERE substr(t.record_key, 1, 3) = 'st:'
              AND json_extract(t.payload, '$.op') = ?1
        )",
            [operation],
            |row| row.get(0),
        )
        .map_err(sql_error)
}

pub(super) fn has_pending_files(connection: &Connection, operation: &str) -> Result<bool> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM store_records
             WHERE record_key >= 'fr:' AND record_key < 'fr;' AND payload = ?1)",
            [operation],
            |row| row.get(0),
        )
        .map_err(sql_error)
}

fn acknowledge_reclamations(
    connection: &mut Connection,
    operation: &str,
    files: &[(SessionId, u64)],
) -> Result<PurgeReceipt> {
    let transaction = crate::begin_write(connection)?;
    {
        let mut acknowledge = transaction
            .prepare_cached("DELETE FROM store_records WHERE record_key=?1 AND payload=?2")
            .map_err(sql_error)?;
        for (session_id, generation) in files {
            acknowledge
                .execute(params![fr_key(session_id.as_str(), *generation), operation])
                .map_err(sql_error)?;
        }
    }
    let mut record = read_purge_operation(&transaction, operation)?
        .ok_or_else(|| StoreError::Corrupt("missing purge operation".into()))?;
    if record.c == 0
        && !retiring_sessions_remain(&transaction, operation)?
        && !has_pending_files(&transaction, operation)?
    {
        record.c = 1;
        record.update(&transaction, operation)?;
    }
    let receipt = record.receipt(&transaction, operation)?;
    transaction.commit().map_err(sql_error)?;
    Ok(receipt)
}

fn tombstone_payload(operation: &str, status: &str) -> Result<String> {
    SessionTombstoneRecord {
        op: operation.to_owned(),
        st: status.to_owned(),
        pf: 0,
        pc: 0,
    }
    .encode()
}

fn mark_operation_tombstones_purged(transaction: &Transaction<'_>, operation: &str) -> Result<()> {
    // Reclamation may have released the writer. Check the current durable records
    // before replacing their spent cursors with a single completion payload.
    {
        let mut stmt = transaction
            .prepare_cached(
                "SELECT record_key, CASE WHEN octet_length(payload) <= ?2 THEN payload END
                 FROM store_records
                 WHERE substr(record_key, 1, 3) = 'st:' AND json_extract(payload, '$.op') = ?1",
            )
            .map_err(sql_error)?;
        let mut rows = stmt
            .query(params![
                operation,
                i64::try_from(MAXIMUM_RECORD_PAYLOAD_BYTES).expect("bounded tombstone")
            ])
            .map_err(sql_error)?;
        while let Some(row) = rows.next().map_err(sql_error)? {
            super::text::borrowed_text(row, 0, 260).map_err(sql_error)?;
            SessionTombstoneRecord::decode(
                super::text::optional_borrowed_text(row, 1, MAXIMUM_RECORD_PAYLOAD_BYTES)
                    .map_err(sql_error)?,
            )?;
        }
    }
    transaction
        .execute(
            "UPDATE store_records SET payload=?2
         WHERE substr(record_key, 1, 3) = 'st:' AND json_extract(payload, '$.op') = ?1",
            params![operation, tombstone_payload(operation, "purged")?],
        )
        .map_err(sql_error)?;
    Ok(())
}

const MAXIMUM_BATCH_RECORDS: u32 = 512;
const MAXIMUM_BATCH_PAYLOAD: i64 = 64 * 1024 * 1024 + 256 + 2 * 64;

const ACTIVE_SECONDARY_PREFIXES: &[(&str, bool)] = &[
    (DH_PREFIX, true),
    (PM_PREFIX, true),
    (AA_PREFIX, false),
    (OT_PREFIX, true),
    (AN_PREFIX, false),
];

// Source keys sort in stream order. Only read ahead to the next nonempty
// source, even when a byte limit stops the batch before its record limit.
const EDGE_CHARGES: &str =
    "SELECT substr(source_key, -16), SUM(octet_length(source_key)+octet_length(target_key))
     FROM reference_edges WHERE source_key BETWEEN ?1 AND ?2
     GROUP BY source_key ORDER BY source_key";

fn edge_charges<'a>(
    statement: &'a mut rusqlite::Statement<'_>,
    first: &str,
    last: &str,
) -> Result<impl FnMut(u64) -> Result<i64> + 'a> {
    let mut rows = statement.query([first, last]).map_err(sql_error)?;
    let mut next = None;
    Ok(move |seq| {
        if next.is_none()
            && let Some(row) = rows.next().map_err(sql_error)?
        {
            let suffix = super::text::borrowed_text(row, 0, 16).map_err(sql_error)?;
            let at = u64::from_str_radix(suffix, 16)
                .map_err(|_| StoreError::Corrupt("invalid reference position".into()))?;
            next = Some((at, row.get(1).map_err(sql_error)?));
        }
        Ok(next
            .take_if(|(at, _)| *at == seq)
            .map_or(0, |(_, bytes)| bytes))
    })
}

fn delete_edges(
    transaction: &Transaction<'_>,
    first: &str,
    last: &str,
    expected: u64,
) -> Result<()> {
    // Each expected edge already matched at its own source. Any surplus
    // in this snapshot is therefore an extra edge, including at empty sources.
    let deleted = transaction
        .prepare_cached("DELETE FROM reference_edges WHERE source_key BETWEEN ?1 AND ?2")
        .and_then(|mut statement| statement.execute([first, last]))
        .map_err(sql_error)?;
    if deleted as u64 != expected {
        return Err(StoreError::Corrupt(
            "extra reference edges on the selected records".into(),
        ));
    }
    Ok(())
}

/// Authoritative secondary-table selection query shared between `delete_batch` and query-plan tests.
pub(super) fn secondary_deletion_sql(kind: &str, multi: bool) -> String {
    if kind == "session_index_pages" {
        "SELECT p.session_id, p.page_seq, octet_length(p.page_blob)
         FROM store_records t
         JOIN sessions s ON s.session_id = substr(t.record_key, 4)
         JOIN session_index_pages p ON p.session_id = s.session_id
         WHERE substr(t.record_key, 1, 3) = 'st:'
           AND json_extract(t.payload, '$.op') = ?1
           AND json_extract(t.payload, '$.st') = 'retiring'
           AND COALESCE(json_extract(t.payload, '$.pf'), 0) = COALESCE(json_extract(s.meta_json, '$.fs'), 0)
           AND COALESCE(json_extract(t.payload, '$.pc'), 0) = COALESCE(json_extract(s.meta_json, '$.cs'), 0)
         LIMIT ?2"
            .into()
    } else if multi {
        format!(
            "SELECT r.record_key, '', octet_length(r.record_key) + octet_length(r.payload)
             FROM store_records t
             JOIN store_records r
               ON r.record_key >= '{kind}' || substr(t.record_key, 4) || char(1)
              AND r.record_key < '{kind}' || substr(t.record_key, 4) || char(2)
             WHERE substr(t.record_key, 1, 3) = 'st:'
               AND json_extract(t.payload, '$.op') = ?1
               AND json_extract(t.payload, '$.st') = 'retiring'
             LIMIT ?2"
        )
    } else {
        format!(
            "SELECT r.record_key, '', octet_length(r.record_key) + octet_length(r.payload)
             FROM store_records t
             JOIN store_records r ON r.record_key = '{kind}' || substr(t.record_key, 4)
             WHERE substr(t.record_key, 1, 3) = 'st:'
               AND json_extract(t.payload, '$.op') = ?1
               AND json_extract(t.payload, '$.st') = 'retiring'
             LIMIT ?2"
        )
    }
}

fn drain_secondary_records(
    transaction: &Transaction<'_>,
    operation: &str,
    prefix: &str,
    multi: bool,
    removed: &mut u32,
    bytes: &mut i64,
) -> Result<bool> {
    if *removed >= MAXIMUM_BATCH_RECORDS {
        return Ok(true);
    }
    let select_sql = secondary_deletion_sql(prefix, multi);
    let mut stmt = transaction.prepare(&select_sql).map_err(sql_error)?;
    let mut rows = stmt
        .query(params![operation, MAXIMUM_BATCH_RECORDS - *removed])
        .map_err(sql_error)?;
    let mut keys = Vec::new();
    let mut full = false;
    while let Some(row) = rows.next().map_err(sql_error)? {
        let row_len = row.get::<_, i64>(2).map_err(sql_error)?;
        if !(0..=MAXIMUM_BATCH_PAYLOAD).contains(&row_len) {
            return Err(StoreError::Corrupt(
                "purge record exceeds stored payload bound".into(),
            ));
        }
        if *bytes + row_len > MAXIMUM_BATCH_PAYLOAD {
            full = true;
            break;
        }
        keys.push(bounded_text(row, 0, 520).map_err(sql_error)?);
        *bytes += row_len;
        *removed += 1;
    }
    drop(rows);
    drop(stmt);
    if !keys.is_empty() {
        let mut del = transaction
            .prepare_cached("DELETE FROM store_records WHERE record_key=?1")
            .map_err(sql_error)?;
        for key in keys {
            del.execute([key]).map_err(sql_error)?;
        }
    }
    Ok(full || *removed == MAXIMUM_BATCH_RECORDS)
}

fn drain_index_pages(
    transaction: &Transaction<'_>,
    operation: &str,
    removed: &mut u32,
    bytes: &mut i64,
) -> Result<bool> {
    if *removed >= MAXIMUM_BATCH_RECORDS {
        return Ok(true);
    }
    let select_sql = secondary_deletion_sql("session_index_pages", true);
    let mut stmt = transaction.prepare(&select_sql).map_err(sql_error)?;
    let mut rows = stmt
        .query(params![operation, MAXIMUM_BATCH_RECORDS - *removed])
        .map_err(sql_error)?;
    let mut keys = Vec::new();
    let mut full = false;
    while let Some(row) = rows.next().map_err(sql_error)? {
        let row_len = row.get::<_, i64>(2).map_err(sql_error)?;
        if !(0..=MAXIMUM_BATCH_PAYLOAD).contains(&row_len) {
            return Err(StoreError::Corrupt(
                "purge record exceeds stored payload bound".into(),
            ));
        }
        if *bytes + row_len > MAXIMUM_BATCH_PAYLOAD {
            full = true;
            break;
        }
        let sid = bounded_text(row, 0, 256).map_err(sql_error)?;
        let pseq: i64 = row.get(1).map_err(sql_error)?;
        let _ = decode_u64("page_seq", pseq)?;
        keys.push((sid, pseq));
        *bytes += row_len;
        *removed += 1;
    }
    drop(rows);
    drop(stmt);
    if !keys.is_empty() {
        let mut del = transaction
            .prepare_cached("DELETE FROM session_index_pages WHERE session_id=?1 AND page_seq=?2")
            .map_err(sql_error)?;
        for (sid, pseq) in keys {
            del.execute(params![sid, pseq]).map_err(sql_error)?;
        }
    }
    Ok(full || *removed == MAXIMUM_BATCH_RECORDS)
}

#[allow(clippy::too_many_lines)]
fn delete_batch(root: &Path, transaction: &Transaction<'_>, operation: &str) -> Result<(u32, i64)> {
    let mut removed = 0_u32;
    let mut bytes = 0_i64;

    for &(prefix, multi) in ACTIVE_SECONDARY_PREFIXES {
        if drain_secondary_records(
            transaction,
            operation,
            prefix,
            multi,
            &mut removed,
            &mut bytes,
        )? {
            return Ok((removed, bytes));
        }
    }
    if drain_index_pages(transaction, operation, &mut removed, &mut bytes)? {
        return Ok((removed, bytes));
    }

    let targets = {
        let mut stmt = transaction
            .prepare_cached(
                "SELECT s.session_id,
                        CASE WHEN octet_length(t.payload) <= ?2 THEN t.payload END
                 FROM store_records t
                 JOIN sessions s ON s.session_id = substr(t.record_key, 4)
                 WHERE substr(t.record_key, 1, 3) = 'st:'
                   AND json_extract(t.payload, '$.op') = ?1
                   AND json_extract(t.payload, '$.st') = 'retiring'
                 ORDER BY t.record_key",
            )
            .map_err(sql_error)?;
        let mut rows = stmt
            .query(params![
                operation,
                i64::try_from(MAXIMUM_RECORD_PAYLOAD_BYTES).expect("bounded tombstone")
            ])
            .map_err(sql_error)?;
        let mut list = Vec::new();
        while let Some(row) = rows.next().map_err(sql_error)? {
            let id = SessionId::new(bounded_text(row, 0, 256).map_err(sql_error)?)
                .map_err(|e| StoreError::Corrupt(e.to_string()))?;
            let raw = super::text::optional_borrowed_text(row, 1, MAXIMUM_RECORD_PAYLOAD_BYTES)
                .map_err(sql_error)?;
            list.push((id, SessionTombstoneRecord::decode(raw)?));
        }
        list
    };

    let mut full = false;
    let mut charges = transaction
        .prepare_cached(EDGE_CHARGES)
        .map_err(sql_error)?;
    for (id, mut tombstone) in targets {
        let id_str = id.as_str();
        let mut state = session_log::load_any_session_log_state(transaction, &id)?;
        let mut purged_fact = tombstone.pf;
        let mut purged_control = tombstone.pc;
        if let Some(ck) = state.meta.ck.take() {
            let ckpt_bytes = i64::from(ck.enc)
                + i64::try_from(id_str.len()).expect("bounded Session ID")
                + 2 * 64;
            if bytes + ckpt_bytes > MAXIMUM_BATCH_PAYLOAD {
                break;
            }
            catalog_records::write_session_meta(transaction, id_str, &state.meta)?;
            transaction
                .execute(
                    "INSERT OR IGNORE INTO store_records (record_key, payload)
                         VALUES (?1, ?2)",
                    params![fr_key(id_str, ck.generation), operation],
                )
                .map_err(sql_error)?;
            bytes += ckpt_bytes;
            removed += 1;
        }

        let mut reader = session_log::ControlReader::new(root, transaction, &id);

        if purged_fact < state.durable_seq && removed < MAXIMUM_BATCH_RECORDS {
            let end = state
                .durable_seq
                .min(purged_fact.saturating_add(u64::from(MAXIMUM_BATCH_RECORDS - removed)));
            let first = ReferenceSource::Fact(purged_fact + 1).key(id_str);
            let last = ReferenceSource::Fact(end).key(id_str);
            let mut charge = edge_charges(&mut charges, &first, &last)?;
            let mut admitted_facts = Vec::new();
            visit_fact_positions_forward(
                transaction,
                &id,
                &state.index,
                &mut reader.pages,
                purged_fact + 1,
                end,
                |position| {
                    let item_bytes = i64::try_from(position.meta.logical_bytes())
                        .unwrap_or(MAXIMUM_BATCH_PAYLOAD + 1)
                        .saturating_add(charge(position.seq)?);
                    if !(0..=MAXIMUM_BATCH_PAYLOAD).contains(&item_bytes) {
                        return Err(StoreError::Corrupt(
                            "purge Fact exceeds stored payload bound".into(),
                        ));
                    }
                    if bytes + item_bytes > MAXIMUM_BATCH_PAYLOAD {
                        full = true;
                        return Ok(ControlFlow::Break(()));
                    }
                    admitted_facts.push(position);
                    bytes += item_bytes;
                    removed += 1;
                    Ok(ControlFlow::Continue(()))
                },
            )?;
            drop(charge);
            if !admitted_facts.is_empty() {
                let facts = session_log::read_fact_positions(
                    &mut session_log::FactReader::new(root, transaction),
                    &id,
                    state.view(),
                    &mut reader.pages,
                    &admitted_facts,
                    session_log::FactReadMode::All,
                )?;
                let mut expected = 0;
                for fact in facts {
                    expected += reference_index::verify_fact(transaction, &id, &fact)?;
                    purged_fact = fact.seq();
                }
                let through = if full {
                    ReferenceSource::Fact(purged_fact).key(id_str)
                } else {
                    last
                };
                delete_edges(transaction, &first, &through, expected)?;
            }
        }

        if purged_control < state.control_seq && removed < MAXIMUM_BATCH_RECORDS && !full {
            let end = state
                .control_seq
                .min(purged_control.saturating_add(u64::from(MAXIMUM_BATCH_RECORDS - removed)));
            let first = ReferenceSource::Control(purged_control + 1).key(id_str);
            let last = ReferenceSource::Control(end).key(id_str);
            let mut charge = edge_charges(&mut charges, &first, &last)?;
            let mut expected = 0;
            for seq in purged_control + 1..=end {
                let position =
                    reader.locate(state.view(), seq, MAXIMUM_STORE_CONTROL_PAGE_BYTES)?;
                let item_bytes = i64::try_from(position.meta.encoded_bytes())
                    .unwrap_or(MAXIMUM_BATCH_PAYLOAD + 1)
                    .saturating_add(charge(seq)?);
                if !(0..=MAXIMUM_BATCH_PAYLOAD).contains(&item_bytes) {
                    return Err(StoreError::Corrupt(
                        "purge control exceeds stored payload bound".into(),
                    ));
                }
                if bytes + item_bytes > MAXIMUM_BATCH_PAYLOAD {
                    full = true;
                    break;
                }
                let control = reader.read_at(state.view(), &position)?;
                expected += reference_index::verify_control(transaction, &id, &control)?;
                purged_control = seq;
                bytes += item_bytes;
                removed += 1;
            }
            drop(charge);
            if purged_control != tombstone.pc {
                let through = if full {
                    ReferenceSource::Control(purged_control).key(id_str)
                } else {
                    last
                };
                delete_edges(transaction, &first, &through, expected)?;
            }
        }

        if (purged_fact, purged_control) != (tombstone.pf, tombstone.pc) {
            tombstone.pf = purged_fact;
            tombstone.pc = purged_control;
            transaction
                .execute(
                    "UPDATE store_records SET payload=?2 WHERE record_key=?1",
                    params![st_key(id_str), tombstone.encode()?],
                )
                .map_err(sql_error)?;
        }

        if purged_fact == state.durable_seq
            && purged_control == state.control_seq
            && removed < MAXIMUM_BATCH_RECORDS
            && !full
            && drain_index_pages(transaction, operation, &mut removed, &mut bytes)?
        {
            full = true;
        }

        if purged_fact == state.durable_seq
            && purged_control == state.control_seq
            && removed < MAXIMUM_BATCH_RECORDS
            && !full
        {
            let pages_left: bool = transaction
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM session_index_pages WHERE session_id=?1)",
                    [id_str],
                    |row| row.get(0),
                )
                .map_err(sql_error)?;
            if !pages_left {
                let header = session_log::read_header_json(transaction, &id)?;
                let header_source = ReferenceSource::Header.key(id_str);
                let header_bytes = i64::try_from(header.len())
                    .unwrap_or(MAXIMUM_BATCH_PAYLOAD)
                    .saturating_add(edge_charges(&mut charges, &header_source, &header_source)?(
                        0,
                    )?);
                if !(0..=MAXIMUM_BATCH_PAYLOAD).contains(&header_bytes) {
                    return Err(StoreError::Corrupt(
                        "purge header exceeds stored payload bound".into(),
                    ));
                }
                if bytes + header_bytes > MAXIMUM_BATCH_PAYLOAD {
                    full = true;
                } else {
                    let expected =
                        reference_index::verify_stored_header(transaction, &id, &header)?;
                    let (src_lower, src_upper) = ref_source_session_bounds(id_str);
                    let extra: bool = transaction
                        .query_row(
                            "SELECT EXISTS(
                                SELECT 1 FROM reference_edges
                                WHERE source_key >= ?1 AND source_key < ?2 AND source_key != ?3
                             )",
                            params![&src_lower, &src_upper, &header_source],
                            |row| row.get(0),
                        )
                        .map_err(sql_error)?;
                    if extra {
                        return Err(StoreError::Corrupt(
                            "extra retiring reference coverage".into(),
                        ));
                    }
                    delete_edges(transaction, &header_source, &header_source, expected)?;
                    transaction
                        .execute("DELETE FROM sessions WHERE session_id=?1", [id_str])
                        .map_err(sql_error)?;
                    transaction
                        .execute(
                            "INSERT OR IGNORE INTO store_records (record_key, payload)
                             VALUES (?1, ?2)",
                            params![fr_key(id_str, 0), operation],
                        )
                        .map_err(sql_error)?;
                    bytes += header_bytes;
                    removed += 1;
                }
            }
        }

        if full || removed == MAXIMUM_BATCH_RECORDS {
            break;
        }
    }

    if removed == 0 {
        return Err(StoreError::Corrupt(
            "unfinished purge made no progress".into(),
        ));
    }
    Ok((removed, bytes))
}

#[test]
fn sparse_edge_charges_include_every_key_byte_and_only_the_admitted_prefix_is_deleted() {
    let mut connection = Connection::open_in_memory().unwrap();
    crate::validation::initialize_or_validate_schema(&mut connection, true).unwrap();
    let tx = connection.transaction().unwrap();
    let key = |seq| ReferenceSource::Control(seq).key("owner");
    for (seq, target) in [(2, "0:one"), (2, "0:two"), (16, "0:three"), (20, "0:later")] {
        tx.execute(
            "INSERT INTO reference_edges VALUES(?1,?2,0)",
            params![key(seq), target],
        )
        .unwrap();
    }
    let first = key(1);
    let last = key(20);
    let mut statement = tx.prepare(EDGE_CHARGES).unwrap();
    let mut charge = edge_charges(&mut statement, &first, &last).unwrap();
    let selected = (1..=18)
        .map(&mut charge)
        .collect::<Result<Vec<_>>>()
        .unwrap();
    let mut expected = [0; 18];
    // Source has five Session bytes, a separator, a stream code and 16 hex digits.
    expected[1] = 2 * (23 + 5);
    expected[15] = 23 + 7;
    assert_eq!(selected, expected);
    drop(charge);
    delete_edges(&tx, &first, &key(18), 3).unwrap();
    assert_eq!(
        tx.query_row("SELECT source_key FROM reference_edges", [], |row| row
            .get::<_, String>(
            0
        ))
        .unwrap(),
        key(20)
    );
}
