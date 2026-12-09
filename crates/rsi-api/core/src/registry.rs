use crate::invocation::Invocation;
use async_trait::async_trait;
use rsi_api_protocol::{
    ApiDispatch, ApiError, ApiHandler, ApiInvocation, ApiRegistrar, ApiRegistration,
    ApiResponseCapacity, ByteBudget, CallOrigin, DeviceId, OperationClass, OperationId,
    OperationSpec, RegistrationControl, Result,
};
use rsi_meta::Execution;
use std::collections::HashMap;
use std::sync::{
    Arc, RwLock,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

const GLOBAL_CALLS: [usize; 3] = [16, 32, 64];
const DEVICE_CALLS: [usize; 3] = [4, 8, 16];
const DEVICE_PRUNE_THRESHOLD: usize = 64;

type RouteMap = HashMap<OperationId, Arc<Entry>>;

/// One registry generation with explicit task execution and bounded resource lanes.
#[derive(Clone, Debug)]
pub struct ApiRegistry {
    pub(crate) execution: Execution,
    pub(crate) state: Arc<Shared>,
    input: [ByteBudget; 3],
    output: [ByteBudget; 3],
}

#[derive(Debug)]
pub(crate) struct Shared {
    closed: AtomicBool,
    routes: RwLock<Arc<RouteMap>>,
    calls: [AtomicUsize; 3],
    devices: RwLock<HashMap<DeviceId, Arc<DeviceQuota>>>,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            closed: AtomicBool::new(false),
            routes: RwLock::new(Arc::new(HashMap::new())),
            calls: [AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0)],
            devices: RwLock::new(HashMap::new()),
        }
    }
}

#[derive(Debug, Default)]
struct DeviceQuota {
    lanes: [AtomicUsize; 3],
}

impl DeviceQuota {
    fn try_acquire(&self, lane: usize) -> bool {
        self.lanes[lane]
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < DEVICE_CALLS[lane]).then_some(count + 1)
            })
            .is_ok()
    }

    fn release(&self, lane: usize) {
        self.lanes[lane].fetch_sub(1, Ordering::AcqRel);
    }

    fn is_idle(&self) -> bool {
        self.lanes.iter().all(|lane| lane.load(Ordering::Acquire) == 0)
    }
}

impl Shared {
    fn snapshot_routes(&self) -> Arc<RouteMap> {
        self.routes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn device_quota(&self, id: &DeviceId) -> Arc<DeviceQuota> {
        {
            let map = self
                .devices
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(quota) = map.get(id) {
                return quota.clone();
            }
        }
        let mut map = self
            .devices
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if map.len() >= DEVICE_PRUNE_THRESHOLD {
            map.retain(|_, quota| !quota.is_idle() || Arc::strong_count(quota) > 1);
        }
        map.entry(id.clone())
            .or_insert_with(|| Arc::new(DeviceQuota::default()))
            .clone()
    }

    fn try_acquire_global(&self, lane: usize) -> bool {
        self.calls[lane]
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < GLOBAL_CALLS[lane]).then_some(count + 1)
            })
            .is_ok()
    }

    fn release_global(&self, lane: usize) {
        self.calls[lane].fetch_sub(1, Ordering::AcqRel);
    }

    fn remove_entry(&self, entry: &Arc<Entry>) {
        let mut guard = self
            .routes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard
            .get(&entry.spec.id)
            .is_some_and(|current| Arc::ptr_eq(current, entry))
        {
            Arc::make_mut(&mut *guard).remove(&entry.spec.id);
        }
    }
}

#[derive(Debug)]
pub(crate) struct Entry {
    pub spec: OperationSpec,
    pub handler: Arc<dyn ApiHandler>,
    pub retired: AtomicBool,
    pub retiring: CancellationToken,
    active: AtomicUsize,
    drained: Notify,
}

impl ApiRegistry {
    /// Creates independent input/output budgets and the standard non-queuing limits.
    pub fn new(execution: Execution) -> Self {
        Self {
            execution,
            state: Arc::default(),
            input: budgets(),
            output: budgets(),
        }
    }

