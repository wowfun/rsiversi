//! Explicit one-hash GC. The operation identity never authorizes a later generation.
use super::catalog_records::{
    CasDeletionRecord, MAXIMUM_RECORD_PAYLOAD_BYTES, cd_key, ref_target_cas,
};
use super::{
    CasObjectRef, Connection, OptionalExtension, Result, SqliteStore, StoreError, bounded_text,
    cas, cas_ownership, decode_u64, params, sql_error, sqlite_u64,
};
use rsi_agent_store_protocol::{CasGcReceipt, CasGcTarget, MaintenanceOperationId};

// Unary + removes column affinity without changing the digest. Matching the
// JSON expression's affinity lets SQLite seek cas_deletions_by_target.
pub(super) const PREVIEW_SQL: &str = "SELECT sha256, byte_len, generation FROM cas_objects
     WHERE NOT EXISTS(
        SELECT 1 FROM reference_edges WHERE target_key = '1:' || sha256
     ) AND NOT EXISTS(
        SELECT 1 FROM store_records d
        WHERE substr(d.record_key, 1, 3) = 'cd:'
          AND json_extract(d.payload, '$.sha') = +cas_objects.sha256
          AND json_extract(d.payload, '$.st') = 'deleting'
     )
     ORDER BY sha256 LIMIT ?1";

fn status(connection: &Connection, operation: &str) -> Result<Option<CasGcReceipt>> {
    let key = cd_key(operation);
    connection
        .query_row(
            "SELECT CASE WHEN octet_length(payload) <= ?2 THEN payload END
             FROM store_records WHERE record_key = ?1",
            params![
                key,
                i64::try_from(MAXIMUM_RECORD_PAYLOAD_BYTES).expect("bounded CAS deletion")
            ],
            |row| {
                Ok(CasDeletionRecord::decode(
                    super::text::optional_borrowed_text(row, 0, MAXIMUM_RECORD_PAYLOAD_BYTES)?,
                ))
            },
        )
        .optional()
        .map_err(sql_error)?
        .transpose()?
        .map(|record| {
            let object = CasObjectRef {
                sha256: record.sha,
                byte_len: record.len,
            };
            object.validate()?;
            Ok(CasGcReceipt {
                operation_id: MaintenanceOperationId::new(operation)
                    .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                target: CasGcTarget {
                    object,
                    generation: record.generation,
                },
                complete: record.st == "deleted",
            })
        })
        .transpose()
}

fn check_publication(transaction: &Connection, target: &CasGcTarget) -> Result<()> {
    cas_ownership::available(transaction, &target.object.sha256)?;
    let current = transaction
        .query_row(
            "SELECT byte_len,generation FROM cas_objects WHERE sha256=?1",
            [&target.object.sha256],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()
        .map_err(sql_error)?
        .ok_or_else(|| StoreError::NotFound(target.object.sha256.clone()))?;
    if decode_u64("CAS bytes", current.0)? != target.object.byte_len
        || decode_u64("CAS generation", current.1)? != target.generation
    {
        return Err(StoreError::Invalid("CAS publication changed".into()));
    }
    let target_key = ref_target_cas(&target.object.sha256);
    let referenced = transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM reference_edges WHERE target_key=?1)",
            [&target_key],
            |row| row.get::<_, bool>(0),
        )
        .map_err(sql_error)?;
    if referenced {
        return Err(StoreError::Invalid("CAS object is referenced".into()));
    }
    Ok(())
}

fn write_status(connection: &Connection, receipt: &CasGcReceipt) -> Result<()> {
    let record = CasDeletionRecord {
        sha: receipt.target.object.sha256.clone(),
        len: receipt.target.object.byte_len,
        generation: receipt.target.generation,
        st: if receipt.complete {
            "deleted"
        } else {
            "deleting"
        }
        .into(),
    };
    let sql = if receipt.complete {
        "UPDATE store_records SET payload=?2 WHERE record_key=?1"
    } else {
        "INSERT INTO store_records(record_key,payload) VALUES(?1,?2)"
    };
    if connection
        .execute(
            sql,
            params![cd_key(receipt.operation_id.as_str()), record.encode()?],
        )
        .map_err(sql_error)?
        != 1
    {
        return Err(StoreError::Corrupt("missing CAS deletion receipt".into()));
    }
    Ok(())
}

