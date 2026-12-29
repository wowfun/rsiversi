use crate::schema::PendingRecord;
use crate::{Change, ChangeEvent, Domain, Record, Snapshot, StorageError, queue::Operation};
use rsi_storage::Address;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    marker::PhantomData,
    sync::Arc,
};

type Result<T> = std::result::Result<T, StorageError>;

/// Handle to one declared typed table. Records are immutable shared values.
#[derive(Debug)]
pub struct Table<T> {
    pub(crate) domain: Domain,
    pub(crate) address: Address,
    pub(crate) marker: PhantomData<fn() -> T>,
}

impl<T> Clone for Table<T> {
    fn clone(&self) -> Self {
        Self {
            domain: self.domain.clone(),
            address: self.address.clone(),
            marker: PhantomData,
        }
    }
}

impl<T: Serialize + Send + Sync + 'static> Table<T> {
    /// Reads the current committed value without copying or performing I/O.
    pub fn get(&self, key: &str) -> Result<Option<Arc<T>>> {
        let snapshot = self.domain.snapshot()?;
        rsi_storage::validate_key(key)?;
        snapshot
            .table_record(self.address.table(), key)
            .map(Record::get)
            .transpose()
    }
    /// Takes an immutable stable snapshot of this table.
    ///
    /// # Panics
    /// Panics if the internal declaration-to-snapshot invariant is broken.
    pub fn snapshot(&self) -> Result<TableSnapshot<T>> {
        Ok(self.view(&self.domain.snapshot()?))
    }
    /// Atomically reads this table and the Domain revision and subscribes to later changes.
    ///
    /// # Panics
    /// Panics if the internal declaration-to-snapshot invariant is broken.
    pub fn snapshot_and_subscribe(
        &self,
    ) -> Result<(
        TableSnapshot<T>,
        u64,
        tokio::sync::broadcast::Receiver<ChangeEvent>,
    )> {
        let (snapshot, changes) = self.domain.snapshot_and_subscribe()?;
        Ok((self.view(&snapshot), snapshot.revision(), changes))
    }
    fn view(&self, snapshot: &Snapshot) -> TableSnapshot<T> {
        TableSnapshot {
            records: snapshot
                .tables
                .get(self.address.table())
                .cloned()
                .expect("declared table"),
            marker: PhantomData,
        }
    }
    /// Replaces a record through the queue, sharing a supplied immutable value.
    pub async fn put(&self, key: &str, value: impl Into<Arc<T>>) -> Result<()> {
        let admission = self.domain.authority.admit().await?;
        self.domain
            .authority
            .submit(
                Operation::Changes(vec![self.put_change(key, value)?]),
                admission,
            )
            .await?;
        Ok(())
    }
    /// Removes an existing record; a missing key causes no write or event.
    pub async fn delete(&self, key: &str) -> Result<bool> {
        let admission = self.domain.authority.admit().await?;
        let operation = Operation::Changes(vec![self.delete_change(key)?]);
        let receipt = self.domain.authority.submit(operation, admission).await?;
        Ok(receipt.changed != 0)
    }
    /// Removes distinct present keys in one queue slot.
    pub async fn delete_many<'a>(&self, keys: impl IntoIterator<Item = &'a str>) -> Result<usize> {
        let admission = self.domain.authority.admit().await?;
        let mut distinct = BTreeSet::new();
        for key in keys {
            distinct.insert(self.address.with_key(key)?);
            self.domain.spec().admit_batch_size(distinct.len())?;
        }
        Ok(self
            .domain
            .authority
            .submit(
                Operation::Changes(distinct.into_iter().map(Change::delete).collect()),
                admission,
            )
            .await?
            .changed)
    }
    /// Transforms the value current at this operation's queue slot.
    /// The callback is synchronous and pure; missing records reject.
    ///
    /// # Panics
    /// Panics if an acknowledged update lacks its committed record.
    pub async fn update(
        &self,
        key: &str,
        transform: impl FnOnce(&T) -> Result<T> + Send + 'static,
    ) -> Result<Arc<T>> {
        let admission = self.domain.authority.admit().await?;
        let operation = Operation::Update(
            self.address.with_key(key)?,
            Box::new(move |current: &Record| {
                PendingRecord::new(Arc::new(transform(current.declared_value())?))
            }),
        );
        self.domain
            .authority
            .submit(operation, admission)
            .await?
            .value
            .expect("update returns its committed record")
            .get()
    }
    /// Creates a typed batch change, sharing a supplied immutable record.
    pub fn put_change(&self, key: &str, value: impl Into<Arc<T>>) -> Result<Change> {
        Change::put_shared(self.address.with_key(key)?, value.into())
    }
    /// Creates a deletion for a multi-table atomic batch.
    pub fn delete_change(&self, key: &str) -> Result<Change> {
        Ok(Change::delete(self.address.with_key(key)?))
    }
}

