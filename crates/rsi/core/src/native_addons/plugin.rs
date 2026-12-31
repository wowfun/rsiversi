use super::{
    NativeAddonInspection, NativeAddonManager, NativeAddonRefresh, NativeAddonUpdateError, Result,
};
use crate::{NativeAddonStore, StandardAddonSet};
use async_trait::async_trait;
use rsi_agent_composition::{AgentCompositionSource, AgentCompositionSourceContract};
use rsi_agent_presets::AgentPresetCatalog;
use rsi_counters::Mutex;
use rsi_host::HostPaths;
use rsi_meta::{
    ActivationPlan, ConfigValue, Execution, LocalContract, LocalService, MetaError, PluginFactory,
    PreparedActivation, Task,
};
use rsi_meta_native_loader::{CatalogOptions, LoaderError, NativeCatalog};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

/// Maximum pending explicit refresh requests behind the single staging worker.
pub const MAXIMUM_NATIVE_ADDON_REFRESH_REQUESTS: usize = 16;

/// Local native management operations owned by the ordinary manager Fiber.
#[async_trait]
pub trait NativeAddonControl: std::fmt::Debug + Send + Sync + 'static {
    /// Bounded selection and actual Loader resource observations.
    fn inspect(&self) -> NativeAddonInspection;
    /// Explicitly retries the current selection through the owned staging worker.
    async fn refresh(&self) -> Result<NativeAddonRefresh>;
}
/// Ordinary Local management supply; it grants no remote operation authority.
#[derive(Debug)]
pub struct NativeAddonControlContract;
impl LocalContract for NativeAddonControlContract {
    const KEY: &'static str = "rsi.native-addons.control";
    type Service = dyn NativeAddonControl;
}

#[derive(Clone)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "Independent platform, cache and bootstrap ownership capabilities"
)]
pub(crate) struct NativeAddonFactory {
    pub(crate) paths: HostPaths,
    pub(crate) linux_tools: bool,
    pub(crate) presets: AgentPresetCatalog,
    pub(crate) base: StandardAddonSet,
    pub(crate) application_cache: bool,
    pub(crate) require_service_owner: bool,
    /// Bootstrap stages native catalogs before the Service's integration owners exist.
    pub(crate) capture_service_inputs: bool,
    pub(crate) source_watch: rsi_meta_profile::SourceWatchPolicy,
    pub(crate) reserved: super::bootstrap::Reservations,
}

#[derive(Clone, Debug)]
pub(crate) struct NativeStaging {
    pub(crate) manager: Arc<NativeAddonManager>,
    pub(crate) control: Arc<dyn NativeAddonControl>,
}
#[derive(Debug)]
pub(crate) struct NativeStagingContract;
impl LocalContract for NativeStagingContract {
    const KEY: &'static str = "rsi.native-addons.staging";
    type Service = NativeStaging;
}

#[derive(Debug)]
pub(crate) struct SharedNativeAddonFactory {
    pub(crate) staging: NativeStaging,
    pub(crate) presets: Arc<AgentPresetCatalog>,
    pub(crate) paths: HostPaths,
}
#[async_trait]
impl PluginFactory for SharedNativeAddonFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(MetaError::InvalidInput(
                "native staging configuration must be null".into(),
            ));
        }
        Ok(crate::integration_source::requirements(
            PreparedActivation::unchanged()
                .requiring_local::<rsi_service_host::ServiceOwnerContract>(),
        ))
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        self.staging
            .manager
            .retain_service_owner(plan.local::<rsi_service_host::ServiceOwnerContract>()?)?;
        let source = crate::integration_source::capture(
            &plan,
            Arc::new(ServiceAgentSource {
                manager: self.staging.manager.clone(),
                presets: self.presets.clone(),
            }),
            &self.paths,
        )?;
        plan.provide_locals([
            LocalService::new::<AgentCompositionSourceContract>(source),
            LocalService::new::<NativeAddonControlContract>(self.staging.control.clone()),
        ])
    }
}
#[derive(Debug)]
struct ServiceAgentSource {
    manager: Arc<NativeAddonManager>,
    presets: Arc<AgentPresetCatalog>,
}

