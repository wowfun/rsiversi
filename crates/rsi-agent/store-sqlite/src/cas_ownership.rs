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

pub(super) fn available(connection: &Connection, hash: &str) -> Result<()> {
    let deleting = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM store_records WHERE substr(record_key, 1, 3) = 'cd:' AND json_extract(payload, '$.sha') = ?1 AND json_extract(payload, '$.st') = 'deleting')",
            [hash],
            |row| row.get::<_, bool>(0),
        )
        .map_err(sql_error)?;
    if deleting {
        return Err(StoreError::ReadCapacity);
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
