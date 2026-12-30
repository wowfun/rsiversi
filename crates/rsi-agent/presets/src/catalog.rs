use crate::authoring;
use crate::{
    AgentPresetId, AgentPresetProfileCompiler, Metadata, PresetError, Result, clean_metadata_text,
};
use async_trait::async_trait;
use rsi_meta_profile::{ProfileBundle, ProfileCandidate, ProfileProgram};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// Required Profile source file inside one preset directory.
pub const COMPOSITION_FILE: &str = "agent.profile.toml";
/// Optional display metadata beside the Profile source.
pub const METADATA_FILE: &str = "preset.toml";
/// Maximum configured roots, including derived system and user roots.
pub const MAX_ROOTS: usize = 32;
/// Maximum filesystem rows examined by one roster discovery.
pub const MAX_ROSTER_ROWS: usize = 256;
/// Maximum encoded metadata bytes.
pub const MAX_METADATA_BYTES: usize = 16 * 1024;
/// Maximum directory depth copied by authoring.
pub const MAX_COPY_DEPTH: usize = 32;
/// Maximum filesystem entries traversed by authoring.
pub const MAX_COPY_ENTRIES: usize = 256;
/// Maximum aggregate bytes copied by authoring.
pub const MAX_COPY_BYTES: u64 = 16 * 1024 * 1024;

/// Trust assigned by the root from which a preset was discovered.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AgentPresetTrust {
    /// Deployment-owned preset.
    System,
    /// Locally authored preset with shell-equivalent trust.
    User,
}

/// Root class that supplied the winning preset row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AgentPresetSource {
    /// Product-supplied system root.
    System,
    /// Explicit Settings-configured read-only root.
    Configured,
    /// Standard writable user root.
    User,
}

/// One explicitly configured, read-only discovery root.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentPresetRoot {
    path: PathBuf,
    trust: AgentPresetTrust,
}

/// One immutable root input that participates in standard Host selection.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentPresetLaunchRoot {
    /// Exact absolute discovery authority.
    pub path: PathBuf,
    /// Optional sole preset identity for a byte-verified system asset.
    pub exact_id: Option<AgentPresetId>,
    /// Root precedence class.
    pub source: AgentPresetSource,
    /// Trust inherited by presets from this root.
    pub trust: AgentPresetTrust,
    /// Whether catalog authoring may mutate this root.
    pub writable: bool,
}

/// Frozen Agent-preset inputs relevant to one standard Host generation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentPresetLaunchIdentity {
    /// Deployment default before any user Settings override.
    pub base_default: AgentPresetId,
    /// Ordered discovery roots and exact-preset authorities.
    pub roots: Vec<AgentPresetLaunchRoot>,
}

impl AgentPresetRoot {
    /// Creates one root from explicit absolute filesystem authority.
    ///
    /// # Errors
    ///
    /// Returns [`PresetError::InvalidRoot`] when `path` is not absolute.
    pub fn new(path: impl Into<PathBuf>, trust: AgentPresetTrust) -> Result<Self> {
        let path = path.into();
        validate_root_path(&path)?;
        Ok(Self { path, trust })
    }

    /// Returns the exact configured path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the trust assigned to rows from this root.
    pub const fn trust(&self) -> AgentPresetTrust {
        self.trust
    }
}

/// Frozen catalog roots and deployment default.
#[derive(Clone, Debug)]
pub struct AgentPresetCatalogConfig {
    base_default: AgentPresetId,
    system_sources: Vec<SystemSourceSpec>,
    configured_roots: Vec<AgentPresetRoot>,
    user_root: Option<PathBuf>,
}

struct PackagedAgentPreset {
    bundle: ProfileBundle,
    metadata: &'static str,
    display: OnceLock<Metadata>,
    publish: Arc<dyn Fn() -> Result<()> + Send + Sync>,
}

impl std::fmt::Debug for PackagedAgentPreset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PackagedAgentPreset")
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
enum SystemSourceSpec {
    Root(PathBuf),
    Preset {
        id: AgentPresetId,
        path: PathBuf,
        package: Option<Arc<PackagedAgentPreset>>,
    },
}

impl AgentPresetCatalogConfig {
    /// Creates a catalog configuration without derived roots.
    pub fn new(base_default: AgentPresetId) -> Self {
        Self {
            base_default,
            system_sources: Vec::new(),
            configured_roots: Vec::new(),
            user_root: None,
        }
    }

    /// Appends one deployment-owned system root before every configured root.
    #[must_use]
    pub fn with_system_root(mut self, path: impl Into<PathBuf>) -> Self {
        self.system_sources
            .push(SystemSourceSpec::Root(path.into()));
        self
    }

    /// Appends one exact deployment-owned preset directory.
    ///
    /// Unlike a system root, this authority never discovers sibling
    /// directories. It is intended for a byte-verified shipped asset whose
    /// containing cache directory is not itself trusted.
    #[must_use]
    pub fn with_system_preset(mut self, id: AgentPresetId, path: impl Into<PathBuf>) -> Self {
        self.system_sources.push(SystemSourceSpec::Preset {
            id,
            path: path.into(),
            package: None,
        });
        self
    }

