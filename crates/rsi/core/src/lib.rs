//! Standard RSI product composition and service lifecycle.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

mod addon;
mod addon_discovery;
pub use addon_discovery::{
    AddonDiscoveryCursor, AddonDiscoveryEntry, AddonDiscoveryPage, AddonDiscoverySnapshot,
    MAXIMUM_ADDON_DISCOVERY_BYTES, MAXIMUM_ADDON_DISCOVERY_ITEMS,
};
#[cfg(unix)]
mod addon_store;
#[cfg(unix)]
pub use addon_store::{
    MAXIMUM_NATIVE_ADDON_MANIFEST_BYTES, MAXIMUM_NATIVE_ADDON_OBJECT_BYTES,
    MAXIMUM_NATIVE_ADDON_OBJECTS, MAXIMUM_NATIVE_ADDON_SERVICES, MAXIMUM_NATIVE_ADDON_STATE_BYTES,
    MAXIMUM_NATIVE_ADDONS, NativeAddonBuild, NativeAddonError, NativeAddonReceipt,
    NativeAddonRecord, NativeAddonSnapshot, NativeAddonStore, NativeAddonStoreLimits,
    native_addon_target,
};
#[cfg(unix)]
mod addon_build;
#[cfg(unix)]
pub use addon_build::{
    NativeAddonBuildError, NativeAddonBuildManager, NativeAddonBuildReport,
    NativeAddonBuildService, NativeAddonBuildStatus,
};
mod agent_preset;
pub use addon::{
    AddonFactoryDescription, AddonScope, MAXIMUM_ADDON_DESCRIPTION_BYTES, MAXIMUM_ADDON_PLATFORMS,
    MAXIMUM_ADDON_SCHEMA_DEPTH, MAXIMUM_FACTORY_DESCRIPTION_BYTES, MAXIMUM_STANDARD_ADDONS,
    StandardAddon, StandardAddonBuilder, StandardAddonSet,
};
mod application_catalog;
pub use application_catalog::{
    ApplicationCatalog, ApplicationCatalogMetadata, ApplicationCatalogProvider,
};
mod application_connection;
pub mod application_services;
pub use application_connection::{
    ApplicationDiagnostics, BASE_APPLICATION_PLUGINS, base_application_catalog,
    standard_application_host,
};
mod application_composition;
pub use application_composition::ApplicationComposition;
mod application_bootstrap;
pub use application_bootstrap::start_application;
mod api_composition;
mod client_composition;
mod default_workspace;
#[cfg(any(target_os = "linux", windows))]
pub use client_composition::{probe_service_host, workflow_restart_impact};
#[cfg(any(target_os = "linux", windows))]
mod acp_configuration;
#[cfg(any(target_os = "linux", windows))]
mod acp_inputs;
#[cfg(any(target_os = "linux", windows))]
mod acp_owner;
mod coding_inputs;
pub use coding_inputs::{capture_standard_git, capture_standard_shell};
mod composition;
/// Static NUL-delimited metadata record embedded in compiled `core` executables so
/// package assembly verifies `target`, `edition`, and `capabilities` directly from
/// the executable bytes without executing it.
pub const CORE_ARTIFACT_METADATA_RECORD: &str = concat!(
    "RSI_CORE_ARTIFACT_METADATA_V1\0",
    env!("RSI_CORE_ARTIFACT_METADATA"),
    "\0"
);
mod import;
mod integration_source;
mod launch;
#[cfg(any(target_os = "linux", windows))]
mod local_acp;
#[cfg(any(target_os = "linux", windows))]
mod local_control;
mod maintenance;
mod package_import;
pub mod package_repository;
mod process_extension;
pub use import::{
    ImportReceipt, import_product_homes, recover_product_import, reject_pending_import,
};
pub use package_import::{
    PackageAdmission, PackageImport, import_packages, local_package_source, stage_packages,
};
pub use process_extension::{
    PackageProcess, PackageProcessConfig, package_extension_factory, resolve_package_process,
};
mod runtime_policy;
#[cfg(any(unix, windows))]
mod source_inputs;
pub use launch::{
    HomeOverrides, LAUNCH_FILE, LaunchConfiguration, LaunchFrontend, LaunchProfile,
    LaunchRepository, LaunchSource, MAXIMUM_LAUNCH_BYTES, normalize_launch_path, product_protocols,
};
#[cfg(all(feature = "parity-counters", any(target_os = "linux", windows)))]
pub use local_control::parity_counters_snapshot;
#[cfg(any(target_os = "linux", windows))]
pub use local_control::{
    ConfigurationWatch, SourceBuildError, SourceBuildLease, acquire_configuration_watch,
    acquire_source_build, reload_service_host, service_environment_matches,
};
pub use maintenance::{ResetReceipt, ResetSelection, maintain_product_homes};
#[cfg(feature = "parity-counters")]
pub use rsi_host_control::parity_counters_descriptor;
pub use rsi_host_control::{BuildRecipe, BuildUpdate};
pub use runtime_policy::PRODUCT_TRANSITION_TIMEOUT;
mod local_api_client;
mod local_host;
mod mcp_api;
#[cfg(unix)]
mod mcp_ssh;
#[cfg(unix)]
mod native_addons;
mod retrieval_api;
mod workflow;
#[cfg(unix)]
pub use native_addons::{
    MAXIMUM_NATIVE_ADDON_REFRESH_REQUESTS, NativeAddonControl, NativeAddonControlContract,
    NativeAddonHealth, NativeAddonInspection, NativeAddonManager, NativeAddonRefresh,
    NativeAddonUpdateError,
};
mod execution_access;
mod output_read;
#[cfg(any(unix, windows))]
mod profile_management;
mod profile_owner;
mod profiles;
#[cfg(unix)]
mod service_bootstrap;
mod settings;
mod spill;
#[cfg(all(target_os = "linux", feature = "full"))]
mod ssh_targets;
#[cfg(any(unix, windows))]
mod writer_lock;

