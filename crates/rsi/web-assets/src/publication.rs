use super::{Config, SharedAssetPool, StoredAsset, load};
use rsi_api_http::{HttpAsset, HttpAssets};
use rsi_api_protocol::ApiError;
use rsi_counters::Mutex;
use rsi_meta::{Execution, LocalContract};
use rsi_ui_protocol::RendererCatalog;
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{
        Arc, Weak,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::sync::watch;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const MANIFEST: &str = "ui-renderers.json";
pub use super::manifest::BOOTSTRAP;

/// Renderer publication rejection, distinct from HTTP transport failures.
#[derive(Debug, thiserror::Error)]
pub enum AssetError {
    /// Invalid source metadata, digest or import graph.
    #[error("invalid renderer bundle: {0}")]
    Invalid(String),
    /// Current/candidate/retiring ownership or shared byte admission is full.
    #[error("renderer publication capacity exhausted")]
    Capacity,
    /// All retiring `WebModuleGraph` generation slots are currently leased by active clients.
    #[error("retiring Web asset generations are all leased")]
    RetiringGenerationsFull,
    /// The expected current generation or candidate no longer matches.
    #[error("renderer publication changed")]
    Conflict,
    /// Bootstrap, Worker or a non-renderer file changed.
    #[error("bootstrap or Worker changes require restart")]
    RestartRequired,
    /// Owning plugin has retired.
    #[error("Web asset owner retired")]
    Closed,
}
/// Renderer publication result.
pub type AssetResult<T> = std::result::Result<T, AssetError>;

pub(super) fn renderer_catalog(manifest: &StoredAsset) -> AssetResult<RendererCatalog> {
    if manifest.file.resident().len() > rsi_ui_protocol::MAXIMUM_VIEW_BYTES {
        return Err(AssetError::Invalid(
            "renderer manifest exceeds limit".into(),
        ));
    }
    rsi_counters::observe!(Serialization);
    let catalog: RendererCatalog = serde_json::from_slice(manifest.file.resident().as_bytes())
        .map_err(|_| AssetError::Invalid("renderer manifest JSON".into()))?;
    catalog
        .validate()
        .map_err(|error| AssetError::Invalid(error.to_string()))?;
    Ok(catalog)
}

#[derive(Debug)]
struct Bundle {
    requires_application: bool,
    revision: String,
    desktop_bridge: Option<rsi_api_protocol::ProtocolDescriptor>,
    files: BTreeMap<String, StoredAsset>,
    renderer_files: BTreeSet<String>,
    catalog: Option<RendererCatalog>,
    leases: AtomicUsize,
}
impl Bundle {
    fn new(
        files: BTreeMap<String, StoredAsset>,
        desktop_bridge: Option<rsi_api_protocol::ProtocolDescriptor>,
        requires_application: bool,
    ) -> AssetResult<Arc<Self>> {
        rsi_counters::observe!(Hashing);
        let mut digest = Sha256::new();
        digest.update(b"rsi-web-bundle-v3\0");
        digest.update([u8::from(requires_application)]);
        rsi_counters::observe!(
            Serialization,
            serde_json::to_writer(&mut digest, &desktop_bridge)
        )
        .expect("closed descriptor");
        for (name, asset) in &files {
            asset.file.update(&mut digest, name);
            if asset.policy == rsi_api_http::DocumentPolicy::default() {
                digest.update([0]);
            } else {
                digest.update([1]);
                rsi_counters::observe!(
                    Serialization,
                    serde_json::to_writer(&mut digest, &asset.policy)
                )
                .expect("closed policy");
            }
        }
        let mut renderer_files = BTreeSet::new();
        let catalog = files
            .get(&format!("/{MANIFEST}"))
            .map(|manifest| {
                let catalog = renderer_catalog(manifest)?;
                for renderer in &catalog.renderers {
                    for file in &renderer.files {
                        if BOOTSTRAP.contains(&file.name.as_str()) || file.name == MANIFEST {
                            return Err(AssetError::Invalid(
                                "renderer graph includes bootstrap".into(),
                            ));
                        }
                        let name = format!("/{}", file.name);
                        let asset = files
                            .get(&name)
                            .ok_or_else(|| AssetError::Invalid("renderer file is absent".into()))?;
                        if hex::encode(asset.file.digest()) != file.sha256 {
                            return Err(AssetError::Invalid(
                                "renderer file digest mismatch".into(),
                            ));
                        }
                        renderer_files.insert(name);
                    }
                }
                renderer_files.insert(format!("/{MANIFEST}"));
                Ok(catalog)
            })
            .transpose()?;
        Ok(Arc::new(Self {
            revision: hex::encode(digest.finalize()),
            requires_application,
            desktop_bridge,
            files,
            renderer_files,
            catalog,
            leases: AtomicUsize::new(0),
        }))
    }
}
#[derive(Debug, Default)]
struct State {
    directory: Option<PathBuf>,
    current: Option<Arc<Bundle>>,
    retiring: Option<Weak<Bundle>>,
    candidate: Option<(u64, Arc<Bundle>)>,
    loading: bool,
    next: u64,
}
/// The same ordinary plugin owner serves HTTP bytes and renderer publication.
#[derive(Debug)]
pub struct WebAssetControl {
    state: Mutex<State>,
    shared_pool: SharedAssetPool,
    stop: CancellationToken,
    tasks: TaskTracker,
    execution: Execution,
    changed: watch::Sender<String>,
    diagnostic: Mutex<Option<String>>,
}
/// Local management authority; remote lease admission is a consuming API concern.
#[derive(Debug)]
pub struct WebAssetControlContract;
impl LocalContract for WebAssetControlContract {
    const KEY: &'static str = "rsi.web.assets.control";
    type Service = WebAssetControl;
}
impl WebAssetControl {
    pub(super) fn new(execution: Execution) -> Arc<Self> {
        Self::with_shared_pool(execution, SharedAssetPool::new())
    }
    pub(super) fn with_shared_pool(
        execution: Execution,
        shared_pool: SharedAssetPool,
    ) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State::default()),
            shared_pool,
            stop: CancellationToken::new(),
            tasks: TaskTracker::new(),
            execution,
            changed: watch::channel(String::new()).0,
            diagnostic: Mutex::new(None),
        })
    }
    /// Atomically publishes a new immutable bundle with `/index.html`'s inline-style CSP updated
    /// when `enabled` differs from the current bundle's policy, keeping `inline_styles()`,
    /// `Bundle.revision`, and `lookup()` strictly consistent without read-time mutation.
    ///
    /// # Panics
    /// Panics if the asset state mutex was poisoned by an earlier panic.
    pub fn reconfigure_inline_styles(&self, enabled: bool) -> AssetResult<bool> {
        let mut state = self.state.lock().expect("Web assets poisoned");
        if self.stop.is_cancelled() {
            return Err(AssetError::Closed);
        }
        let current = state.current.as_ref().ok_or(AssetError::Closed)?;
        let current_enabled = current.files.get("/index.html").is_some_and(|asset| {
            matches!(
                asset.policy,
                rsi_api_http::DocumentPolicy::TrustedExtensionApplication { .. }
            )
        });
        if current_enabled == enabled {
            return Ok(false);
        }
        let mut files = current.files.clone();
        if let Some(index) = files.get_mut("/index.html") {
            index.policy = super::workbench_policy("index.html", enabled);
        } else {
            return Ok(false);
        }
        let next = Bundle::new(
            files,
            current.desktop_bridge.clone(),
            current.requires_application,
        )?;
        let revision = next.revision.clone();
        state.retiring = Some(Arc::downgrade(current));
        state.current = Some(next);
        drop(state);
        self.changed.send_replace(revision);
        Ok(true)
    }
    /// Shared byte pool and content-addressed seed table backing this control owner.
    #[must_use]
    pub fn shared_pool(&self) -> SharedAssetPool {
        self.shared_pool.clone()
    }
    pub(super) async fn initialize(self: &Arc<Self>, config: Config) -> AssetResult<()> {
        let directory = config.directory.clone();
        let token = self.tasks.token();
        let owner = self.clone();
        let (bundle, watch) = self
            .execution
            .prepare(move || {
                let _token = token;
                let mut watch = config.watch.then(|| {
                    Box::new(Watch {
                        config: config.clone(),
                        inputs: Inputs::default(),
                    })
                });
                let bundle = owner.read(config, watch.as_mut().map(|watch| &mut watch.inputs))?;
                Ok::<_, AssetError>((bundle, watch))
            })
            .await
            .map_err(|_| AssetError::Invalid("bundle reader stopped".into()))??;
        let mut state = self.state.lock().expect("Web assets poisoned");
        if self.stop.is_cancelled() {
            return Err(AssetError::Closed);
        }
        self.changed.send_replace(bundle.revision.clone());
        state.directory = Some(directory);
        state.current = Some(bundle);
        drop(state);
        if let Some(watch) = watch {
            self.start_watch(watch);
        }
        Ok(())
    }

    fn read(&self, config: Config, inputs: Option<&mut Inputs>) -> AssetResult<Arc<Bundle>> {
        let files = load(config, Some(&self.stop), &self.shared_pool, inputs)?;
        Bundle::new(
            files.files,
            files.desktop_bridge,
            files.requires_application,
        )
    }
    /// Current verified asset directory, or Closed after retirement.
    ///
    /// # Panics
    /// Panics if the asset state mutex was poisoned by an earlier panic.
    pub fn directory(&self) -> AssetResult<PathBuf> {
        if self.stop.is_cancelled() {
            return Err(AssetError::Closed);
        }
        self.state
            .lock()
            .expect("Web assets poisoned")
            .directory
            .clone()
            .ok_or(AssetError::Closed)
    }
    /// Whether the verified launcher needs a workbench or custom document route.
    ///
    /// # Panics
    /// Panics if the asset state mutex was poisoned by an earlier panic.
    pub fn requires_application_document(&self) -> AssetResult<bool> {
        self.with_current(|bundle| bundle.requires_application)
    }

    /// Current exact bundle digest, or Closed after retirement.
    ///
    /// # Panics
    /// Panics if the asset state mutex was poisoned by an earlier panic.
    pub fn revision(&self) -> AssetResult<String> {
        self.with_current(|bundle| bundle.revision.clone())
    }

    fn with_current<T>(&self, read: impl FnOnce(&Bundle) -> T) -> AssetResult<T> {
        if self.stop.is_cancelled() {
            return Err(AssetError::Closed);
        }
        self.state
            .lock()
            .expect("Web assets poisoned")
            .current
            .as_deref()
            .map(read)
            .ok_or(AssetError::Closed)
    }
    /// Descriptor retained with the current generation's verified bootstrap bytes.
    ///
    /// # Panics
    /// Panics if an earlier publication panic poisoned the generation state.
    pub fn desktop_bridge(&self) -> AssetResult<Option<rsi_api_protocol::ProtocolDescriptor>> {
        self.with_current(|bundle| bundle.desktop_bridge.clone())
    }
    /// Coalesced successful publications, with no source-file polling.
    pub fn changes(&self) -> watch::Receiver<String> {
        self.changed.subscribe()
    }
    /// Shared retained file capacity, including escaped responses and complete leases.
    pub fn retained_bytes(&self) -> usize {
        self.shared_pool.used()
    }
    /// Acquires a complete graph before the caller fetches any module or manifest.
    ///
    /// # Panics
    /// Panics if the asset state mutex was poisoned by an earlier panic.
    pub fn acquire(self: &Arc<Self>, expected: &str) -> AssetResult<BundleLease> {
        let state = self.state.lock().expect("Web assets poisoned");
        if self.stop.is_cancelled() {
            return Err(AssetError::Closed);
        }
        let bundle = state.current.as_ref().ok_or(AssetError::Closed)?;
        if bundle.revision != expected {
            return Err(AssetError::Conflict);
        }
        bundle
            .leases
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                count.checked_add(1)
            })
            .map_err(|_| AssetError::Capacity)?;
        Ok(BundleLease {
            owner: Arc::downgrade(self),
            bundle: bundle.clone(),
        })
    }
    /// Admits one owned read before returning. Dropping its waiter cannot orphan
    /// a candidate; unclaimed completed candidates are discarded by their handles.
    ///
    /// # Panics
    /// Panics if the asset state mutex was poisoned by an earlier panic.
    pub fn stage(
        self: &Arc<Self>,
        directory: PathBuf,
        files: Vec<String>,
    ) -> AssetResult<StageTicket> {
        self.stage_config(Config {
            directory,
            files,
            watch: false,
            trusted_inline_styles: self.inline_styles(),
            pairing: None,
            discover_renderers: false,
        })
    }
    /// Stages an independently verified product bundle with the owning default file set.
    pub fn stage_verified(self: &Arc<Self>, directory: PathBuf) -> AssetResult<StageTicket> {
        self.stage_config(Config {
            directory,
            files: super::default_files(),
            watch: false,
            trusted_inline_styles: false,
            pairing: Some(super::pairing::Identity::Internal),
            discover_renderers: true,
        })
    }
    fn inline_styles(&self) -> bool {
        self.state
            .lock()
            .expect("Web assets poisoned")
            .current
            .as_ref()
            .and_then(|bundle| bundle.files.get("/index.html"))
            .is_some_and(|asset| {
                matches!(
                    asset.policy,
                    rsi_api_http::DocumentPolicy::TrustedExtensionApplication { .. }
                )
            })
    }
    fn stage_config(self: &Arc<Self>, config: Config) -> AssetResult<StageTicket> {
        config
            .validate()
            .map_err(|error| AssetError::Invalid(error.to_string()))?;
        let token = self.tasks.token();
        self.reserve_stage()?;
        let owner = self.clone();
        Ok(StageTicket(self.execution.prepare(move || {
            let _token = token;
            owner.read_stage(config, None)
        })))
    }

    fn reserve_stage(&self) -> AssetResult<()> {
        let mut state = self.state.lock().expect("Web assets poisoned");
        if self.stop.is_cancelled() {
            return Err(AssetError::Closed);
        }
        if state.loading || state.candidate.is_some() {
            return Err(AssetError::Capacity);
        }
        state.loading = true;
        Ok(())
    }

    fn read_stage(
        self: &Arc<Self>,
        config: Config,
        inputs: Option<&mut Inputs>,
    ) -> AssetResult<AssetCandidate> {
        let result = self.read(config, inputs);
        let mut state = self.state.lock().expect("Web assets poisoned");
        state.loading = false;
        if self.stop.is_cancelled() {
            return Err(AssetError::Closed);
        }
        let bundle = result?;
        let id = state.next.checked_add(1).ok_or(AssetError::Capacity)?;
        state.next = id;
        state.candidate = Some((id, bundle));
        Ok(AssetCandidate {
            owner: Arc::downgrade(self),
            id,
        })
    }

    pub(super) async fn close(&self) {
        let retired = {
            let mut state = self.state.lock().expect("Web assets poisoned");
            self.stop.cancel();
            self.tasks.close();
            std::mem::take(&mut *state)
        };
        drop(retired);
        self.tasks.wait().await;
    }
}
#[async_trait::async_trait]
impl HttpAssets for WebAssetControl {
    async fn get(&self, path: &str) -> rsi_api_protocol::Result<Option<HttpAsset>> {
        StoredAsset::response(self.lookup(path)?).await
    }
}
impl WebAssetControl {
    fn lookup(&self, path: &str) -> rsi_api_protocol::Result<Option<StoredAsset>> {
        let state = self.state.lock().expect("Web assets poisoned");
        if self.stop.is_cancelled() {
            return Err(ApiError::ShuttingDown);
        }
        let current = state.current.as_ref().ok_or(ApiError::Unavailable)?;
        if let Some(path) = path.strip_prefix("/rsi-renderers/") {
            let Some((revision, file)) = path.split_once('/') else {
                return Ok(None);
            };
            if !rsi_ui_protocol::digest_valid(revision) || !rsi_ui_protocol::asset_name_valid(file)
            {
                return Ok(None);
            }
            let bundle = if revision == current.revision
                && current.leases.load(Ordering::Acquire) != 0
            {
                Some(current.clone())
            } else {
                state
                    .retiring
                    .as_ref()
                    .and_then(Weak::upgrade)
                    .filter(|bundle| {
                        bundle.revision == revision && bundle.leases.load(Ordering::Acquire) != 0
                    })
            };
            let name = format!("/{file}");
            return Ok(bundle
                .filter(|bundle| bundle.renderer_files.contains(&name))
                .and_then(|bundle| bundle.files.get(&name).cloned()));
        }
        let name = if path == "/" { "/index.html" } else { path };
        if current.renderer_files.contains(name) {
            return Ok(None);
        }
        Ok(current.files.get(name).cloned())
    }
}
/// Complete immutable renderer graph, independently of individual HTTP response bytes.
#[derive(Debug)]
pub struct BundleLease {
    owner: Weak<WebAssetControl>,
    bundle: Arc<Bundle>,
}
impl Drop for BundleLease {
    fn drop(&mut self) {
        self.bundle.leases.fetch_sub(1, Ordering::AcqRel);
    }
}
impl BundleLease {
    /// Exact digest embedded into every renderer asset URL.
    pub fn revision(&self) -> &str {
        &self.bundle.revision
    }
    /// Admitted manifest metadata; absent for a static-only bundle.
    pub fn catalog(&self) -> Option<&RendererCatalog> {
        self.bundle.catalog.as_ref()
    }
    /// Constructs an exact same-generation URL for a declared renderer file.
    pub fn url(&self, name: &str) -> AssetResult<String> {
        let owner = self.owner.upgrade().ok_or(AssetError::Closed)?;
        if owner.stop.is_cancelled() {
            return Err(AssetError::Closed);
        }
        if !self.bundle.renderer_files.contains(&format!("/{name}")) {
            return Err(AssetError::Invalid("file is not in renderer graph".into()));
        }
        Ok(format!("/rsi-renderers/{}/{name}", self.bundle.revision))
    }
}
/// Completion waiter for one owned preparation. Its Drop does not cancel reading.
#[derive(Debug)]
pub struct StageTicket(rsi_meta::Task<AssetResult<AssetCandidate>>);
impl StageTicket {
    /// Receives one prepared candidate after complete digest and manifest validation.
    pub async fn wait(self) -> AssetResult<AssetCandidate> {
        self.0.await.map_err(|_| AssetError::Closed)?
    }
}
/// One bounded candidate held in its active owner; Drop releases unpublished storage.
#[derive(Debug)]
pub struct AssetCandidate {
    owner: Weak<WebAssetControl>,
    id: u64,
}
impl AssetCandidate {
    /// Publishes only if current still matches and at most one retiring lease remains.
    /// An unleased current may be replaced without releasing the older displayed graph.
    /// Capacity/conflict errors preserve the current generation and the candidate.
    ///
    /// # Panics
    /// Panics if the asset state mutex was poisoned by an earlier panic.
    pub fn publish(&self, expected: &str) -> AssetResult<String> {
        let owner = self.owner.upgrade().ok_or(AssetError::Closed)?;
        let mut state = owner.state.lock().expect("Web assets poisoned");
        if owner.stop.is_cancelled() {
            return Err(AssetError::Closed);
        }
        let current = state.current.as_ref().ok_or(AssetError::Closed)?;
        if current.revision != expected {
            return Err(AssetError::Conflict);
        }
        let (_, candidate) = state
            .candidate
            .as_ref()
            .filter(|(id, _)| *id == self.id)
            .ok_or(AssetError::Conflict)?;
        if candidate.revision == current.revision {
            let result = current.revision.clone();
            let _duplicate = state.candidate.take();
            drop(state);
            return Ok(result);
        }
        let retiring_is_leased = state
            .retiring
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|bundle| bundle.leases.load(Ordering::Acquire) != 0);
        if retiring_is_leased && current.leases.load(Ordering::Acquire) != 0 {
            return Err(AssetError::Capacity);
        }
        if candidate.desktop_bridge != current.desktop_bridge
            || candidate.requires_application != current.requires_application
        {
            return Err(AssetError::RestartRequired);
        }
        for (base, other) in [(current, candidate), (candidate, current)] {
            for (name, asset) in &base.files {
                if !base.renderer_files.contains(name)
                    && other.files.get(name).is_none_or(|other| {
                        asset.file.digest() != other.file.digest() || asset.policy != other.policy
                    })
                {
                    return Err(AssetError::RestartRequired);
                }
            }
        }
        if candidate.catalog.is_none() {
            return Err(AssetError::Invalid(
                "candidate has no renderer catalog".into(),
            ));
        }
        if !retiring_is_leased {
            state.retiring = Some(Arc::downgrade(current));
        }
        let (_, candidate) = state.candidate.take().expect("validated candidate");
        let revision = candidate.revision.clone();
        let _old = state.current.replace(candidate);
        owner.changed.send_replace(revision.clone());
        drop(state);
        Ok(revision)
    }
}
impl Drop for AssetCandidate {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.upgrade() {
            let _retired = owner
                .state
                .lock()
                .expect("Web assets poisoned")
                .candidate
                .take_if(|(id, _)| *id == self.id);
        }
    }
}