    /// Adds a system profile and immutable TOML metadata. The publisher is only
    /// used for explicit local file operations at the declared location.
    #[must_use]
    pub fn with_packaged_preset(
        mut self,
        id: AgentPresetId,
        path: PathBuf,
        bundle: ProfileBundle,
        metadata: &'static str,
        publish: Arc<dyn Fn() -> Result<()> + Send + Sync>,
    ) -> Self {
        self.system_sources.push(SystemSourceSpec::Preset {
            id,
            path,
            package: Some(Arc::new(PackagedAgentPreset {
                bundle,
                metadata,
                display: OnceLock::new(),
                publish,
            })),
        });
        self
    }

    /// Appends one configured read-only root.
    #[must_use]
    pub fn with_configured_root(mut self, root: AgentPresetRoot) -> Self {
        self.configured_roots.push(root);
        self
    }

    /// Appends the sole locally writable user root.
    #[must_use]
    pub fn with_user_root(mut self, path: impl Into<PathBuf>) -> Self {
        self.user_root = Some(path.into());
        self
    }
}

/// Catalog health of one discoverable id.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AgentPresetHealth {
    /// Composition passed bounded pure Profile compilation.
    Healthy,
    /// Composition cannot be handed to later Profile compilation.
    Broken {
        /// Safe reason naming the owning file condition.
        reason: String,
    },
}

/// One path-free roster row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentPresetRow {
    /// Stable directory identity.
    pub id: AgentPresetId,
    /// Root class that supplied this winning row.
    pub source: AgentPresetSource,
    /// Trust inherited from the winning root.
    pub trust: AgentPresetTrust,
    /// Whether this is the effective default.
    pub is_default: bool,
    /// Optional display name.
    pub name: Option<String>,
    /// Optional one-sentence description.
    pub description: Option<String>,
    /// Current filesystem health.
    pub health: AgentPresetHealth,
}

/// Fresh roster plus its local authoring capability.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentPresetRoster {
    /// Effective ID, including defaults without a winning directory.
    pub default: AgentPresetId,
    /// First-root-wins rows in deterministic root and metadata order.
    pub presets: Vec<AgentPresetRow>,
    /// Whether an explicit writable user root is configured.
    pub authorable: bool,
}

/// One preset's bounded composition document.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentPresetDocument {
    /// Stable preset id.
    pub id: AgentPresetId,
    /// Root class that supplied the document.
    pub source: AgentPresetSource,
    /// Winning root trust.
    pub trust: AgentPresetTrust,
    /// Exact UTF-8 Profile source.
    pub content: String,
    /// Opaque version of the writable root. Read-only sources have no revision.
    pub revision: Option<String>,
    /// Optional display name.
    pub name: Option<String>,
    /// Optional description.
    pub description: Option<String>,
}

/// One selected roster row and the source details available for it.
#[derive(Clone, Debug)]
pub struct AgentPresetInspection {
    /// Metadata and current health of the winning source.
    pub preset: AgentPresetRow,
    /// Exact source text when healthy.
    pub content: Option<String>,
    /// Effective source layers when requested for a healthy preset.
    pub origins: Option<rsi_meta_profile::ProfileOrigins>,
}

/// Winning root and optional compiled Profile for a plugin preview.
#[derive(Debug)]
pub struct AgentPresetPreview {
    /// Root class also available when compilation fails.
    pub source: AgentPresetSource,
    /// Current program when the selected source compiles.
    pub candidate: Option<Arc<ProfileCandidate>>,
}

/// User-default persistence adapter supplied by the owning application.
#[async_trait]
pub trait AgentPresetDefaultStore: std::fmt::Debug + Send + Sync + 'static {
    /// Loads the current user override, or `None` to inherit the deployment base.
    async fn load(&self) -> Result<Option<AgentPresetId>>;
    /// Atomically replaces or clears the user override.
    async fn replace(&self, selected: Option<AgentPresetId>) -> Result<()>;
    /// Clears only this identity, without overwriting a concurrent selection.
    async fn clear_if_selected(&self, id: &AgentPresetId) -> Result<()>;
}

#[derive(Debug)]
struct NoDefaultOverride;

#[async_trait]
impl AgentPresetDefaultStore for NoDefaultOverride {
    async fn load(&self) -> Result<Option<AgentPresetId>> {
        Ok(None)
    }

    async fn clear_if_selected(&self, _: &AgentPresetId) -> Result<()> {
        Ok(())
    }

    async fn replace(&self, selected: Option<AgentPresetId>) -> Result<()> {
        if selected.is_some() {
            Err(PresetError::DefaultStoreUnavailable)
        } else {
            Ok(())
        }
    }
}

#[derive(Clone, Debug)]
struct RootSpec {
    path: PathBuf,
    exact_id: Option<AgentPresetId>,
    source: AgentPresetSource,
    trust: AgentPresetTrust,
    writable: bool,
    package: Option<Package>,
}

