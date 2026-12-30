//! Bounded per-hash ownership shared by publication, readers and collection.
use super::{Arc, BTreeMap, Connection, Mutex, Result, StoreError, sql_error};
use std::sync::Weak;
#[derive(Default)]
pub(super) struct Ownership(Mutex<BTreeMap<String, Weak<Lease>>>);

pub(super) struct Lease {
    exclusive: bool,
}

impl Ownership {
    pub(super) fn acquire(&self, hash: &str, exclusive: bool) -> Result<Arc<Lease>> {
        let mut entries = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(lease) = entries.get(hash).and_then(Weak::upgrade) {
            return if exclusive || lease.exclusive {
                Err(StoreError::ReadCapacity)
            } else {
                Ok(lease)
            };
        }
        entries.retain(|_, lease| lease.strong_count() != 0);
        if entries.len() == 1024 {
            return Err(StoreError::ReadCapacity);
        }
        let lease = Arc::new(Lease { exclusive });
        entries.insert(hash.into(), Arc::downgrade(&lease));
        Ok(lease)
    }
}

// Start with the requested digest so a pending unlink blocks even an absent
// publication. Both index lookups use that row without replanning on each bind.
pub(super) const PUBLICATION_SQL: &str = "SELECT EXISTS(
         SELECT 1 FROM store_records
         WHERE substr(record_key,1,3) = 'cd:'
           AND json_extract(payload,'$.sha') = digest
           AND json_extract(payload,'$.st') = 'deleting'
     ), byte_len, generation
     FROM (SELECT ?1 AS digest)
     LEFT JOIN cas_objects ON sha256 = digest";

// Unary + on the parameter keeps the expression-index seek reusable across hashes.
pub(super) const REGISTER_SQL: &str = "INSERT INTO cas_objects (sha256, byte_len, generation)
     VALUES (?1, ?2, (
         SELECT COALESCE(MAX(json_extract(payload, '$.gen')), 0) + 1
         FROM store_records
         WHERE substr(record_key,1,3) = 'cd:' AND json_extract(payload,'$.sha') = +?1
     )) ON CONFLICT(sha256) DO NOTHING";

pub(super) fn publication(connection: &Connection, hash: &str) -> Result<Option<(u64, u64)>> {
    let (deleting, bytes, generation) = connection
        .prepare_cached(PUBLICATION_SQL)
        .and_then(|mut statement| {
            statement.query_row([hash], |row| {
                Ok((
                    row.get::<_, bool>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            })
        })
        .map_err(sql_error)?;
    if deleting {
        return Err(StoreError::ReadCapacity);
    }
    match bytes.zip(generation) {
        Some((bytes, generation)) => Ok(Some((
            super::decode_u64("CAS byte length", bytes)?,
            super::decode_u64("CAS generation", generation)?,
        ))),
        None => Ok(None),
    }
}

pub(super) fn require_publication(connection: &Connection, hash: &str, length: u64) -> Result<()> {
    let (bytes, _) =
        publication(connection, hash)?.ok_or_else(|| StoreError::NotFound(hash.to_owned()))?;
    if bytes != length {
        return Err(StoreError::Corrupt(
            "CAS reference disagrees with SQLite metadata".into(),
        ));
    }
    Ok(())
}

#[test]
fn shared_lease_blocks_collection_until_its_last_holder_exits() {
    let owners = Ownership::default();
    let a = owners.acquire("a", false).unwrap();
    let b = owners.acquire("a", false).unwrap();
    assert!(Arc::ptr_eq(&a, &b));
    drop(a);
    assert!(matches!(
        owners.acquire("a", true),
        Err(StoreError::ReadCapacity)
    ));
    drop(b);
    let deleting = owners.acquire("a", true).unwrap();
    for exclusive in [false, true] {
        assert!(matches!(
            owners.acquire("a", exclusive),
            Err(StoreError::ReadCapacity)
        ));
    }
    drop(deleting);
    owners.acquire("a", false).unwrap();
}

#[test]
fn full_lease_table_admits_readers_and_reclaims_expired_hashes() {
    let owners = Ownership::default();
    let mut active: Vec<_> = (0..1024)
        .map(|id| owners.acquire(&id.to_string(), false).unwrap())
        .collect();
    assert!(matches!(
        owners.acquire("next", false),
        Err(StoreError::ReadCapacity)
    ));
    owners.acquire("0", false).unwrap();
    active.pop();
    owners.acquire("next", true).unwrap();
}