    /// Fences all registrations and awaits their active calls and streams.
    pub async fn close(&self) {
        self.state.closed.store(true, Ordering::SeqCst);
        let entries = {
            let mut routes = self
                .state
                .routes
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entries: Vec<_> = routes.values().cloned().collect();
            for entry in &entries {
                entry.retired.store(true, Ordering::SeqCst);
            }
            Arc::make_mut(&mut *routes)
                .retain(|_, entry| entry.active.load(Ordering::SeqCst) != 0);
            entries
        };
        for entry in &entries {
            entry.retiring.cancel();
        }
        futures_util::future::join_all(entries.iter().map(|entry| entry.drain())).await;
    }
}

fn budgets() -> [ByteBudget; 3] {
    [
        ByteBudget::new(2 * 1024 * 1024).expect("constant is below the API ceiling"),
        ByteBudget::default(),
        ByteBudget::default(),
    ]
}

impl ApiRegistrar for ApiRegistry {
    fn register(
        &self,
        spec: OperationSpec,
        handler: Arc<dyn ApiHandler>,
    ) -> Result<ApiRegistration> {
        spec.validate()?;
        let mut routes = self
            .state
            .routes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.state.closed.load(Ordering::SeqCst) {
            return Err(ApiError::ShuttingDown);
        }
        if routes.contains_key(&spec.id) {
            return Err(ApiError::Invalid(
                "operation is already registered or draining".into(),
            ));
        }
        if routes.len() == rsi_api_protocol::MAXIMUM_OPERATIONS {
            return Err(ApiError::Capacity);
        }
        let entry = Arc::new(Entry {
            spec,
            handler,
            retired: AtomicBool::new(false),
            retiring: CancellationToken::new(),
            active: AtomicUsize::new(0),
            drained: Notify::new(),
        });
        Arc::make_mut(&mut *routes).insert(entry.spec.id.clone(), entry.clone());
        Ok(ApiRegistration::new(Arc::new(Registration {
            shared: self.state.clone(),
            entry,
        })))
    }
}

impl ApiDispatch for ApiRegistry {
    fn input_budget(&self, class: OperationClass) -> ByteBudget {
        self.input[class.lane()].clone()
    }
    fn operation(
        &self,
        key: &rsi_api_protocol::OperationKey,
        origin: &CallOrigin,
    ) -> Result<OperationSpec> {
        if self.state.closed.load(Ordering::Acquire) {
            return Err(ApiError::ShuttingDown);
        }
        let routes = self.state.snapshot_routes();
        let entry = routes.get(&key.id).ok_or(ApiError::UnknownOperation)?;
        if !entry.spec.access.permits(origin) {
            return Err(ApiError::UnknownOperation);
        }
        if entry.spec.protocol != key.protocol {
            return Err(ApiError::ProtocolMismatch);
        }
        if entry.retired.load(Ordering::Acquire) {
            return Err(ApiError::OperationRetiring);
        }
        Ok(entry.spec.clone())
    }
    fn admit_with_browser_owner(
        &self,
        operation: &rsi_api_protocol::OperationCall,
        mut origin: CallOrigin,
        browser_owner: Option<rsi_api_protocol::DeviceId>,
    ) -> Result<Box<dyn ApiInvocation>> {
        if let CallOrigin::Device(device) = &origin
            && device.revoked.is_cancelled()
        {
            return Err(ApiError::Unauthorized);
        }
        if self.state.closed.load(Ordering::Acquire) {
            return Err(ApiError::ShuttingDown);
        }
        let routes = self.state.snapshot_routes();
        let entry = routes
            .get(&operation.key.id)
            .ok_or(ApiError::UnknownOperation)?
            .clone();
        if !entry.spec.access.permits(&origin) {
            return Err(ApiError::Unauthorized);
        }
        if entry.spec.protocol != operation.key.protocol {
            return Err(ApiError::ProtocolMismatch);
        }
        if entry.spec.shape() != operation.shape {
            return Err(ApiError::CallShapeMismatch);
        }
        if entry.retired.load(Ordering::Acquire) {
            return Err(ApiError::OperationRetiring);
        }
        let mut credential_id = None;
        if entry.spec.access == rsi_api_protocol::OperationAccess::Authenticated
            && let (CallOrigin::Device(device), Some(owner)) = (&mut origin, browser_owner)
        {
            credential_id = Some(std::mem::replace(&mut device.id, owner));
        }
        let lane = entry.spec.class.lane();
        if !self.state.try_acquire_global(lane) {
            return Err(ApiError::Capacity);
        }
        let device_quota = match &origin {
            CallOrigin::Device(device) => {
                let quota = self.state.device_quota(&device.id);
                if !quota.try_acquire(lane) {
                    self.state.release_global(lane);
                    return Err(ApiError::Capacity);
                }
                Some(quota)
            }
            CallOrigin::Local => None,
        };
        let quota = Arc::new(QuotaOwner {
            shared: self.state.clone(),
            origin,
            device_quota,
            class: entry.spec.class,
        });
        // SeqCst fence paired with close()/retire(): increment active first, then re-verify
        // neither registry close nor operation retirement raced past admission.
        entry.active.fetch_add(1, Ordering::SeqCst);
        let owner = CallOwner {
            credential_id,
            quota,
            entry,
        };
        if self.state.closed.load(Ordering::SeqCst) {
            return Err(ApiError::ShuttingDown);
        }
        if owner.entry.retired.load(Ordering::SeqCst) {
            return Err(ApiError::OperationRetiring);
        }
        let spec = &owner.entry.spec;
        let output = if spec.class == OperationClass::Subscription {
            ApiResponseCapacity::Subscription {
                budget: self.output[lane].clone(),
                maximum: spec.maximum_response_bytes,
            }
        } else if spec.effect == rsi_api_protocol::OperationEffect::Read {
            ApiResponseCapacity::Finite(rsi_api_protocol::FiniteResponseCapacity::Measured {
                budget: self.output[lane].clone(),
                maximum: spec.maximum_response_bytes,
            })
        } else {
            ApiResponseCapacity::Finite(
                self.output[lane]
                    .reserve(spec.maximum_response_bytes)?
                    .into(),
            )
        };
        Ok(Box::new(Invocation {
            execution: self.execution.clone(),
            owner,
            input: self.input[lane].clone(),
            output,
        }))
    }