impl WebAssetControl {
    /// Last bounded automatic publication failure; successful publication clears it.
    ///
    /// # Panics
    /// Panics if a prior task poisoned diagnostic storage.
    pub fn diagnostic(&self) -> Option<String> {
        self.diagnostic
            .lock()
            .expect("Web diagnostic poisoned")
            .clone()
    }
    fn start_watch(self: &Arc<Self>, mut watch: Box<Watch>) {
        let owner = self.clone();
        let token = self.tasks.token();
        self.execution.spawn_detached(async move {
            let _token = token;
            loop {
                tokio::select! { biased;
                    () = owner.stop.cancelled() => break,
                    () = owner.execution.sleep(std::time::Duration::from_millis(250)) => {}
                }
                #[cfg(target_os = "linux")]
                if watch.inputs.quiet() {
                    continue;
                }
                let reader = owner.clone();
                let Ok(next) = owner
                    .execution
                    .prepare(move || {
                        if watch
                            .inputs
                            .changed(&watch.config.directory, &reader.execution)
                        {
                            let error = watch
                                .reload(&reader)
                                .err()
                                .map(|e| e.to_string().chars().take(1024).collect());
                            *reader.diagnostic.lock().expect("Web diagnostic poisoned") = error;
                        }
                        watch
                    })
                    .await
                else {
                    break;
                };
                watch = next;
            }
        });
    }
}