pub use agent_preset::{
    AGENT_PRESET_SETTINGS_NAMESPACE, AgentPresetDefaultOperation, AgentPresetDefaults,
    AgentPresetDefaultsContract, AgentPresetManager, DEFAULT_AGENT_PRESET_ID,
    USER_AGENT_PRESET_DIRECTORY, user_agent_preset_root,
};
pub use composition::{
    StandardCodingTools, StandardComposition, StandardHostPreview, capture_standard_environment,
    manifest::{
        BuildEdition, COMPILED_CAPABILITIES, ENHANCEMENTS, EnhancementSpec, PresetVisibility,
        STARTUP_OWNERS, ShippedPresetSpec, absent_enhancement_for, enrich_absent_capability,
        format_absent_capability_hint, format_spec_absent_hint, shipped_presets,
    },
    standard_agent_preset_root,
};
#[cfg(any(target_os = "linux", windows))]
pub use local_host::StandardServiceDaemon;
pub use local_host::{
    LocalHostLauncher, ServiceHostConnection, ServiceHostConnectionMode,
    connect_or_embed_service_host,
};
pub use profiles::{
    APPLICATION_PROFILE_DIRECTORY, APPLICATION_PROFILE_FILE, ApplicationProfileDocument,
    ApplicationProfileId, HOST_PROFILE_DIRECTORY, HOST_PROFILE_FILE, HostLaunchKey,
    HostProfileDocument, HostProfileId, MAXIMUM_PROFILE_DOCUMENT_BYTES, ProfileCatalog,
    ProfileCatalogError, ProfileRow, ProfileSource,
};
#[cfg(any(unix, windows))]
pub use profiles::{HostLeafEdit, ProfileEdit, ProfileEditError, ProfileEditReceipt};
pub use rsi_agent_presets::{AgentPresetSource, AgentPresetTrust};
pub use rsi_apply_patch::maybe_run_apply_patch_helper;
pub use rsi_session_protocol;
pub use rsi_shell_native::scrub_child_environment;

use profile_owner::ProfileOwner;
use rsi_host::HostPaths;
use std::path::{Path, PathBuf};

fn startup_diagnostic(status: &rsi_host::ProfileStatus) -> String {
    let mut rows = Vec::new();
    let mut total = 0;
    for instance in status.observed() {
        if matches!(instance.state(), rsi_host::ProfileInstanceState::Active) {
            continue;
        }
        total += 1;
        rsi_counters::observe!(Budgets);
        if rows.len() < 16 {
            // Profile states contain dependency identities, never configuration or
            // raw plugin failures. Keep this product diagnostic bounded as well.
            let state = format!("{:?}", instance.state());
            let bounded: String = state.chars().take(512).collect();
            rows.push(format!(
                "{}={bounded}{}",
                instance.id(),
                if bounded.len() < state.len() {
                    "…"
                } else {
                    ""
                }
            ));
        }
    }
    for target in status.target() {
        if !STARTUP_OWNERS.contains(&target.id().as_str())
            && !status.observed().iter().any(|row| row.id() == target.id())
        {
            total += 1;
            rsi_counters::observe!(Budgets);
            if rows.len() < 16 {
                rows.push(format!("{}=not observed", target.id()));
            }
        }
    }
    if total > rows.len() {
        rows.push(format!("{} more non-active instances", total - rows.len()));
    }
    for &id in STARTUP_OWNERS {
        if !status.observed().iter().any(|row| row.id().as_str() == id)
            && status.target().iter().any(|row| row.id().as_str() == id)
        {
            rows.push(format!("{id}=not observed"));
        }
    }
    #[cfg(any(unix, windows))]
    if status
        .target()
        .iter()
        .any(|row| row.id().as_str() == "rsi.profile-leaves")
        && !status.observed().iter().any(|row| {
            row.id().as_str() == "rsi.profile-leaves"
                && matches!(row.state(), rsi_host::ProfileInstanceState::Active)
        })
    {
        // Project only the owner's fixed safe hint, never raw plugin diagnostics.
        let hint = if status
            .diagnostic()
            .is_some_and(|message| message.ends_with(profile_management::STORAGE_REQUIREMENT))
        {
            profile_management::STORAGE_REQUIREMENT
        } else {
            profile_management::STORAGE_UNAVAILABLE
        };
        rows.push(hint.into());
    }
    format!("Profile {:?}; {}", status.health(), rows.join("; "))
}