    fn operations(&self) -> Result<Vec<OperationSpec>> {
        if self.state.closed.load(Ordering::Acquire) {
            return Err(ApiError::ShuttingDown);
        }
        let routes = self.state.snapshot_routes();
        let mut specs: Vec<_> = routes
            .values()
            .filter(|entry| !entry.retired.load(Ordering::Acquire))
            .map(|entry| entry.spec.clone())
            .collect();
        specs.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(specs)
    }
}

#[derive(Debug)]
struct Registration {
    shared: Arc<Shared>,
    entry: Arc<Entry>,
}
#[async_trait]
impl RegistrationControl for Registration {
    fn retire(&self) {
        self.entry.retired.store(true, Ordering::SeqCst);
        if self.entry.active.load(Ordering::SeqCst) == 0 {
            self.shared.remove_entry(&self.entry);
        }
        self.entry.retiring.cancel();
    }
    async fn drain(&self) {
        self.entry.drain().await;
    }
}

impl Entry {
    async fn drain(&self) {
        loop {
            let changed = self.drained.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.active.load(Ordering::SeqCst) == 0 {
                return;
            }
            changed.await;
        }
    }
}

/// Owns domain work and one share of its device/global admission.
#[derive(Debug)]
pub(crate) struct CallOwner {
    pub entry: Arc<Entry>,
    pub credential_id: Option<rsi_api_protocol::DeviceId>,
    pub quota: Arc<QuotaOwner>,
}
impl CallOwner {
    pub(crate) fn origin(&self) -> &CallOrigin {
        &self.quota.origin
    }
}
impl Drop for CallOwner {
    fn drop(&mut self) {
        let last = self.entry.active.fetch_sub(1, Ordering::SeqCst) == 1;
        if last {
            if self.entry.retired.load(Ordering::SeqCst) {
                self.quota.shared.remove_entry(&self.entry);
            }
            self.entry.drained.notify_waiters();
        }
    }
}

/// May outlive domain work while an adapter finishes queued writes.
/// Dropping releases global and per-device concurrency atomically without locks.
#[derive(Debug)]
pub(crate) struct QuotaOwner {
    shared: Arc<Shared>,
    pub(crate) origin: CallOrigin,
    device_quota: Option<Arc<DeviceQuota>>,
    class: OperationClass,
}
impl Drop for QuotaOwner {
    fn drop(&mut self) {
        let lane = self.class.lane();
        if let Some(device) = &self.device_quota {
            device.release(lane);
        }
        self.shared.release_global(lane);
    }
}