struct Watch {
    config: Config,
    inputs: Inputs,
}

impl Watch {
    fn reload(&mut self, owner: &Arc<WebAssetControl>) -> AssetResult<()> {
        let expected = owner.revision()?;
        owner.reserve_stage()?;
        let mut inputs = Inputs::default();
        let candidate = owner.read_stage(self.config.clone(), Some(&mut inputs))?;
        candidate.publish(&expected)?;
        self.inputs = inputs;
        Ok(())
    }
}

// Only a successful publication replaces the observed set.
#[derive(Default)]
pub(super) struct Inputs {
    files: Vec<(String, FileState)>,
    #[cfg(target_os = "linux")]
    signal: Option<(std::os::fd::OwnedFd, rsi_meta::Deadline)>,
}

impl Inputs {
    pub(super) fn observe(&mut self, directory: &super::AssetDirectory, name: &str) {
        self.files
            .push((name.to_owned(), file_state(directory, name)));
    }

    #[cfg(target_os = "linux")]
    fn quiet(&self) -> bool {
        self.signal.as_ref().is_some_and(|(fd, deadline)| {
            !deadline.has_elapsed()
                && rustix::io::read(fd, &mut [0u8; 512]) == Err(rustix::io::Errno::AGAIN)
        })
    }

    fn changed(&mut self, root: &std::path::Path, execution: &Execution) -> bool {
        rsi_counters::observe!(Fingerprinting);
        let directory = super::open_directory(root);
        #[cfg(target_os = "linux")]
        {
            // Arm before checking so an edit during the scan wakes the next poll.
            self.signal = directory.as_ref().ok().and_then(|dir| {
                let root =
                    rsi_files_native_fs::Directory::from_opened_file(dir.try_clone().ok()?).ok()?;
                let fd = root
                    .watch_parents(
                        self.files
                            .iter()
                            .map(|(name, _)| std::path::Path::new(name)),
                    )
                    .ok()?;
                Some((
                    fd,
                    execution.deadline_after(std::time::Duration::from_secs(5)),
                ))
            });
        }
        #[cfg(not(target_os = "linux"))]
        let _ = execution;
        let mut changed = false;
        for (name, previous) in &mut self.files {
            let next = match &directory {
                Ok(directory) => file_state(directory, name),
                Err(error) => Err(error.kind()),
            };
            if next != *previous {
                changed = true;
                *previous = next;
            }
        }
        changed
    }
}