/// Running standard Host and its application-facing operations.
#[derive(Debug)]
pub struct RunningRsi {
    host: ProfileOwner,
    paths: HostPaths,
}

/// Read-only observations captured from the existing Profile and Meta owners.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RsiInspection {
    /// Bounded convergence status without configuration or raw plugin failures.
    pub profile_status: rsi_host::ProfileStatus,
    /// Redacted desired Profile tree.
    pub profile: rsi_host::ProfileSnapshot,
    /// Bounded owned Runtime metadata, scoped for embedded Hosts.
    pub runtime: rsi_meta::RuntimeInspection,
}

impl RunningRsi {
    pub(crate) fn lookup_addon<C: rsi_meta::LocalContract>(
        &self,
    ) -> Option<std::sync::Arc<C::Service>> {
        self.host.lookup_local::<C>()
    }

    /// Boots the standard Service bootstrap from one required Profile file.
    pub async fn boot(composition: StandardComposition, profile_path: &Path) -> Result<Self> {
        Self::start_service(
            composition,
            rsi_host::ProfileProgram::from_file(profile_path),
            Some(profile_path),
            None,
            None,
        )
        .await
    }

    /// Boots one catalog-resolved Host Profile document.
    pub async fn boot_host_profile(
        composition: StandardComposition,
        profile: &HostProfileDocument,
    ) -> Result<Self> {
        Self::start_service(
            composition,
            service_program(profile),
            profile.path.as_deref(),
            None,
            None,
        )
        .await
    }