#[cfg(test)]
#[test]
fn unchanged_service_capture_reuses_its_compiler_and_catalog_snapshot() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let paths = HostPaths::new(
        root.join("config"),
        root.join("data"),
        root.join("state"),
        root.join("cache"),
        root.join("tmp"),
    )
    .unwrap();
    let composition = crate::StandardComposition::new(
        paths,
        std::collections::BTreeMap::new(),
        None,
        crate::ApplicationCatalogMetadata::default(),
    );
    let store = Arc::new(crate::NativeAddonStore::open(root.join("addons")).unwrap());
    let loader = rsi_meta_native_loader::NativeCatalog::new(
        rsi_meta_native_loader::CatalogOptions::new(root.join("loader")),
    )
    .unwrap();
    let manager = composition.native_addon_manager(store, loader).unwrap();
    let source = ServiceAgentSource {
        presets: Arc::new(manager.presets.clone()),
        manager: manager.clone(),
    };
    #[cfg(target_os = "linux")]
    let watch = {
        use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
        let index = root.join("addons/state.json");
        std::fs::write(
            &index,
            r#"{"format":2,"revision":1,"installed":{},"enabled":{}}"#,
        )
        .unwrap();
        let watch = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).unwrap();
        inotify::add_watch(&watch, &index, WatchFlags::OPEN | WatchFlags::CLOSE_NOWRITE).unwrap();
        watch
    };
    let first = source.snapshot().unwrap();
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::inotify::{ReadFlags, Reader};
        let mut buffer = [std::mem::MaybeUninit::uninit(); 256];
        let mut events = Reader::new(watch, &mut buffer);
        assert_eq!(events.next().unwrap().events(), ReadFlags::OPEN);
        assert_eq!(events.next().unwrap().events(), ReadFlags::CLOSE_NOWRITE);
        assert!(
            matches!(events.next(), Err(rustix::io::Errno::AGAIN)),
            "cold capture read two source selections"
        );
    }
    assert!(Arc::ptr_eq(&first, &source.snapshot().unwrap()));
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _state = manager.state();
        panic!("interrupted publication owner");
    }));
    assert!(Arc::ptr_eq(&first, &source.snapshot().unwrap()));
    manager.state().failed = true;
    assert!(
        source.snapshot().is_err(),
        "cached publication cannot bypass fresh admission failure"
    );
    let old = Arc::downgrade(&first);
    drop(first);
    assert!(manager.refresh().unwrap().changed);
    assert!(
        old.upgrade().is_none(),
        "refresh releases the previous publication"
    );

    let other = ServiceAgentSource {
        presets: Arc::new(manager.presets.clone()),
        manager: manager.clone(),
    };
    let second = source.snapshot().unwrap();
    let current = other.snapshot().unwrap();
    assert!(
        !Arc::ptr_eq(&second, &current),
        "Service preset sources stay isolated"
    );
    assert!(!Arc::ptr_eq(&current, &manager.snapshot().unwrap()));
    let retired = Arc::downgrade(&current);
    manager.close();
    assert!(other.snapshot().is_err());
    assert!(retired.upgrade().is_some(), "issued pins stay valid");
    drop(current);
    assert!(
        retired.upgrade().is_none(),
        "the idle Service source must not pin a closed publication"
    );
}
impl AgentCompositionSource for ServiceAgentSource {
    fn snapshot(
        &self,
    ) -> rsi_meta_profile::Result<Arc<rsi_agent_composition::AgentCompositionSnapshot>> {
        self.manager.agent_snapshot(Some(&self.presets))
    }
}
impl std::fmt::Debug for NativeAddonFactory {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NativeAddonFactory")
            .finish_non_exhaustive()
    }
}
impl NativeAddonFactory {
    fn open(self) -> rsi_meta::Result<Arc<NativeAddonManager>> {
        let roots = |path: std::path::PathBuf| {
            rsi_files_native_fs::resolve_absolute_root_alias(&path, true).map_err(activation_error)
        };
        let store = NativeAddonStore::open(roots(self.paths.config().join("native-addons"))?)
            .map_err(activation_error)?;
        let loader = if self.application_cache {
            open_application_catalog(&roots(self.paths.cache().join("native-applications"))?)
        } else {
            NativeCatalog::new(CatalogOptions::new(roots(
                self.paths.cache().join("native-addons"),
            )?))
        }
        .map_err(activation_error)?;
        NativeAddonManager::new(
            Arc::new(store),
            loader,
            self.paths,
            self.linux_tools,
            self.presets,
            self.base,
            self.reserved
                .get()
                .expect("linked selection preflight frozen before activation")
                .clone(),
        )
        .map(Arc::new)
        .map_err(activation_error)
    }
}
const APPLICATION_CACHE_SLOTS: u64 = 64;