#[derive(Clone, Debug)]
struct Package {
    source: Arc<PackagedAgentPreset>,
    candidate: Arc<OnceLock<std::result::Result<Arc<ProfileCandidate>, String>>>,
}

impl RootSpec {
    fn compile(
        &self,
        directory: &Path,
        compiler: &AgentPresetProfileCompiler,
    ) -> std::result::Result<Arc<ProfileCandidate>, String> {
        match &self.package {
            Some(package) => package
                .candidate
                .get_or_init(|| {
                    compiler
                        .compile_program(&ProfileProgram::from_bundle(
                            package.source.bundle.clone(),
                        ))
                        .map(Arc::new)
                })
                .clone(),
            None => compiler.compile_shared(&directory.join(COMPOSITION_FILE)),
        }
    }

    fn metadata(&self, directory: &Path) -> Metadata {
        match &self.package {
            Some(package) => package
                .source
                .display
                .get_or_init(|| parse_metadata(package.source.metadata))
                .clone(),
            None => read_metadata(&directory.join(METADATA_FILE)),
        }
    }

    fn row(
        &self,
        id: AgentPresetId,
        default: &AgentPresetId,
        metadata: Metadata,
        health: AgentPresetHealth,
    ) -> AgentPresetRow {
        AgentPresetRow {
            is_default: id == *default,
            id,
            source: self.source,
            trust: self.trust,
            name: metadata.name,
            description: metadata.description,
            health,
        }
    }
}

struct ResolvedPreset<'a> {
    id: &'a AgentPresetId,
    path: Cow<'a, Path>,
    root: &'a RootSpec,
}

impl<'a> ResolvedPreset<'a> {
    fn read_content(&self, maximum: u64) -> Result<Cow<'_, str>> {
        match &self.root.package {
            Some(package) => {
                let content = package.source.bundle.root_document();
                if content.len() as u64 > maximum {
                    return Err(PresetError::BrokenPreset {
                        id: self.id.as_str().to_owned(),
                        reason: format!(
                            "the composition file {COMPOSITION_FILE} exceeds {maximum} bytes"
                        ),
                    });
                }
                Ok(Cow::Borrowed(content))
            }
            None => read_utf8_regular(
                &self.path.join(COMPOSITION_FILE),
                maximum,
                "read composition",
            )
            .map(Cow::Owned),
        }
    }

    fn checked_content(&self, content: Cow<'_, str>, maximum: u64) -> Result<String> {
        if let Cow::Owned(original) = &content
            && read_utf8_regular(
                &self.path.join(COMPOSITION_FILE),
                maximum,
                "re-read composition",
            )? != *original
        {
            return Err(PresetError::BrokenPreset {
                id: self.id.as_str().to_owned(),
                reason: "composition changed while it was compiled".into(),
            });
        }
        Ok(content.into_owned())
    }

    fn location(self) -> Result<Cow<'a, Path>> {
        if let Some(package) = &self.root.package {
            (package.source.publish)()?;
        }
        Ok(self.path)
    }
}

/// Bounded process-local Agent-preset catalog.
#[derive(Clone, Debug)]
pub struct AgentPresetCatalog {
    roots: Vec<RootSpec>,
    user_root: Option<PathBuf>,
    base_default: AgentPresetId,
    defaults: Arc<dyn AgentPresetDefaultStore>,
    compiler: Arc<AgentPresetProfileCompiler>,
    mutations: Arc<tokio::sync::Mutex<()>>,
}

impl AgentPresetCatalog {
    /// Derives independent root/default authority using this exact frozen compiler.
    ///
    /// # Errors
    /// Rejects invalid roots under the same rules as `new`.
    pub fn with_config(&self, config: AgentPresetCatalogConfig) -> Result<Self> {
        Self::new(config, self.compiler.clone())
    }
    /// Replaces the frozen compiler while preserving discovery, default and
    /// shared authoring authority. Existing clones keep their own compiler.
    #[must_use]
    pub fn with_compiler(mut self, compiler: impl Into<Arc<AgentPresetProfileCompiler>>) -> Self {
        let compiler = compiler.into();
        if Arc::ptr_eq(&self.compiler, &compiler) {
            return self;
        }
        self.compiler = compiler;
        for package in self
            .roots
            .iter_mut()
            .filter_map(|root| root.package.as_mut())
        {
            package.candidate = Arc::default();
        }
        self
    }

    /// Adopts only the other catalog's frozen compiler and contribution policy.
    #[must_use]
    pub fn with_compiler_of(self, other: &Self) -> Self {
        self.with_compiler(Arc::clone(&other.compiler))
    }

    /// Binds future default selection to a product-owned store without changing roots or compiler identity.
    #[must_use]
    pub fn with_selection_store(mut self, defaults: Arc<dyn AgentPresetDefaultStore>) -> Self {
        self.defaults = defaults;
        self
    }