    /// Boots a standard service subtree within the caller's application Runtime.
    /// Parent lifetime and bootstrap cancellation belong to the caller.
    pub async fn boot_host_profile_in(
        composition: StandardComposition,
        profile: &HostProfileDocument,
        parent: &rsi_meta::Context,
    ) -> Result<Self> {
        Self::start_service(
            composition,
            service_program(profile),
            profile.path.as_deref(),
            None,
            Some(parent),
        )
        .await
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(crate) async fn boot_daemon_profile(
        composition: StandardComposition,
        profile: &HostProfileDocument,
        launch_key: &str,
        parent: Option<&rsi_meta::Context>,
    ) -> Result<Self> {
        Self::start_service(
            composition,
            service_program(profile),
            profile.path.as_deref(),
            Some(launch_key.to_owned()),
            parent,
        )
        .await
    }

    async fn start_service(
        mut composition: StandardComposition,
        program: rsi_host::ProfileProgram,
        source: Option<&Path>,
        launch_key: Option<String>,
        parent: Option<&rsi_meta::Context>,
    ) -> Result<Self> {
        composition.selected_profile = source.and_then(|path| {
            let relative = path
                .strip_prefix(
                    composition
                        .paths()
                        .config()
                        .join(profiles::HOST_PROFILE_DIRECTORY),
                )
                .ok()?;
            if relative.file_name()? != profiles::HOST_PROFILE_FILE {
                return None;
            }
            let id = relative.parent()?.to_str()?;
            HostProfileId::new(id.to_owned()).ok()
        });
        let program = program.with_watch_policy(composition.source_watch.clone());
        composition.agent_store_factory = rsi_agent_store_sqlite::SqliteStoreFactory::default();
        let (startup, ready) = tokio::sync::watch::channel(false);
        composition.schedule_startup = Some(ready);
        let store_diagnostic = composition.agent_store_factory.clone();
        let started = Box::pin(async {
            #[cfg(unix)]
            let owner = Box::pin(service_bootstrap::start(
                composition,
                program,
                launch_key,
                parent,
            ))
            .await?;
            #[cfg(not(unix))]
            let owner = {
                let paths = composition.paths().clone();
                let host = match launch_key.as_deref() {
                    Some(key) => composition.build_daemon(key),
                    None => composition.build(),
                }
                .map_err(|error| RsiError::Boot(error.to_string()))?;
                match parent {
                    Some(parent) => {
                        ProfileOwner::start_scoped(host, paths, parent, program).await?
                    }
                    None => ProfileOwner::Root(
                        host.start_program(program)
                            .await
                            .map_err(|error| RsiError::Boot(error.to_string()))?,
                    ),
                }
            };
            let running = Self::from_started_host(owner).await?;
            startup.send_replace(true);
            Ok(running)
        })
        .await;
        started.map_err(|error| {
            let error = if let RsiError::Boot(message) = error {
                RsiError::Boot(enrich_absent_capability(message))
            } else {
                error
            };
            store_diagnostic.take_startup_failure().map_or(error, |failure| {
                use rsi_agent_store_sqlite::SqliteStoreStartupFailureKind as Kind;
                let reason = match failure.kind {
                    Kind::Unsupported => "Agent Store native filesystem protection is unsupported on this platform".into(),
                    Kind::SchemaMismatch { expected, actual } => format!(
                        "Agent Store schema mismatch: expected {expected}, actual {actual}; no automatic migration is available. Preserve the old Store and use a fresh root or a matching older build. Re-run with --reset-state to back up the Agent Store and start with empty session history."
                    ),
                    Kind::WriterLocked => "Agent Store root already has an active writer".into(),
                    Kind::Invalid => "Agent Store root or filesystem layout is invalid".into(),
                    Kind::Corrupt => "Agent Store metadata is corrupt; inspect it with agent-store verify".into(),
                    Kind::Io => "Agent Store could not be opened; inspect filesystem access and agent-store verify".into(),
                };
                #[allow(clippy::unnecessary_debug_formatting, reason = "Escape filesystem paths so terminal controls cannot execute in startup errors.")]
                let root = format!("{:?}", failure.root);
                RsiError::Boot(format!("{reason}; root {root}"))
            })
        })
    }

    async fn from_started_host(host: ProfileOwner) -> Result<Self> {
        let mut changes = host.subscribe_profile();
        let ready = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                {
                    let status = changes.borrow_and_update();
                    let mut pending = false;
                    for &id in STARTUP_OWNERS {
                        let instance = status
                            .observed()
                            .iter()
                            .find(|instance| instance.id().as_str() == id);
                        match instance.map(rsi_host::ProfileInstanceStatus::state) {
                            None => {
                                pending |= status
                                    .target()
                                    .iter()
                                    .any(|target| target.id().as_str() == id);
                            }
                            Some(rsi_host::ProfileInstanceState::Active) => {}
                            Some(
                                rsi_host::ProfileInstanceState::Failed
                                | rsi_host::ProfileInstanceState::Disposed
                                | rsi_host::ProfileInstanceState::Unloading,
                            ) => return Err("required product owner failed during startup"),
                            Some(
                                rsi_host::ProfileInstanceState::Pending(_)
                                | rsi_host::ProfileInstanceState::Loading,
                            ) => pending = true,
                        }
                    }
                    if !pending {
                        break Ok(());
                    }
                }
                if changes.changed().await.is_err() {
                    break Err("Service Profile stopped during startup");
                }
            }
        })
        .await;
        if !matches!(ready, Ok(Ok(()))) {
            let diagnostic = startup_diagnostic(&changes.borrow());
            let _ = host.shutdown().await;
            let reason = match ready {
                Ok(Err(error)) => error,
                _ => "required product startup timed out",
            };
            return Err(RsiError::Boot(format!("{reason}; {diagnostic}")));
        }
        let Some(paths) = host.paths().cloned() else {
            let _outcome = host.shutdown().await;
            return Err(RsiError::Boot(
                "standard composition requires native Host paths".into(),
            ));
        };
        if host
            .lookup_local::<rsi_session_protocol::SessionContract>()
            .is_none()
        {
            let _outcome = host.shutdown().await;
            return Err(RsiError::Boot(
                "Session service did not become active".into(),
            ));
        }
        let status = changes.borrow();
        if status.health() == rsi_host::ProfileHealth::Degraded {
            eprintln!(
                "warning: optional Host plugins are unavailable; {}",
                startup_diagnostic(&status)
            );
        }
        Ok(Self { host, paths })
    }

    /// Returns the frozen Host paths.
    pub const fn paths(&self) -> &HostPaths {
        &self.paths
    }

    /// Inspects this Host without exporting mutation or cross-scope resource authority.
    pub fn inspect(&self, request: rsi_meta::InspectionRequest) -> Result<RsiInspection> {
        self.host
            .inspect(request)
            .map_err(|error| RsiError::Run(error.to_string()))
    }

    /// Clones the persisted deployment and live generation identity of this API.
    pub fn connection_description(
        &self,
    ) -> Result<std::sync::Arc<rsi_api_protocol::ConnectionDescription>> {
        required_local::<rsi_api_protocol::ConnectionDescriptionContract>(
            &self.host,
            "connection description",
        )
    }

    /// Clones the shared dispatcher for an explicitly composed server adapter.
    pub fn api_dispatch(&self) -> Result<std::sync::Arc<dyn rsi_api_protocol::ApiDispatch>> {
        required_local::<rsi_api_protocol::ApiDispatchContract>(&self.host, "API dispatcher")
    }

    /// Clones local operator authority; this capability is never registered as a remote API.
    pub fn device_administration(
        &self,
    ) -> Result<std::sync::Arc<dyn rsi_api_protocol::DeviceAdministration>> {
        required_local::<rsi_api_protocol::DeviceAdministrationContract>(
            &self.host,
            "device administration",
        )
    }

    /// Clones the device verifier for an explicitly composed authenticated transport.
    pub fn device_authentication(
        &self,
    ) -> Result<std::sync::Arc<dyn rsi_api_protocol::DeviceAuthentication>> {
        required_local::<rsi_api_protocol::DeviceAuthenticationContract>(
            &self.host,
            "device authentication",
        )
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(crate) fn local_api_listener(
        &self,
    ) -> Result<std::sync::Arc<rsi_service_host::LocalApiListener>> {
        required_local::<rsi_service_host::LocalApiListenerContract>(
            &self.host,
            "local API listener",
        )
    }

    /// Clones the shared Session plugin service for this Host generation.
    pub fn session_service(
        &self,
    ) -> Result<std::sync::Arc<dyn rsi_session_protocol::SessionService>> {
        required_local::<rsi_session_protocol::SessionContract>(&self.host, "Session service")
    }

    /// Clones the finite workspace browser bound to this Host generation.
    pub fn session_files(&self) -> Result<std::sync::Arc<dyn rsi_session_files::SessionFiles>> {
        required_local::<rsi_session_files::SessionFilesContract>(&self.host, "Session Files")
    }

    /// Clones independent canonical Media upload and read capabilities.
    pub fn media_service(&self) -> Result<std::sync::Arc<dyn rsi_media_protocol::Media>> {
        required_local::<rsi_media_protocol::MediaContract>(&self.host, "Media service")
    }

    /// Clones the independent host Workspace registry.
    pub fn workspace_registry(
        &self,
    ) -> Result<std::sync::Arc<dyn rsi_workspace_protocol::WorkspaceRegistry>> {
        required_local::<rsi_workspace_protocol::WorkspaceRegistryContract>(
            &self.host,
            "Workspace registry",
        )
    }

    /// Clones the read-only committed Language model catalog.
    pub fn language_models(&self) -> Result<std::sync::Arc<dyn rsi_ai_protocol::LanguageModels>> {
        required_local::<rsi_ai_protocol::LanguageModelsContract>(
            &self.host,
            "Language model catalog",
        )
    }

    /// Clones the registered Settings inspection and versioned edit capability.
    pub fn settings_access(
        &self,
    ) -> Result<std::sync::Arc<dyn rsi_settings_protocol::SettingsAccess>> {
        required_local::<rsi_settings_protocol::SettingsAccessContract>(
            &self.host,
            "Settings access",
        )
    }

    pub(crate) fn approval_broker(
        &self,
    ) -> Result<std::sync::Arc<rsi_service_host::ApprovalBroker>> {
        required_local::<rsi_service_host::ApprovalBrokerContract>(&self.host, "Approval broker")
    }

    /// Rebuilds the complete Host Profile source program.
    pub async fn reload(&self) -> Result<rsi_host::ReloadOutcome> {
        self.host
            .reload()
            .await
            .map_err(|error| RsiError::Boot(error.to_string()))
    }

    /// Shuts down this service's Profile and Jobs, preserving a scoped parent's Runtime.
    /// A clean outcome proves runtime teardown, not destruction of caller-retained
    /// Local capability Arcs. Drop those capabilities before reopening the same paths.
    pub async fn shutdown(&self) -> rsi_meta::ShutdownOutcome {
        self.host.shutdown().await
    }
}

