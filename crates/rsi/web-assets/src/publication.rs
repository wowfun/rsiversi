use super::{Config, SharedAssetPool, StoredAsset, load};
use rsi_api_http::{HttpAsset, HttpAssets};
use rsi_api_protocol::ApiError;
use rsi_meta::{Execution, LocalContract};
use rsi_ui_protocol::RendererCatalog;
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::sync::{oneshot, watch};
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
    rsi_counters::observe!(Budgets);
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
    ) -> AssetResult<Arc<Self>> {
        rsi_counters::observe!(Hashing);
        let mut digest = Sha256::new();
        digest.update(b"rsi-web-bundle-v2\0");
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
                        rsi_counters::observe!(Verification);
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
    pending: Option<u64>,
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
        rsi_counters::observe!(Locking);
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
        let next = Bundle::new(files, current.desktop_bridge.clone())?;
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
        let initial_stamp = if config.watch {
            Some(self.stamp(config.clone()).await?)
        } else {
            None
        };
        let bundle = self.read(config.clone()).await?;
        rsi_counters::observe!(Locking);
        let mut state = self.state.lock().expect("Web assets poisoned");
        if self.stop.is_cancelled() {
            return Err(AssetError::Closed);
        }
        self.changed.send_replace(bundle.revision.clone());
        state.directory = Some(config.directory.clone());
        state.current = Some(bundle);
        drop(state);
        if let Some(stamp) = initial_stamp {
            self.start_watch(config, stamp);
        }
        Ok(())
    }
    async fn read(self: &Arc<Self>, config: Config) -> AssetResult<Arc<Bundle>> {
        let token = self.tasks.token();
        let owner = self.clone();
        self.execution
            .prepare(move || {
                let _token = token;
                let files = load(config, Some(&owner.stop), &owner.shared_pool)?;
                Bundle::new(files.files, files.desktop_bridge)
            })
            .await
            .map_err(|_| AssetError::Invalid("bundle reader stopped".into()))?
    }
    /// Current verified asset directory, or Closed after retirement.
    ///
    /// # Panics
    /// Panics if the asset state mutex was poisoned by an earlier panic.
    pub fn directory(&self) -> AssetResult<PathBuf> {
        if self.stop.is_cancelled() {
            return Err(AssetError::Closed);
        }
        rsi_counters::observe!(Locking);
        self.state
            .lock()
            .expect("Web assets poisoned")
            .directory
            .clone()
            .ok_or(AssetError::Closed)
    }
    /// Current exact bundle digest, or Closed after retirement.
    ///
    /// # Panics
    /// Panics if the asset state mutex was poisoned by an earlier panic.
    pub fn revision(&self) -> AssetResult<String> {
        if self.stop.is_cancelled() {
            return Err(AssetError::Closed);
        }
        rsi_counters::observe!(Locking);
        self.state
            .lock()
            .expect("Web assets poisoned")
            .current
            .as_ref()
            .map(|bundle| bundle.revision.clone())
            .ok_or(AssetError::Closed)
    }
    /// Descriptor retained with the current generation's verified bootstrap bytes.
    ///
    /// # Panics
    /// Panics if an earlier publication panic poisoned the generation state.
    pub fn desktop_bridge(&self) -> AssetResult<Option<rsi_api_protocol::ProtocolDescriptor>> {
        if self.stop.is_cancelled() {
            return Err(AssetError::Closed);
        }
        rsi_counters::observe!(Locking);
        self.state
            .lock()
            .expect("Web assets poisoned")
            .current
            .as_ref()
            .map(|bundle| bundle.desktop_bridge.clone())
            .ok_or(AssetError::Closed)
    }
    /// Coalesced successful publications, with no source-file polling.
    pub fn changes(&self) -> watch::Receiver<String> {
        self.changed.subscribe()
    }
    /// Shared retained file capacity, including escaped responses and complete leases.
    pub fn retained_bytes(&self) -> usize {
        rsi_counters::observe!(Budgets);
        self.shared_pool.used()
    }
    /// Acquires a complete graph before the caller fetches any module or manifest.
    ///
    /// # Panics
    /// Panics if the asset state mutex was poisoned by an earlier panic.
    pub fn acquire(self: &Arc<Self>, expected: &str) -> AssetResult<BundleLease> {
        rsi_counters::observe!(Locking);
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
        rsi_counters::observe!(Locking);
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
        rsi_counters::observe!(Locking);
        let mut state = self.state.lock().expect("Web assets poisoned");
        if self.stop.is_cancelled() {
            return Err(AssetError::Closed);
        }
        if state.pending.is_some() || state.candidate.is_some() {
            return Err(AssetError::Capacity);
        }
        state.next = state.next.checked_add(1).ok_or(AssetError::Capacity)?;
        let id = state.next;
        state.pending = Some(id);
        let token = self.tasks.token();
        let (send, receive) = oneshot::channel();
        let owner = self.clone();
        drop(state);
        self.execution.spawn_detached(async move {
            let _token = token;
            let result = owner.read(config).await.and_then(|bundle| {
                rsi_counters::observe!(Locking);
                let mut state = owner.state.lock().expect("Web assets poisoned");
                if owner.stop.is_cancelled() || state.pending != Some(id) {
                    return Err(AssetError::Closed);
                }
                state.candidate = Some((id, bundle));
                Ok(AssetCandidate {
                    owner: Arc::downgrade(&owner),
                    id,
                })
            });
            {
                rsi_counters::observe!(Locking);
                let mut state = owner.state.lock().expect("Web assets poisoned");
                if state.pending == Some(id) {
                    state.pending = None;
                }
            }
            let _ = send.send(result);
        });
        Ok(StageTicket(receive))
    }
    pub(super) async fn close(&self) {
        {
            rsi_counters::observe!(Locking);
            let mut state = self.state.lock().expect("Web assets poisoned");
            self.stop.cancel();
            state.current.take();
            state.candidate.take();
            state.pending.take();
            state.retiring.take();
            self.tasks.close();
        }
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
        rsi_counters::observe!(Locking);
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
pub struct StageTicket(oneshot::Receiver<AssetResult<AssetCandidate>>);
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
        rsi_counters::observe!(Locking);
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
            state.candidate.take();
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
        if candidate.desktop_bridge != current.desktop_bridge {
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
        state.current = Some(candidate);
        owner.changed.send_replace(revision.clone());
        Ok(revision)
    }
}
impl Drop for AssetCandidate {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.upgrade() {
            rsi_counters::observe!(Locking);
            let mut state = owner.state.lock().expect("Web assets poisoned");
            if state
                .candidate
                .as_ref()
                .is_some_and(|(id, _)| *id == self.id)
            {
                state.candidate.take();
            }
        }
    }
}