    /// Freezes root precedence without touching the filesystem.
    ///
    /// # Errors
    ///
    /// Returns an error for a relative or duplicate root, or more than
    /// [`MAX_ROOTS`] roots.
    pub fn new(
        config: AgentPresetCatalogConfig,
        compiler: impl Into<Arc<AgentPresetProfileCompiler>>,
    ) -> Result<Self> {
        Self::with_default_store(config, Arc::new(NoDefaultOverride), compiler)
    }

    /// Freezes root precedence with an injected user-default store.
    ///
    /// # Errors
    ///
    /// Returns an error for a relative or duplicate root, or more than
    /// [`MAX_ROOTS`] roots.
    pub fn with_default_store(
        config: AgentPresetCatalogConfig,
        defaults: Arc<dyn AgentPresetDefaultStore>,
        compiler: impl Into<Arc<AgentPresetProfileCompiler>>,
    ) -> Result<Self> {
        let mut roots = Vec::new();
        for source in config.system_sources {
            let (path, exact_id, package) = match source {
                SystemSourceSpec::Root(path) => (path, None, None),
                SystemSourceSpec::Preset { id, path, package } => (path, Some(id), package),
            };
            validate_root_path(&path)?;
            roots.push(RootSpec {
                path,
                exact_id,
                source: AgentPresetSource::System,
                trust: AgentPresetTrust::System,
                writable: false,
                package: package.map(|source| Package {
                    source,
                    candidate: Arc::default(),
                }),
            });
        }
        roots.extend(config.configured_roots.into_iter().map(|root| RootSpec {
            path: root.path,
            exact_id: None,
            source: AgentPresetSource::Configured,
            trust: root.trust,
            writable: false,
            package: None,
        }));
        if let Some(path) = &config.user_root {
            validate_root_path(path)?;
            roots.push(RootSpec {
                path: path.clone(),
                exact_id: None,
                source: AgentPresetSource::User,
                trust: AgentPresetTrust::User,
                writable: true,
                package: None,
            });
        }
        if roots.len() > MAX_ROOTS {
            return Err(PresetError::TooManyRoots { maximum: MAX_ROOTS });
        }
        let mut seen = BTreeSet::new();
        for root in &roots {
            if !seen.insert(root.path.clone()) {
                return Err(PresetError::InvalidRoot(format!(
                    "duplicate root {}",
                    root.path.display()
                )));
            }
        }
        Ok(Self {
            roots,
            user_root: config.user_root,
            base_default: config.base_default,
            defaults,
            compiler: compiler.into(),
            mutations: Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    /// Returns the frozen root/trust identity without reading preset sources or Settings.
    ///
    /// The current user default and every preset source digest are deliberately
    /// excluded: they select an Agent generation inside an already running Host.
    pub fn launch_identity(&self) -> AgentPresetLaunchIdentity {
        AgentPresetLaunchIdentity {
            base_default: self.base_default.clone(),
            roots: self
                .roots
                .iter()
                .map(|root| AgentPresetLaunchRoot {
                    path: root.path.clone(),
                    exact_id: root.exact_id.clone(),
                    source: root.source,
                    trust: root.trust,
                    writable: root.writable,
                })
                .collect(),
        }
    }

    /// Re-reads every root and returns a path-free roster.
    ///
    /// # Errors
    ///
    /// Returns an error when the default adapter or root scan fails, or the
    /// scan exceeds [`MAX_ROSTER_ROWS`].
    pub async fn roster(&self) -> Result<AgentPresetRoster> {
        self.roster_with_selection(self.defaults.load().await?)
    }

    /// Discovers the current sources with an already observed user choice.
    ///
    /// # Errors
    /// Returns a scan error or a roster capacity error.
    pub fn roster_with_selection(
        &self,
        selected: Option<AgentPresetId>,
    ) -> Result<AgentPresetRoster> {
        let default = selected.unwrap_or_else(|| self.base_default.clone());
        let mut ids = BTreeSet::new();
        let mut presets = Vec::new();
        let mut examined = 0;
        for root in &self.roots {
            let start = presets.len();
            scan_root(root, &mut examined, |id, path| {
                if !ids.insert(id.clone()) {
                    return;
                }
                let metadata = root.metadata(path);
                let order = metadata.order.unwrap_or(i64::MAX);
                let row = root.row(id, &default, metadata, self.composition_health(root, path));
                presets.push((order, row));
            })?;
            presets[start..].sort_unstable_by(|(left_order, left), (right_order, right)| {
                left_order
                    .cmp(right_order)
                    .then_with(|| left.id.cmp(&right.id))
            });
        }
        let mut default = default;
        if !ids.contains(&default)
            && let Some(alias) = super::missing_alias(&default)
        {
            default = alias;
            if let Some((_, row)) = presets.iter_mut().find(|(_, row)| row.id == default) {
                row.is_default = true;
            }
        }
        Ok(AgentPresetRoster {
            default,
            presets: presets.into_iter().map(|(_, row)| row).collect(),
            authorable: self.user_root.is_some(),
        })
    }

    /// Probes one composition without enumerating siblings or reading display metadata.
    ///
    /// # Errors
    /// Returns an error if the configured root cannot be inspected.
    pub fn health(&self, id: &AgentPresetId) -> Result<Option<AgentPresetHealth>> {
        Ok(self
            .find_selected(id)?
            .map(|preset| self.composition_health(preset.root, &preset.path)))
    }

    fn composition_health(&self, root: &RootSpec, directory: &Path) -> AgentPresetHealth {
        match root.compile(directory, &self.compiler) {
            Ok(_) => AgentPresetHealth::Healthy,
            Err(reason) => AgentPresetHealth::Broken { reason },
        }
    }

    /// Reads one preset's exact bounded root text without compiling it.
    ///
    /// # Errors
    ///
    /// Returns an error when the preset is missing or its bounded source cannot be read.
    pub fn document(&self, id: &AgentPresetId) -> Result<AgentPresetDocument> {
        self.document_at(&self.resolve_selected(id)?)
    }

    /// Reads the winning document, returning absence without listing available presets.
    ///
    /// # Errors
    /// Rejects unreadable roots and files outside the document's type and byte bounds.
    pub fn document_if_present(&self, id: &AgentPresetId) -> Result<Option<AgentPresetDocument>> {
        self.find_selected(id)?
            .map(|preset| self.document_at(&preset))
            .transpose()
    }

    fn document_at(&self, preset: &ResolvedPreset<'_>) -> Result<AgentPresetDocument> {
        let maximum = self.compiler.document_byte_limit();
        #[cfg(any(unix, windows))]
        let (content, revision) = if preset.root.writable {
            let (content, revision) = crate::document::read(&preset.path, maximum)?;
            (content, Some(revision))
        } else {
            (preset.read_content(maximum)?.into_owned(), None)
        };
        #[cfg(not(any(unix, windows)))]
        let (content, revision) = (preset.read_content(maximum)?.into_owned(), None);
        let metadata = preset.root.metadata(&preset.path);
        Ok(AgentPresetDocument {
            id: preset.id.clone(),
            source: preset.root.source,
            trust: preset.root.trust,
            content,
            revision,
            name: metadata.name,
            description: metadata.description,
        })
    }

    /// Inspects only the requested preset, including its health when it cannot compile.
    ///
    /// # Errors
    /// Returns discovery, default-store or source-read failures. A changing
    /// source cannot supply successful document text.
    pub async fn inspect(
        &self,
        id: &AgentPresetId,
        include_origins: bool,
    ) -> Result<AgentPresetInspection> {
        let preset = self.resolve_selected(id)?;
        let default = self.default_id().await?;
        // Keep the initial text across preflight to detect an authored edit.
        // An invalid program still supplies its compiler diagnostic when its file is absent.
        let maximum = self.compiler.document_byte_limit();
        let initial = preset.read_content(maximum);
        let inspection = if include_origins {
            let program = match &preset.root.package {
                Some(package) => ProfileProgram::from_bundle(package.source.bundle.clone()),
                None => ProfileProgram::from_file(preset.path.join(COMPOSITION_FILE)),
            };
            self.compiler.origins(&program).map(Some)
        } else {
            preset
                .root
                .compile(&preset.path, &self.compiler)
                .map(|_| None)
        };
        let (health, content, origins) = match (inspection, initial) {
            (Ok(origins), initial) => (
                AgentPresetHealth::Healthy,
                Some(preset.checked_content(initial?, maximum)?),
                origins,
            ),
            (Err(reason), _) => (AgentPresetHealth::Broken { reason }, None, None),
        };
        let metadata = preset.root.metadata(&preset.path);
        Ok(AgentPresetInspection {
            preset: preset
                .root
                .row(preset.id.clone(), &default, metadata, health),
            content,
            origins,
        })
    }

    /// Rebuilds one selected preset into a pure Profile candidate.
    ///
    /// This is the authoritative source-compilation seam for Agent generation
    /// construction. Roster health is only an earlier point-in-time result.
    ///
    /// # Errors
    ///
    /// Returns a bounded redacted [`PresetError::BrokenPreset`] when the
    /// selected source or one of its transitive includes no longer compiles.
    pub fn compile(&self, id: &AgentPresetId) -> Result<ProfileCandidate> {
        self.compile_shared(id).map(Arc::unwrap_or_clone)
    }

    /// Reuses an immutable compiled tree only after checking its exact source bytes.
    ///
    /// # Errors
    /// Rejects absent, unreadable or invalid current sources, including on cache hits.
    pub fn compile_shared(&self, id: &AgentPresetId) -> Result<Arc<ProfileCandidate>> {
        self.compile_at(&self.resolve_selected(id)?)
    }

    /// Resolve a Session selection without changing exact authoring lookups.
    ///
    /// # Errors
    /// A discovery failure cannot be treated as a missing preset.
    pub fn effective_id(&self, requested: AgentPresetId) -> Result<AgentPresetId> {
        if let Some(alias) = super::missing_alias(&requested)
            && self.find_selected(&requested)?.is_none()
        {
            return Ok(alias);
        }
        Ok(requested)
    }

    /// Checks only the requested native source before consulting an application provider.
    /// An existing invalid source retains its diagnostic and precedence.
    ///
    /// # Errors
    /// Returns discovery and compilation failures for the selected native source.
    pub fn compile_if_present(&self, id: &AgentPresetId) -> Result<Option<Arc<ProfileCandidate>>> {
        self.find_selected(id)?
            .map(|preset| self.compile_at(&preset))
            .transpose()
    }

    /// Previews one ID without reading display metadata or enumerating siblings.
    ///
    /// # Errors
    /// Returns a discovery error if the requested path cannot be inspected.
    pub fn preview(&self, id: &AgentPresetId) -> Result<Option<AgentPresetPreview>> {
        Ok(self.find_selected(id)?.map(|selected| AgentPresetPreview {
            source: selected.root.source,
            candidate: selected.root.compile(&selected.path, &self.compiler).ok(),
        }))
    }

    fn compile_at(&self, preset: &ResolvedPreset<'_>) -> Result<Arc<ProfileCandidate>> {
        preset
            .root
            .compile(&preset.path, &self.compiler)
            .map_err(|reason| PresetError::BrokenPreset {
                id: preset.id.as_str().to_owned(),
                reason,
            })
    }

    /// Compiles literal application entries under this catalog's Agent contribution policy.
    ///
    /// # Errors
    /// Rejects entries the Agent profile compiler cannot admit.
    pub fn compile_profile(
        &self,
        id: &AgentPresetId,
        profile: rsi_meta_profile::Profile,
    ) -> Result<Arc<ProfileCandidate>> {
        self.compiler
            .compile_profile(profile)
            .map(Arc::new)
            .map_err(|reason| PresetError::BrokenPreset {
                id: id.as_str().to_owned(),
                reason,
            })
    }

    /// Resolves one id to its winning local directory.
    ///
    /// # Errors
    ///
    /// Returns an error when root discovery fails or `id` is absent.
    pub fn location(&self, id: &AgentPresetId) -> Result<PathBuf> {
        self.resolve_selected(id)?.location().map(Cow::into_owned)
    }

    /// Returns the user override or the deployment base default beneath it.
    ///
    /// # Errors
    ///
    /// Returns an error when the injected default adapter cannot be read.
    pub async fn default_id(&self) -> Result<AgentPresetId> {
        Ok(self
            .defaults
            .load()
            .await?
            .unwrap_or_else(|| self.base_default.clone()))
    }

    /// Stores one syntactically valid preset identity as the user default.
    ///
    /// # Errors
    ///
    /// Returns an error when the injected default adapter cannot persist the
    /// selection. Availability is resolved only when a generation is needed.
    pub async fn set_default(&self, id: &AgentPresetId) -> Result<()> {
        let _mutation = self.mutations.lock().await;
        self.defaults.replace(Some(id.clone())).await
    }

    /// Clears the user override and re-inherits the deployment base.
    ///
    /// # Errors
    ///
    /// Returns an error when the injected default adapter cannot clear its
    /// override.
    pub async fn clear_default(&self) -> Result<()> {
        let _mutation = self.mutations.lock().await;
        self.defaults.replace(None).await
    }

    /// Copies one discovered preset into the explicit user root and publishes it atomically.
    ///
    /// # Errors
    ///
    /// Returns an error for an absent source or user root, an occupied target,
    /// unsafe or over-limit source content, or a filesystem failure.
    pub async fn copy(
        &self,
        source: &AgentPresetId,
        target: AgentPresetId,
        name: Option<String>,
    ) -> Result<()> {
        let _mutation = self.mutations.lock().await;
        let source = self.authoring_source(source)?;
        if self.id_is_occupied(&target)? {
            return Err(PresetError::PresetExists {
                id: target.as_str().to_owned(),
            });
        }
        let user_root = self.user_root.as_deref().ok_or(PresetError::NoUserRoot)?;
        authoring::copy_preset(&source.location()?, user_root, &target, name)
    }

    /// Replaces just the winning user preset's root after a pure preflight.
    ///
    /// # Errors
    /// Fails for stale, missing or read-only sources, invalid programs or I/O errors.
    #[cfg(any(unix, windows))]
    pub async fn replace_document(
        &self,
        id: &AgentPresetId,
        expected: &str,
        content: &str,
    ) -> Result<()> {
        let _mutation = self.mutations.lock().await;
        let preset = self.writable_preset(id)?;
        self.compiler
            .validate_edit(&preset.path.join(COMPOSITION_FILE), content)
            .map_err(|reason| PresetError::BrokenPreset {
                id: id.as_str().to_owned(),
                reason,
            })?;
        crate::document::replace(&preset.path, expected, content)
    }

    fn authoring_source<'a>(&'a self, id: &'a AgentPresetId) -> Result<ResolvedPreset<'a>> {
        self.find_selected(id)?
            .ok_or_else(|| PresetError::PresetNotFound {
                id: id.to_string(),
                available: Vec::new(),
            })
    }

    fn writable_preset<'a>(&'a self, id: &'a AgentPresetId) -> Result<ResolvedPreset<'a>> {
        let preset = self.authoring_source(id)?;
        if !preset.root.writable {
            return Err(PresetError::ReadOnlyPreset {
                id: id.as_str().to_owned(),
            });
        }
        Ok(preset)
    }

    /// Deletes one preset whose winning row comes from the explicit user root.
    ///
    /// # Errors
    ///
    /// Returns an error for an absent, read-only, or base-default row, a
    /// default-adapter failure, or a filesystem failure.
    pub async fn delete(&self, id: &AgentPresetId) -> Result<()> {
        let _mutation = self.mutations.lock().await;
        self.writable_preset(id)?;
        self.delete_owned(id).await
    }

    /// Deletes a user preset only if its root still has the observed revision.
    ///
    /// # Errors
    /// Returns the same errors as [`Self::delete`] or a revision conflict.
    #[cfg(any(unix, windows))]
    pub async fn delete_document(&self, id: &AgentPresetId, expected: &str) -> Result<()> {
        let _mutation = self.mutations.lock().await;
        let preset = self.writable_preset(id)?;
        crate::document::check_revision(&preset.path, expected)?;
        self.delete_owned(id).await
    }

    async fn delete_owned(&self, id: &AgentPresetId) -> Result<()> {
        if *id == self.base_default {
            return Err(PresetError::BaseDefaultPreset {
                id: id.as_str().to_owned(),
            });
        }
        self.defaults.clear_if_selected(id).await?;
        let user_root = self.user_root.as_deref().ok_or(PresetError::NoUserRoot)?;
        authoring::delete_preset(user_root, id)
    }

    fn id_is_occupied(&self, id: &AgentPresetId) -> Result<bool> {
        for root in &self.roots {
            let Some(path) = preset_path(root, id) else {
                continue;
            };
            if root.package.is_some() {
                return Ok(true);
            }
            match fs::symlink_metadata(&path) {
                Ok(_) => return Ok(true),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(io_error("inspect target id", &path, error)),
            }
        }
        Ok(false)
    }

    fn find_selected<'a>(&'a self, id: &'a AgentPresetId) -> Result<Option<ResolvedPreset<'a>>> {
        for root in &self.roots {
            if let Some(preset) = resolve_in_root(root, id)? {
                return Ok(Some(preset));
            }
        }
        Ok(None)
    }

    fn resolve_selected<'a>(&'a self, id: &'a AgentPresetId) -> Result<ResolvedPreset<'a>> {
        if let Some(preset) = self.find_selected(id)? {
            return Ok(preset);
        }
        let available = self.available_ids()?;
        Err(PresetError::PresetNotFound {
            id: id.as_str().to_owned(),
            available,
        })
    }

    fn available_ids(&self) -> Result<Vec<String>> {
        let mut ids = BTreeSet::new();
        let mut examined = 0;
        for root in &self.roots {
            scan_root(root, &mut examined, |id, _| {
                ids.insert(id.as_str().to_owned());
            })?;
        }
        Ok(ids.into_iter().collect())
    }
}

fn resolve_in_root<'a>(
    root: &'a RootSpec,
    id: &'a AgentPresetId,
) -> Result<Option<ResolvedPreset<'a>>> {
    let Some(path) = preset_path(root, id) else {
        return Ok(None);
    };
    if root.exact_id.is_none() {
        let root_metadata = match fs::symlink_metadata(&root.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error("inspect root", &root.path, error)),
        };
        if !root_metadata.file_type().is_dir() {
            return Err(PresetError::InvalidRoot(format!(
                "root is not a real directory: {}",
                root.path.display()
            )));
        }
    }
    if root.package.is_none() {
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error("inspect preset row", &path, error)),
        };
        if !metadata.file_type().is_dir() {
            return Ok(None);
        }
    }
    Ok(Some(ResolvedPreset { id, path, root }))
}