fn service_program(profile: &HostProfileDocument) -> rsi_host::ProfileProgram {
    let program = profile.path.as_ref().map_or_else(
        || rsi_host::ProfileProgram::from_profile(rsi_host::Profile::default()),
        rsi_host::ProfileProgram::from_file,
    );
    match &profile.package_lease {
        Some(lease) => program.with_source_lease(lease.clone()),
        None => program,
    }
}

fn required_local<C: rsi_meta::LocalContract>(
    host: &ProfileOwner,
    name: &str,
) -> Result<std::sync::Arc<C::Service>> {
    host.lookup_local::<C>()
        .ok_or_else(|| RsiError::Boot(format!("{name} is unavailable")))
}

/// Captures the configured personal home, or the platform home when unset.
pub fn capture_standard_home() -> Result<Option<PathBuf>> {
    checked_home(personal_override().or_else(platform_home))
}

fn personal_override() -> Option<PathBuf> {
    std::env::var_os("RSI_PERSONAL_HOME").map(PathBuf::from)
}

fn checked_home(home: Option<PathBuf>) -> Result<Option<PathBuf>> {
    if home
        .as_ref()
        .is_some_and(|path| !path.is_absolute() || path.to_str().is_none())
    {
        return Err(RsiError::Boot(
            "user home must be an absolute UTF-8 path".into(),
        ));
    }
    Ok(home)
}

fn platform_home() -> Option<PathBuf> {
    #[cfg(windows)]
    return dirs::home_dir().filter(|path| path.is_absolute());
    #[cfg(not(windows))]
    personal_home(std::env::var_os("HOME"))
}

#[cfg(not(windows))]
fn personal_home(value: Option<std::ffi::OsString>) -> Option<PathBuf> {
    value.map(PathBuf::from).filter(|path| path.is_absolute())
}

/// Resolves platform locations through the shared installation owner without creating homes.
pub fn standard_paths() -> Result<HostPaths> {
    rsi_installation::standard_paths().map_err(|error| RsiError::Boot(error.to_string()))
}

pub use rsi_application::RsiError;