fn open_application_catalog(
    root: &std::path::Path,
) -> std::result::Result<NativeCatalog, LoaderError> {
    for index in 0..APPLICATION_CACHE_SLOTS {
        match NativeCatalog::new(CatalogOptions::new(root.join(format!("slot-{index:02}")))) {
            Err(LoaderError::CacheLocked(_)) => {}
            result => return result,
        }
    }
    Err(LoaderError::CapacityExhausted {
        resource: "application cache owners",
        limit: APPLICATION_CACHE_SLOTS,
    })
}

#[async_trait]
impl PluginFactory for NativeAddonFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() {
            return Err(MetaError::InvalidInput(
                "native addon manager configuration must be null".into(),
            ));
        }
        let mut prepared = PreparedActivation::unchanged();
        if self.require_service_owner {
            prepared = prepared.requiring_local::<rsi_service_host::ServiceOwnerContract>();
        }
        Ok(if self.capture_service_inputs {
            crate::integration_source::requirements(prepared)
        } else {
            prepared
        })
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let owner_lease = self
            .require_service_owner
            .then(|| plan.local::<rsi_service_host::ServiceOwnerContract>())
            .transpose()?;
        let owner = Arc::new(Worker {
            stop: CancellationToken::new(),
            task: Mutex::new(None),
            manager: Mutex::new(None),
        });
        let cleanup = Arc::clone(&owner);
        // The activation's root EffectTxn keeps its setup window open until
        // this function returns or is cancelled. Reserve undo before spawning;
        // install the task synchronously before the first await closes setup.
        plan.defer(
            "stop native addon staging worker",
            Box::new(move || {
                Box::pin(async move { cleanup.shutdown().await.map_err(|error| error.to_string()) })
            }),
        )?;
        let execution = plan.context().runtime().execution().clone();
        let (ready, receive) = oneshot::channel();
        let (requests, queue) = mpsc::channel(MAXIMUM_NATIVE_ADDON_REFRESH_REQUESTS);
        let task = execution.spawn(run(
            self.clone(),
            execution.clone(),
            Arc::clone(&owner),
            queue,
            ready,
            owner_lease,
        ));
        *(owner.task.lock()).unwrap_or_else(std::sync::PoisonError::into_inner) = Some(task);
        let manager = receive.await.map_err(|_| {
            MetaError::Activation("native addon worker did not initialize".into())
        })??;
        let source: Arc<dyn AgentCompositionSource> = if self.capture_service_inputs {
            crate::integration_source::capture(&plan, manager.clone(), &self.paths)?
        } else {
            manager.clone()
        };
        let control: Arc<dyn NativeAddonControl> = Arc::new(Control {
            manager: manager.clone(),
            requests,
            stop: owner.stop.clone(),
        });
        plan.provide_locals([
            LocalService::new::<AgentCompositionSourceContract>(source),
            LocalService::new::<NativeAddonControlContract>(control.clone()),
            LocalService::new::<NativeStagingContract>(Arc::new(NativeStaging {
                manager,
                control,
            })),
        ])
    }
}

struct Worker {
    stop: CancellationToken,
    task: Mutex<Option<Task<rsi_meta::Result<()>>>>,
    manager: Mutex<Option<Arc<NativeAddonManager>>>,
}
impl Worker {
    async fn shutdown(&self) -> rsi_meta::Result<()> {
        self.stop.cancel();
        if let Some(manager) = self
            .manager
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            manager.close();
        }
        let task = self
            .task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let result = match task {
            Some(task) => task
                .await
                .map_err(|_| MetaError::Activation("native addon worker ended unexpectedly".into()))
                .and_then(|result| result),
            None => Ok(()),
        };
        self.manager
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        result
    }
}
struct RefreshRequest(oneshot::Sender<Result<NativeAddonRefresh>>);
struct CloseOnDrop(Arc<NativeAddonManager>);
impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.0.close();
    }
}
#[derive(Debug)]
struct Control {
    manager: Arc<NativeAddonManager>,
    requests: mpsc::Sender<RefreshRequest>,
    stop: CancellationToken,
}
#[async_trait]
impl NativeAddonControl for Control {
    fn inspect(&self) -> NativeAddonInspection {
        self.manager.inspect()
    }
    async fn refresh(&self) -> Result<NativeAddonRefresh> {
        if self.stop.is_cancelled() {
            return Err(NativeAddonUpdateError::Closed);
        }
        let (reply, result) = oneshot::channel();
        self.requests
            .try_send(RefreshRequest(reply))
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => NativeAddonUpdateError::Busy,
                mpsc::error::TrySendError::Closed(_) => NativeAddonUpdateError::Closed,
            })?;
        tokio::select! {
            biased;
            () = self.stop.cancelled() => Err(NativeAddonUpdateError::Closed),
            result = result => result.unwrap_or(Err(NativeAddonUpdateError::Closed)),
        }
    }
}

