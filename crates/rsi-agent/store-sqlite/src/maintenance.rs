//! Bounded explicit retirement transactions. Live-owner policy belongs to Session.

use super::catalog_records::{
    self, AA_PREFIX, AN_PREFIX, AP_PREFIX, CD_END, CD_PREFIX, DH_PREFIX,
    MAXIMUM_PURGE_RECORD_PAYLOAD_BYTES, MAXIMUM_RECORD_PAYLOAD_BYTES, OT_PREFIX, PM_PREFIX, PO_END,
    PO_PREFIX, PurgeOperationRecord, SessionTombstoneRecord, fr_key, parse_ref_source_session,
    po_key, ref_source_key, ref_source_session_bounds, ref_target_session, st_key,
    strip_record_prefix,
};
use super::session_index_pages::{
    PagedIndexCache, visit_control_metas_forward, visit_fact_metas_forward,
};
use super::session_log;
use super::{
    BTreeSet, Connection, Digest, MAXIMUM_STORE_CONTROL_PAGE_BYTES, OptionalExtension, Path,
    Result, SessionId, Sha256, SqliteStore, StoreError, Transaction, TransactionBehavior,
    async_trait, bounded_text, decode_u64, filesystem, optional_text, params,
    read_session_header_row, reference_index, sql_error,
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
        predicate: &'static str,
    ) -> Result<Vec<String>> {
        if !(1..=256).contains(&limit) {
            return Err(StoreError::Invalid(
                "pending operation limit must be 1..=256".into(),
            ));
        }
        if let Some(after) = after {
            MaintenanceOperationId::new(after).map_err(|e| StoreError::Invalid(e.to_string()))?;
        }
        if self.inner.connections.get().is_none() {
            return Ok(Vec::new());
        }
        let lower = match after {
            Some(after) => format!("{prefix}{after}"),
            None => prefix.to_owned(),
        };
        let exclusive = after.is_some();
        self.with_reader(move |connection| {
            let cmp = if exclusive { ">" } else { ">=" };
            let mut statement = connection
                .prepare(&format!(
                    "SELECT record_key FROM store_records
                     WHERE substr(record_key, 1, 3) = '{prefix}'
                       AND {predicate}
                       AND record_key {cmp} ?1
                       AND record_key < ?2
                     ORDER BY record_key LIMIT ?3"
                ))
                .map_err(sql_error)?;
            let mut rows = statement
                .query(params![
                    lower,
                    end,
                    i64::try_from(limit).expect("bounded pending operation page")
                ])
                .map_err(sql_error)?;
            let mut ids = Vec::new();
            while let Some(row) = rows.next().map_err(sql_error)? {
                let key = bounded_text(row, 0, 260).map_err(sql_error)?;
                let id = strip_record_prefix(&key, prefix)?.to_owned();
                MaintenanceOperationId::new(&id).map_err(|e| StoreError::Corrupt(e.to_string()))?;
                ids.push(id);
            }
            Ok(ids)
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
            || header
                .fingerprint()
                .map_err(|e| StoreError::Corrupt(e.to_string()))?
                != target.header_sha256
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
                         OR EXISTS(SELECT 1 FROM store_records WHERE record_key >= 'pm:' || ?1 || char(1) AND record_key < 'pm:' || ?1 || char(2))
                         OR EXISTS(SELECT 1 FROM store_records WHERE record_key >= 'ap:' || ?1 || char(1) AND record_key < 'ap:' || ?1 || char(2))",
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

fn location_digest(request: &PurgeRequest, locations: &str) -> Result<String> {
    let mut digest = Sha256::new();
    digest.update(
        serde_json::to_vec(request).map_err(|error| StoreError::Corrupt(error.to_string()))?,
    );
    digest.update(locations.as_bytes());
    Ok(format!("{:x}", digest.finalize()))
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
            |row| optional_text(row, 0, MAXIMUM_PURGE_RECORD_PAYLOAD_BYTES),
        )
        .optional()
        .map_err(sql_error)?
        .map(|raw| PurgeOperationRecord::decode(raw.as_deref()))
        .transpose()
}

pub(super) fn operation_locations(
    connection: &Connection,
    request: &PurgeRequest,
) -> Result<Vec<ExecutionLocation>> {
    let record = read_purge_operation(connection, request.operation_id.as_str())?
        .ok_or_else(|| StoreError::NotFound(request.operation_id.to_string()))?;
    if location_digest(request, &record.loc)? != record.sha {
        return Err(StoreError::Corrupt(
            "purge location binding digest differs".into(),
        ));
    }
    let locations: Vec<ExecutionLocation> =
        serde_json::from_str(&record.loc).map_err(|error| StoreError::Corrupt(error.to_string()))?;
    if locations.len() != request.targets.len() {
        return Err(StoreError::Corrupt(
            "purge location binding count differs".into(),
        ));
    }
    Ok(locations)
}

fn receipt(connection: &Connection, operation: &str) -> Result<Option<PurgeReceipt>> {
    let row = read_purge_operation(connection, operation)?;
    row.map(|record| {
        Ok(PurgeReceipt {
            operation_id: MaintenanceOperationId::new(operation)
                .map_err(|error| StoreError::Corrupt(error.to_string()))?,
            complete: record.c != 0,
            deleted_records: record.dr,
            deleted_payload_bytes: record.db,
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
    })
    .transpose()
}

pub(super) fn operation_request(
    connection: &Connection,
    operation: &str,
) -> Result<Option<PurgeRequest>> {
    read_purge_operation(connection, operation)?
        .map(|record| {
            let request: PurgeRequest = serde_json::from_str(&record.req)
                .map_err(|e| StoreError::Corrupt(e.to_string()))?;
            request
                .validate()
                .map_err(|e| StoreError::Corrupt(e.to_string()))?;
            if request.operation_id.as_str() != operation {
                return Err(StoreError::Corrupt("purge request identity differs".into()));
            }
            Ok(request)
        })
        .transpose()
}

#[async_trait]
impl StoreMaintenance for SqliteStore {
    async fn pending_purges(&self, after: Option<&str>, limit: usize) -> Result<Vec<String>> {
        self.pending_operations(
            after,
            limit,
            PO_PREFIX,
            PO_END,
            "json_extract(payload, '$.c') = 0",
        )
        .await
    }
    async fn pending_cas_collections(
        &self,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        self.pending_operations(
            after,
            limit,
            CD_PREFIX,
            CD_END,
            "json_extract(payload, '$.st') = 'deleting'",
        )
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
                    || header
                        .fingerprint()
                        .map_err(|e| StoreError::Corrupt(e.to_string()))?
                        != target.header_sha256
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
            let transaction = connection.transaction().map_err(sql_error)?;
            preview(&transaction, Some(&owner.blanks), &request).map(|(preview, _)| preview)
        })
        .await
    }

    async fn begin_purge(
        &self,
        request: PurgeRequest,
    ) -> Result<std::result::Result<PurgeReceipt, PurgePreview>> {
        request.validate()?;
        let original = request.clone();
        let existing = if self.inner.connections.get().is_none() {
            None
        } else {
            self.with_reader(move |connection| {
                if let Some(previous) =
                    operation_request(connection, original.operation_id.as_str())?
                {
                    if previous != original {
                        return Err(StoreError::Invalid(
                            "purge operation identity reused with different selection".into(),
                        ));
                    }
                    receipt(connection, original.operation_id.as_str())
                } else {
                    Ok(None)
                }
            })
            .await?
        };
        if let Some(existing) = existing {
            return Ok(Ok(existing));
        }
        let owner = self.inner.clone();
        let (outcome, promoted_any) = self
            .with_writer(move |connection| {
                let audit = owner.track_references(connection)?;
                let mut journal = session_log::LogRollbackJournal::new(&owner.root);
                let transaction = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(sql_error)?;
                if let Some(previous) =
                    operation_request(&transaction, request.operation_id.as_str())?
                {
                    if previous != request {
                        return Err(StoreError::Invalid(
                            "purge operation identity reused".into(),
                        ));
                    }
                    return receipt(&transaction, request.operation_id.as_str())?
                        .map(|receipt| (Ok(receipt), false))
                        .ok_or_else(|| StoreError::Corrupt("missing purge receipt".into()));
                }
                audit.ensure(&owner, &transaction)?;
                let target_ids: Vec<SessionId> = request
                    .targets
                    .iter()
                    .map(|target| target.session_id.clone())
                    .collect();
                let promoted = owner.promote_blanks_in_tx(&transaction, &target_ids)?;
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
                    return Err(StoreError::Io("injected pre-commit admission failure".into()));
                }
                let json = serde_json::to_string(&request)
                    .map_err(|e| StoreError::Invalid(e.to_string()))?;
                let locations = serde_json::to_string(&locations)
                    .map_err(|e| StoreError::Invalid(e.to_string()))?;
                let digest = location_digest(&request, &locations)?;
                session_log::seal_target_open_tails_in_tx(
                    &transaction,
                    &owner.root,
                    &target_ids,
                    &mut journal,
                )?;
                let purge_record = PurgeOperationRecord {
                    req: json,
                    loc: locations,
                    sha: digest,
                    c: 0,
                    dr: 0,
                    db: 0,
                };
                transaction
                    .execute(
                        "INSERT INTO store_records(record_key, payload) VALUES(?1, ?2)",
                        params![po_key(request.operation_id.as_str()), purge_record.encode()?],
                    )
                    .map_err(sql_error)?;
                for target in &request.targets {
                    let tombstone = SessionTombstoneRecord {
                        op: request.operation_id.to_string(),
                        st: "retiring".into(),
                        pf: 0,
                        pc: 0,
                    };
                    transaction
                        .execute(
                            "INSERT INTO store_records(record_key, payload) VALUES(?1, ?2)",
                            params![st_key(target.session_id.as_str()), tombstone.encode()?],
                        )
                        .map_err(sql_error)?;
                }
                let result = receipt(&transaction, request.operation_id.as_str())?
                    .ok_or_else(|| StoreError::Corrupt("missing new purge receipt".into()))?;
                owner
                    .retirement_started
                    .store(true, std::sync::atomic::Ordering::Release);
                transaction.commit().map_err(sql_error)?;
                journal.commit();
                let promoted_any = owner.blanks.mark_promoted_in_memory(&promoted);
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
        MaintenanceOperationId::new(operation_id)
            .map_err(|e| StoreError::Invalid(e.to_string()))?;
        if self.inner.connections.get().is_none() {
            return Ok(None);
        }
        let operation = operation_id.to_owned();
        self.with_reader(move |connection| {
            let Some(request) = operation_request(connection, &operation)? else {
                return Ok(None);
            };
            let locations = operation_locations(connection, &request)?;
            Ok(Some((request, locations)))
        })
        .await
    }

    async fn purge_status(&self, operation_id: &str) -> Result<Option<PurgeReceipt>> {
        MaintenanceOperationId::new(operation_id)
            .map_err(|e| StoreError::Invalid(e.to_string()))?;
        if self.inner.connections.get().is_none() {
            return Ok(None);
        }
        let operation = operation_id.to_owned();
        self.with_reader(move |connection| receipt(connection, &operation))
            .await
    }

    async fn purge_batch(&self, operation_id: &str) -> Result<PurgeReceipt> {
        MaintenanceOperationId::new(operation_id)
            .map_err(|e| StoreError::Invalid(e.to_string()))?;
        let operation = operation_id.to_owned();
        let owner = Arc::clone(&self.inner);
        let phase1_op = operation.clone();
        let phase1 = self
            .with_writer(move |connection| {
                let mut sync = filesystem::SynchronousFullGuard::enter(connection)?;
                let transaction = sync
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(sql_error)?;
                let mut op_record = read_purge_operation(&transaction, &phase1_op)?
                    .ok_or_else(|| StoreError::NotFound(phase1_op.clone()))?;
                reference_index::validate_retirement_bindings(&transaction, Some(&phase1_op))?;
                if op_record.c != 0 {
                    return Ok(None);
                }

                let has_sessions: bool = transaction
                    .query_row(
                        "SELECT EXISTS(
                            SELECT 1 FROM store_records t
                            JOIN sessions s ON s.session_id = substr(t.record_key, 4)
                            WHERE substr(t.record_key, 1, 3) = 'st:'
                              AND json_extract(t.payload, '$.op') = ?1
                         )",
                        [&phase1_op],
                        |row| row.get(0),
                    )
                    .map_err(sql_error)?;

                let (records, bytes) = if has_sessions {
                    delete_batch(&owner.root, &transaction, &phase1_op)?
                } else {
                    (0, 0)
                };

                let pending_files =
                    session_log::pending_reclamations(&transaction, Some(&phase1_op))?;
                let remaining_sessions: bool = transaction
                    .query_row(
                        "SELECT EXISTS(
                            SELECT 1 FROM store_records t
                            JOIN sessions s ON s.session_id = substr(t.record_key, 4)
                            WHERE substr(t.record_key, 1, 3) = 'st:'
                              AND json_extract(t.payload, '$.op') = ?1
                         )",
                        [&phase1_op],
                        |row| row.get(0),
                    )
                    .map_err(sql_error)?;

                let settled_without_files = !remaining_sessions && pending_files.is_empty();
                op_record.c = u8::from(settled_without_files);
                op_record.dr = op_record
                    .dr
                    .checked_add(decode_u64("deleted records", records)?)
                    .ok_or_else(|| StoreError::Corrupt("purge deleted_records overflow".into()))?;
                op_record.db = op_record
                    .db
                    .checked_add(decode_u64("deleted payload bytes", bytes)?)
                    .ok_or_else(|| StoreError::Corrupt("purge deleted_payload_bytes overflow".into()))?;
                transaction
                    .execute(
                        "UPDATE store_records SET payload=?2 WHERE record_key=?1",
                        params![po_key(&phase1_op), op_record.encode()?],
                    )
                    .map_err(sql_error)?;
                if settled_without_files {
                    mark_operation_tombstones_purged(&transaction, &phase1_op)?;
                }
                transaction.commit().map_err(sql_error)?;

                if pending_files.is_empty() {
                    Ok(None)
                } else {
                    let target_epoch = owner.advance_catalog_epoch();
                    Ok(Some((pending_files, target_epoch)))
                }
            })
            .await?;

        if let Some((pending_files, target_epoch)) = phase1 {
            let phase2_owner = Arc::clone(&self.inner);
            let pending_files = tokio::task::spawn_blocking(move || -> Result<_> {
                phase2_owner.wait_for_readers_past(target_epoch);
                for (session_id, generation) in &pending_files {
                    session_log::reclaim_session_file(&phase2_owner.root, session_id, *generation)?;
                }
                Ok(pending_files)
            })
            .await
            .map_err(|error| {
                StoreError::Io(format!("purge file reclamation worker failed: {error}"))
            })??;

            let phase3_op = operation.clone();
            self.with_writer(move |connection| {
                let transaction = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(sql_error)?;
                {
                    let mut acknowledge = transaction
                        .prepare_cached(
                            "DELETE FROM store_records WHERE record_key=?1 AND payload=?2",
                        )
                        .map_err(sql_error)?;
                    for (session_id, generation) in pending_files {
                        acknowledge
                            .execute(params![fr_key(session_id.as_str(), generation), &phase3_op])
                            .map_err(sql_error)?;
                    }
                }
                let still_remaining: bool = transaction
                    .query_row(
                        "SELECT EXISTS(
                            SELECT 1 FROM store_records t
                            JOIN sessions s ON s.session_id = substr(t.record_key, 4)
                            WHERE substr(t.record_key, 1, 3) = 'st:'
                              AND json_extract(t.payload, '$.op') = ?1
                         )
                         OR EXISTS(
                            SELECT 1 FROM store_records
                            WHERE record_key >= 'fr:' AND record_key < 'fr;' AND payload = ?1
                         )",
                        [&phase3_op],
                        |row| row.get(0),
                    )
                    .map_err(sql_error)?;
                if !still_remaining {
                    let mut op_record = read_purge_operation(&transaction, &phase3_op)?
                        .ok_or_else(|| StoreError::Corrupt("missing purge operation".into()))?;
                    op_record.c = 1;
                    transaction
                        .execute(
                            "UPDATE store_records SET payload=?2 WHERE record_key=?1",
                            params![po_key(&phase3_op), op_record.encode()?],
                        )
                        .map_err(sql_error)?;
                    mark_operation_tombstones_purged(&transaction, &phase3_op)?;
                }
                transaction.commit().map_err(sql_error)?;
                Ok(())
            })
            .await?;
        }

        self.purge_status(operation_id)
            .await?
            .ok_or_else(|| StoreError::Corrupt("purge receipt disappeared".into()))
    }
}

