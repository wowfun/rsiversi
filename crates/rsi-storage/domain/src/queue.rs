use crate::schema::PendingRecord;
use crate::{
    Change, ChangeEvent, ChangeOperation, DomainSpec, Record, Schema, Snapshot, StorageError,
};
use rsi_storage::{Address, DomainRecordAccounting, KvBackend, KvUnit, Mutation, UnitDescriptor};
use std::{
    collections::BTreeMap,
    fmt,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::{Notify, OnceCell, OwnedSemaphorePermit, Semaphore, broadcast, mpsc, oneshot};

type Result<T> = std::result::Result<T, StorageError>;
const EVENT_CAPACITY: usize = 256;
const WRITE_CAPACITY: usize = 2;

pub(crate) type Transform = Box<dyn FnOnce(&Record) -> Result<PendingRecord> + Send>;

pub(crate) enum Operation {
    Changes(Vec<Change>),
    Update(Address, Transform),
}

impl fmt::Debug for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Changes(changes) => f.debug_tuple("Changes").field(changes).finish(),
            Self::Update(address, _) => f
                .debug_tuple("Update")
                .field(address)
                .finish_non_exhaustive(),
        }
    }
}

#[derive(Debug)]
pub(crate) struct Acknowledgement {
    pub(crate) changed: usize,
    pub(crate) value: Option<Record>,
}

#[derive(Debug)]
struct Job {
    owner: Arc<Authority>,
    operation: Operation,
    answer: oneshot::Sender<Result<Acknowledgement>>,
    admission: OwnedSemaphorePermit,
}

#[derive(Debug, Default)]
pub(crate) struct Registry {
    pub(crate) domains: Mutex<BTreeMap<String, Weak<Authority>>>,
    pub(crate) closed: AtomicBool,
}

#[derive(Debug)]
pub(crate) struct Authority {
    pub(crate) spec: DomainSpec,
    pub(crate) schema: Schema,
    pub(crate) descriptor: UnitDescriptor,
    pub(crate) loaded: OnceCell<Loaded>,
    pub(crate) registry: Weak<Registry>,
    recovery_required: AtomicBool,
}