async fn run(
    factory: NativeAddonFactory,
    execution: Execution,
    owner: Arc<Worker>,
    mut requests: mpsc::Receiver<RefreshRequest>,
    ready: oneshot::Sender<rsi_meta::Result<Arc<NativeAddonManager>>>,
    owner_lease: Option<Arc<rsi_service_host::HostOwnerLease>>,
) -> rsi_meta::Result<()> {
    let source_policy = factory.source_watch.clone();
    let mut source_watch = source_policy.subscribe();
    let initialized = execution
        .prepare(move || factory.open())
        .await
        .map_err(|_| {
            MetaError::Activation("native addon initialization ended unexpectedly".into())
        })?;
    let manager = match initialized {
        Ok(manager) => manager,
        Err(error) => {
            let _ = ready.send(Err(error));
            return Ok(());
        }
    };
    if let Some(lease) = owner_lease {
        manager.retain_service_owner(lease)?;
    }
    *(owner.manager.lock()).unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some(manager.clone());
    let _admission = CloseOnDrop(manager.clone());
    let result = async {
        if owner.stop.is_cancelled() { return Ok(()); }
        let _initial_attempt = refresh(&execution, &manager, false).await?;
        if ready.send(Ok(manager.clone())).is_err() { return Ok(()); }
        loop {
            let watching = *source_watch.borrow_and_update();
            tokio::select! {
                biased;
                () = owner.stop.cancelled() => return Ok(()),
                request = requests.recv() => {
                    let Some(RefreshRequest(reply)) = request else { return Ok(()); };
                    if !reply.is_closed() {
                        let result = refresh(&execution, &manager, true).await?;
                        let result = result.and_then(|receipt| receipt.ok_or(NativeAddonUpdateError::Selection("explicit refresh did not run")));
                        let _ = reply.send(result);
                    }
                }
                _ = source_watch.changed() => {}
                () = execution.sleep(Duration::from_secs(1)), if watching => {
                    if !manager.store_unchanged() {
                        let _attempt = refresh(&execution, &manager, false).await?;
                    }
                }
            }
        }
    }.await;
    manager.close();
    let drained = manager.drain_native(&execution).await;
    result.and(drained)
}

async fn refresh(
    execution: &Execution,
    manager: &Arc<NativeAddonManager>,
    explicit: bool,
) -> rsi_meta::Result<Result<Option<NativeAddonRefresh>>> {
    let manager = Arc::clone(manager);
    execution
        .prepare(move || {
            if explicit {
                manager.refresh().map(Some)
            } else {
                manager.refresh_changed()
            }
        })
        .await
        .map_err(|_| MetaError::Activation("native addon staging worker ended unexpectedly".into()))
}
fn activation_error(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn application_cache_pool_bounds_live_owners_and_reuses_released_slots() {
        let temp = tempfile::tempdir().unwrap();
        let mut owners: Vec<_> = (0..APPLICATION_CACHE_SLOTS)
            .map(|_| open_application_catalog(temp.path()).unwrap())
            .collect();
        assert!(matches!(
            open_application_catalog(temp.path()),
            Err(LoaderError::CapacityExhausted {
                resource: "application cache owners",
                limit: APPLICATION_CACHE_SLOTS
            })
        ));
        owners.pop();
        owners.push(open_application_catalog(temp.path()).unwrap());
        assert_eq!(
            std::fs::read_dir(temp.path()).unwrap().count(),
            usize::try_from(APPLICATION_CACHE_SLOTS).unwrap()
        );
        drop(owners);
        for _ in 0..=APPLICATION_CACHE_SLOTS {
            drop(open_application_catalog(temp.path()).unwrap());
        }
        assert_eq!(
            std::fs::read_dir(temp.path()).unwrap().count(),
            usize::try_from(APPLICATION_CACHE_SLOTS).unwrap()
        );
    }

    #[test]
    fn application_cache_pool_does_not_skip_malformed_slots() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("slot-00"), b"not a directory").unwrap();
        assert!(open_application_catalog(temp.path()).is_err());
        assert!(!temp.path().join("slot-01").exists());
    }
}