impl SqliteStore {
    pub(super) async fn gc_status(&self, operation: &str) -> Result<Option<CasGcReceipt>> {
        MaintenanceOperationId::validate_str(operation)?;
        let operation = operation.to_owned();
        self.with_reader(move |connection| status(connection, &operation))
            .await
    }
    pub(super) async fn gc_preview(&self, limit: usize) -> Result<Vec<CasGcTarget>> {
        if !(1..=256).contains(&limit) {
            return Err(StoreError::Invalid(
                "CAS preview limit must be 1..=256".into(),
            ));
        }
        self.validate_references().await?;
        self.with_reader(move |connection| {
            let mut statement = connection.prepare_cached(PREVIEW_SQL).map_err(sql_error)?;
            let mut rows = statement
                .query([i64::try_from(limit).expect("bounded CAS preview limit")])
                .map_err(sql_error)?;
            let mut targets = Vec::new();
            while let Some(row) = rows.next().map_err(sql_error)? {
                let target = CasGcTarget {
                    object: CasObjectRef {
                        sha256: bounded_text(row, 0, 64).map_err(sql_error)?,
                        byte_len: decode_u64("CAS length", row.get(1).map_err(sql_error)?)?,
                    },
                    generation: decode_u64("CAS generation", row.get(2).map_err(sql_error)?)?,
                };
                target.validate()?;
                targets.push(target);
            }
            Ok(targets)
        })
        .await
    }

    pub(super) async fn gc_collect(
        &self,
        operation: &str,
        target: CasGcTarget,
    ) -> Result<CasGcReceipt> {
        let operation_id = MaintenanceOperationId::new(operation)?;
        target.validate()?;
        let store = self.clone();
        // One task owns the receipt, namespace and per-hash guard even after waiter loss.
        tokio::spawn(async move {
            store
                .gc_owned(CasGcReceipt {
                    operation_id,
                    target,
                    complete: false,
                })
                .await
        })
        .await
        .map_err(|e| StoreError::Io(format!("CAS collection completion unknown: {e}")))?
    }

    async fn gc_owned(&self, receipt: CasGcReceipt) -> Result<CasGcReceipt> {
        let owner = self.inner.clone();
        let (receipt, _ownership) = self
            .with_writer(move |connection| {
                let audit = owner.track_references(connection)?;
                let transaction = crate::begin_write(connection)?;
                let previous = status(&transaction, receipt.operation_id.as_str())?;
                let fresh = previous.is_none();
                if let Some(previous) = previous {
                    if previous.target != receipt.target {
                        return Err(StoreError::Invalid("CAS collection identity reused".into()));
                    }
                    if previous.complete {
                        return Ok((previous, None));
                    }
                }
                let ownership = owner
                    .cas_ownership
                    .acquire(&receipt.target.object.sha256, true)?;
                if fresh {
                    audit.ensure(&owner, &transaction)?;
                    check_publication(&transaction, &receipt.target)?;
                    write_status(&transaction, &receipt)?;
                    transaction.commit().map_err(sql_error)?;
                }
                Ok((receipt, Some(ownership)))
            })
            .await?;
        if receipt.complete {
            return Ok(receipt);
        }

        let owner = self.inner.clone();
        let mut receipt = self
            .with_cas(move || {
                let object = &receipt.target.object;
                owner.verified_cas.evict(&object.sha256);
                cas::remove_cas(&owner.cas_dir, object)?;
                Ok(receipt)
            })
            .await?;
        self.with_writer(move |connection| {
            let transaction = crate::begin_write(connection)?;
            let target = &receipt.target;
            let deleted = transaction
                .execute(
                    "DELETE FROM cas_objects WHERE sha256=?1 AND byte_len=?2 AND generation=?3",
                    params![
                        target.object.sha256,
                        sqlite_u64("CAS bytes", target.object.byte_len)?,
                        sqlite_u64("CAS generation", target.generation)?
                    ],
                )
                .map_err(sql_error)?;
            if deleted != 1 {
                return Err(StoreError::Corrupt(
                    "CAS deletion publication changed".into(),
                ));
            }
            receipt.complete = true;
            write_status(&transaction, &receipt)?;
            transaction.commit().map_err(sql_error)?;
            Ok(receipt)
        })
        .await
    }
}