impl Authority {
    pub(crate) fn new(
        spec: DomainSpec,
        schema: Schema,
        descriptor: UnitDescriptor,
        registry: Weak<Registry>,
    ) -> Self {
        Self {
            spec,
            schema,
            descriptor,
            loaded: OnceCell::new(),
            registry,
            recovery_required: AtomicBool::new(false),
        }
    }
    pub(crate) fn loaded(&self) -> &Loaded {
        self.loaded.get().expect("initialized domain")
    }
    pub(crate) fn ensure_available(&self) -> Result<()> {
        if self.recovery_required.load(Ordering::Acquire) {
            return Err(StorageError::RecoveryRequired);
        }
        if self.loaded().finished.load(Ordering::Acquire) {
            return Err(StorageError::Closed);
        }
        self.loaded().backend.ensure_available()
    }
    pub(crate) fn snapshot(&self) -> Result<Snapshot> {
        let state = self
            .loaded()
            .published
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ensure_available()?;
        Ok(state.snapshot.clone())
    }
    fn fence(self: &Arc<Self>) {
        self.recovery_required.store(true, Ordering::Release);
        let backend = &self.loaded().backend;
        let owners: Vec<_> = if let Some(registry) = self.registry.upgrade()
            && backend.ensure_available().is_err()
        {
            // Drop the registry lock before any Authority can release its name.
            registry
                .domains
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .values()
                .filter_map(Weak::upgrade)
                .collect()
        } else {
            vec![Arc::clone(self)]
        };
        for owner in owners {
            if let Some(loaded) = owner.loaded.get()
                && Arc::ptr_eq(&loaded.backend, backend)
            {
                let _events = loaded
                    .published
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .events
                    .take();
            }
        }
    }
    pub(crate) fn ensure_writable(&self) -> Result<()> {
        self.ensure_available()?;
        if self.loaded().admission.is_closed() {
            Err(StorageError::Closed)
        } else {
            Ok(())
        }
    }
    pub(crate) fn snapshot_and_subscribe(
        &self,
    ) -> Result<(Snapshot, broadcast::Receiver<ChangeEvent>)> {
        let mut state = self
            .loaded()
            .published
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ensure_available()?;
        let receiver = state
            .events
            .get_or_insert_with(|| broadcast::Sender::new(EVENT_CAPACITY))
            .subscribe();
        Ok((state.snapshot.clone(), receiver))
    }
    pub(crate) async fn admit(&self) -> Result<OwnedSemaphorePermit> {
        self.ensure_writable()?;
        let permit = Arc::clone(&self.loaded().admission)
            .acquire_owned()
            .await
            .map_err(|_| StorageError::Closed)?;
        self.ensure_writable()?;
        Ok(permit)
    }
    pub(crate) async fn submit(
        self: &Arc<Self>,
        operation: Operation,
        admission: OwnedSemaphorePermit,
    ) -> Result<Acknowledgement> {
        let (answer, receive) = oneshot::channel();
        let job = Job {
            owner: Arc::clone(self),
            operation,
            answer,
            admission,
        };
        let (receiver, sent) = {
            let mut writer = self
                .loaded()
                .writer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.ensure_available()?;
            let receiver = if matches!(*writer, Writer::Idle) {
                // Each accepted job holds one of the two admission permits.
                let (sender, receiver) = mpsc::unbounded_channel();
                *writer = Writer::Running(sender);
                Some(receiver)
            } else {
                None
            };
            let Writer::Running(sender) = &*writer else {
                return Err(StorageError::Closed);
            };
            (receiver, sender.send(job))
        };
        sent.map_err(|_| StorageError::RecoveryRequired)?;
        if let Some(receiver) = receiver {
            // The guard also fences an unpolled task when its runtime shuts down.
            let lifetime = WorkerLifetime {
                owner: Arc::downgrade(self),
                normal: false,
            };
            self.loaded().runtime.spawn(run(receiver, lifetime));
        }
        receive
            .await
            .map_err(|_| StorageError::OutcomeUnknown("domain worker did not complete".into()))?
    }
    pub(crate) fn begin_close(&self) {
        self.loaded().admission.close();
        let mut writer = self
            .loaded()
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = std::mem::replace(&mut *writer, Writer::Closed);
        drop(writer);
        match previous {
            Writer::Idle => self.finish(true),
            Writer::Closed if self.loaded().finished.load(Ordering::Acquire) => self.release_name(),
            _ => {}
        }
    }
    fn finish(&self, normal: bool) {
        let loaded = self.loaded();
        let unit = loaded
            .unit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        drop(unit);
        if normal {
            self.release_name();
        }
        {
            let mut state = loaded
                .published
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            drop(state.events.take());
            loaded.finished.store(true, Ordering::Release);
        }
        loaded.completed.notify_waiters();
    }
    pub(crate) async fn drained(&self) {
        loop {
            let notified = self.loaded().completed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.loaded().finished.load(Ordering::Acquire) {
                return;
            }
            notified.await;
        }
    }
    fn release_name(&self) {
        if let Some(registry) = self.registry.upgrade() {
            let mut domains = registry
                .domains
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if domains
                .get(&self.spec.id)
                .is_some_and(|entry| std::ptr::eq(entry.as_ptr(), self))
            {
                domains.remove(&self.spec.id);
            }
        }
    }
}

impl Drop for Authority {
    fn drop(&mut self) {
        self.release_name();
    }
}

#[derive(Debug)]
enum Writer {
    Idle,
    Running(mpsc::UnboundedSender<Job>),
    Closed,
}

#[derive(Debug)]
pub(crate) struct Loaded {
    pub(crate) backend: Arc<dyn KvBackend>,
    unit: Mutex<Option<Arc<dyn KvUnit>>>,
    pub(crate) recoveries: Vec<rsi_storage::Recovery>,
    runtime: tokio::runtime::Handle,
    published: Mutex<Published>,
    writer: Mutex<Writer>,
    finished: AtomicBool,
    completed: Notify,
    admission: Arc<Semaphore>,
}

#[derive(Debug)]
struct Published {
    snapshot: Snapshot,
    size: DomainRecordAccounting,
    events: Option<broadcast::Sender<ChangeEvent>>,
}

pub(crate) fn loaded(
    backend: Arc<dyn KvBackend>,
    unit: Arc<dyn KvUnit>,
    snapshot: Snapshot,
    size: DomainRecordAccounting,
    recoveries: Vec<rsi_storage::Recovery>,
) -> Loaded {
    Loaded {
        backend,
        unit: Mutex::new(Some(unit)),
        recoveries,
        runtime: tokio::runtime::Handle::current(),
        published: Mutex::new(Published {
            snapshot,
            size,
            events: None,
        }),
        writer: Mutex::new(Writer::Idle),
        finished: AtomicBool::new(false),
        completed: Notify::new(),
        admission: Arc::new(Semaphore::new(WRITE_CAPACITY)),
    }
}

struct WorkerLifetime {
    owner: Weak<Authority>,
    normal: bool,
}
impl Drop for WorkerLifetime {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.upgrade() {
            if !self.normal {
                owner.recovery_required.store(true, Ordering::Release);
            }
            owner.begin_close();
            owner.finish(self.normal);
        }
    }
}

