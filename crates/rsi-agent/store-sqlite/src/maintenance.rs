//! Bounded explicit retirement transactions. Live-owner policy belongs to Session.

use super::session_index_pages::{
    PagedIndexCache, visit_control_metas_forward, visit_fact_metas_forward,
};
use super::session_log;
use super::{
    BTreeSet, Connection, Digest, MAXIMUM_STORE_CONTROL_PAGE_BYTES, OptionalExtension, Path,
    Result, SessionId, Sha256, SqliteStore, StoreError, Transaction, TransactionBehavior,
    async_trait, bounded_text, decode_u64, filesystem, params, read_session_header_row,
    reference_index, sql_error, sqlite_u64,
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
        table: &'static str,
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
        let after = after.unwrap_or("").to_owned();
        self.with_reader(move |connection| {
            let mut statement = connection
                .prepare(&format!(
                    "SELECT operation_id FROM {table} WHERE {predicate} AND operation_id>?1 ORDER BY operation_id LIMIT ?2"
                ))
                .map_err(sql_error)?;
            let mut rows = statement
                .query(params![
                    after,
                    i64::try_from(limit).expect("bounded pending operation page")
                ])
                .map_err(sql_error)?;
            let mut ids = Vec::new();
            while let Some(row) = rows.next().map_err(sql_error)? {
                let id = bounded_text(row, 0, 256).map_err(sql_error)?;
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
                    "SELECT EXISTS(SELECT 1 FROM session_tombstones WHERE session_id=?1)",
                    [id.as_str()],
                    |row| row.get(0),
                )
                .map_err(sql_error)?;
            (0_i64, retired)
        } else {
            connection
                .query_row(
                    "SELECT control_seq, EXISTS(SELECT 1 FROM session_tombstones WHERE session_id=?1)
                     FROM sessions WHERE session_id=?1",
                    [id.as_str()],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?)),
                )
                .map_err(sql_error)?
        };
        if fact_seq != target.fact_seq
            || decode_u64("control tail", control)? != target.control_seq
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
                    "SELECT EXISTS(SELECT 1 FROM active_activations WHERE session_id=?1)
                         OR EXISTS(SELECT 1 FROM open_turns WHERE session_id=?1)
                         OR EXISTS(SELECT 1 FROM pending_messages WHERE session_id=?1)
                         OR EXISTS(SELECT 1 FROM active_programs WHERE session_id=?1)",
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
        let mut statement = connection
            .prepare(
                "SELECT DISTINCT session_id FROM reference_edges
                 WHERE target_kind='session' AND target_id=?1 ORDER BY session_id",
            )
            .map_err(sql_error)?;
        let mut rows = statement.query([id.as_str()]).map_err(sql_error)?;
        while let Some(row) = rows.next().map_err(sql_error)? {
            let source = SessionId::new(bounded_text(row, 0, 256).map_err(sql_error)?)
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

pub(super) fn operation_locations(
    connection: &Connection,
    request: &PurgeRequest,
) -> Result<Vec<ExecutionLocation>> {
    let (encoded, expected) = connection
        .query_row(
            "SELECT locations_json,locations_sha256 FROM purge_operations WHERE operation_id=?1",
            [request.operation_id.as_str()],
            |row| Ok((bounded_text(row, 0, 256 * 1024)?, bounded_text(row, 1, 64)?)),
        )
        .map_err(sql_error)?;
    if location_digest(request, &encoded)? != expected {
        return Err(StoreError::Corrupt(
            "purge location binding digest differs".into(),
        ));
    }
    let locations: Vec<ExecutionLocation> =
        serde_json::from_str(&encoded).map_err(|error| StoreError::Corrupt(error.to_string()))?;
    if locations.len() != request.targets.len() {
        return Err(StoreError::Corrupt(
            "purge location binding count differs".into(),
        ));
    }
    Ok(locations)
}

fn receipt(connection: &Connection, operation: &str) -> Result<Option<PurgeReceipt>> {
    let row = connection
        .query_row(
            "SELECT complete,deleted_records,deleted_payload_bytes
             FROM purge_operations WHERE operation_id=?1",
            [operation],
            |row| {
                Ok((
                    row.get::<_, bool>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()
        .map_err(sql_error)?;
    row.map(|(complete, records, bytes)| {
        Ok(PurgeReceipt {
            operation_id: MaintenanceOperationId::new(operation)
                .map_err(|error| StoreError::Corrupt(error.to_string()))?,
            complete,
            deleted_records: decode_u64("purge records", records)?,
            deleted_payload_bytes: decode_u64("purge bytes", bytes)?,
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
    let encoded = connection
        .query_row(
            "SELECT request_json FROM purge_operations WHERE operation_id=?1",
            [operation],
            |row| bounded_text(row, 0, 256 * 1024),
        )
        .optional()
        .map_err(sql_error)?;
    encoded
        .map(|encoded| {
            let request: PurgeRequest =
                serde_json::from_str(&encoded).map_err(|e| StoreError::Corrupt(e.to_string()))?;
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
        self.pending_operations(after, limit, "purge_operations", "complete=0")
            .await
    }
    async fn pending_cas_collections(
        &self,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        self.pending_operations(after, limit, "cas_deletions", "state='deleting'")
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
                transaction
                    .execute(
                        "INSERT INTO purge_operations(operation_id,request_json,locations_json,locations_sha256,complete,deleted_records,deleted_payload_bytes)
                         VALUES(?1,?2,?3,?4,0,0,0)",
                        params![request.operation_id.as_str(), json, locations, digest],
                    )
                    .map_err(sql_error)?;
                for target in &request.targets {
                    transaction
                        .execute(
                            "INSERT INTO session_tombstones(session_id,operation_id,state,purged_fact_seq,purged_control_seq)
                             VALUES(?1,?2,'retiring',0,0)",
                            params![target.session_id.as_str(), request.operation_id.as_str()],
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
                let complete = transaction
                    .query_row(
                        "SELECT complete FROM purge_operations WHERE operation_id=?1",
                        [&phase1_op],
                        |row| row.get::<_, bool>(0),
                    )
                    .optional()
                    .map_err(sql_error)?
                    .ok_or_else(|| StoreError::NotFound(phase1_op.clone()))?;
                reference_index::validate_retirement_bindings(&transaction, Some(&phase1_op))?;
                if complete {
                    return Ok(None);
                }

                let has_sessions: bool = transaction
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sessions WHERE session_id IN (SELECT session_id FROM session_tombstones WHERE operation_id=?1))",
                        [&phase1_op],
                        |row| row.get(0),
                    )
                    .map_err(sql_error)?;

                let (records, bytes) = if has_sessions {
                    delete_batch(&owner.root, &transaction, &phase1_op)?
                } else {
                    (0, 0)
                };

                let pending_files = session_log::pending_reclamations(&transaction, Some(&phase1_op))?;
                let remaining_sessions: bool = transaction
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sessions WHERE session_id IN (SELECT session_id FROM session_tombstones WHERE operation_id=?1))",
                        [&phase1_op],
                        |row| row.get(0),
                    )
                    .map_err(sql_error)?;

                let settled_without_files = !remaining_sessions && pending_files.is_empty();
                transaction
                    .execute(
                        "UPDATE purge_operations
                         SET complete=?2, deleted_records=deleted_records+?3, deleted_payload_bytes=deleted_payload_bytes+?4
                         WHERE operation_id=?1",
                        params![phase1_op, settled_without_files, records, bytes],
                    )
                    .map_err(sql_error)?;
                if settled_without_files {
                    transaction
                        .execute(
                            "UPDATE session_tombstones SET state='purged' WHERE operation_id=?1",
                            [&phase1_op],
                        )
                        .map_err(sql_error)?;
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
                    let mut acknowledge = transaction.prepare_cached(
                        "DELETE FROM pending_file_reclamations
                         WHERE session_id=?1 AND ckpt_gen=?2 AND operation_id=?3"
                    ).map_err(sql_error)?;
                    for (session_id, generation) in pending_files {
                        acknowledge.execute(params![session_id.as_str(), sqlite_u64("ckpt_gen", generation)?, phase3_op])
                            .map_err(sql_error)?;
                    }
                }
                let still_remaining: bool = transaction
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sessions WHERE session_id IN (SELECT session_id FROM session_tombstones WHERE operation_id=?1))
                             OR EXISTS(SELECT 1 FROM pending_file_reclamations WHERE operation_id=?1)",
                        [&phase3_op],
                        |row| row.get(0),
                    )
                    .map_err(sql_error)?;
                if !still_remaining {
                    transaction
                        .execute(
                            "UPDATE purge_operations SET complete=1 WHERE operation_id=?1",
                            [&phase3_op],
                        )
                        .map_err(sql_error)?;
                    transaction
                        .execute(
                            "UPDATE session_tombstones SET state='purged' WHERE operation_id=?1",
                            [&phase3_op],
                        )
                        .map_err(sql_error)?;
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

const MAXIMUM_BATCH_PAYLOAD: i64 = 64 * 1024 * 1024 + 256 + 2 * 64;

const ACTIVE_SECONDARY_TABLES: &[(&str, &str)] = &[
    ("domain_heads", "domain_id"),
    ("pending_messages", "message_id"),
    ("active_programs", "run_id"),
    ("active_activations", ""),
    ("open_turns", "turn_id"),
    ("agent_nodes", ""),
    ("session_index_pages", "page_seq"),
];

fn edge_payload_bytes(
    transaction: &Transaction<'_>,
    session: &str,
    stream: &str,
    seq: u64,
) -> Result<i64> {
    transaction
        .prepare_cached(
            "SELECT COALESCE(SUM(length(CAST(session_id AS BLOB))+length(stream)+length(target_kind)+length(CAST(target_id AS BLOB))),0)
             FROM reference_edges WHERE session_id=?1 AND stream=?2 AND seq=?3",
        )
        .map_err(sql_error)?
        .query_row(
            params![session, stream, sqlite_u64("reference sequence", seq)?],
            |row| row.get(0),
        )
        .map_err(sql_error)
}

/// Authoritative secondary-table selection query shared between `delete_batch` and query-plan tests.
pub(super) fn secondary_deletion_sql(table: &str, subkey: &str, len_expr: &str) -> String {
    if table == "session_index_pages" {
        format!(
            "SELECT session_id, {subkey}, {len_expr} FROM {table}
             WHERE session_id IN (
                 SELECT t.session_id FROM session_tombstones t
                 JOIN sessions s ON s.session_id = t.session_id
                 WHERE t.operation_id=?1 AND t.state='retiring'
                   AND t.purged_fact_seq = s.durable_seq
                   AND t.purged_control_seq = s.control_seq
             )
             LIMIT ?2"
        )
    } else if subkey.is_empty() {
        format!(
            "SELECT session_id, '', {len_expr} FROM {table}
             WHERE session_id IN (SELECT session_id FROM session_tombstones WHERE operation_id=?1 AND state='retiring')
             LIMIT ?2"
        )
    } else {
        format!(
            "SELECT session_id, {subkey}, {len_expr} FROM {table}
             WHERE session_id IN (SELECT session_id FROM session_tombstones WHERE operation_id=?1 AND state='retiring')
             LIMIT ?2"
        )
    }
}

enum SubkeyValue {
    None,
    Text(String),
    Int(i64),
}

fn drain_secondary_table(
    transaction: &Transaction<'_>,
    operation: &str,
    table: &str,
    subkey: &str,
    removed: &mut i64,
    bytes: &mut i64,
) -> Result<bool> {
    if *removed >= 512 {
        return Ok(true);
    }
    let len_expr = payload_expression(transaction, table)?;
    let select_sql = secondary_deletion_sql(table, subkey, &len_expr);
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
        let skey = if subkey.is_empty() {
            SubkeyValue::None
        } else if subkey == "page_seq" {
            let v: i64 = row.get(1).map_err(sql_error)?;
            let _ = decode_u64("page_seq", v)?;
            SubkeyValue::Int(v)
        } else {
            SubkeyValue::Text(bounded_text(row, 1, 256).map_err(sql_error)?)
        };
        keys.push((sid, skey));
        *bytes += row_len;
        *removed += 1;
    }
    drop(rows);
    drop(stmt);
    if !keys.is_empty() {
        let delete_sql = if subkey.is_empty() {
            format!("DELETE FROM {table} WHERE session_id=?1")
        } else {
            format!("DELETE FROM {table} WHERE session_id=?1 AND {subkey}=?2")
        };
        let mut del = transaction.prepare(&delete_sql).map_err(sql_error)?;
        for (sid, skey) in keys {
            match skey {
                SubkeyValue::None => {
                    del.execute([sid]).map_err(sql_error)?;
                }
                SubkeyValue::Text(val) => {
                    del.execute(params![sid, val]).map_err(sql_error)?;
                }
                SubkeyValue::Int(val) => {
                    del.execute(params![sid, val]).map_err(sql_error)?;
                }
            }
        }
    }
    Ok(full || *removed == 512)
}

#[allow(clippy::too_many_lines)]
fn delete_batch(root: &Path, transaction: &Transaction<'_>, operation: &str) -> Result<(i64, i64)> {
    let mut removed = 0_i64;
    let mut bytes = 0_i64;

    for &(table, subkey) in ACTIVE_SECONDARY_TABLES {
        if drain_secondary_table(
            transaction,
            operation,
            table,
            subkey,
            &mut removed,
            &mut bytes,
        )? {
            return Ok((removed, bytes));
        }
    }

    let targets: Vec<(String, i64, i64, i64, Option<i64>)> = {
        let mut stmt = transaction
            .prepare(
                "SELECT t.session_id, t.purged_fact_seq, t.purged_control_seq, s.ckpt_gen, s.ckpt_encoded_bytes
                 FROM session_tombstones t
                 JOIN sessions s ON s.session_id = t.session_id
                 WHERE t.operation_id=?1 AND t.state='retiring'
                 ORDER BY t.session_id",
            )
            .map_err(sql_error)?;
        let mapped = stmt
            .query_map([operation], |row| {
                Ok((
                    bounded_text(row, 0, 256)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .map_err(sql_error)?;
        mapped
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql_error)?
    };

    let mut full = false;
    for (id_str, purged_fact_i64, purged_control_i64, ckpt_gen_i64, ckpt_encoded_opt) in targets {
        let id = SessionId::new(&id_str).map_err(|e| StoreError::Corrupt(e.to_string()))?;
        let mut purged_fact = decode_u64("purged Fact cursor", purged_fact_i64)?;
        let mut purged_control = decode_u64("purged control cursor", purged_control_i64)?;
        let ckpt_gen = decode_u64("checkpoint generation", ckpt_gen_i64)?;
        if ckpt_gen > 0 && removed < 512 && !full {
            let ckpt_encoded = decode_u64(
                "checkpoint encoded bytes",
                ckpt_encoded_opt.ok_or_else(|| {
                    StoreError::Corrupt("nonzero checkpoint generation lacks encoded bytes".into())
                })?,
            )?;
            let ckpt_bytes = i64::try_from(ckpt_encoded)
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
                transaction
                    .execute(
                        "UPDATE sessions
                         SET ckpt_gen=0, ckpt_header_fingerprint=NULL, ckpt_through_seq=NULL,
                             ckpt_encoded_bytes=NULL,
                             ckpt_uncompressed_bytes=NULL
                         WHERE session_id=?1",
                        [&id_str],
                    )
                    .map_err(sql_error)?;
                transaction
                    .execute(
                        "INSERT OR IGNORE INTO pending_file_reclamations
                            (session_id, ckpt_gen, operation_id)
                         VALUES (?1, ?2, ?3)",
                        params![
                            &id_str,
                            sqlite_u64("checkpoint generation", ckpt_gen)?,
                            operation,
                        ],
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
                    let deleted_edges = transaction
                        .prepare_cached(
                            "DELETE FROM reference_edges WHERE session_id=?1 AND stream='fact' AND seq=?2",
                        )
                        .map_err(sql_error)?
                        .execute(params![&id_str, sqlite_u64("Fact sequence", seq)?])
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
                    let deleted_edges = transaction
                        .prepare_cached(
                            "DELETE FROM reference_edges WHERE session_id=?1 AND stream='control' AND seq=?2",
                        )
                        .map_err(sql_error)?
                        .execute(params![&id_str, sqlite_u64("control sequence", seq)?])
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

        transaction
            .execute(
                "UPDATE session_tombstones SET purged_fact_seq=?2, purged_control_seq=?3 WHERE session_id=?1",
                params![
                    &id_str,
                    sqlite_u64("purged Fact cursor", purged_fact)?,
                    sqlite_u64("purged control cursor", purged_control)?,
                ],
            )
            .map_err(sql_error)?;

        if purged_fact == state.durable_seq
            && purged_control == state.control_seq
            && removed < 512
            && !full
            && drain_secondary_table(
                transaction,
                operation,
                "session_index_pages",
                "page_seq",
                &mut removed,
                &mut bytes,
            )?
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
                    let extra: bool = transaction
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM reference_edges WHERE session_id=?1 AND (stream!='header' OR seq!=0))",
                            [&id_str],
                            |row| row.get(0),
                        )
                        .map_err(sql_error)?;
                    if extra {
                        return Err(StoreError::Corrupt(
                            "extra retiring reference coverage".into(),
                        ));
                    }
                    let deleted_edges = transaction
                        .prepare_cached(
                            "DELETE FROM reference_edges WHERE session_id=?1 AND stream='header' AND seq=0",
                        )
                        .map_err(sql_error)?
                        .execute([&id_str])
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
                            "INSERT OR IGNORE INTO pending_file_reclamations
                                (session_id, ckpt_gen, operation_id)
                             VALUES (?1, 0, ?2)",
                            params![&id_str, operation],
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

fn payload_expression(connection: &Connection, table: &str) -> Result<String> {
    let mut statement = connection
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(sql_error)?;
    let columns = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(1)?, row.get::<_, String>(2)?))
        })
        .map_err(sql_error)?;
    let mut lengths = Vec::new();
    for column in columns {
        let (name, kind) = column.map_err(sql_error)?;
        if matches!(kind.as_str(), "TEXT" | "BLOB") {
            lengths.push(format!(
                "COALESCE(length(CAST({table}.\"{name}\" AS BLOB)),0)"
            ));
        }
    }
    Ok(if lengths.is_empty() {
        "0".into()
    } else {
        lengths.join("+")
    })
}