/// Shared immutable table view; iteration remains stable across later commits.
#[derive(Debug)]
pub struct TableSnapshot<T> {
    records: Arc<BTreeMap<String, Record>>,
    marker: PhantomData<fn() -> T>,
}

impl<T> Clone for TableSnapshot<T> {
    fn clone(&self) -> Self {
        Self {
            records: Arc::clone(&self.records),
            marker: PhantomData,
        }
    }
}

impl<T: Send + Sync + 'static> TableSnapshot<T> {
    /// Borrows the committed value for this exact key at the snapshot revision.
    ///
    /// # Panics
    /// Panics if an internal record does not match its declared table codec.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&T> {
        self.records.get(key).map(Record::declared_value)
    }

    /// Borrows keys and values from this stable table.
    ///
    /// # Panics
    /// Panics if an internal record does not match its declared table codec.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &T)> {
        self.records
            .iter()
            .map(|(key, record)| (key.as_str(), record.declared_value()))
    }
    /// Shares individual values without retaining the table's key map.
    ///
    /// # Panics
    /// Panics if an internal record does not match its declared table codec.
    pub fn shared_entries(&self) -> impl Iterator<Item = (&str, Arc<T>)> {
        self.records
            .iter()
            .map(|(key, record)| (key.as_str(), record.get().expect("declared table codec")))
    }
    /// Stable key iteration without constructing typed value handles.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.records.keys().map(String::as_str)
    }
    /// Number of records in this table snapshot.
    pub fn len(&self) -> usize {
        self.records.len()
    }
    /// Whether the table contains no records.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

/// Handle to the declared typed global. Absence remains distinct from a stored null.
#[derive(Debug)]
pub struct Global<T> {
    pub(crate) domain: Domain,
    pub(crate) marker: PhantomData<fn() -> T>,
}

impl<T> Clone for Global<T> {
    fn clone(&self) -> Self {
        Self {
            domain: self.domain.clone(),
            marker: PhantomData,
        }
    }
}

impl<T: Serialize + Send + Sync + 'static> Global<T> {
    /// Reads the written global or None before the first set.
    pub fn get(&self) -> Result<Option<Arc<T>>> {
        self.domain.snapshot()?.get(&Address::global())
    }
    /// Replaces the global through the same queue as table writes and returns
    /// the shared committed value for publishing an associated consumer cache.
    pub async fn set(&self, value: T) -> Result<Arc<T>> {
        let admission = self.domain.authority.admit().await?;
        self.publish(PendingRecord::new(Arc::new(value))?, admission)
            .await
    }
    /// Returns `None` without submitting a write when the encoded value exceeds
    /// the caller's limit. The domain's own record and byte limits still apply.
    pub async fn set_if_fits(&self, value: T, maximum_bytes: usize) -> Result<Option<Arc<T>>> {
        let admission = self.domain.authority.admit().await?;
        let pending = PendingRecord::new(Arc::new(value))?;
        if pending.record.encoded_len > maximum_bytes {
            return Ok(None);
        }
        self.publish(pending, admission).await.map(Some)
    }
    async fn publish(
        &self,
        pending: PendingRecord,
        admission: tokio::sync::OwnedSemaphorePermit,
    ) -> Result<Arc<T>> {
        let shared = pending.record.get()?;
        self.domain
            .authority
            .submit(
                Operation::Changes(vec![Change {
                    address: Address::global(),
                    value: Some(pending),
                }]),
                admission,
            )
            .await?;
        Ok(shared)
    }
    /// Creates a global replacement for an atomic batch with table changes.
    pub fn change(&self, value: T) -> Result<Change> {
        Change::put(Address::global(), value)
    }
}