fn preset_path<'a>(root: &'a RootSpec, id: &AgentPresetId) -> Option<Cow<'a, Path>> {
    match &root.exact_id {
        Some(exact_id) if exact_id == id => Some(Cow::Borrowed(&root.path)),
        Some(_) => None,
        None => Some(Cow::Owned(root.path.join(id.as_str()))),
    }
}

fn validate_root_path(path: &Path) -> Result<()> {
    if !path.is_absolute() || path.as_os_str().is_empty() {
        return Err(PresetError::InvalidRoot(format!(
            "root must be an absolute path: {}",
            path.display()
        )));
    }
    Ok(())
}

fn scan_root(
    root: &RootSpec,
    examined: &mut usize,
    mut visit: impl FnMut(AgentPresetId, &Path),
) -> Result<()> {
    if let Some(id) = &root.exact_id {
        if root.package.is_some() {
            visit(id.clone(), &root.path);
            return Ok(());
        }
        let metadata = match fs::symlink_metadata(&root.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(io_error("inspect preset row", &root.path, error)),
        };
        *examined = examined.saturating_add(1);
        if *examined > MAX_ROSTER_ROWS {
            return Err(PresetError::RosterCapacity {
                maximum: MAX_ROSTER_ROWS,
            });
        }
        if !metadata.file_type().is_dir() {
            return Err(PresetError::InvalidRoot(format!(
                "exact preset is not a real directory: {}",
                root.path.display()
            )));
        }
        visit(id.clone(), &root.path);
        return Ok(());
    }
    let root_metadata = match fs::symlink_metadata(&root.path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error("inspect root", &root.path, error)),
    };
    if !root_metadata.file_type().is_dir() {
        return Err(PresetError::InvalidRoot(format!(
            "root is not a real directory: {}",
            root.path.display()
        )));
    }
    let entries =
        fs::read_dir(&root.path).map_err(|error| io_error("read root", &root.path, error))?;
    for entry in entries {
        let entry = entry.map_err(|error| io_error("read root entry", &root.path, error))?;
        *examined = examined.saturating_add(1);
        if *examined > MAX_ROSTER_ROWS {
            return Err(PresetError::RosterCapacity {
                maximum: MAX_ROSTER_ROWS,
            });
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(id) = AgentPresetId::new(name) else {
            continue;
        };
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| io_error("inspect preset row", &path, error))?;
        if file_type.is_dir() {
            visit(id, &path);
        }
    }
    Ok(())
}

