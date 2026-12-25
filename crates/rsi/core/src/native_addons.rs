//! Explicit native staging; source publication is independent of Runtime apply.
mod api;
pub(crate) mod bootstrap;
mod plugin;
#[cfg(test)]
mod tests;
use crate::{NativeAddonRecord, NativeAddonStore, StandardAddonBuilder, StandardAddonSet};
pub(crate) use api::NativeAddonApiFactory;
pub(crate) use plugin::NativeAddonFactory;
pub use plugin::{
    MAXIMUM_NATIVE_ADDON_REFRESH_REQUESTS, NativeAddonControl, NativeAddonControlContract,
};
pub(crate) use plugin::{NativeStaging, NativeStagingContract, SharedNativeAddonFactory};
use rsi_agent_composition::{AgentCompositionSnapshot, AgentCompositionSource};
use rsi_agent_presets::AgentPresetCatalog;
use rsi_host::HostPaths;
use rsi_meta::FactoryIdentity;
use rsi_meta_native_loader::NativeCatalog;
use serde::Serialize;
use std::{
    collections::BTreeSet,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};

/// Categorical selection state without source paths or native diagnostics.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeAddonHealth {
    /// Desired and staged selections match and new snapshots are admitted.
    Ready,
    /// Desired selection changed and needs an explicit refresh.
    Pending,
    /// The latest refresh failed; no stale snapshot is admitted.
    Failed,
    /// Desired source metadata cannot currently be validated.
    InvalidSource,
    /// Native finalization retained resources and permanently closed admission.
    Retained,
    /// The staging owner closed future selection.
    Closed,
}