async fn run(mut receiver: mpsc::UnboundedReceiver<Job>, mut lifetime: WorkerLifetime) {
    while let Some(job) = receiver.recv().await {
        let Job {
            owner,
            operation,
            answer,
            admission,
        } = job;
        let result = commit(&owner, operation).await;
        if result.as_ref().is_err_and(StorageError::requires_recovery) {
            owner.fence();
        }
        let _ = answer.send(result);
        drop(admission);
        // No strong authority survives the idle receive. Accepted jobs themselves
        // keep authority alive; dropping the final handle closes an idle channel.
    }
    lifetime.normal = true;
}

async fn commit(owner: &Authority, operation: Operation) -> Result<Acknowledgement> {
    owner.ensure_available()?;
    let (changes, value) = match operation {
        Operation::Changes(changes) => (changes, None),
        Operation::Update(address, transform) => {
            let current = {
                let state = owner
                    .loaded()
                    .published
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.snapshot.record(&address).cloned().ok_or_else(|| {
                    StorageError::InvalidInput(format!(
                        "missing record {}",
                        address.accounting_key()
                    ))
                })?
            };
            // This worker owns the sole write queue; no write can interleave
            // while the pure synchronous transform runs without any lock.
            let value = transform(&current)?;
            let committed = value.record.clone();
            (
                vec![Change {
                    address,
                    value: Some(value),
                }],
                Some(committed),
            )
        }
    };
    let mut changes = changes;
    let (projected, revision) = admit_changes(owner, &mut changes)?;
    if changes.is_empty() {
        return Ok(Acknowledgement { changed: 0, value });
    }
    let revision = revision
        .checked_add(1)
        .ok_or_else(|| StorageError::InvalidInput("domain event revision exhausted".into()))?;
    let durable = changes
        .iter()
        .map(|change| Mutation {
            address: change.address.clone(),
            value: change.value.as_ref().map(|pending| pending.encoded.clone()),
        })
        .collect();
    let unit = owner
        .loaded()
        .unit
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .cloned()
        .expect("running worker owns its unit");
    unit.write(durable).await?;
    let count = changes.len();
    let mut state = owner
        .loaded()
        .published
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut retired = Vec::with_capacity(count);
    for change in &changes {
        let previous = if let Some(value) = &change.value {
            state.snapshot.put(&change.address, value.record.clone())
        } else {
            state.snapshot.remove(&change.address)
        };
        retired.extend(previous);
    }
    state.snapshot.revision = revision;
    state.size = projected;
    if let Some(events) = &state.events {
        for change in changes {
            let _ = events.send(ChangeEvent {
                revision,
                address: change.address,
                operation: if change.value.is_some() {
                    ChangeOperation::Put
                } else {
                    ChangeOperation::Delete
                },
            });
        }
    }
    drop(state);
    // A business type may implement Drop; destroy replaced values without a
    // publication lock so its destructor cannot deadlock a reentrant reader.
    drop(retired);
    Ok(Acknowledgement {
        changed: count,
        value,
    })
}

fn admit_changes(
    owner: &Authority,
    changes: &mut Vec<Change>,
) -> Result<(DomainRecordAccounting, u64)> {
    let (snapshot, mut projected) = {
        let state = owner
            .loaded()
            .published
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (state.snapshot.clone(), state.size)
    };
    {
        for change in changes.iter() {
            let codec = owner.schema.codec(&change.address)?;
            let previous = snapshot
                .record(&change.address)
                .map(|record| change.address.raw_entry_bytes(record.encoded_len))
                .transpose()?;
            if let Some(pending) = &change.value {
                codec.check_type(pending.record.type_id())?;
                projected = projected.with_entry(
                    previous,
                    change.address.raw_entry_bytes(pending.record.encoded_len)?,
                )?;
            } else {
                if change.address.is_global() {
                    return Err(StorageError::InvalidInput(
                        "global slot cannot be deleted".into(),
                    ));
                }
                if let Some(previous) = previous {
                    projected = projected.without_entry(previous)?;
                }
            }
        }
        // Missing-key deletes perform no backend write, stamp or event.
        changes
            .retain(|change| change.value.is_some() || snapshot.record(&change.address).is_some());
    }
    if projected.records() > owner.spec.maximum_records
        || projected.bytes() > owner.spec.maximum_bytes
    {
        return Err(StorageError::InvalidInput(
            "domain mutation exceeds its record or byte bound".into(),
        ));
    }
    Ok((projected, snapshot.revision))
}
