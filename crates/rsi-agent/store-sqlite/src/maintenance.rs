//! Bounded explicit retirement transactions. Live-owner policy belongs to Session.

use super::catalog_records::{
    self, AA_PREFIX, AN_PREFIX, CD_END, CD_PREFIX, DH_PREFIX, MAXIMUM_PURGE_RECORD_PAYLOAD_BYTES,
    MAXIMUM_RECORD_PAYLOAD_BYTES, OT_PREFIX, PM_PREFIX, PO_END, PO_PREFIX, PurgeOperationRecord,
    ReferenceSource, SessionTombstoneRecord, fr_key, parse_ref_source_session, pending_ids, po_key,
    ref_source_session_bounds, ref_target_session, st_key,
};
use super::session_index_pages::visit_fact_positions_forward;
use super::{
    Connection, Digest, MAXIMUM_STORE_CONTROL_PAGE_BYTES, OptionalExtension, Path, Result,
    SessionId, Sha256, SqliteStore, StoreError, Transaction, async_trait, bounded_text, decode_u64,
    filesystem, params, reference_index, sql_error, validation,
};
use super::{lineage, session_log};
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

enum Selection<'a> {
    Preview(&'a super::blanks::BlankStore),
    Admit(&'a mut Vec<ExecutionLocation>),
}

fn preview(
    connection: &Connection,
    request: &PurgeRequest,
    mut selection: Selection<'_>,
) -> Result<PurgePreview> {
    // A blank can have no catalog row. A tombstone must still exclude it.
    static TARGET: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!(
        "SELECT s.session_id IS NOT NULL,
                EXISTS(SELECT 1 FROM store_records WHERE record_key = 'aa:' || id)
                OR EXISTS(SELECT 1 FROM store_records WHERE record_key >= 'ot:' || id || char(1) AND record_key < 'ot:' || id || char(2))
                OR EXISTS(SELECT 1 FROM store_records WHERE record_key >= 'pm:' || id || char(1) AND record_key < 'pm:' || id || char(2)),
                {}
         FROM (SELECT ?1 AS id)
         LEFT JOIN sessions s ON s.session_id=id
         WHERE NOT EXISTS(SELECT 1 FROM store_records WHERE record_key = 'st:' || id)",
        validation::header_projection()
    )
    });
    let mut targets = connection.prepare_cached(&TARGET).map_err(sql_error)?;
    let mut incoming = connection
        .prepare_cached(
            "SELECT source_key FROM reference_edges
             WHERE target_key=?1 ORDER BY source_key",
        )
        .map_err(sql_error)?;
    let mut blockers = Vec::new();
    for target in &request.targets {
        let id = &target.session_id;
        let mut rows = targets.query([id.as_str()]).map_err(sql_error)?;
        let changed = || PurgeBlocker::Changed {
            session_id: id.clone(),
        };
        let Some(row) = rows.next().map_err(sql_error)? else {
            blockers.push(changed());
            continue;
        };
        let (header, facts, controls) = if row.get::<_, bool>(0).map_err(sql_error)? {
            let session = validation::HeaderReader::ONE.project(
                id.as_str().as_bytes(),
                validation::read_header_projection(row, 2).map_err(sql_error)?,
                validation::HeaderFields::Identity,
            )?;
            (
                session.header,
                session.durable_fact_seq,
                session.durable_control_seq,
            )
        } else if let Selection::Preview(blanks) = &selection
            && let Some(header) = blanks.get(id)
        {
            (header, 0, 0)
        } else {
            blockers.push(changed());
            continue;
        };
        if facts != target.fact_seq
            || controls != target.control_seq
            || header.fingerprint() != target.header_sha256
        {
            blockers.push(changed());
            continue;
        }
        if header.protection().is_some() {
            blockers.push(PurgeBlocker::ProductOwned {
                session_id: id.clone(),
            });
            continue;
        }
        if row.get::<_, bool>(1).map_err(sql_error)? {
            blockers.push(PurgeBlocker::Busy {
                session_id: id.clone(),
            });
            continue;
        }
        if let Selection::Admit(locations) = &mut selection {
            locations.push(header.coordinates().location().clone());
        }
        let mut rows = incoming
            .query([ref_target_session(id.as_str())])
            .map_err(sql_error)?;
        while let Some(row) = rows.next().map_err(sql_error)? {
            let raw = super::text::borrowed_text(row, 0, 280).map_err(sql_error)?;
            let source = parse_ref_source_session(raw)?;
            if !lineage::exempt(connection, source, raw, id.as_str())?
                && request
                    .targets
                    .binary_search_by(|candidate| candidate.session_id.as_str().cmp(source))
                    .is_err()
            {
                blockers.push(PurgeBlocker::Referenced {
                    source: Some(
                        SessionId::new(source).map_err(|e| StoreError::Corrupt(e.to_string()))?,
                    ),
                    target: id.clone(),
                });
                break;
            }
        }
    }
    Ok(PurgePreview { blockers })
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
            rls: 0,
            rlb: 0,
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

    pub(super) fn recovered_files(
        &self,
        connection: &Connection,
        operation: &str,
    ) -> Result<Vec<(SessionId, u64)>> {
        if self.c == 0 {
            session_log::pending_reclamations(connection, Some(operation))
        } else if has_pending_files(connection, operation)? {
            Err(StoreError::Corrupt(
                "completed retirement still has pending files".into(),
            ))
        } else {
            Ok(Vec::new())
        }
    }

    fn receipt(&self, connection: &Connection, operation: &str) -> Result<PurgeReceipt> {
        Ok(PurgeReceipt {
            operation_id: MaintenanceOperationId::new(operation)
                .map_err(|error| StoreError::Corrupt(error.to_string()))?,
            complete: self.c != 0,
            deleted_records: self.dr,
            deleted_payload_bytes: self.db,
            retained_lineage_sessions: self.rls,
            retained_lineage_bytes: self.rlb,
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

    fn update(&mut self, tx: &Transaction<'_>, operation: &str) -> Result<()> {
        if self.c != 0 {
            self.finish(tx, operation)?;
        }
        tx.execute(
            "UPDATE store_records SET payload=?2 WHERE record_key=?1",
            params![po_key(operation), self.encode()?],
        )
        .map_err(sql_error)?;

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
            preview(&transaction, &request, Selection::Preview(&owner.blanks))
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
                let mut locations = Vec::with_capacity(request.targets.len());
                let admission = preview(&transaction, &request, Selection::Admit(&mut locations))?;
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
                for target in &request.targets {
                    lineage::retire(&transaction, &target.session_id)?;
                }
                let result = purge_record.receipt(&transaction, id)?;
                owner
                    .retirement_started
                    .store(true, std::sync::atomic::Ordering::Release);
                // Exclude publication of a pre-commit Header until the tombstone
                // is visible, including a commit that loses its acknowledgement.
                let mut slot = owner
                    .last_published
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                slot.take_if(|header| {
                    request
                        .targets
                        .iter()
                        .any(|target| &target.session_id == header.session_id())
                });
                let promoted_any =
                    journal.commit(|| owner.blanks.commit(transaction, &promoted))?;
                drop(slot);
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

    async fn retired_sessions(&self, candidates: Vec<SessionId>) -> Result<Vec<SessionId>> {
        if candidates.len() > 256 {
            return Err(StoreError::Capacity);
        }
        if candidates.is_empty()
            || !self
                .inner
                .retirement_started
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return Ok(vec![]);
        }
        self.with_reader(move |db| {
            let mut lookup = db
                .prepare("SELECT 1 FROM store_records WHERE record_key=?1")
                .map_err(sql_error)?;
            let mut retired = Vec::new();
            for id in candidates {
                if lookup.exists([st_key(id.as_str())]).map_err(sql_error)? {
                    retired.push(id);
                }
            }
            Ok(retired)
        })
        .await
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
                let mut files = record.recovered_files(&transaction, &operation)?;
                let targets = reference_index::validate_retirement_binding(
                    &transaction,
                    &operation,
                    &record,
                    &files,
                )?;
                if record.c != 0 {
                    return Ok(ControlFlow::Break(
                        record.receipt(&transaction, &operation)?,
                    ));
                }
                let mut pending = !targets.is_empty();
                if pending || files.is_empty() {
                    let batch = delete_batch(
                        &owner.root,
                        &transaction,
                        &operation,
                        targets,
                        &mut files,
                        false,
                    )?;
                    pending |= batch.pending_secondary;
                    record.dr =
                        record
                            .dr
                            .checked_add(u64::from(batch.records))
                            .ok_or_else(|| {
                                StoreError::Corrupt("purge deleted_records overflow".into())
                            })?;
                    record.db = record.db.checked_add(batch.bytes).ok_or_else(|| {
                        StoreError::Corrupt("purge deleted_payload_bytes overflow".into())
                    })?;
                }
                // Deleting the last Header always leaves a file claim for acknowledgement.
                record.c = u8::from(!pending && files.is_empty());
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
            ControlFlow::Break(receipt) => {
                if receipt.complete {
                    self.drain_retained().await?;
                }
                return Ok(receipt);
            }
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

        let receipt = self
            .with_writer(move |connection| acknowledge_reclamations(connection, &operation, &files))
            .await?;
        if receipt.complete {
            self.drain_retained().await?;
        }
        Ok(receipt)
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
              AND NOT EXISTS(SELECT 1 FROM store_records g WHERE g.record_key >= 'ig:'||s.session_id||char(1) AND g.record_key < 'ig:'||s.session_id||char(2))
        )",
            [operation],
            |row| row.get(0),
        )
        .map_err(sql_error)
}

fn has_pending_files(connection: &Connection, operation: &str) -> Result<bool> {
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

impl PurgeOperationRecord {
    fn finish(&mut self, db: &Transaction<'_>, operation: &str) -> Result<()> {
        for target in self.request(operation)?.targets {
            let id = target.session_id.as_str();
            let st = if lineage::incoming(db, id, false)? {
                let bytes=decode_u64("retained log bytes",db.query_row(
                    "SELECT octet_length(header_json)+octet_length(meta_json)+octet_length(log_blob)+coalesce(json_extract(meta_json,'$.lb'),0)+coalesce(json_extract(meta_json,'$.ck.enc'),0) FROM sessions WHERE session_id=?1",
                    [id],|r|r.get(0)).map_err(sql_error)?)?;
                let ro = lineage::Obligation {
                    op: operation.into(),
                    bytes,
                    ready: false,
                };
                let raw =
                    serde_json::to_string(&ro).map_err(|e| StoreError::Corrupt(e.to_string()))?;
                db.execute(
                    "INSERT INTO store_records(record_key,payload) VALUES(?1,?2)",
                    params![format!("ro:{id}"), raw],
                )
                .map_err(sql_error)?;
                self.rls += 1;
                self.rlb += bytes;
                "retired_retained"
            } else {
                "purged"
            };
            let tombstone = SessionTombstoneRecord {
                op: operation.into(),
                st: st.into(),
                pf: if st == "purged" { target.fact_seq } else { 0 },
                pc: if st == "purged" {
                    target.control_seq
                } else {
                    0
                },
            };
            let updated=db.execute("UPDATE store_records SET payload=?2 WHERE record_key=?1 AND json_extract(payload,'$.op')=?3 AND json_extract(payload,'$.st')='retiring'",
                params![st_key(id),tombstone.encode()?,operation]).map_err(sql_error)?;
            if updated != 1 {
                return Err(StoreError::Corrupt("changed retirement tombstone".into()));
            }
        }
        Ok(())
    }
}

impl SqliteStore {
    async fn drain_retained(&self) -> Result<()> {
        loop {
            let owner = self.inner.clone();
            let more = self
                .with_writer(move |db| drain_one(db, &owner.root, Some(&owner)))
                .await?;
            if !more {
                return Ok(());
            }
            tokio::task::yield_now().await;
        }
    }
}

pub(super) fn drain_offline(db: &mut Connection, root: &Path) -> Result<()> {
    while drain_one(db, root, None)? {}
    Ok(())
}

fn drain_one(db: &mut Connection, root: &Path, owner: Option<&super::StoreInner>) -> Result<bool> {
    let ready=db.query_row("SELECT substr(record_key,4) FROM store_records WHERE record_key>='ro:' AND record_key<'ro;' AND json_extract(payload,'$.ready')=1 LIMIT 1",[],|r|bounded_text(r,0,256)).optional().map_err(sql_error)?;
    let Some(raw) = ready else { return Ok(false) };
    let id = SessionId::new(&raw).map_err(|e| StoreError::Corrupt(e.to_string()))?;
    let invalid = || StoreError::Corrupt("retained file reclamation binding differs".into());
    let mut sync = filesystem::SynchronousFullGuard::enter(db)?;
    let tx = crate::begin_write(&mut sync)?;
    let ro = lineage::obligation(&tx, &raw)?.ok_or_else(invalid)?;
    let record = read_purge_operation(&tx, &ro.op)?.ok_or_else(invalid)?;
    if record.c != 1 {
        return Err(invalid());
    }
    reference_index::validate_retirement_binding(&tx, &ro.op, &record, &[])?;
    let st = st_key(&raw);
    let mut tombstone = tx
        .query_row(
            "SELECT payload FROM store_records WHERE record_key=?1",
            [&st],
            |r| bounded_text(r, 0, MAXIMUM_RECORD_PAYLOAD_BYTES),
        )
        .map_err(sql_error)
        .and_then(|s| SessionTombstoneRecord::decode(Some(&s)))?;
    let mut files = Vec::new();
    if catalog_records::read_session_meta(&tx, &raw)?.is_some() {
        delete_batch(
            root,
            &tx,
            &ro.op,
            vec![(id.clone(), tombstone.clone())],
            &mut files,
            true,
        )?;
    } else {
        let (lo, hi) = catalog_records::session_prefix_bounds("rf:", &raw);
        let mut q=tx.prepare("SELECT record_key,octet_length(payload) FROM store_records WHERE record_key>=?1 AND record_key<?2").map_err(sql_error)?;
        let mut rows = q.query(params![lo, hi]).map_err(sql_error)?;
        while let Some(row) = rows.next().map_err(sql_error)? {
            if files.len() == 2 || row.get::<_, i64>(1).map_err(sql_error)? != 0 {
                return Err(invalid());
            }
            let k = super::text::borrowed_text(row, 0, 280).map_err(sql_error)?;
            let (_, n) = catalog_records::split_session_suffix(k, "rf:")?;
            files.push((id.clone(), catalog_records::parse_position(n)?));
        }
        if !files.iter().any(|(_, n)| *n == 0) {
            return Err(invalid());
        }
    }
    tx.commit().map_err(sql_error)?;
    if files.is_empty() {
        return Ok(true);
    }
    if let Some(owner) = owner {
        owner.wait_for_readers_past(owner.advance_catalog_epoch());
    }
    for (_, n) in &files {
        session_log::reclaim_session_file(root, &id, *n)?;
    }
    let tx = crate::begin_write(&mut sync)?;
    for (_, n) in files {
        tx.execute(
            "DELETE FROM store_records WHERE record_key=?1",
            [format!("rf:{raw}\x01{n:016x}")],
        )
        .map_err(sql_error)?;
    }
    tx.execute(
        "DELETE FROM store_records WHERE record_key=?1",
        [format!("ro:{raw}")],
    )
    .map_err(sql_error)?;
    let target = record
        .request(&ro.op)?
        .targets
        .into_iter()
        .find(|t| t.session_id == id)
        .ok_or_else(invalid)?;
    tombstone.st = "purged".into();
    tombstone.pf = target.fact_seq;
    tombstone.pc = target.control_seq;
    tx.execute(
        "UPDATE store_records SET payload=?2 WHERE record_key=?1",
        params![st, tombstone.encode()?],
    )
    .map_err(sql_error)?;
    tx.commit().map_err(sql_error)?;
    Ok(true)
}
const MAXIMUM_BATCH_RECORDS: u32 = 512;
const MAXIMUM_BATCH_PAYLOAD: u64 = 64 * 1024 * 1024 + 256 + 2 * 64;

#[derive(Default)]
struct Batch {
    pending_secondary: bool,
    records: u32,
    bytes: u64,
}

impl Batch {
    fn remaining(&self) -> u32 {
        MAXIMUM_BATCH_RECORDS - self.records
    }

    // Each cursor already stops at the remaining record count.
    fn admit(&mut self, size: u64) -> Result<bool> {
        if size > MAXIMUM_BATCH_PAYLOAD - self.bytes {
            if size > MAXIMUM_BATCH_PAYLOAD {
                return Err(StoreError::Corrupt(
                    "purge record exceeds stored payload bound".into(),
                ));
            }
            return Ok(false);
        }
        self.bytes += size;
        self.records += 1;
        Ok(true)
    }
}

fn claim_file(
    transaction: &Transaction<'_>,
    id: SessionId,
    generation: u64,
    operation: &str,
    files: &mut Vec<(SessionId, u64)>,
) -> Result<()> {
    if !catalog_records::insert_if_absent(transaction, &fr_key(id.as_str(), generation), operation)?
    {
        return Err(StoreError::Corrupt(
            "selected file is already pending reclamation".into(),
        ));
    }
    files.push((id, generation));
    Ok(())
}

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
) -> Result<impl FnMut(u64) -> Result<u64> + 'a> {
    let mut rows = statement.query([first, last]).map_err(sql_error)?;
    let mut next = None;
    Ok(move |seq| {
        if next.is_none()
            && let Some(row) = rows.next().map_err(sql_error)?
        {
            let suffix = super::text::borrowed_text(row, 0, 16).map_err(sql_error)?;
            let at = catalog_records::parse_position(suffix)?;
            next = Some((at, u64::from(row.get::<_, u32>(1).map_err(sql_error)?)));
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

// The binding check already authenticated all tombstones in this operation.
// Keep them on the outside of the five disjoint primary-key probes. The unary
// plus avoids recompiling the expression-index lookup for every binding.
pub(super) static ACTIVE_RECORDS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "SELECT r.record_key, octet_length(r.record_key) + octet_length(r.payload)
         FROM store_records t CROSS JOIN store_records r ON
             (r.record_key >= '{DH_PREFIX}' || substr(t.record_key, 4) || char(1)
              AND r.record_key < '{DH_PREFIX}' || substr(t.record_key, 4) || char(2))
          OR (r.record_key >= '{PM_PREFIX}' || substr(t.record_key, 4) || char(1)
              AND r.record_key < '{PM_PREFIX}' || substr(t.record_key, 4) || char(2))
          OR (r.record_key >= '{OT_PREFIX}' || substr(t.record_key, 4) || char(1)
              AND r.record_key < '{OT_PREFIX}' || substr(t.record_key, 4) || char(2))
          OR r.record_key = '{AA_PREFIX}' || substr(t.record_key, 4)
          OR r.record_key = '{AN_PREFIX}' || substr(t.record_key, 4)
         WHERE substr(t.record_key, 1, 3) = 'st:' AND json_extract(t.payload, '$.op') = +?1
         LIMIT {MAXIMUM_BATCH_RECORDS}"
    )
});

fn drain_secondary_records(
    transaction: &Transaction<'_>,
    operation: &str,
    batch: &mut Batch,
) -> Result<bool> {
    let mut stmt = transaction
        .prepare_cached(&ACTIVE_RECORDS)
        .map_err(sql_error)?;
    let mut rows = stmt.query([operation]).map_err(sql_error)?;
    let mut keys = Vec::new();
    let mut full = false;
    while let Some(row) = rows.next().map_err(sql_error)? {
        if !batch.admit(u64::from(row.get::<_, u32>(1).map_err(sql_error)?))? {
            full = true;
            break;
        }
        keys.push(bounded_text(row, 0, 520).map_err(sql_error)?);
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
    Ok(full || batch.remaining() == 0)
}

pub(super) const INDEX_PAGES: &str = "SELECT page_seq, octet_length(page_blob)
     FROM session_index_pages WHERE session_id=?1 ORDER BY page_seq LIMIT +?2";

fn drain_index_pages(
    transaction: &Transaction<'_>,
    session: &str,
    batch: &mut Batch,
) -> Result<bool> {
    let mut statement = transaction.prepare_cached(INDEX_PAGES).map_err(sql_error)?;
    let mut rows = statement
        .query(params![session, batch.remaining()])
        .map_err(sql_error)?;
    let mut through = None;
    let mut full = false;
    while let Some(row) = rows.next().map_err(sql_error)? {
        if !batch.admit(u64::from(row.get::<_, u32>(1).map_err(sql_error)?))? {
            full = true;
            break;
        }
        let page: i64 = row.get(0).map_err(sql_error)?;
        decode_u64("page_seq", page)?;
        through = Some(page);
    }
    drop(rows);
    if let Some(last) = through {
        transaction
            .prepare_cached("DELETE FROM session_index_pages WHERE session_id=?1 AND page_seq<=?2")
            .and_then(|mut statement| statement.execute(params![session, last]))
            .map_err(sql_error)?;
    }
    Ok(full || batch.remaining() == 0)
}

#[allow(clippy::too_many_lines)]
fn delete_batch(
    root: &Path,
    transaction: &Transaction<'_>,
    operation: &str,
    targets: Vec<(SessionId, SessionTombstoneRecord)>,
    files: &mut Vec<(SessionId, u64)>,
    retained: bool,
) -> Result<Batch> {
    let mut batch = Batch::default();
    if !retained && drain_secondary_records(transaction, operation, &mut batch)? {
        batch.pending_secondary = true;
        return Ok(batch);
    }
    let mut charges = transaction
        .prepare_cached(EDGE_CHARGES)
        .map_err(sql_error)?;
    for (id, mut tombstone) in targets {
        let id_str = id.as_str();
        let mut state = session_log::load_any_session_log_state(transaction, &id)?;
        let mut purged_fact = tombstone.pf;
        let mut purged_control = tombstone.pc;
        if !retained && let Some(ck) = state.meta.ck.take() {
            let ckpt_bytes = u64::from(ck.enc) + id_str.len() as u64 + 2 * 64;
            if !batch.admit(ckpt_bytes)? {
                break;
            }
            catalog_records::write_session_meta(transaction, id_str, &state.meta)?;
            claim_file(transaction, id.clone(), ck.generation, operation, files)?;
        }

        let mut reader = session_log::ControlReader::new(root, transaction, &id);

        if purged_fact < state.durable_seq && batch.remaining() != 0 {
            let end = state
                .durable_seq
                .min(purged_fact.saturating_add(u64::from(batch.remaining())));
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
                    if !batch.admit(position.meta.logical_bytes() as u64 + charge(position.seq)?)? {
                        return Ok(ControlFlow::Break(()));
                    }
                    admitted_facts.push(position);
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
                let through = if purged_fact < end {
                    ReferenceSource::Fact(purged_fact).key(id_str)
                } else {
                    last
                };
                delete_edges(transaction, &first, &through, expected)?;
            }
        }

        if purged_fact == state.durable_seq
            && purged_control < state.control_seq
            && batch.remaining() != 0
        {
            let end = state
                .control_seq
                .min(purged_control.saturating_add(u64::from(batch.remaining())));
            let first = ReferenceSource::Control(purged_control + 1).key(id_str);
            let last = ReferenceSource::Control(end).key(id_str);
            let mut charge = edge_charges(&mut charges, &first, &last)?;
            let mut expected = 0;
            for seq in purged_control + 1..=end {
                let position =
                    reader.locate(state.view(), seq, MAXIMUM_STORE_CONTROL_PAGE_BYTES)?;
                if !batch.admit(position.meta.encoded_bytes() as u64 + charge(seq)?)? {
                    break;
                }
                let control = reader.read_at(state.view(), &position)?;
                expected += reference_index::verify_control(transaction, &id, &control)?;
                purged_control = seq;
            }
            drop(charge);
            if purged_control != tombstone.pc {
                let through = if purged_control < end {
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

        if purged_control != state.control_seq
            || purged_fact != state.durable_seq
            || batch.remaining() == 0
            || drain_index_pages(transaction, id_str, &mut batch)?
        {
            break;
        }
        let header = session_log::read_header_json(transaction, &id)?;
        let header_source = ReferenceSource::Header.key(id_str);
        let charge = edge_charges(&mut charges, &header_source, &header_source)?(0)?;
        if !batch.admit(header.len() as u64 + charge)? {
            break;
        }
        let expected = reference_index::verify_stored_header(transaction, &id, &header)?;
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
        if retained {
            for generation in state.meta.ck.map(|ck| ck.generation).into_iter().chain([0]) {
                transaction
                    .execute(
                        "INSERT INTO store_records(record_key,payload) VALUES(?1,'')",
                        [format!("rf:{id_str}\x01{generation:016x}")],
                    )
                    .map_err(sql_error)?;
                files.push((id.clone(), generation));
            }
        } else {
            claim_file(transaction, id, 0, operation, files)?;
        }
        if batch.remaining() == 0 {
            break;
        }
    }
    Ok(batch)
}

#[test]
fn a_deferred_or_invalid_record_never_consumes_the_remaining_batch() {
    let mut batch = Batch::default();
    assert!(batch.admit(MAXIMUM_BATCH_PAYLOAD - 1).unwrap());
    assert!(!batch.admit(2).unwrap());
    assert!(matches!(
        batch.admit(MAXIMUM_BATCH_PAYLOAD + 1),
        Err(StoreError::Corrupt(_))
    ));
    assert!(batch.admit(1).unwrap());
    assert_eq!(batch.bytes, MAXIMUM_BATCH_PAYLOAD);
    assert_eq!(batch.remaining(), MAXIMUM_BATCH_RECORDS - 2);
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