fn mark_operation_tombstones_purged(transaction: &Transaction<'_>, operation: &str) -> Result<()> {
    let mut stmt = transaction
        .prepare_cached(
            "SELECT record_key, CASE WHEN octet_length(payload) <= ?2 THEN payload END
             FROM store_records
             WHERE substr(record_key, 1, 3) = 'st:' AND json_extract(payload, '$.op') = ?1",
        )
        .map_err(sql_error)?;
    let updates: Vec<(String, String)> = stmt
        .query_map(
            params![
                operation,
                i64::try_from(MAXIMUM_RECORD_PAYLOAD_BYTES).expect("bounded tombstone")
            ],
            |row| {
                Ok((
                    bounded_text(row, 0, 260)?,
                    optional_text(row, 1, MAXIMUM_RECORD_PAYLOAD_BYTES)?,
                ))
            },
        )
        .map_err(sql_error)?
        .map(|entry| {
            let (key, raw) = entry.map_err(sql_error)?;
            let mut tombstone = SessionTombstoneRecord::decode(raw.as_deref())?;
            tombstone.st = "purged".into();
            Ok((key, tombstone.encode()?))
        })
        .collect::<Result<Vec<_>>>()?;
    drop(stmt);
    let mut update = transaction
        .prepare_cached("UPDATE store_records SET payload=?2 WHERE record_key=?1")
        .map_err(sql_error)?;
    for (key, payload) in updates {
        update.execute(params![key, payload]).map_err(sql_error)?;
    }
    Ok(())
}