/// A staging failure; it never claims Runtime rollback or source-file rollback.
#[derive(Debug, thiserror::Error)]
pub enum NativeAddonUpdateError {
    /// Desired source or content-addressed storage could not be read.
    #[error(transparent)]
    Store(#[from] crate::NativeAddonError),
    /// Native loading rejected the selected bytes.
    #[error("native addon loading failed: {0}")]
    Load(#[from] rsi_meta_native_loader::LoaderError),
    /// The complete proposed role catalog selection is invalid.
    #[error("invalid native selection: {0}")]
    Selection(&'static str),
    /// Another caller is staging this manager's selection.
    #[error("native addon refresh is already running")]
    Busy,
    /// Future selection is closed.
    #[error("native addon manager is closed")]
    Closed,
    /// Native resources were retained after failure; process recovery is required.
    #[error("native finalization retained resources; process recovery is required")]
    Retained,
}
type Result<T> = std::result::Result<T, NativeAddonUpdateError>;

/// Staging receipt, independent of Agent generation construction or Runtime apply.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct NativeAddonRefresh {
    /// Validated source revision at completion.
    pub source_revision: u64,
    /// Whether an executable catalog snapshot was replaced.
    pub changed: bool,
    /// Number of selected native factories.
    pub selected: usize,
}

/// Bounded, path-free observations from the source, staging owner and sole Loader.
/// These observations are not a transaction across filesystem and Loader activity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct NativeAddonInspection {
    /// New-selection admission and refresh state.
    pub health: NativeAddonHealth,
    /// Current source revision, absent if metadata is invalid.
    pub source_revision: Option<u64>,
    /// Revision used for the latest successfully staged selection.
    pub staged_revision: Option<u64>,
    /// Validated desired records; empty when source metadata is unavailable.
    pub desired: Vec<NativeAddonRecord>,
    /// Last successfully staged native records; existing pins may also retain older ones.
    pub staged: Vec<NativeAddonRecord>,
    /// Loader's retained failed-finalization count.
    pub retained_failed_finalizations: usize,
    /// Actual live private staging bytes in the Loader, including retained failures.
    pub staging_bytes: u64,
    /// Native callback bodies still admitted by the Loader.
    pub active_callbacks: usize,
    /// Live native instances, including their actual destruction lifetime.
    pub active_instances: usize,
    /// Host capabilities still held across the ABI boundary.
    pub host_capabilities: usize,
    /// Host output tokens still held across the ABI boundary.
    pub host_outputs: usize,
}

struct Staged {
    revision: u64,
    selected: Vec<NativeAddonRecord>,
    snapshot: Arc<AgentCompositionSnapshot>,
    catalog: StandardAddonSet,
}
struct State {
    current: Option<Staged>,
    failed: bool,
    attempted: Option<Vec<NativeAddonRecord>>,
}

/// One explicit role-catalog staging owner. Blocking refresh must be supervised by its caller.
/// It never constructs another Loader, runs builds, or starts background work.
pub struct NativeAddonManager {
    store: Arc<NativeAddonStore>,
    loader: NativeCatalog,
    paths: HostPaths,
    linux_tools: bool,
    presets: AgentPresetCatalog,
    base: StandardAddonSet,
    reserved: BTreeSet<String>,
    refresh: Mutex<()>,
    state: Mutex<State>,
    closed: AtomicBool,
    retained: AtomicBool,
    service_owner: Mutex<Option<Arc<rsi_service_host::HostOwnerLease>>>,
    observed_stamp: Mutex<Option<crate::addon_store::StoreWatchStamp>>,
    changed: tokio::sync::watch::Sender<u64>,
}
impl std::fmt::Debug for NativeAddonManager {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NativeAddonManager")
            .field("closed", &self.closed.load(Ordering::Acquire))
            .field("retained", &self.retained.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}
impl NativeAddonManager {
    pub(crate) fn new(
        store: Arc<NativeAddonStore>,
        loader: NativeCatalog,
        paths: HostPaths,
        linux_tools: bool,
        presets: AgentPresetCatalog,
        base: StandardAddonSet,
        reserved: BTreeSet<String>,
    ) -> rsi_host::Result<Self> {
        let snapshot = AgentCompositionSnapshot::new(presets.clone(), base.agent_catalog()?);
        Ok(Self {
            store,
            loader,
            paths,
            linux_tools,
            presets,
            base: base.clone(),
            reserved,
            refresh: Mutex::new(()),
            state: Mutex::new(State {
                current: Some(Staged {
                    revision: 0,
                    selected: Vec::new(),
                    snapshot: Arc::new(snapshot),
                    catalog: base,
                }),
                failed: false,
                attempted: None,
            }),
            closed: AtomicBool::new(false),
            retained: AtomicBool::new(false),
            service_owner: Mutex::new(None),
            observed_stamp: Mutex::new(None),
            changed: tokio::sync::watch::channel(0).0,
        })
    }

    /// Stages the complete current selection synchronously. This may execute trusted
    /// native code on the supplied Loader's bounded callback lanes, but no build command.
    pub fn refresh(&self) -> Result<NativeAddonRefresh> {
        self.refresh_selection(false)?
            .ok_or(NativeAddonUpdateError::Selection(
                "explicit refresh did not run",
            ))
    }

    fn refresh_changed(&self) -> Result<Option<NativeAddonRefresh>> {
        self.refresh_selection(true)
    }

    pub(super) fn store_unchanged(&self) -> bool {
        if self.check_admission().is_err() || self.state().failed {
            return false;
        }
        let expected = *self
            .observed_stamp
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(expected) = expected else {
            return false;
        };
        matches!(self.store.watch_stamp(), Ok(current) if current == expected)
    }

