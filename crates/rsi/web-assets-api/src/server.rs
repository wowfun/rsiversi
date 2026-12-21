use crate::{Commit, ModuleGraphOffer, Observe, ObserveModules, Offer, malformed, operations};
use async_trait::async_trait;
use rsi_api_protocol::{
    ApiContext, ApiError, ApiHandler, ApiMessage, ApiOutput, ApiRegistrar, ApiRegistration,
    ApiResponseCapacity, ApiStream, ByteBudget, CallOrigin, DeviceId, Result, RetainedBytes,
};
use rsi_web_assets::{AssetError, BundleLease, ModuleGraphLease, WebAssetControl, WebModuleGraph};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

const MAXIMUM_OBSERVERS: usize = 16;
type Key = (Option<DeviceId>, String);
type Pool<L> = Arc<Mutex<BTreeMap<Key, Leases<L>>>>;

#[derive(Debug)]
struct Leases<L> {
    displayed: Option<L>,
    pending: Option<L>,
    settled: watch::Sender<bool>,
}

struct Observation<L> {
    pool: Pool<L>,
    key: Key,
    settled: watch::Receiver<bool>,
}

impl<L> Observation<L> {
    fn start(pool: &Pool<L>, key: Key, displayed: Option<L>) -> Result<Self> {
        let mut entries = pool.lock().expect("asset observations poisoned");
        if entries.len() == MAXIMUM_OBSERVERS {
            return Err(ApiError::Capacity);
        }
        let Entry::Vacant(entry) = entries.entry(key.clone()) else {
            return Err(ApiError::Capacity);
        };
        let (settled, receiver) = watch::channel(false);
        entry.insert(Leases {
            displayed,
            pending: None,
            settled,
        });
        Ok(Self {
            pool: pool.clone(),
            key,
            settled: receiver,
        })
    }

    fn offer(&self, lease: L) {
        self.pool
            .lock()
            .expect("asset observations poisoned")
            .get_mut(&self.key)
            .expect("live observation")
            .pending = Some(lease);
    }

    async fn accepted(&mut self) -> bool {
        self.settled
            .changed()
            .await
            .expect("live observation owns its sender");
        *self.settled.borrow()
    }
}

impl<L> Drop for Observation<L> {
    fn drop(&mut self) {
        self.pool
            .lock()
            .expect("asset observations poisoned")
            .remove(&self.key);
    }
}

fn commit<L>(
    pool: &Pool<L>,
    credential: Option<DeviceId>,
    request: Commit,
    revision: fn(&L) -> &str,
) -> Result<()> {
    let mut entries = pool.lock().expect("asset observations poisoned");
    let leases = entries
        .get_mut(&(credential, request.application))
        .ok_or(ApiError::Unavailable)?;
    let pending = leases
        .pending
        .take_if(|lease| revision(lease) == request.revision)
        .ok_or(ApiError::Unavailable)?;
    if request.accept {
        leases.displayed = Some(pending);
    }
    leases.settled.send_replace(request.accept);
    Ok(())
}

/// The registry owns delivery and drops the observation together with its source.
#[derive(Debug)]
pub struct WebAssetsApi {
    registrations: [ApiRegistration; 4],
}

impl WebAssetsApi {
    /// Registers the asset and module-graph operations against the listener's owners.
    pub fn register(
        registrar: &dyn ApiRegistrar,
        assets: Arc<WebAssetControl>,
        modules: Option<Arc<WebModuleGraph>>,
    ) -> Result<Self> {
        let [observe, commit, observe_modules, commit_modules] = operations();
        let bundles = Arc::new(Handler::Bundles {
            assets,
            pool: Pool::default(),
        });
        let modules = Arc::new(Handler::Modules {
            graph: modules,
            pool: Pool::default(),
        });
        Ok(Self {
            registrations: [
                registrar.register(observe, bundles.clone())?,
                registrar.register(commit, bundles)?,
                registrar.register(observe_modules, modules.clone())?,
                registrar.register(commit_modules, modules)?,
            ],
        })
    }

    /// Withdraws observation and commit admission and drains both pools.
    pub async fn close(self) {
        let [observe, commit, modules, commit_modules] = self.registrations;
        tokio::join!(
            observe.close(),
            commit.close(),
            modules.close(),
            commit_modules.close()
        );
    }
}

#[derive(Debug)]
enum Handler {
    Bundles {
        assets: Arc<WebAssetControl>,
        pool: Pool<BundleLease>,
    },
    Modules {
        graph: Option<Arc<WebModuleGraph>>,
        pool: Pool<ModuleGraphLease>,
    },
}