const MAXIMUM_BATCH_PAYLOAD: i64 = 64 * 1024 * 1024 + 256 + 2 * 64;

const ACTIVE_SECONDARY_PREFIXES: &[(&str, bool)] = &[
    (DH_PREFIX, true),
    (PM_PREFIX, true),
    (AP_PREFIX, true),
    (AA_PREFIX, false),
    (OT_PREFIX, true),
    (AN_PREFIX, false),
];

fn edge_payload_bytes(
    transaction: &Transaction<'_>,
    session: &str,
    stream: &str,
    seq: u64,
) -> Result<i64> {
    let source = ref_source_key(session, stream, seq)?;
    transaction
        .prepare_cached(
            "SELECT COALESCE(SUM(octet_length(source_key)+octet_length(target_key)),0)
             FROM reference_edges WHERE source_key=?1",
        )
        .map_err(sql_error)?
        .query_row([&source], |row| row.get(0))
        .map_err(sql_error)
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
    removed: &mut i64,
    bytes: &mut i64,
) -> Result<bool> {
    if *removed >= 512 {
        return Ok(true);
    }
    let select_sql = secondary_deletion_sql(prefix, multi);
    let mut stmt = transaction.prepare(&select_sql).map_err(sql_error)?;
    let mut rows = stmt
        .query(params![operation, 512 - *removed])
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
    Ok(full || *removed == 512)
}