    fn refresh_selection(&self, only_changed: bool) -> Result<Option<NativeAddonRefresh>> {
        let _refresh = match self.refresh.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::WouldBlock) => return Err(NativeAddonUpdateError::Busy),
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
        };
        self.check_admission()?;
        // Invalid metadata is rejected by every source capture while unreadable.
        // Keep the last native attempt intact: repairing metadata must not
        // implicitly re-execute an unchanged, previously failed native candidate.
        let pre_stamp = self.store.watch_stamp().ok();
        let before = self.store.snapshot()?;
        {
            let mut state = self.state();
            if only_changed && state.attempted.as_ref() == Some(&before.enabled) {
                if !state.failed {
                    *self
                        .observed_stamp
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = pre_stamp;
                }
                return Ok(None);
            }
            state.attempted = Some(before.enabled.clone());
        }
        let result = self.stage(&before);
        if result.is_err() {
            self.state().failed = true;
            *self
                .observed_stamp
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        } else {
            *self
                .observed_stamp
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = pre_stamp;
        }
        result.map(Some)
    }

    fn stage(&self, before: &crate::NativeAddonSnapshot) -> Result<NativeAddonRefresh> {
        {
            let mut state = self.state();
            if !state.failed
                && let Some(current) = &mut state.current
                && current.selected == before.enabled
            {
                current.revision = before.revision;
                return Ok(NativeAddonRefresh {
                    source_revision: before.revision,
                    changed: false,
                    selected: before.enabled.len(),
                });
            }
        }
        let addons = self.load_catalog(&before.enabled)?;
        let snapshot = self.make_snapshot(&self.presets, &before.enabled, &addons)?;
        let after = self.store.snapshot()?;
        if after.enabled != before.enabled {
            return Err(NativeAddonUpdateError::Selection(
                "enabled selection changed during staging",
            ));
        }
        self.check_admission()?;
        let mut state = self.state();
        if self.closed.load(Ordering::Acquire) {
            return Err(NativeAddonUpdateError::Closed);
        }
        state.current = Some(Staged {
            revision: after.revision,
            selected: after.enabled,
            snapshot,
            catalog: addons,
        });
        state.failed = false;
        self.changed.send_replace(after.revision);
        Ok(NativeAddonRefresh {
            source_revision: after.revision,
            changed: true,
            selected: before.enabled.len(),
        })
    }

    fn load_catalog(&self, selected: &[NativeAddonRecord]) -> Result<StandardAddonSet> {
        validate_selection(&self.base, selected)?;
        if selected
            .iter()
            .any(|record| self.reserved.contains(record.plugin()))
        {
            return Err(NativeAddonUpdateError::Selection(
                "duplicate linked plugin identity",
            ));
        }
        let mut builder = StandardAddonBuilder::new("rsi.native.local");
        for record in selected {
            self.check_admission()?;
            let factory = self
                .loader
                .load_exact(self.store.artifact_path(record)?, record.artifact_sha256())?;
            if factory.identity()
                != &FactoryIdentity::native(record.plugin(), record.artifact_sha256())
            {
                return Err(NativeAddonUpdateError::Selection(
                    "ABI plugin identity differs from manifest",
                ));
            }
            builder
                .register_resolved(record.scope(), factory)
                .map_err(|_| NativeAddonUpdateError::Selection("native factory declaration"))?;
            for key in record.portable_services() {
                builder
                    .isolate_agent_portable(key.clone())
                    .map_err(|_| NativeAddonUpdateError::Selection("Portable isolation"))?;
            }
        }
        let addons = if selected.is_empty() {
            self.base.clone()
        } else {
            let addon = builder
                .build()
                .map_err(|_| NativeAddonUpdateError::Selection("native addon declaration"))?;
            self.base
                .merged(addon)
                .map_err(|_| NativeAddonUpdateError::Selection("combined addon catalog"))?
        };
        Ok(addons)
    }

    fn make_snapshot(
        &self,
        presets: &AgentPresetCatalog,
        selected: &[NativeAddonRecord],
        addons: &StandardAddonSet,
    ) -> Result<Arc<AgentCompositionSnapshot>> {
        let compiler = crate::agent_preset::native_agent_profile_compiler(
            &self.paths,
            self.linux_tools,
            &self.base,
            selected,
        )
        .map_err(|_| NativeAddonUpdateError::Selection("Agent compiler declaration"))?;
        let contributions = addons
            .agent_catalog()
            .map_err(|_| NativeAddonUpdateError::Selection("Agent contribution catalog"))?;
        let snapshot =
            AgentCompositionSnapshot::new(presets.clone().with_compiler(compiler), contributions);
        Ok(Arc::new(snapshot))
    }