/// Standard application result.
pub type Result<T> = std::result::Result<T, RsiError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct StartupGate;
    impl rsi_meta::LocalContract for StartupGate {
        const KEY: &'static str = "fixture.startup-gate";
        type Service = ();
    }

    #[derive(Debug)]
    struct PendingApi(bool);

    #[derive(Debug)]
    struct SupplyStartupGate(std::sync::Arc<tokio::sync::Notify>);
    #[async_trait::async_trait]
    impl rsi_meta::PluginFactory for SupplyStartupGate {
        fn prepare(
            &self,
            config: &rsi_meta::ConfigValue,
        ) -> rsi_meta::Result<rsi_meta::PreparedActivation> {
            Ok(rsi_meta::PreparedActivation::new(config.clone())
                .requiring_local::<rsi_host::ProfileControlContract>())
        }
        async fn activate(&self, plan: rsi_meta::ActivationPlan) -> rsi_meta::Result<()> {
            self.0.notified().await;
            plan.context()
                .provide_local::<StartupGate>(std::sync::Arc::new(()))?;
            Ok(())
        }
    }
    #[async_trait::async_trait]
    impl rsi_meta::PluginFactory for PendingApi {
        fn prepare(
            &self,
            config: &rsi_meta::ConfigValue,
        ) -> rsi_meta::Result<rsi_meta::PreparedActivation> {
            let prepared = rsi_meta::PreparedActivation::new(config.clone());
            Ok(if self.0 {
                prepared.requiring_local::<StartupGate>()
            } else {
                prepared
            })
        }
        async fn activate(&self, _: rsi_meta::ActivationPlan) -> rsi_meta::Result<()> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct StartupSession;
    #[async_trait::async_trait]
    impl rsi_session_protocol::SessionService for StartupSession {
        async fn read_summary(
            &self,
            _: &rsi_agent_session_protocol::SessionId,
        ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionSummary> {
            panic!("startup does not read Session data")
        }
        async fn create(
            &self,
            _: rsi_session_protocol::CreateSession,
        ) -> rsi_session_protocol::Result<std::sync::Arc<dyn rsi_session_protocol::SessionHandle>>
        {
            panic!("startup does not create a Session")
        }
        async fn attach(
            &self,
            _: &rsi_agent_session_protocol::SessionId,
        ) -> rsi_session_protocol::Result<std::sync::Arc<dyn rsi_session_protocol::SessionHandle>>
        {
            panic!("startup does not attach a Session")
        }
        async fn list_recent(
            &self,
            _: Option<&rsi_session_protocol::RecentSessionCursor>,
            _: usize,
        ) -> rsi_session_protocol::Result<rsi_session_protocol::RecentSessionPage> {
            panic!("startup does not discover history")
        }
    }
    #[async_trait::async_trait]
    impl rsi_meta::PluginFactory for StartupSession {
        fn prepare(
            &self,
            config: &rsi_meta::ConfigValue,
        ) -> rsi_meta::Result<rsi_meta::PreparedActivation> {
            Ok(rsi_meta::PreparedActivation::new(config.clone()))
        }
        async fn activate(&self, plan: rsi_meta::ActivationPlan) -> rsi_meta::Result<()> {
            plan.context()
                .provide_local::<rsi_session_protocol::SessionContract>(std::sync::Arc::new(
                    Self,
                ))?;
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    #[expect(
        clippy::too_many_lines,
        reason = "one boot admission lifecycle for each required owner"
    )]
    async fn converged_profile_waits_for_enabled_navigation_api_owners() {
        use rsi_host::{HostBuilder, Profile, ProfileEntry, ProfileProgram};
        use std::sync::Arc;
        for id in [
            "rsi.attention",
            "rsi.navigation",
            "rsi.workspace-default",
            #[cfg(all(feature = "full", target_os = "linux"))]
            "deploy-check",
        ] {
            let temporary = tempfile::tempdir().unwrap();
            let paths = HostPaths::new(
                temporary.path().join("config"),
                temporary.path().join("data"),
                temporary.path().join("state"),
                temporary.path().join("cache"),
                temporary.path().join("tmp"),
            )
            .unwrap();
            let mut builder = HostBuilder::new(paths.clone());
            builder.register_local_contract::<StartupGate>().unwrap();
            builder
                .register_local_contract::<rsi_session_protocol::SessionContract>()
                .unwrap();
            builder
                .register_linked(
                    "fixture.pending-api",
                    "1",
                    rsi_meta::UpdateMode::Replayable,
                    Arc::new(PendingApi(true)),
                )
                .unwrap();
            builder
                .register_linked(
                    "fixture.active-api",
                    "1",
                    rsi_meta::UpdateMode::Replayable,
                    Arc::new(PendingApi(false)),
                )
                .unwrap();
            builder
                .register_linked(
                    "fixture.session",
                    "1",
                    rsi_meta::UpdateMode::Replayable,
                    Arc::new(StartupSession),
                )
                .unwrap();
            let mut entries: Vec<_> = STARTUP_OWNERS
                .iter()
                .filter(|owner| **owner != id)
                .map(|owner| {
                    ProfileEntry::new(*owner, "fixture.active-api", serde_json::Value::Null)
                })
                .collect();
            entries.push(ProfileEntry::new(
                id,
                "fixture.pending-api",
                serde_json::json!({"credential": "startup-diagnostic-secret"}),
            ));
            entries.push(ProfileEntry::new(
                "fixture.session",
                "fixture.session",
                serde_json::Value::Null,
            ));
            let runtime = rsi_meta::Runtime::default();
            let profile = rsi_application::ScopedProfile::start(
                &builder.build().unwrap(),
                &runtime.root(),
                ProfileProgram::from_profile(Profile::new(entries)),
            )
            .await
            .unwrap();
            let status = profile.profile_status();
            assert_eq!(status.health(), rsi_host::ProfileHealth::Converged);
            assert!(matches!(
                status
                    .observed()
                    .iter()
                    .find(|row| row.id().as_str() == id)
                    .unwrap()
                    .state(),
                rsi_host::ProfileInstanceState::Pending(_)
            ));
            assert!(
                profile
                    .lookup_local::<rsi_session_protocol::SessionContract>()
                    .is_some()
            );
            tokio::task::yield_now().await;
            let mut boot = Box::pin(RunningRsi::from_started_host(ProfileOwner::Scoped {
                paths,
                profile: Arc::new(profile),
            }));
            assert!(
                futures_util::poll!(&mut boot).is_pending(),
                "startup must wait for enabled {id}"
            );
            tokio::time::advance(std::time::Duration::from_secs(30)).await;
            let error = boot.await.unwrap_err().to_string();
            assert!(
                error.contains("required product startup timed out"),
                "{error}"
            );
            assert!(error.contains(id), "{error}");
            assert!(error.contains("Pending"), "{error}");
            assert!(error.contains("fixture.startup-gate"), "{error}");
            assert!(!error.contains("Disposed"), "{error}");
            assert!(!error.contains("startup-diagnostic-secret"), "{error}");
            assert!(runtime.shutdown().await.is_clean());
        }
    }

    #[tokio::test(start_paused = true)]
    #[expect(
        clippy::too_many_lines,
        reason = "One startup matrix covers preparation, activation and required dependency failures."
    )]
    async fn degraded_profile_allows_optional_failures_and_rejects_required_owners() {
        use rsi_host::{HostBuilder, Profile, ProfileEntry, ProfileProgram};
        use std::sync::Arc;
        #[derive(Debug)]
        struct Failure {
            preparation: bool,
        }
        #[async_trait::async_trait]
        impl rsi_meta::PluginFactory for Failure {
            fn prepare(
                &self,
                config: &rsi_meta::ConfigValue,
            ) -> rsi_meta::Result<rsi_meta::PreparedActivation> {
                if self.preparation {
                    return Err(rsi_meta::MetaError::InvalidConfig(
                        "private preparation diagnostic".into(),
                    ));
                }
                Ok(rsi_meta::PreparedActivation::new(config.clone()))
            }
            async fn activate(&self, _: rsi_meta::ActivationPlan) -> rsi_meta::Result<()> {
                Err(rsi_meta::MetaError::Activation(
                    "private activation diagnostic".into(),
                ))
            }
        }
        for (id, required, pending) in [
            ("optional-extension", false, false),
            ("rsi.navigation", true, false),
            ("rsi-agent-store", true, false),
            ("optional-extension", true, true),
        ] {
            for preparation in [true, false] {
                let temporary = tempfile::tempdir().unwrap();
                let paths = HostPaths::new(
                    temporary.path().join("config"),
                    temporary.path().join("data"),
                    temporary.path().join("state"),
                    temporary.path().join("cache"),
                    temporary.path().join("tmp"),
                )
                .unwrap();
                let mut builder = HostBuilder::new(paths.clone());
                let release_gate = Arc::new(tokio::sync::Notify::new());
                builder.register_local_contract::<StartupGate>().unwrap();
                builder
                    .register_linked(
                        "fixture.gate",
                        "1",
                        rsi_meta::UpdateMode::Replayable,
                        Arc::new(SupplyStartupGate(release_gate.clone())),
                    )
                    .unwrap();
                builder
                    .register_linked(
                        "fixture.pending",
                        "1",
                        rsi_meta::UpdateMode::Replayable,
                        Arc::new(PendingApi(true)),
                    )
                    .unwrap();
                builder
                    .register_local_contract::<rsi_session_protocol::SessionContract>()
                    .unwrap();
                builder
                    .register_linked(
                        "fixture.failure",
                        "1",
                        rsi_meta::UpdateMode::Replayable,
                        Arc::new(Failure { preparation }),
                    )
                    .unwrap();
                builder
                    .register_linked(
                        "fixture.session",
                        "1",
                        rsi_meta::UpdateMode::Replayable,
                        Arc::new(StartupSession),
                    )
                    .unwrap();
                let runtime = rsi_meta::Runtime::default();
                let mut entries = vec![
                    ProfileEntry::new(id, "fixture.failure", serde_json::Value::Null),
                    ProfileEntry::new(
                        "fixture.session",
                        "fixture.session",
                        serde_json::Value::Null,
                    ),
                ];
                if pending {
                    entries.push(ProfileEntry::new(
                        "fixture.gate",
                        "fixture.gate",
                        serde_json::Value::Null,
                    ));
                    entries.push(ProfileEntry::new(
                        "rsi.navigation",
                        "fixture.pending",
                        serde_json::Value::Null,
                    ));
                }
                let profile = rsi_application::ScopedProfile::start(
                    &builder.build().unwrap(),
                    &runtime.root(),
                    ProfileProgram::from_profile(Profile::new(entries)),
                )
                .await
                .unwrap();
                if !required {
                    let warning = startup_diagnostic(&profile.profile_status());
                    assert!(warning.contains(id), "{warning}");
                    assert!(!warning.contains("private"), "{warning}");
                    assert!(warning.len() < 2048, "{warning}");
                }
                let mut boot = Box::pin(RunningRsi::from_started_host(ProfileOwner::Scoped {
                    paths,
                    profile: Arc::new(profile),
                }));
                if pending {
                    assert!(
                        futures_util::poll!(boot.as_mut()).is_pending(),
                        "optional failure must not reject a required owner waiting for its supply"
                    );
                    release_gate.notify_one();
                }
                let boot = tokio::time::timeout(
                    std::time::Duration::from_secs(if required && preparation { 35 } else { 5 }),
                    boot,
                )
                .await
                .expect("completed failures must not wait for the startup deadline");
                if required && !pending {
                    let error = boot.unwrap_err().to_string();
                    assert!(error.contains(id), "{error}");
                    if !preparation {
                        assert!(error.contains("required product owner failed"), "{error}");
                    }
                    assert!(!error.contains("private"), "{error}");
                    assert!(
                        !error.contains("rsi.attention"),
                        "absent owners are not failed owners: {error}"
                    );
                } else {
                    assert!(boot.unwrap().shutdown().await.is_clean());
                }
                assert!(runtime.shutdown().await.is_clean());
            }
        }
    }

    #[test]
    fn service_preflight_defers_optional_configuration_and_keeps_required_owners() {
        use rsi_host::{Profile, ProfileEntry, ProfileProgram};
        let temporary = tempfile::tempdir().unwrap();
        let paths = HostPaths::new(
            temporary.path().join("config"),
            temporary.path().join("data"),
            temporary.path().join("state"),
            temporary.path().join("cache"),
            temporary.path().join("tmp"),
        )
        .unwrap();
        let composition = StandardComposition::new(
            paths.clone(),
            std::collections::BTreeMap::new(),
            None,
            ApplicationCatalogMetadata::default(),
        );
        for (id, plugin, optional) in [
            ("optional-model", "rsi.ai.provider.deepseek", true),
            ("rsi.navigation", "rsi.ai.provider.deepseek", false),
            ("session-alias", "rsi.session", false),
            ("unknown", "fixture.unknown", false),
        ] {
            let result = composition.preflight_service(
                ProfileProgram::from_profile(Profile::new([ProfileEntry::new(
                    id,
                    plugin,
                    serde_json::json!({"invalid": true}),
                )])),
                None,
            );
            assert_eq!(result.is_ok(), optional, "{id}: {result:?}");
        }
        assert!(!paths.config().exists());
        assert!(!paths.state().exists());
        assert!(!paths.cache().exists());
    }

    #[test]
    #[cfg(not(windows))]
    fn optional_personal_home_ignores_missing_empty_and_relative_paths() {
        for value in [None, Some("".into()), Some("relative".into())] {
            assert_eq!(personal_home(value), None);
        }
        assert_eq!(
            personal_home(Some("/home/example".into())),
            Some(PathBuf::from("/home/example"))
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "opt-in native user-home lookup; no directories are created"]
    fn windows_home_defaults_ignore_unrelated_home_and_missing_xdg() {
        const CHILD: &str = "RSI_KNOWN_FOLDER_PROBE";
        if std::env::var_os(CHILD).is_some() {
            let paths = standard_paths().expect("native user home");
            let home = dirs::home_dir().unwrap();
            assert_eq!(paths.config(), home.join(".config/rsiversi"));
            assert_eq!(paths.data(), home.join(".local/share/rsiversi"));
            assert_eq!(paths.state(), home.join(".local/state/rsiversi"));
            assert_eq!(paths.cache(), home.join(".cache/rsiversi"));
            assert!(paths.state().is_absolute());
            assert!(paths.cache().is_absolute());
            assert_eq!(
                capture_standard_home().unwrap(),
                dirs::home_dir().filter(|path| path.is_absolute())
            );
            return;
        }
        for home in [
            None,
            Some(r"C:\unrelated-git-home"),
            Some("/home/msys-user"),
            Some(""),
        ] {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "tests::windows_home_defaults_ignore_unrelated_home_and_missing_xdg",
                    "--ignored",
                ])
                .env(CHILD, "yes")
                .env_remove("RSI_PERSONAL_HOME")
                .env_remove("HOME")
                .env_remove("XDG_CONFIG_HOME")
                .env_remove("XDG_DATA_HOME")
                .env_remove("XDG_STATE_HOME")
                .env_remove("XDG_CACHE_HOME");
            if let Some(home) = home {
                command.env("HOME", home);
            }
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

mod inspector;