impl WebAssetControl {
    /// Last bounded automatic publication failure; successful publication clears it.
    ///
    /// # Panics
    /// Panics if a prior task poisoned diagnostic storage.
    pub fn diagnostic(&self) -> Option<String> {
        rsi_counters::observe!(Locking);
        self.diagnostic
            .lock()
            .expect("Web diagnostic poisoned")
            .clone()
    }
    fn start_watch(self: &Arc<Self>, config: Config, stamp: Vec<(u64, std::time::SystemTime)>) {
        let owner = self.clone();
        let token = self.tasks.token();
        self.execution.spawn_detached(async move {
            let _token = token;
            let mut previous = Some(stamp);
            loop {
                tokio::select! { biased;
                    () = owner.stop.cancelled() => break,
                    () = owner.execution.sleep(std::time::Duration::from_millis(250)) => {}
                }
                let result = async {
                    let next = owner.stamp(config.clone()).await?;
                    if previous.as_ref() == Some(&next) {
                        return Ok(());
                    }
                    previous = Some(next);
                    let expected = owner.revision()?;
                    owner
                        .stage_config(config.clone())?
                        .wait()
                        .await?
                        .publish(&expected)?;
                    *rsi_counters::observe!(Locking, owner.diagnostic.lock())
                        .expect("Web diagnostic poisoned") = None;
                    Ok::<(), AssetError>(())
                }
                .await;
                if let Err(error) = result {
                    let message: String = error.to_string().chars().take(1024).collect();
                    *rsi_counters::observe!(Locking, owner.diagnostic.lock())
                        .expect("Web diagnostic poisoned") = Some(message);
                }
            }
        });
    }
    async fn stamp(
        self: &Arc<Self>,
        mut config: Config,
    ) -> AssetResult<Vec<(u64, std::time::SystemTime)>> {
        rsi_counters::observe!(Fingerprinting);
        if config.discover_renderers {
            rsi_counters::observe!(Locking);
            let state = self.state.lock().expect("Web assets poisoned");
            if let Some(current) = &state.current {
                config.files = current
                    .files
                    .keys()
                    .map(|name| name[1..].to_owned())
                    .collect();
            }
        }
        let token = self.tasks.token();
        self.execution
            .prepare(move || {
                let _token = token;
                let directory =
                    super::open_directory(&config.directory).map_err(super::io_error)?;
                config
                    .files
                    .iter()
                    .map(|name| {
                        let file = super::open_file(&directory, &config.directory, name)
                            .map_err(super::io_error)?;
                        let metadata = file.metadata().map_err(super::io_error)?;
                        if !metadata.is_file() {
                            return Err(AssetError::Invalid(
                                "Web watch input is not a regular file".into(),
                            ));
                        }
                        Ok((
                            metadata.len(),
                            metadata.modified().map_err(super::io_error)?,
                        ))
                    })
                    .collect()
            })
            .await
            .map_err(|_| AssetError::Closed)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            state.current = Some(Bundle::new(BTreeMap::new(), None).unwrap());
        }
        assert!(owner.get(&url).await.unwrap().is_none());
        assert_eq!(response.bytes.as_bytes(), b"renderer");
        owner.close().await;
    }
}