fn read_metadata(path: &Path) -> Metadata {
    let Ok(content) = read_utf8_regular(
        path,
        u64::try_from(MAX_METADATA_BYTES).expect("metadata bound fits u64"),
        "read metadata",
    ) else {
        return Metadata::default();
    };
    parse_metadata(&content)
}

fn parse_metadata(content: &str) -> Metadata {
    let Ok(wire) = toml::from_str::<Metadata>(content) else {
        return Metadata::default();
    };
    Metadata {
        name: clean_metadata_text(wire.name),
        description: clean_metadata_text(wire.description),
        order: wire.order,
    }
}

fn read_utf8_regular(path: &Path, maximum: u64, operation: &'static str) -> Result<String> {
    let initial = fs::symlink_metadata(path).map_err(|error| io_error(operation, path, error))?;
    if !initial.file_type().is_file() {
        return Err(PresetError::BrokenPreset {
            id: path
                .parent()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .unwrap_or("<unknown>")
                .to_owned(),
            reason: format!(
                "the composition file {} is not a no-follow regular file",
                bounded_file_label(path)
            ),
        });
    }
    if initial.len() > maximum {
        return Err(PresetError::BrokenPreset {
            id: path
                .parent()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .unwrap_or("<unknown>")
                .to_owned(),
            reason: format!(
                "the composition file {} exceeds {maximum} bytes",
                bounded_file_label(path)
            ),
        });
    }
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags};
        rustix::fs::open(
            path,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .map(fs::File::from)
        .map_err(|error| io_error(operation, path, error))?
    };
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|error| io_error(operation, path, error))?
    };
    #[cfg(not(any(unix, windows)))]
    let file = fs::File::open(path).map_err(|error| io_error(operation, path, error))?;
    let opened = file
        .metadata()
        .map_err(|error| io_error(operation, path, error))?;
    if !opened.is_file() || opened.len() != initial.len() {
        return Err(PresetError::BrokenPreset {
            id: path
                .parent()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .unwrap_or("<unknown>")
                .to_owned(),
            reason: format!(
                "the composition file {} changed while it was opened",
                bounded_file_label(path)
            ),
        });
    }
    read_utf8_file(file, path, operation, opened.len(), maximum)
}