    /// Closes new selection without revoking existing pins or claiming finalization.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.state().current = None;
    }

    /// Captures the current immutable role catalog without loading or activating code.
    /// Pending, failed or retained staging rejects new selection; existing snapshots live on.
    pub fn catalog(&self) -> Result<StandardAddonSet> {
        self.check_admission()?;
        let source = self.store.snapshot()?;
        let state = self.state();
        if state.failed {
            return Err(NativeAddonUpdateError::Selection("last refresh failed"));
        }
        let current = state
            .current
            .as_ref()
            .ok_or(NativeAddonUpdateError::Closed)?;
        if current.selected != source.enabled {
            return Err(NativeAddonUpdateError::Selection("native refresh pending"));
        }
        self.check_admission()?;
        Ok(current.catalog.clone())
    }

    /// Startup keeps linked management available without admitting a failed candidate.
    pub(crate) fn published_catalog(&self) -> Result<StandardAddonSet> {
        self.check_admission()?;
        let state = self.state();
        let current = state
            .current
            .as_ref()
            .ok_or(NativeAddonUpdateError::Closed)?;
        Ok(current.catalog.clone())
    }

    pub(crate) fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub(crate) fn changes_since(
        &self,
        selected: &StandardAddonSet,
    ) -> tokio::sync::watch::Receiver<u64> {
        // Publication replaces the catalog and sends under this same lock.
        let state = self.state();
        let mut changes = self.changes();
        if state
            .current
            .as_ref()
            .is_some_and(|current| !selected.same_generation(&current.catalog))
        {
            changes.mark_changed();
        }
        changes
    }

    pub(crate) fn retain_service_owner(
        &self,
        lease: Arc<rsi_service_host::HostOwnerLease>,
    ) -> rsi_meta::Result<()> {
        let mut owner = self
            .service_owner
            .lock()
            .expect("native service owner poisoned");
        if owner.as_ref().is_some_and(|old| !Arc::ptr_eq(old, &lease)) {
            return Err(rsi_meta::MetaError::Activation(
                "native staging already owns a different Service Owner".into(),
            ));
        }
        *owner = Some(lease);
        Ok(())
    }

    pub(crate) async fn drain_native(
        &self,
        execution: &rsi_meta::Execution,
    ) -> rsi_meta::Result<()> {
        loop {
            let snapshot = self.loader.snapshot();
            if snapshot.retained_failed_finalizations != 0 {
                // A retained native module can still own process-level resources. Keep
                // the corresponding Service Owner until process exit as well.
                if let Some(owner) = self
                    .service_owner
                    .lock()
                    .expect("native service owner poisoned")
                    .take()
                {
                    std::mem::forget(owner);
                }
                return Err(rsi_meta::MetaError::Activation(
                    "native finalization retained resources; process recovery required".into(),
                ));
            }
            if snapshot.staging_bytes == 0
                && snapshot.active_loads == 0
                && snapshot.active_callbacks == 0
                && snapshot.active_destructions == 0
            {
                self.service_owner
                    .lock()
                    .expect("native service owner poisoned")
                    .take();
                return Ok(());
            }
            execution.sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    /// Observes bounded metadata without native code execution or raw error text.
    pub fn inspect(&self) -> NativeAddonInspection {
        let source = self.store.snapshot().ok();
        let resources = self.loader.snapshot();
        if resources.retained_failed_finalizations != 0 {
            self.retained.store(true, Ordering::Release);
        }
        let state = self.state();
        let staged = state.current.as_ref();
        let health = if self.retained.load(Ordering::Acquire) {
            NativeAddonHealth::Retained
        } else if self.closed.load(Ordering::Acquire) {
            NativeAddonHealth::Closed
        } else if source.is_none() {
            NativeAddonHealth::InvalidSource
        } else if state.failed {
            NativeAddonHealth::Failed
        } else if source.as_ref().map(|source| &source.enabled)
            != staged.map(|staged| &staged.selected)
        {
            NativeAddonHealth::Pending
        } else {
            NativeAddonHealth::Ready
        };
        NativeAddonInspection {
            health,
            source_revision: source.as_ref().map(|source| source.revision),
            staged_revision: staged.map(|staged| staged.revision),
            desired: source.map_or_else(Vec::new, |source| source.enabled),
            staged: staged.map_or_else(Vec::new, |staged| staged.selected.clone()),
            retained_failed_finalizations: resources.retained_failed_finalizations,
            staging_bytes: resources.staging_bytes,
            active_callbacks: resources.active_callbacks,
            active_instances: resources.active_instances,
            host_capabilities: resources.host_capabilities,
            host_outputs: resources.host_outputs,
        }
    }

    fn check_admission(&self) -> Result<()> {
        if self.loader.snapshot().retained_failed_finalizations != 0 {
            self.retained.store(true, Ordering::Release);
        }
        if self.retained.load(Ordering::Acquire) {
            return Err(NativeAddonUpdateError::Retained);
        }
        if self.closed.load(Ordering::Acquire) {
            return Err(NativeAddonUpdateError::Closed);
        }
        Ok(())
    }
    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl AgentCompositionSource for NativeAddonManager {
    fn snapshot(&self) -> rsi_meta_profile::Result<Arc<AgentCompositionSnapshot>> {
        self.capture(None)
    }
}

impl NativeAddonManager {
    fn capture(
        &self,
        presets: Option<&AgentPresetCatalog>,
    ) -> rsi_meta_profile::Result<Arc<AgentCompositionSnapshot>> {
        let capture = || -> Result<_> {
            self.check_admission()?;
            let source = self.store.snapshot()?;
            let state = self.state();
            if state.failed {
                return Err(NativeAddonUpdateError::Selection("last refresh failed"));
            }
            let current = state
                .current
                .as_ref()
                .ok_or(NativeAddonUpdateError::Closed)?;
            if current.selected != source.enabled {
                return Err(NativeAddonUpdateError::Selection("native refresh pending"));
            }
            self.check_admission()?;
            match presets {
                None => Ok(Arc::clone(&current.snapshot)),
                Some(presets) => self.make_snapshot(presets, &current.selected, &current.catalog),
            }
        };
        capture().map_err(|_| rsi_meta_profile::ProfileError::Source {
            message: "native Agent catalog is unavailable; inspect the local addon manager".into(),
        })
    }
}

pub(crate) fn validate_selection(
    base: &StandardAddonSet,
    selected: &[NativeAddonRecord],
) -> Result<()> {
    let mut plugins: BTreeSet<_> = base
        .descriptions()
        .map(|entry| entry.plugin.clone())
        .collect();
    if selected.len()
        > rsi_host::HostLimits::default()
            .maximum_factories
            .saturating_sub(plugins.len())
    {
        return Err(NativeAddonUpdateError::Selection("factory capacity"));
    }
    if !selected.is_empty() {
        let reservation = StandardAddonBuilder::new("rsi.native.local")
            .build()
            .map_err(|_| NativeAddonUpdateError::Selection("native addon reservation"))?;
        base.merged(reservation)
            .map_err(|_| NativeAddonUpdateError::Selection("native addon identity or capacity"))?;
    }
    for record in selected {
        if record.target() != crate::native_addon_target() {
            return Err(NativeAddonUpdateError::Selection(
                "unsupported native target",
            ));
        }
        if !plugins.insert(record.plugin().to_owned()) {
            return Err(NativeAddonUpdateError::Selection(
                "duplicate plugin identity",
            ));
        }
    }
    Ok(())
}