#[async_trait]
impl ApiHandler for Handler {
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        let origin_device = match context.origin {
            CallOrigin::Local => None,
            CallOrigin::Device(device) => Some(device.id),
            CallOrigin::Ingress(_) => return Err(ApiError::Unauthorized),
        };
        let credential = context.credential_id.or(origin_device);
        match output {
            ApiResponseCapacity::Finite(capacity) => {
                let request: Commit =
                    serde_json::from_slice(input.as_bytes()).map_err(|_| malformed())?;
                request.validate()?;
                match self {
                    Self::Bundles { pool, .. } => {
                        commit(pool, credential, request, BundleLease::revision)
                    }
                    Self::Modules { pool, .. } => {
                        commit(pool, credential, request, ModuleGraphLease::revision)
                    }
                }?;
                Ok(ApiOutput::Reply(ApiMessage {
                    json: capacity.encode(&true)?,
                    binary: None,
                }))
            }
            ApiResponseCapacity::Subscription { budget, maximum } => match self {
                Self::Bundles { assets, pool } => {
                    let request: Observe =
                        serde_json::from_slice(input.as_bytes()).map_err(|_| malformed())?;
                    request.validate()?;
                    let observer =
                        Observation::start(pool, (credential, request.application), None)?;
                    Ok(ApiOutput::Stream(bundle_offers(
                        assets.clone(),
                        observer,
                        budget,
                        maximum,
                    )))
                }
                Self::Modules { graph, pool } => {
                    let request: ObserveModules =
                        serde_json::from_slice(input.as_bytes()).map_err(|_| malformed())?;
                    request.validate()?;
                    let graph = graph.as_ref().ok_or(ApiError::Unavailable)?;
                    module_offers(graph.clone(), pool, credential, request, budget, maximum)
                }
            },
        }
    }
}

fn bundle_offers(
    assets: Arc<WebAssetControl>,
    mut observer: Observation<BundleLease>,
    budget: ByteBudget,
    maximum: usize,
) -> ApiStream {
    ApiStream::new(async_stream::try_stream! {
        let mut changed = assets.changes();
        changed.mark_changed();
        let mut previous = String::new();
        loop {
            changed.changed().await.map_err(|_| ApiError::Unavailable)?;
            let revision = changed.borrow_and_update().clone();
            if revision == previous { continue; }
            let lease = match assets.acquire(&revision) {
                Ok(lease) => lease,
                Err(AssetError::Conflict) => continue,
                Err(_) => Err(ApiError::Unavailable)?,
            };
            let offer = Offer { revision, catalog: lease.catalog() };
            let json = budget.encode(&offer, maximum)?;
            previous = offer.revision;
            observer.offer(lease);
            yield ApiMessage { json, binary: None };
            observer.accepted().await;
        }
    })
}

fn module_offers(
    graph: Arc<WebModuleGraph>,
    pool: &Pool<ModuleGraphLease>,
    credential: Option<DeviceId>,
    request: ObserveModules,
    budget: ByteBudget,
    maximum: usize,
) -> Result<ApiOutput> {
    let mut force_reload = false;
    let mut displayed_core = request.displayed_core_sha256;
    let mut previous = String::new();
    let displayed = if let Some(revision) = request.displayed_revision {
        match graph.acquire_retained_lease(&revision) {
            Ok(lease) => {
                let manifest = lease.boot_manifest();
                let core = displayed_core.get_or_insert_with(|| manifest.core_sha256.clone());
                if *core == manifest.core_sha256 {
                    previous = revision;
                }
                Some(lease)
            }
            Err(AssetError::Conflict) => {
                force_reload = true;
                None
            }
            Err(_) => return Err(ApiError::Unavailable),
        }
    } else {
        None
    };
    let mut observer = Observation::start(pool, (credential, request.application), displayed)?;
    Ok(ApiOutput::Stream(ApiStream::new(
        async_stream::try_stream! {
            let mut changed = graph.changes();
            changed.mark_changed();
            loop {
                changed.changed().await.map_err(|_| ApiError::Unavailable)?;
                let lease = graph.acquire_current_lease().map_err(|_| ApiError::Unavailable)?;
                let manifest = lease.boot_manifest();
                if manifest.revision == previous { continue; }
                let offer = ModuleGraphOffer {
                    revision: manifest.revision.clone(),
                    core_sha256: manifest.core_sha256.clone(),
                    reload_required: force_reload
                        || displayed_core.as_ref().is_some_and(|core| *core != manifest.core_sha256),
                    manifest,
                };
                let json = budget.encode(&offer, maximum)?;
                previous = offer.revision;
                let core = offer.core_sha256;
                observer.offer(lease);
                yield ApiMessage { json, binary: None };
                if observer.accepted().await || displayed_core.is_none() {
                    displayed_core = Some(core);
                }
                force_reload = false;
            }
        },
    )))
}