pub(crate) fn read_utf8_file(
    file: impl std::io::Read,
    path: &Path,
    operation: &'static str,
    length: u64,
    maximum: u64,
) -> Result<String> {
    let capacity = usize::try_from(length).map_err(|_| PresetError::BrokenPreset {
        id: "<unknown>".to_owned(),
        reason: format!(
            "the composition file {} length does not fit memory",
            bounded_file_label(path)
        ),
    })?;
    let mut bytes = Vec::with_capacity(capacity);
    file.take(maximum.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| io_error(operation, path, error))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > maximum {
        return Err(PresetError::BrokenPreset {
            id: "<unknown>".to_owned(),
            reason: format!(
                "the composition file {} grew beyond {maximum} bytes",
                bounded_file_label(path)
            ),
        });
    }
    String::from_utf8(bytes).map_err(|_| PresetError::BrokenPreset {
        id: path
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .unwrap_or("<unknown>")
            .to_owned(),
        reason: format!(
            "the composition file {} is not UTF-8",
            bounded_file_label(path)
        ),
    })
}

fn bounded_file_label(path: &Path) -> &str {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("<unknown>")
}

pub(crate) fn io_error(
    operation: &'static str,
    path: &Path,
    error: impl std::fmt::Display,
) -> PresetError {
    PresetError::Io {
        operation,
        path: path.to_path_buf(),
        message: error.to_string(),
    }
}