fn drain_index_pages(
    transaction: &Transaction<'_>,
    operation: &str,
    removed: &mut i64,
    bytes: &mut i64,
) -> Result<bool> {
    if *removed >= 512 {
        return Ok(true);
    }
    let select_sql = secondary_deletion_sql("session_index_pages", true);
    let mut stmt = transaction.prepare(&select_sql).map_err(sql_error)?;
    let mut rows = stmt
        .query(params![operation, 512 - *removed])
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
    Ok(full || *removed == 512)
}

#[allow(clippy::too_many_lines)]
fn delete_batch(root: &Path, transaction: &Transaction<'_>, operation: &str) -> Result<(i64, i64)> {
    let mut removed = 0_i64;
    let mut bytes = 0_i64;

    for &(prefix, multi) in ACTIVE_SECONDARY_PREFIXES {
        if drain_secondary_records(transaction, operation, prefix, multi, &mut removed, &mut bytes)?
        {
            return Ok((removed, bytes));
        }
    }
    if drain_index_pages(transaction, operation, &mut removed, &mut bytes)? {
        return Ok((removed, bytes));
    }

    let targets: Vec<(String, SessionTombstoneRecord, catalog_records::SessionCatalogMeta)> = {
        let mut stmt = transaction
            .prepare(
                "SELECT s.session_id,
                        CASE WHEN octet_length(t.payload) <= ?2 THEN t.payload END,
                        CASE WHEN octet_length(s.meta_json) <= ?3 THEN s.meta_json END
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
                i64::try_from(MAXIMUM_RECORD_PAYLOAD_BYTES).expect("bounded tombstone"),
                i64::try_from(catalog_records::MAXIMUM_SESSION_META_BYTES)
                    .expect("bounded session meta"),
            ])
            .map_err(sql_error)?;
        let mut list = Vec::new();
        while let Some(row) = rows.next().map_err(sql_error)? {
            let id = bounded_text(row, 0, 256).map_err(sql_error)?;
            let tomb_raw =
                optional_text(row, 1, MAXIMUM_RECORD_PAYLOAD_BYTES).map_err(sql_error)?;
            let meta_raw = optional_text(row, 2, catalog_records::MAXIMUM_SESSION_META_BYTES)
                .map_err(sql_error)?;
            list.push((
                id,
                SessionTombstoneRecord::decode(tomb_raw.as_deref())?,
                catalog_records::SessionCatalogMeta::decode(meta_raw.as_deref())?,
            ));
        }
        list
    };

    let mut full = false;
    for (id_str, mut tombstone, mut meta) in targets {
        let id = SessionId::new(&id_str).map_err(|e| StoreError::Corrupt(e.to_string()))?;
        let mut purged_fact = tombstone.pf;
        let mut purged_control = tombstone.pc;
        if let Some(ck) = meta.ck.clone()
            && removed < 512
            && !full
        {
            let ckpt_bytes = i64::try_from(ck.enc)
                .unwrap_or(MAXIMUM_BATCH_PAYLOAD)
                .saturating_add(i64::try_from(id_str.len()).unwrap_or(256))
                .saturating_add(2 * 64);
            if !(0..=MAXIMUM_BATCH_PAYLOAD).contains(&ckpt_bytes) {
                return Err(StoreError::Corrupt(
                    "purge checkpoint exceeds stored payload bound".into(),
                ));
            }
            if bytes + ckpt_bytes > MAXIMUM_BATCH_PAYLOAD {
                full = true;
            } else {
                meta.ck = None;
                catalog_records::write_session_meta(transaction, &id_str, &meta)?;
                transaction
                    .execute(
                        "INSERT OR IGNORE INTO store_records (record_key, payload)
                         VALUES (?1, ?2)",
                        params![fr_key(&id_str, ck.generation), operation],
                    )
                    .map_err(sql_error)?;
                bytes += ckpt_bytes;
                removed += 1;
            }
        }
        let state = session_log::load_any_session_log_state(transaction, &id)?;
        let mut cache = PagedIndexCache::default();

        if purged_fact < state.durable_seq && removed < 512 && !full {
            let mut admitted_facts: Vec<(u64, i64)> = Vec::new();
            visit_fact_metas_forward(
                transaction,
                &id,
                &state.index,
                &mut cache,
                purged_fact + 1,
                state.durable_seq,
                |seq, meta| {
                    let item_bytes = i64::try_from(meta.logical_bytes())
                        .unwrap_or(MAXIMUM_BATCH_PAYLOAD + 1)
                        .saturating_add(edge_payload_bytes(transaction, &id_str, "fact", seq)?);
                    if !(0..=MAXIMUM_BATCH_PAYLOAD).contains(&item_bytes) {
                        return Err(StoreError::Corrupt(
                            "purge Fact exceeds stored payload bound".into(),
                        ));
                    }
                    if bytes + item_bytes > MAXIMUM_BATCH_PAYLOAD {
                        full = true;
                        return Ok(ControlFlow::Break(()));
                    }
                    admitted_facts.push((seq, item_bytes));
                    bytes += item_bytes;
                    removed += 1;
                    if removed == 512 {
                        return Ok(ControlFlow::Break(()));
                    }
                    Ok(ControlFlow::Continue(()))
                },
            )?;
            if !admitted_facts.is_empty() {
                let seqs: Vec<u64> = admitted_facts.iter().map(|&(seq, _)| seq).collect();
                let facts = session_log::read_facts_admitted(
                    root,
                    transaction,
                    &id,
                    &state,
                    &mut cache,
                    &seqs,
                )?;
                for fact in facts {
                    let seq = fact.seq();
                    let expected = reference_index::verify_fact(transaction, &id, &fact)?;
                    let source = ref_source_key(&id_str, "fact", seq)?;
                    let deleted_edges = transaction
                        .prepare_cached("DELETE FROM reference_edges WHERE source_key=?1")
                        .map_err(sql_error)?
                        .execute([&source])
                        .map_err(sql_error)?;
                    if deleted_edges as u64 != expected {
                        return Err(StoreError::Corrupt(
                            "extra reference edges on the selected record".into(),
                        ));
                    }
                    purged_fact = seq;
                }
            }
        }

        if purged_control < state.control_seq && removed < 512 && !full {
            let mut admitted_controls: Vec<(u64, i64)> = Vec::new();
            visit_control_metas_forward(
                transaction,
                &id,
                &state.index,
                &mut cache,
                purged_control + 1,
                state.control_seq,
                |seq, meta| {
                    let item_bytes = i64::try_from(meta.encoded_bytes())
                        .unwrap_or(MAXIMUM_BATCH_PAYLOAD + 1)
                        .saturating_add(edge_payload_bytes(transaction, &id_str, "control", seq)?);
                    if !(0..=MAXIMUM_BATCH_PAYLOAD).contains(&item_bytes) {
                        return Err(StoreError::Corrupt(
                            "purge control exceeds stored payload bound".into(),
                        ));
                    }
                    if bytes + item_bytes > MAXIMUM_BATCH_PAYLOAD {
                        full = true;
                        return Ok(ControlFlow::Break(()));
                    }
                    admitted_controls.push((seq, item_bytes));
                    bytes += item_bytes;
                    removed += 1;
                    if removed == 512 {
                        return Ok(ControlFlow::Break(()));
                    }
                    Ok(ControlFlow::Continue(()))
                },
            )?;
            if !admitted_controls.is_empty() {
                let seqs: Vec<u64> = admitted_controls.iter().map(|&(seq, _)| seq).collect();
                let controls = session_log::read_controls_admitted(
                    root,
                    transaction,
                    &id,
                    &state,
                    &mut cache,
                    &seqs,
                    MAXIMUM_STORE_CONTROL_PAGE_BYTES,
                )?;
                for (control, _) in controls {
                    let seq = control.seq();
                    let expected = reference_index::verify_control(transaction, &id, &control)?;
                    let source = ref_source_key(&id_str, "control", seq)?;
                    let deleted_edges = transaction
                        .prepare_cached("DELETE FROM reference_edges WHERE source_key=?1")
                        .map_err(sql_error)?
                        .execute([&source])
                        .map_err(sql_error)?;
                    if deleted_edges as u64 != expected {
                        return Err(StoreError::Corrupt(
                            "extra reference edges on the selected record".into(),
                        ));
                    }
                    purged_control = seq;
                }
            }
        }

        tombstone.pf = purged_fact;
        tombstone.pc = purged_control;
        transaction
            .execute(
                "UPDATE store_records SET payload=?2 WHERE record_key=?1",
                params![st_key(&id_str), tombstone.encode()?],
            )
            .map_err(sql_error)?;

        if purged_fact == state.durable_seq
            && purged_control == state.control_seq
            && removed < 512
            && !full
            && drain_index_pages(transaction, operation, &mut removed, &mut bytes)?
        {
            full = true;
        }

        if purged_fact == state.durable_seq
            && purged_control == state.control_seq
            && removed < 512
            && !full
        {
            let pages_left: bool = transaction
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM session_index_pages WHERE session_id=?1)",
                    [&id_str],
                    |row| row.get(0),
                )
                .map_err(sql_error)?;
            if !pages_left {
                let header = session_log::read_header_json(transaction, &id)?;
                let header_bytes = i64::try_from(header.len()).unwrap_or(MAXIMUM_BATCH_PAYLOAD)
                    + edge_payload_bytes(transaction, &id_str, "header", 0)?;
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
                    let header_source = ref_source_key(&id_str, "header", 0)?;
                    let (src_lower, src_upper) = ref_source_session_bounds(&id_str);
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
                    let deleted_edges = transaction
                        .prepare_cached("DELETE FROM reference_edges WHERE source_key=?1")
                        .map_err(sql_error)?
                        .execute([&header_source])
                        .map_err(sql_error)?;
                    if deleted_edges as u64 != expected {
                        return Err(StoreError::Corrupt(
                            "extra reference edges on the selected record".into(),
                        ));
                    }
                    transaction
                        .execute("DELETE FROM sessions WHERE session_id=?1", [&id_str])
                        .map_err(sql_error)?;
                    transaction
                        .execute(
                            "INSERT OR IGNORE INTO store_records (record_key, payload)
                             VALUES (?1, ?2)",
                            params![fr_key(&id_str, 0), operation],
                        )
                        .map_err(sql_error)?;
                    bytes += header_bytes;
                    removed += 1;
                }
            }
        }

        if full || removed == 512 {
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