#[cfg(unix)]
type FileState = Result<super::FileStamp, std::io::ErrorKind>;
#[cfg(not(unix))]
type FileState =
    Result<(u64, std::time::SystemTime, Option<std::time::SystemTime>), std::io::ErrorKind>;

fn file_state(directory: &super::AssetDirectory, name: &str) -> FileState {
    // statat can refuse links only at the final component.
    #[cfg(target_os = "linux")]
    if !name.contains('/') {
        let stat = rustix::fs::statat(directory, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|err| std::io::Error::from(err).kind())?;
        return Ok(super::FileStamp {
            dev: stat.st_dev,
            ino: stat.st_ino,
            size: stat.st_size.cast_unsigned(),
            mtime: stat.st_mtime,
            mtime_nsec: stat.st_mtime_nsec.cast_signed(),
            ctime: stat.st_ctime,
            ctime_nsec: stat.st_ctime_nsec.cast_signed(),
        });
    }
    let stat = super::open_file(directory, name)
        .and_then(|file| file.metadata())
        .map_err(|err| err.kind())?;
    #[cfg(unix)]
    return Ok(super::file_stamp(&stat));
    #[cfg(not(unix))]
    Ok((
        stat.len(),
        stat.modified().map_err(|err| err.kind())?,
        stat.created().ok(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn idle_assets_skip_the_reader_until_a_parent_event_or_recheck() {
        let execution = Execution::native(tokio::runtime::Handle::current());
        let root = tempfile::tempdir().unwrap();
        let dir = super::super::open_directory(root.path()).unwrap();
        let nested = root.path().join("assets");
        std::fs::create_dir(&nested).unwrap();
        std::fs::write(nested.join("a.js"), b"initial").unwrap();
        let mut inputs = Inputs::default();
        inputs.observe(&dir, "assets/a.js");
        inputs.observe(&dir, "rsi-build.json");
        assert!(!inputs.changed(root.path(), &execution));
        assert!(inputs.quiet());

        std::fs::write(nested.join("a.js"), b"replacement").unwrap();
        assert!(!inputs.quiet());
        assert!(inputs.changed(root.path(), &execution));
        assert!(inputs.quiet());

        std::fs::write(root.path().join("rsi-build.json"), b"{}").unwrap();
        assert!(!inputs.quiet());
        assert!(inputs.changed(root.path(), &execution));
        assert!(inputs.quiet());

        inputs.signal.as_mut().unwrap().1 = execution.deadline_after(std::time::Duration::ZERO);
        assert!(!inputs.quiet());
        std::fs::remove_dir_all(&nested).unwrap();
        assert!(inputs.changed(root.path(), &execution));
        assert!(inputs.signal.is_none());
    }

    #[tokio::test]
    async fn policy_only_bootstrap_change_requires_restart() {
        let owner = WebAssetControl::new(Execution::native(tokio::runtime::Handle::current()));
        let make = |policy| {
            let renderer = b"export function mount() {}";
            let catalog = serde_json::to_vec(&serde_json::json!({
                "format": 1,
                "renderers": [{
                    "id": "fixture.renderer", "abi": 1, "entry": "renderer.js",
                    "files": [{"name": "renderer.js", "sha256": hex::encode(Sha256::digest(renderer))}],
                    "schemas": [{"name": "fixture.model", "version": 1}],
                    "capabilities": [], "surfaces": ["pane"]
                }]
            })).unwrap();
            Bundle::new(
                BTreeMap::from([
                    (
                        "/preview-local.html".into(),
                        StoredAsset {
                            kind: rsi_api_http::AssetType::Html,
                            policy,
                            file: crate::AssetFile::Resident(
                                owner.shared_pool.copy(b"same document bytes").unwrap(),
                            ),
                        },
                    ),
                    (
                        "/renderer.js".into(),
                        StoredAsset {
                            kind: rsi_api_http::AssetType::JavaScript,
                            policy: rsi_api_http::DocumentPolicy::default(),
                            file: crate::AssetFile::Resident(
                                owner.shared_pool.copy(renderer).unwrap(),
                            ),
                        },
                    ),
                    (
                        "/ui-renderers.json".into(),
                        StoredAsset {
                            kind: rsi_api_http::AssetType::Json,
                            policy: rsi_api_http::DocumentPolicy::default(),
                            file: crate::AssetFile::Resident(
                                owner.shared_pool.copy(&catalog).unwrap(),
                            ),
                        },
                    ),
                ]),
                None,
                false,
            )
            .unwrap()
        };
        let current = make(rsi_api_http::DocumentPolicy::SandboxLocal);
        let candidate = make(rsi_api_http::DocumentPolicy::SandboxHttps);
        assert_ne!(current.revision, candidate.revision);
        let revision = current.revision.clone();
        {
            let mut state = owner.state.lock().unwrap();
            state.current = Some(current);
            state.candidate = Some((1, candidate));
        }
        let ticket = AssetCandidate {
            owner: Arc::downgrade(&owner),
            id: 1,
        };
        assert!(matches!(
            ticket.publish(&revision),
            Err(AssetError::RestartRequired)
        ));
        assert_eq!(owner.revision().unwrap(), revision);
        owner.close().await;
    }

    #[tokio::test]
    async fn staging_references_do_not_grant_renderer_access() {
        let owner = WebAssetControl::new(Execution::native(tokio::runtime::Handle::current()));
        let revision = "a".repeat(64);
        let bundle = Arc::new(Bundle {
            revision: revision.clone(),
            desktop_bridge: None,
            requires_application: false,
            files: BTreeMap::from([(
                "/renderer.js".into(),
                StoredAsset {
                    policy: rsi_api_http::DocumentPolicy::default(),
                    kind: rsi_api_http::AssetType::JavaScript,
                    file: crate::AssetFile::Resident(owner.shared_pool.copy(b"renderer").unwrap()),
                },
            )]),
            renderer_files: BTreeSet::from(["/renderer.js".into()]),
            catalog: None,
            leases: AtomicUsize::new(0),
        });
        owner.state.lock().unwrap().current = Some(bundle.clone());
        // `read` retains this same extra Arc throughout candidate preparation.
        let url = format!("/rsi-renderers/{revision}/renderer.js");
        assert!(owner.get(&url).await.unwrap().is_none());
        let lease = owner.acquire(&revision).unwrap();
        let response = owner.get(&url).await.unwrap().unwrap();
        drop(lease);
        assert!(owner.get(&url).await.unwrap().is_none());
        {
            let mut state = owner.state.lock().unwrap();
            state.retiring = Some(Arc::downgrade(&bundle));
            state.current = Some(Bundle::new(BTreeMap::new(), None, false).unwrap());
        }
        assert!(owner.get(&url).await.unwrap().is_none());
        assert_eq!(response.bytes.as_bytes(), b"renderer");
        owner.close().await;
    }
}
