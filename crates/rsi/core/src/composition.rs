use crate::agent_preset::{standard_agent_profile_compiler, user_agent_preset_root};
use crate::profiles::{CodingToolsLaunchIdentity, HostLaunchKey, HostProfileDocument};
use crate::settings::{AgentSettingsFactory, SETTINGS_FACTORY};
use crate::{
    AddonFactoryDescription, AddonScope, StandardAddon, StandardAddonBuilder, StandardAddonSet,
};
use async_trait::async_trait;
use rsi_agent_composition::AgentCompositionFactory;
use rsi_agent_composition_protocol::AgentCompositionContract;
use rsi_agent_presets::{
    AgentPresetCatalog, AgentPresetLaunchIdentity, EXECUTOR_FACTORY, KERNEL_FACTORY,
    SQLITE_STORE_FACTORY, SessionAgentConfig, session_fragment,
};
use rsi_agent_store_protocol::SessionStoreContract;
use rsi_agent_tools::AgentToolsFactory;
use rsi_agent_turn_protocol::{
    TurnCompletionBlocker, TurnExecutionContract, TurnFinalizationContext,
    TurnFinalizationContract, TurnFinalizationError, TurnFinalizationReport, TurnFinalizer,
    TurnServiceContract,
};
use rsi_agent_workspace_context::{WorkspaceContextContract, WorkspaceContextFactory};
use rsi_ai_protocol::{ImageCallContract, LanguageCallContract};
use rsi_ai_provider::{ImageRegistrarContract, LanguageRegistrarContract};
use rsi_apply_patch::ApplyPatchToolFactory;
use rsi_approval_protocol::{ApprovalAnswerersContract, ApprovalContract};
use rsi_commands_protocol::CommandRuntimeContract;
use rsi_credentials_local::{CredentialsLocalFactory, FileSecretStore, SecretStore};
use rsi_credentials_protocol::{
    CredentialsAdminContract, CredentialsResolveContract, CredentialsStatusContract, SecretValue,
};
use rsi_host::{Host, HostBuilder, HostPaths, ProfileEntry, ProfileFragment};
use rsi_jobs::{Jobs, JobsContract};
use rsi_jobs_tools::JobsToolsFactory;
use rsi_media_protocol::{MediaBackendContract, MediaContract, MediaReadContract};
use rsi_meta::{
    ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation, UpdateMode,
};
use rsi_meta_scope::ScopeRoot;
use rsi_process::ProcessContract;
use rsi_sandbox::SandboxContract;
use rsi_session_protocol::AgentSettingsContract;
use rsi_settings_protocol::{SettingsContract, SettingsProviderContract};
#[cfg(any(target_os = "linux", windows))]
use rsi_shell_native::ShellKind;
use rsi_shell_native::{ShellJobProducerFactory, ShellToolFactory};
use rsi_storage::StorageHubContract;
use rsi_storage_domain::DomainFacilityContract;
use rsi_tools_protocol::{ToolCatalogProviderContract, ToolRegistrarContract};
use rsi_workspace_protocol::WorkspaceRegistryContract;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt::Write as _;
#[cfg(unix)]
use std::fs::File;
#[cfg(unix)]
use std::io::Read as _;
#[cfg(unix)]
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

const STORAGE_FACTORY: &str = "rsi.storage";
const STORAGE_SQLITE_FACTORY: &str = "rsi.storage.sqlite";
const STORAGE_JSON_FACTORY: &str = "rsi.storage.json";
const STORAGE_DOMAIN_FACTORY: &str = "rsi.storage.domain";
const SETTINGS_LOCAL_FACTORY: &str = "rsi.settings.local";
const SETTINGS_CORE_FACTORY: &str = "rsi.settings";
const CREDENTIALS_FACTORY: &str = "rsi.credentials.local";
const MEDIA_LOCAL_FACTORY: &str = "rsi.media.local";
const MEDIA_FACTORY: &str = "rsi.media";
const SESSION_FACTORY: &str = "rsi.session";
const GOAL_CONTROLLER_FACTORY: &str = "rsi.goal.controller";
const GOAL_DOMAIN_FACTORY: &str = "rsi.agent.goal";
const APPROVAL_BROKER_FACTORY: &str = "rsi.approval.broker";
const QUESTIONS_FACTORY: &str = "rsi.user-questions";
const QUESTION_TOOLS_FACTORY: &str = "rsi.agent.questions";
const APPROVAL_FACTORY: &str = "rsi.approval";
const SANDBOX_FACTORY: &str = "rsi.sandbox.local";
const PROCESS_FACTORY: &str = "rsi.process.local";
const OUTPUT_READ_FACTORY: &str = "rsi.output.read";
const COMMANDS_FACTORY: &str = "rsi.commands";
const JOBS_FACTORY: &str = "rsi.jobs.local";
const JOBS_FINALIZER_FACTORY: &str = "rsi.session.jobs-finalizer";
const WORKSPACE_FACTORY: &str = "rsi.workspace";
const FILES_FACTORY: &str = "rsi.files.local";
const FILES_TOOLS_FACTORY: &str = "rsi.files.tools";
const TOOLS_FACTORY: &str = "rsi.tools";
const SHELL_PRODUCER_FACTORY: &str = "rsi.shell.producer";
const SHELL_TOOL_FACTORY: &str = "rsi.shell.tool";
const JOBS_TOOLS_FACTORY: &str = "rsi.jobs.tools";
const AGENT_TOOLS_FACTORY: &str = "rsi.agent.tools";
const CONTEXT_BUILDER_FACTORY: &str = "rsi.agent.context.default";
const WORKSPACE_CONTEXT_FACTORY: &str = "rsi.agent.workspace-context.local";
const WORKSPACE_CONTRIBUTOR_FACTORY: &str = "rsi.agent.workspace-context.contributor";
const TIME_CONTEXT_FACTORY: &str = "rsi.agent.time-context";
const TEAM_FACTORY: &str = "rsi.agent.team";
const TODO_FACTORY: &str = "rsi.agent.todo";
const MODEL_SELECTION_FACTORY: &str = "rsi.agent.model-selection";
const PERMISSION_FACTORY: &str = "rsi.agent.permission";
const CONTEXT_INPUT_FACTORY: &str = "rsi.agent.context-input";
const PLAN_POLICY_FACTORY: &str = "rsi.agent.plan-policy";
const REPEAT_REMINDER_FACTORY: &str = "rsi.agent.repeat-tool-reminder";
const APPLY_PATCH_FACTORY: &str = "rsi.apply-patch";
const STANDARD_MAXIMUM_ACTIVE_TURNS: usize = 4;
const AGENT_COMPOSITION_FACTORY: &str = "rsi.agent.composition";
const AGENT_GENERATION_ROOT_FACTORY: &str = "rsi.agent.generation-root";
const LANGUAGE_FACTORY: &str = "rsi.ai.language";
const IMAGE_FACTORY: &str = "rsi.ai.image";

pub mod manifest;

const SHIPPED_PRESET_REVISION: &str = env!("RSI_SHIPPED_PRESET_REVISION");

/// Frozen inputs used to construct the standard linked catalog and fragments.
#[derive(Clone, Debug)]
pub struct StandardComposition {
    pub(crate) launch_service: Option<HostProfileDocument>,
    pub(crate) selected_profile: Option<crate::HostProfileId>,
    pub(crate) source_watch: rsi_meta_profile::SourceWatchPolicy,
    pub(crate) host_launcher: Option<Arc<dyn crate::LocalHostLauncher>>,
    applications: crate::ApplicationCatalogMetadata,
    paths: HostPaths,
    user_home: Option<PathBuf>,
    documents_directory: Option<PathBuf>,
    captured_environment: BTreeMap<String, SecretValue>,
    credential_store: Arc<dyn SecretStore>,
    pub(crate) agent_store_factory: rsi_agent_store_sqlite::SqliteStoreFactory,
    pub(crate) schedule_startup: Option<tokio::sync::watch::Receiver<bool>>,
    coding_tools: Option<StandardCodingTools>,
    agent_presets: Option<(AgentPresetCatalog, String)>,
    service_owner: Option<rsi_service_host::ServiceOwnerFactory>,
    addons: StandardAddonSet,
    linked_agent: Arc<OnceLock<StandardAddonSet>>,
    #[cfg(unix)]
    native_staging: Option<crate::native_addons::NativeStaging>,
    #[cfg(unix)]
    native_catalog: Option<StandardAddonSet>,
}

/// Frozen process inputs required by the standard native coding-tool generation.
#[derive(Clone, Debug)]
pub struct StandardCodingTools {
    shell_producer: ShellJobProducerFactory,
    shell_tool: ShellToolFactory,
    apply_patch: Option<ApplyPatchToolFactory>,
    review_git: Option<PathBuf>,
    execution_programs: std::collections::BTreeMap<String, rsi_execution::ResolvedProgram>,
}

#[derive(Debug)]
pub(crate) struct ServiceBuild {
    pub(crate) host: Host,
    #[cfg(unix)]
    pub(crate) identity: ServiceIdentity,
    presets: AgentPresetLaunchIdentity,
    addons: StandardAddonSet,
    #[cfg(unix)]
    reserved: crate::native_addons::bootstrap::Reservations,
}

#[cfg(unix)]
#[derive(Clone, Debug)]
pub(crate) struct ServiceIdentity {
    launch_key: Option<String>,
    digest: String,
}

struct ServiceDeclarations {
    service: StandardAddon,
    presets: AgentPresetLaunchIdentity,
    inspector: Arc<crate::inspector::InspectorFactory>,
    #[cfg(unix)]
    reserved: crate::native_addons::bootstrap::Reservations,
}

/// Pure standard Host/Profile preview and the exact owner-generation identity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StandardHostPreview {
    /// Product launch key used by embedded and daemon owner selection.
    pub launch_key: HostLaunchKey,
    /// Generic Host compiler/resolver evidence.
    pub profile: rsi_host::HostProfilePreview,
    /// Frozen factory descriptions; configurations have not been prepared.
    pub factories: Vec<AddonFactoryDescription>,
}

impl StandardCodingTools {
    /// Freezes the platform shell, optional Git path and supplied child environment.
    /// `shell` names PowerShell on Windows and Bash on Linux; `helper` is Linux-only.
    #[cfg_attr(
        windows,
        expect(
            clippy::needless_pass_by_value,
            reason = "The Linux branch consumes the helper; Windows has no helper contribution."
        )
    )]
    pub fn new(
        shell: PathBuf,
        helper: PathBuf,
        child_environment: Vec<(OsString, OsString)>,
        review_git: Option<PathBuf>,
    ) -> crate::Result<Self> {
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (shell, helper, child_environment, review_git);
            Err(crate::RsiError::Boot(
                "the standard coding contributions require native Linux or Windows".into(),
            ))
        }
        #[cfg(any(target_os = "linux", windows))]
        {
            let kind = if cfg!(windows) {
                ShellKind::PowerShell
            } else {
                ShellKind::Bash
            };
            let shell_tool = ShellToolFactory::new(kind, shell, child_environment)
                .map_err(|error| crate::RsiError::Boot(error.to_string()))?;
            #[cfg_attr(
                windows,
                allow(
                    unused_mut,
                    reason = "Linux appends its independent apply-patch helper"
                )
            )]
            let mut execution_programs = std::collections::BTreeMap::from([(
                kind.name().into(),
                rsi_execution::ResolvedProgram {
                    program: shell_tool.executable().to_owned(),
                    environment: shell_tool.environment().to_vec(),
                },
            )]);
            #[cfg(target_os = "linux")]
            let apply_patch = {
                let tool = ApplyPatchToolFactory::new(helper)
                    .map_err(|error| crate::RsiError::Boot(error.to_string()))?;
                execution_programs.insert(
                    "apply_patch".into(),
                    rsi_execution::ResolvedProgram {
                        program: tool.executable().to_owned(),
                        environment: Vec::new(),
                    },
                );
                Some(tool)
            };
            #[cfg(windows)]
            let apply_patch = {
                let _ = helper;
                None
            };
            Ok(Self {
                execution_programs,
                shell_producer: ShellJobProducerFactory::new(kind),
                shell_tool,
                review_git,
                apply_patch,
            })
        }
    }
}

fn standard_agent_addon(
    coding_tools: Option<&StandardCodingTools>,
    package_root: &Path,
) -> rsi_host::Result<StandardAddon> {
    let mut builder = StandardAddonBuilder::new("rsi.standard.agent");
    let mut register = |id: &str, factory: Arc<dyn PluginFactory>| {
        builder
            .register_factory(
                AddonScope::Agent,
                id,
                env!("CARGO_PKG_VERSION"),
                UpdateMode::RestartRequired,
                factory,
            )
            .map(|_| ())
    };
    register(
        QUESTION_TOOLS_FACTORY,
        Arc::new(rsi_agent_tools::QuestionToolsFactory),
    )?;
    register(JOBS_TOOLS_FACTORY, Arc::new(JobsToolsFactory))?;
    register(
        "rsi.tools.portable",
        Arc::new(rsi_tools::PortableToolsFactory),
    )?;
    register(
        FILES_TOOLS_FACTORY,
        Arc::new(rsi_files_tools::FilesToolsFactory),
    )?;
    register(AGENT_TOOLS_FACTORY, Arc::new(AgentToolsFactory))?;
    register(
        rsi_agent_program::PROGRAM_TOOLS_PLUGIN_ID,
        Arc::new(rsi_agent_program::ProgramToolsFactory),
    )?;
    register_session_commands(&mut register)?;
    #[cfg(all(feature = "full", target_os = "linux"))]
    register(
        "rsi.deploy-check.browser.tools",
        Arc::new(rsi_deploy_check::BrowserToolsFactory),
    )?;
    register(
        "rsi.agent.schedule",
        Arc::new(rsi_agent_schedule::ScheduleFactory),
    )?;
    register_agent_context(&mut register)?;
    #[cfg(feature = "full")]
    register("rsi.lsp.tools", Arc::new(rsi_lsp::LanguageToolsFactory))?;
    register("rsi.mcp.tools", Arc::new(rsi_mcp::McpToolsFactory))?;
    register_extensions(&mut register, package_root)?;
    register("rsi.acp.tools", Arc::new(rsi_acp_tools::Factory))?;
    register(
        "rsi.history.tools",
        Arc::new(rsi_history::HistoryToolsFactory),
    )?;
    #[cfg(all(feature = "full", target_os = "linux"))]
    register(
        "rsi.browser.tools",
        Arc::new(rsi_browser::SessionBrowserToolsFactory),
    )?;
    register(
        "rsi.session.surfaces.tools",
        Arc::new(rsi_session_surfaces::SessionSurfaceToolsFactory),
    )?;
    #[cfg(any(unix, windows))]
    register(
        "rsi.profile-leaves.tools",
        Arc::new(crate::profile_management::ToolsFactory),
    )?;
    register(
        "rsi.retrieval.tools",
        Arc::new(rsi_retrieval::RetrievalToolsFactory),
    )?;
    register(
        TIME_CONTEXT_FACTORY,
        Arc::new(rsi_agent_time_context::TimeContextFactory::default()),
    )?;
    register(
        PLAN_POLICY_FACTORY,
        Arc::new(rsi_agent_plan_policy::PlanPolicyFactory),
    )?;
    register(
        REPEAT_REMINDER_FACTORY,
        Arc::new(rsi_agent_repeat_tool_reminder::RepeatToolReminderFactory),
    )?;
    if let Some(coding) = coding_tools {
        register_coding_tools(&mut register, coding)?;
    }
    describe_agent_addon(&mut builder)?;
    builder.build()
}

fn register_agent_context(
    register: &mut impl FnMut(&str, Arc<dyn PluginFactory>) -> rsi_host::Result<()>,
) -> rsi_host::Result<()> {
    register(
        CONTEXT_BUILDER_FACTORY,
        Arc::new(rsi_agent_context::DefaultContextBuilderFactory),
    )?;
    register(
        "rsi.agent.prompt-assembly",
        Arc::new(rsi_agent_prompt_assembly::PromptAssemblyFactory),
    )?;
    register(
        WORKSPACE_CONTRIBUTOR_FACTORY,
        Arc::new(rsi_agent_workspace_context::WorkspaceContributorFactory),
    )?;
    register(
        "rsi.agent.workspace-context.tools",
        Arc::new(rsi_agent_workspace_context::WorkspaceSkillToolsFactory),
    )?;
    register(
        "rsi.agent.references.tools",
        Arc::new(rsi_agent_references::ReferenceToolsFactory),
    )
}

fn register_session_commands(
    register: &mut impl FnMut(&str, Arc<dyn PluginFactory>) -> rsi_host::Result<()>,
) -> rsi_host::Result<()> {
    register(TEAM_FACTORY, Arc::new(rsi_agent_team::TeamFactory))?;
    register(TODO_FACTORY, Arc::new(rsi_agent_todo::TodoFactory))?;
    register(
        PERMISSION_FACTORY,
        Arc::new(rsi_agent_permission::PermissionFactory),
    )?;
    register(
        CONTEXT_INPUT_FACTORY,
        Arc::new(rsi_agent_context_input::ContextInputFactory),
    )?;
    register(
        MODEL_SELECTION_FACTORY,
        Arc::new(rsi_agent_model_selection::ModelSelectionFactory),
    )?;
    register(GOAL_DOMAIN_FACTORY, Arc::new(rsi_agent_goal::GoalFactory))
}

fn register_extensions(
    register: &mut impl FnMut(&str, Arc<dyn PluginFactory>) -> rsi_host::Result<()>,
    package_root: &Path,
) -> rsi_host::Result<()> {
    register(
        "rsi.extension.process",
        Arc::new(rsi_extension::ExtensionFactory::new(Arc::new(
            rsi_extension::RejectRequests,
        ))),
    )?;
    register(
        "rsi.extension.package",
        crate::package_extension_factory(package_root.into()),
    )?;
    #[cfg(feature = "full")]
    register(
        "rsi.extension.agent",
        Arc::new(rsi_extension_agent::AgentAdapterFactory),
    )?;
    register(
        "rsi.spill.policy",
        Arc::new(rsi_spill_policy::SpillPolicyFactory),
    )?;
    register(
        OUTPUT_READ_FACTORY,
        Arc::new(crate::output_read::OutputReadToolFactory),
    )?;
    Ok(())
}

fn register_coding_tools(
    register: &mut impl FnMut(&str, Arc<dyn PluginFactory>) -> rsi_host::Result<()>,
    coding: &StandardCodingTools,
) -> rsi_host::Result<()> {
    register(SHELL_TOOL_FACTORY, Arc::new(coding.shell_tool.clone()))?;
    if let Some(tool) = &coding.apply_patch {
        register(APPLY_PATCH_FACTORY, Arc::new(tool.clone()))?;
    }
    Ok(())
}

fn describe_agent_addon(builder: &mut StandardAddonBuilder) -> rsi_host::Result<()> {
    builder.register_local_contract_at::<rsi_agent_composition_protocol::PromptAssemblerContract>(
        AddonScope::Agent,
    )?;
    builder
        .register_local_contract_at::<rsi_agent_composition_protocol::AgentPromptScopeContract>(
            AddonScope::Agent,
        )?;
    builder.isolate_agent_local::<rsi_agent_prompt_assembly::PromptRegistryContract>()?;
    builder.register_local_contract_at::<rsi_extension::ExtensionContract>(AddonScope::Agent)?;
    builder.describe_factory(
        "rsi.tools.portable",
        "Import an explicitly injected Portable Tool service into this Agent catalog",
        Some(serde_json::json!({
            "type": "object", "additionalProperties": false,
            "required": ["service"],
            "properties": {"service": {"type": "string", "minLength": 1}}
        })),
    )?;
    builder.register_local_contract_at::<rsi_agent_context::ModelContextBuilderContract>(
        AddonScope::Agent,
    )?;
    builder.register_local_contract_at::<rsi_agent_composition_protocol::ContributionRegistrarContract>(AddonScope::Agent)?;
    builder.register_local_contract_at::<rsi_agent_composition_protocol::DomainRegistrarContract>(
        AddonScope::Agent,
    )?;
    Ok(())
}

#[cfg(unix)]
fn materialize_standard_agent_preset(paths: &HostPaths) -> rsi_host::Result<PathBuf> {
    let cache = paths.cache().join("agent-presets").join("system");
    materialize_standard_agent_preset_unix(&cache, SHIPPED_PRESET_REVISION)
}

#[cfg(windows)]
#[path = "composition/assets_windows.rs"]
mod assets_windows;

#[cfg(windows)]
fn materialize_standard_agent_preset(paths: &HostPaths) -> rsi_host::Result<PathBuf> {
    assets_windows::materialize(
        &paths.cache().join("agent-presets/system"),
        SHIPPED_PRESET_REVISION,
    )
}

#[cfg(not(any(unix, windows)))]
fn materialize_standard_agent_preset(_: &HostPaths) -> rsi_host::Result<PathBuf> {
    Err(rsi_host::HostError::Bootstrap(
        "standard Agent preset filesystem protection is unsupported on this platform".into(),
    ))
}

pub(crate) fn standard_agent_preset_root_candidate(paths: &HostPaths) -> PathBuf {
    paths
        .cache()
        .join("agent-presets")
        .join("system")
        .join(SHIPPED_PRESET_REVISION)
}

#[cfg(unix)]
fn materialize_standard_agent_preset_unix(cache: &Path, digest: &str) -> rsi_host::Result<PathBuf> {
    let cache_directory = open_or_create_asset_cache_unix(cache)?;
    let target = cache.join(digest);
    match open_asset_directory_unix(&cache_directory, digest) {
        Ok(directory) => {
            verify_standard_agent_preset_directory_unix(&directory, &target)?;
            return Ok(target);
        }
        Err(rustix::io::Errno::NOENT) => {}
        Err(error) => return Err(no_follow_asset_directory(&target, error)),
    }

    let mut staging = UnixAssetStaging::create(cache_directory, cache)?;
    staging.populate()?;
    verify_standard_agent_preset_directory_unix(staging.directory(), &staging.path())?;
    let _published = staging.publish(digest)?;
    let directory = open_asset_directory_unix(staging.parent(), digest)
        .map_err(|error| no_follow_asset_directory(&target, error))?;
    verify_standard_agent_preset_directory_unix(&directory, &target)?;
    Ok(target)
}

#[cfg(unix)]
fn open_or_create_asset_cache_unix(cache: &Path) -> rsi_host::Result<File> {
    rsi_agent_presets::open_or_create_preset_root(cache)
        .map(rsi_agent_presets::OwnedPresetRoot::into_directory)
        .map_err(|error| rsi_host::HostError::Bootstrap(error.to_string()))
}

#[cfg(unix)]
fn open_asset_directory_unix(
    parent: &File,
    name: &str,
) -> std::result::Result<File, rustix::io::Errno> {
    use rustix::fs::{Mode, OFlags};

    rustix::fs::openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map(File::from)
}

#[cfg(unix)]
fn verify_standard_agent_preset_directory_unix(
    root: &File,
    diagnostic_root: &Path,
) -> rsi_host::Result<()> {
    use rustix::fs::{FileType, Mode, OFlags};

    for preset in manifest::shipped_presets() {
        let preset_name = preset.id;
        let preset_path = diagnostic_root.join(preset_name);
        let dir = rustix::fs::openat(
            root,
            preset_name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map(File::from)
        .map_err(|error| no_follow_asset_directory(&preset_path, error))?;
        for (name, expected) in [
            ("agent.profile.toml", preset.profile),
            ("preset.toml", preset.metadata),
        ] {
            let path = preset_path.join(name);
            let mut file = rustix::fs::openat(
                &dir,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map(File::from)
            .map_err(|error| {
                asset_errno("open preset asset without following links", &path, error)
            })?;
            let stat = rustix::fs::fstat(&file)
                .map_err(|error| asset_errno("inspect preset asset", &path, error))?;
            if !FileType::from_raw_mode(stat.st_mode).is_file() {
                return Err(rsi_host::HostError::Bootstrap(format!(
                    "standard Agent preset asset `{}` is not a regular file",
                    path.display()
                )));
            }
            let maximum = u64::try_from(expected.len())
                .unwrap_or(u64::MAX)
                .saturating_add(1);
            let mut actual = Vec::with_capacity(expected.len());
            std::io::Read::by_ref(&mut file)
                .take(maximum)
                .read_to_end(&mut actual)
                .map_err(|error| asset_error("read preset asset", &path, &error))?;
            if actual != expected {
                return Err(rsi_host::HostError::Bootstrap(format!(
                    "standard Agent preset asset `{}` failed byte verification",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
#[derive(Debug)]
struct UnixAssetStaging {
    parent: File,
    directory: File,
    parent_path: PathBuf,
    name: String,
    published: bool,
}

#[cfg(unix)]
impl UnixAssetStaging {
    fn create(parent: File, parent_path: &Path) -> rsi_host::Result<Self> {
        use rustix::fs::{Mode, OFlags};

        for _ in 0..16 {
            let mut random = [0_u8; 16];
            getrandom::fill(&mut random).map_err(|error| {
                rsi_host::HostError::Bootstrap(format!(
                    "standard Agent preset cache entropy failed: {error}"
                ))
            })?;
            let name = format!(".staging-{}", hex::encode(random));
            match rustix::fs::mkdirat(&parent, &name, Mode::RUSR | Mode::WUSR | Mode::XUSR) {
                Ok(()) => {
                    let path = parent_path.join(&name);
                    let directory = match rustix::fs::openat(
                        &parent,
                        &name,
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                        Mode::empty(),
                    ) {
                        Ok(directory) => File::from(directory),
                        Err(error) => {
                            let _ignored = rustix::fs::unlinkat(
                                &parent,
                                &name,
                                rustix::fs::AtFlags::REMOVEDIR,
                            );
                            return Err(no_follow_asset_directory(&path, error));
                        }
                    };
                    if let Err(error) =
                        rustix::fs::fchmod(&directory, Mode::RUSR | Mode::WUSR | Mode::XUSR)
                    {
                        let _ignored = rsi_files_native_fs::remove_child_tree_no_follow(
                            &parent,
                            name.as_ref(),
                        );
                        return Err(asset_errno("set preset staging mode", &path, error));
                    }
                    return Ok(Self {
                        parent,
                        directory,
                        parent_path: parent_path.to_path_buf(),
                        name,
                        published: false,
                    });
                }
                Err(rustix::io::Errno::EXIST) => {}
                Err(error) => {
                    return Err(asset_errno("create preset staging", parent_path, error));
                }
            }
        }
        Err(rsi_host::HostError::Bootstrap(
            "standard Agent preset cache staging names were exhausted".into(),
        ))
    }

    const fn directory(&self) -> &File {
        &self.directory
    }

    const fn parent(&self) -> &File {
        &self.parent
    }

    fn path(&self) -> PathBuf {
        self.parent_path.join(&self.name)
    }

    fn populate(&self) -> rsi_host::Result<()> {
        use rustix::fs::{Mode, OFlags};

        for preset in manifest::shipped_presets() {
            let preset_name = preset.id;
            let profile = preset.profile;
            let metadata = preset.metadata;
            let preset_path = self.path().join(preset_name);
            rustix::fs::mkdirat(
                &self.directory,
                preset_name,
                Mode::RUSR | Mode::WUSR | Mode::XUSR,
            )
            .map_err(|error| asset_errno("create preset directory", &preset_path, error))?;
            let preset = rustix::fs::openat(
                &self.directory,
                preset_name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map(File::from)
            .map_err(|error| no_follow_asset_directory(&preset_path, error))?;
            rustix::fs::fchmod(&preset, Mode::RUSR | Mode::WUSR | Mode::XUSR)
                .map_err(|error| asset_errno("set preset directory mode", &preset_path, error))?;
            write_asset_file_unix(
                &preset,
                "agent.profile.toml",
                profile,
                &preset_path.join("agent.profile.toml"),
            )?;
            write_asset_file_unix(
                &preset,
                "preset.toml",
                metadata,
                &preset_path.join("preset.toml"),
            )?;
            preset
                .sync_all()
                .map_err(|error| asset_error("sync preset directory", &preset_path, &error))?;
        }
        self.directory
            .sync_all()
            .map_err(|error| asset_error("sync preset staging", &self.path(), &error))
    }

    fn publish(&mut self, target: &str) -> rsi_host::Result<bool> {
        use rustix::fs::RenameFlags;

        match rustix::fs::renameat_with(
            &self.parent,
            &self.name,
            &self.parent,
            target,
            RenameFlags::NOREPLACE,
        ) {
            Ok(()) => {
                self.published = true;
                self.parent.sync_all().map_err(|error| {
                    asset_error("sync published preset cache", &self.parent_path, &error)
                })?;
                Ok(true)
            }
            Err(rustix::io::Errno::EXIST) => Ok(false),
            Err(error) => Err(asset_errno(
                "publish preset cache",
                &self.parent_path.join(target),
                error,
            )),
        }
    }
}

#[cfg(unix)]
impl Drop for UnixAssetStaging {
    fn drop(&mut self) {
        if !self.published {
            let _ignored =
                rsi_files_native_fs::remove_child_tree_no_follow(&self.parent, self.name.as_ref());
        }
    }
}

#[cfg(unix)]
fn write_asset_file_unix(
    directory: &File,
    name: &str,
    bytes: &[u8],
    diagnostic_path: &Path,
) -> rsi_host::Result<()> {
    use rustix::fs::{Mode, OFlags};

    let mode = Mode::RUSR | Mode::WUSR;
    let mut file = rustix::fs::openat(
        directory,
        name,
        OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        mode,
    )
    .map(File::from)
    .map_err(|error| asset_errno("create preset asset", diagnostic_path, error))?;
    file.write_all(bytes)
        .map_err(|error| asset_error("write preset asset", diagnostic_path, &error))?;
    rustix::fs::fchmod(&file, mode)
        .map_err(|error| asset_errno("set preset asset mode", diagnostic_path, error))?;
    file.sync_all()
        .map_err(|error| asset_error("sync preset asset", diagnostic_path, &error))
}

#[cfg(unix)]
fn no_follow_asset_directory(path: &Path, error: rustix::io::Errno) -> rsi_host::HostError {
    rsi_host::HostError::Bootstrap(format!(
        "standard Agent preset cache `{}` is not a real directory (no-follow directory required): {error}",
        path.display()
    ))
}

#[cfg(unix)]
fn asset_errno(operation: &str, path: &Path, error: rustix::io::Errno) -> rsi_host::HostError {
    let error = std::io::Error::from(error);
    asset_error(operation, path, &error)
}

/// Materializes and byte-verifies the digest-addressed standard Agent-preset root.
///
/// The returned directory is a catalog root containing the `standard` preset,
/// not the preset directory itself.
pub fn standard_agent_preset_root(paths: &HostPaths) -> rsi_host::Result<PathBuf> {
    materialize_standard_agent_preset(paths)
}

#[cfg(unix)]
fn asset_error(operation: &str, path: &Path, error: &std::io::Error) -> rsi_host::HostError {
    rsi_host::HostError::Bootstrap(format!(
        "standard Agent preset {operation} failed for `{}`: {error}",
        path.display()
    ))
}

impl StandardComposition {
    #[cfg(unix)]
    pub(crate) fn native_bootstrap_factory(
        &self,
        role: crate::native_addons::bootstrap::Role,
    ) -> rsi_host::Result<crate::native_addons::NativeAddonFactory> {
        use crate::native_addons::bootstrap::Role;
        let base = self.agent_addons()?;
        let (require_service_owner, reserved) = match role {
            Role::Service(reserved) => (true, reserved),
            Role::Application(extra) => {
                let mut reserved = self.native_linked_plugins()?;
                reserved.extend(extra);
                (false, Arc::new(OnceLock::from(reserved)))
            }
        };
        Ok(crate::native_addons::NativeAddonFactory {
            paths: self.paths.clone(),
            linux_tools: self.coding_tools.is_some(),
            // Bootstrap carries preset metadata only; a Service supplies its own
            // Settings-backed presets when selecting an Agent.
            presets: self.preset_catalog(base)?,
            base: base.clone(),
            application_cache: !require_service_owner,
            require_service_owner,
            capture_service_inputs: false,
            source_watch: self.source_watch.clone(),
            reserved,
        })
    }

    #[cfg(unix)]
    pub(crate) fn with_native_staging(
        self,
        staging: crate::native_addons::NativeStaging,
    ) -> crate::Result<Self> {
        let catalog = staging
            .manager
            .catalog()
            .map_err(|error| crate::RsiError::Boot(error.to_string()))?;
        self.with_staged_catalog(staging, catalog)
    }

    #[cfg(unix)]
    pub(crate) fn with_published_native_staging(
        self,
        staging: crate::native_addons::NativeStaging,
    ) -> crate::Result<Self> {
        let catalog = staging
            .manager
            .published_catalog()
            .map_err(|error| crate::RsiError::Boot(error.to_string()))?;
        self.with_staged_catalog(staging, catalog)
    }

    #[cfg(unix)]
    fn with_staged_catalog(
        mut self,
        staging: crate::native_addons::NativeStaging,
        catalog: StandardAddonSet,
    ) -> crate::Result<Self> {
        self.native_catalog = Some(catalog);
        self.native_staging = Some(staging);
        if let Some((presets, _)) = self.agent_presets.take() {
            let compiler = self.agent_profile_compiler()?;
            let identity = self.agent_compiler_identity()?;
            self.agent_presets = Some((presets.with_compiler(compiler), identity));
        }
        Ok(self)
    }

    #[cfg(unix)]
    pub(crate) fn into_catalog_base(mut self) -> Self {
        self.native_catalog = None;
        self.native_staging = None;
        self
    }

    #[cfg(unix)]
    pub(crate) fn native_staging(&self) -> Option<crate::native_addons::NativeStaging> {
        self.native_staging.clone()
    }

    #[cfg(unix)]
    pub(crate) fn native_catalog_is_current(&self) -> crate::Result<bool> {
        let Some(staging) = &self.native_staging else {
            return Ok(true);
        };
        let current = staging
            .manager
            .catalog()
            .map_err(|error| crate::RsiError::Boot(error.to_string()))?;
        Ok(self
            .native_catalog
            .as_ref()
            .is_some_and(|reviewed| reviewed.same_generation(&current)))
    }

    #[cfg(unix)]
    pub(crate) fn native_subscription(
        &self,
    ) -> Option<(
        crate::native_addons::NativeStaging,
        tokio::sync::watch::Receiver<u64>,
    )> {
        let staging = self.native_staging.as_ref()?;
        let changes = staging.manager.changes_since(self.native_catalog.as_ref()?);
        Some((staging.clone(), changes))
    }

    #[cfg(unix)]
    pub(crate) fn into_service_catalog_source(
        self,
        staging: crate::native_addons::NativeStaging,
        identity: ServiceIdentity,
    ) -> Arc<dyn rsi_application::ProfileCatalogSource> {
        Arc::new(ServiceCatalog {
            composition: self.into_catalog_base(),
            staging,
            identity,
        })
    }

    pub(crate) fn service_owner_factory(
        &self,
    ) -> rsi_host::Result<rsi_service_host::ServiceOwnerFactory> {
        Ok(match self.service_owner.clone() {
            Some(owner) => owner,
            None => rsi_service_host::ServiceOwnerFactory::acquiring(
                rsi_service_host::ServiceHostPaths::from_host_paths(&self.paths)
                    .map_err(|error| rsi_host::HostError::Bootstrap(error.to_string()))?,
            ),
        })
    }

    /// Constructs an explicit native Agent staging owner from one acquired store
    /// and Loader. This does not load code or change this composition's provider.
    #[cfg(unix)]
    pub fn native_addon_manager(
        &self,
        store: Arc<crate::NativeAddonStore>,
        catalog: rsi_meta_native_loader::NativeCatalog,
    ) -> crate::Result<Arc<crate::NativeAddonManager>> {
        let boot = |error: rsi_host::HostError| crate::RsiError::Boot(error.to_string());
        let addons = self.agent_addons().map_err(boot)?;
        let presets = self.preset_catalog(addons).map_err(boot)?;
        crate::NativeAddonManager::new(
            store,
            catalog,
            self.paths.clone(),
            self.coding_tools.is_some(),
            presets,
            addons.clone(),
            self.native_linked_plugins().map_err(boot)?,
        )
        .map(Arc::new)
        .map_err(boot)
    }

    /// Creates a standard composition from explicit Host paths and captured secrets.
    pub fn new(
        paths: HostPaths,
        captured_environment: BTreeMap<String, SecretValue>,
        coding_tools: Option<StandardCodingTools>,
        applications: crate::ApplicationCatalogMetadata,
    ) -> Self {
        Self {
            applications,
            launch_service: None,
            selected_profile: None,
            source_watch: false.into(),
            host_launcher: None,
            credential_store: Arc::new(FileSecretStore::with_trusted_root_alias(
                paths.data().join("credentials/credentials.json"),
            )),
            agent_store_factory: rsi_agent_store_sqlite::SqliteStoreFactory::default(),
            schedule_startup: None,
            user_home: None,
            documents_directory: None,
            paths,
            captured_environment,
            coding_tools,
            agent_presets: None,
            service_owner: None,
            addons: StandardAddonSet::default(),
            linked_agent: Arc::default(),
            #[cfg(unix)]
            native_staging: None,
            #[cfg(unix)]
            native_catalog: None,
        }
    }

    /// Selects one product launch Service source for every local application.
    #[must_use]
    pub fn with_launch_service(mut self, profile: HostProfileDocument) -> Self {
        self.launch_service = Some(profile);
        self
    }

    /// Enables source observation for this owner's explicitly retained watch lifetime.
    #[must_use]
    pub fn with_source_watch(mut self, enabled: bool) -> Self {
        self.source_watch = enabled.into();
        self
    }

    /// Shares one explicit observation authority with all Service source owners.
    #[must_use]
    pub fn with_watch_policy(mut self, policy: rsi_meta_profile::SourceWatchPolicy) -> Self {
        self.source_watch = policy;
        self
    }

    /// Selects resident product ownership without embedding process launch policy.
    #[must_use]
    pub fn with_host_launcher(mut self, launcher: Arc<dyn crate::LocalHostLauncher>) -> Self {
        self.host_launcher = Some(launcher);
        self
    }

    /// Frozen application metadata supplied by the executable's catalog owner.
    pub const fn application_metadata(&self) -> &crate::ApplicationCatalogMetadata {
        &self.applications
    }

    /// Supplies the captured Documents directory for model-free first-use initialization.
    pub fn with_documents_directory(mut self, directory: Option<PathBuf>) -> crate::Result<Self> {
        let directory = directory
            .map(|path| {
                rsi_workspace_protocol::validate_workspace_path(&path)
                    .map_err(|error| crate::RsiError::Boot(error.to_string()))?;
                rsi_files_native_fs::resolve_absolute_root_alias(&path, true).map_err(|error| {
                    crate::RsiError::Boot(format!("Invalid Documents path: {error}"))
                })
            })
            .transpose()?;
        self.documents_directory = directory;
        Ok(self)
    }

    /// Captures both personal sources for standard launch, including Profile previews.
    pub fn with_standard_personal_directories(self) -> crate::Result<Self> {
        self.with_personal_root(crate::personal_override())
    }

    fn with_personal_root(self, root: Option<PathBuf>) -> crate::Result<Self> {
        let (home, documents) = if let Some(home) = root {
            let documents = home.join("Documents");
            (Some(home), Some(documents))
        } else {
            let home = crate::platform_home();
            let documents = dirs::document_dir()
                .filter(|path| path.is_absolute() && path.to_str().is_some())
                .or_else(|| home.as_ref().map(|home| home.join("Documents")));
            (home, documents)
        };
        self.with_user_home(home)?
            .with_documents_directory(documents)
    }

    /// Supplies a personal home for Agent and Skill discovery and the directory picker.
    /// Library compositions omit it unless explicitly supplied.
    pub fn with_user_home(mut self, home: Option<PathBuf>) -> crate::Result<Self> {
        self.user_home = crate::checked_home(home)?;
        Ok(self)
    }

    /// Adds explicit immutable addon declarations to every standard startup and preview path.
    #[must_use]
    pub fn with_addons(mut self, addons: StandardAddonSet) -> Self {
        self.addons = addons;
        self.linked_agent = Arc::default();
        self
    }

    /// Returns the supplied immutable addon declarations for application/client composition.
    pub fn addons(&self) -> &StandardAddonSet {
        #[cfg(unix)]
        if let Some(catalog) = &self.native_catalog {
            return catalog;
        }
        &self.addons
    }

    fn agent_addons(&self) -> rsi_host::Result<&StandardAddonSet> {
        #[cfg(unix)]
        if let Some(catalog) = &self.native_catalog {
            return Ok(catalog);
        }
        self.linked_agent_addons()
    }

    fn linked_agent_addons(&self) -> rsi_host::Result<&StandardAddonSet> {
        if let Some(linked) = self.linked_agent.get() {
            return Ok(linked);
        }
        self.addons.validate_platform(&format!(
            "{}-{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ))?;
        let linked = self.addons.merged(standard_agent_addon(
            self.coding_tools.as_ref(),
            &self.paths.data().join("packages"),
        )?)?;
        Ok(self.linked_agent.get_or_init(|| linked))
    }

    pub(crate) fn agent_compiler_identity(&self) -> crate::Result<String> {
        let addons = self
            .agent_addons()
            .map_err(|error| crate::RsiError::Boot(error.to_string()))?;
        crate::agent_preset::standard_agent_compiler_identity(
            &self.paths,
            self.coding_tools.is_some(),
            addons,
        )
    }

    /// Derives the Agent preset compiler from the actual frozen contribution declarations.
    pub fn agent_profile_compiler(
        &self,
    ) -> crate::Result<rsi_agent_presets::AgentPresetProfileCompiler> {
        let addons = self
            .agent_addons()
            .map_err(|error| crate::RsiError::Boot(error.to_string()))?;
        standard_agent_profile_compiler(&self.paths, self.coding_tools.is_some(), addons)
    }

    pub(crate) fn agent_authoring_compiler(
        &self,
    ) -> crate::Result<rsi_agent_presets::AgentPresetProfileCompiler> {
        #[cfg(unix)]
        {
            let boot = |error: &dyn std::fmt::Display| crate::RsiError::Boot(error.to_string());
            let root = rsi_files_native_fs::resolve_absolute_root_alias(
                &self.paths.config().join("native-addons"),
                true,
            )
            .map_err(|error| boot(&error))?;
            let selected = crate::NativeAddonStore::read_snapshot(&root)
                .map_err(|error| boot(&error))?
                .map_or_else(Vec::new, |snapshot| snapshot.enabled);
            let base = self.agent_addons().map_err(|error| boot(&error))?;
            crate::native_addons::validate_selection(base, &selected)
                .map_err(|error| boot(&error))?;
            crate::agent_preset::native_agent_profile_compiler(
                &self.paths,
                self.coding_tools.is_some(),
                base,
                &selected,
            )
        }
        #[cfg(not(unix))]
        self.agent_profile_compiler()
    }

    /// Replaces the credential store implementation for an explicit embedder.
    #[must_use]
    pub fn with_credential_store(mut self, store: Arc<dyn SecretStore>) -> Self {
        self.credential_store = store;
        self
    }

    /// Uses a settings-backed catalog with the same frozen addon declarations.
    pub fn with_agent_presets(
        mut self,
        presets: &crate::AgentPresetManager,
    ) -> crate::Result<Self> {
        let identity = self.agent_compiler_identity()?;
        if identity != presets.composition_identity() {
            return Err(crate::RsiError::Boot(
                "Agent-preset manager uses different addon declarations".into(),
            ));
        }
        self.agent_presets = Some((presets.catalog().clone(), identity));
        Ok(self)
    }

    /// Supplies ownership already selected by the native process control plane.
    pub fn with_service_owner(
        mut self,
        owner: Arc<rsi_service_host::HostOwnerLease>,
        epoch: rsi_api_protocol::HostEpoch,
    ) -> crate::Result<Self> {
        let paths = rsi_service_host::ServiceHostPaths::from_host_paths(&self.paths)
            .map_err(|error| crate::RsiError::Boot(error.to_string()))?;
        if owner.paths().owner_lock() != paths.owner_lock() {
            return Err(crate::RsiError::Boot(
                "service identity lease protects different Host paths".into(),
            ));
        }
        self.service_owner = Some(rsi_service_host::ServiceOwnerFactory::new(owner, epoch));
        Ok(self)
    }

    pub(crate) fn credentials_factory(&self) -> CredentialsLocalFactory {
        CredentialsLocalFactory::with_store(
            self.credential_store.clone(),
            self.captured_environment.clone(),
        )
    }

    /// Returns the frozen paths used by this candidate.
    pub const fn paths(&self) -> &HostPaths {
        &self.paths
    }

    /// Purely compiles and resolves one Host Profile and derives its owner key.
    ///
    /// This does not materialize bundled assets, prepare or activate a factory,
    /// read credentials, or acquire a Store/owner lease.
    pub fn preview_host(
        &self,
        profile: &HostProfileDocument,
    ) -> crate::Result<StandardHostPreview> {
        let service = self
            .linked_service(None)
            .map_err(|error| crate::RsiError::Boot(error.to_string()))?;
        let launch_key = self.host_identity(profile, &service)?;
        let profile = match &profile.path {
            Some(path) => service.host.preview_file(path),
            None => service.host.preview(rsi_host::Profile::default()),
        }
        .map_err(|error| crate::RsiError::Boot(format_host_error_with_edition(&error)))?;
        Ok(StandardHostPreview {
            launch_key,
            profile,
            factories: service
                .addons
                .descriptions()
                .map(AddonFactoryDescription::into_owned)
                .collect(),
        })
    }

    pub(crate) fn host_launch_key(
        &self,
        profile: &HostProfileDocument,
    ) -> crate::Result<HostLaunchKey> {
        let service = self.preflight_service(crate::service_program(profile), None)?;
        self.host_identity(profile, &service)
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(crate) fn daemon_launch_key(
        &self,
        profile: &HostProfileDocument,
    ) -> crate::Result<HostLaunchKey> {
        // Unix stages only after preflighting the actual daemon program. With
        // no shared overlay, calculating the key needs only its declarations.
        #[cfg(target_os = "linux")]
        if profile.path.is_none() && self.addons().self_contained_service_entries() {
            let shared = self
                .linked_service(None)
                .map_err(|error| crate::RsiError::Boot(error.to_string()))?;
            return self.host_identity(profile, &shared);
        }
        self.host_launch_key(profile)
    }

    fn host_identity(
        &self,
        profile: &HostProfileDocument,
        service: &ServiceBuild,
    ) -> crate::Result<HostLaunchKey> {
        let composition_digest = service
            .host
            .composition_digest()
            .map_err(|error| crate::RsiError::Boot(error.to_string()))?;
        HostLaunchKey::from_components(
            &composition_digest,
            profile,
            &service.presets,
            self.coding_tools
                .as_ref()
                .map(|tools| CodingToolsLaunchIdentity {
                    shell: tools.shell_tool.executable(),
                    kind: tools.shell_tool.kind().name(),
                    git: tools.review_git.as_deref(),
                    apply_patch: tools
                        .apply_patch
                        .as_ref()
                        .map(ApplyPatchToolFactory::executable),
                }),
        )
        .map_err(|error| crate::RsiError::Boot(error.to_string()))
    }

    /// Builds the generic Host without reading a Host Profile or activating plugins.
    pub fn build(self) -> rsi_host::Result<Host> {
        self.ready_host(true, None)
    }

    /// Freezes the standard catalog for pure inspection without materializing preset assets.
    pub fn build_for_preview(&self) -> rsi_host::Result<Host> {
        self.preview_service(None)
    }

    pub(crate) fn preflight_service(
        &self,
        program: rsi_host::ProfileProgram,
        launch_key: Option<&str>,
    ) -> crate::Result<ServiceBuild> {
        #[cfg(unix)]
        let deferred = crate::native_addons::bootstrap::deferred(self, AddonScope::Service)?;
        #[cfg(not(unix))]
        let deferred = std::collections::BTreeSet::new();
        let service = self
            .linked_service(launch_key)
            .map_err(|error| crate::RsiError::Boot(error.to_string()))?;
        service
            .host
            .profile_input(program)
            .map_err(|error| crate::RsiError::Boot(format_host_error_with_edition(&error)))?
            .preflight_linked(&deferred, |instance, plugin| {
                plugin.as_str() == SESSION_FACTORY
                    || crate::STARTUP_OWNERS.contains(&instance.as_str())
            })
            .map_err(|error| crate::RsiError::Boot(format_profile_error_with_edition(&error)))?;
        Ok(service)
    }

    pub(crate) fn preview_service(&self, launch_key: Option<&str>) -> rsi_host::Result<Host> {
        self.ready_host(false, launch_key)
    }

    #[cfg(not(unix))]
    pub(crate) fn build_daemon(self, launch_key: &str) -> rsi_host::Result<Host> {
        self.ready_host(true, Some(launch_key))
    }

    fn preset_catalog(
        &self,
        agent_addons: &StandardAddonSet,
    ) -> rsi_host::Result<AgentPresetCatalog> {
        if let Some((presets, identity)) = &self.agent_presets {
            if identity
                != &crate::agent_preset::standard_agent_compiler_identity(
                    &self.paths,
                    self.coding_tools.is_some(),
                    agent_addons,
                )
                .map_err(|error| rsi_host::HostError::Bootstrap(error.to_string()))?
            {
                return Err(rsi_host::HostError::Bootstrap(
                    "Agent-preset manager uses different addon declarations".into(),
                ));
            }
            Ok(presets.clone())
        } else {
            let compiler = standard_agent_profile_compiler(
                &self.paths,
                self.coding_tools.is_some(),
                agent_addons,
            )
            .map_err(|error| rsi_host::HostError::Bootstrap(error.to_string()))?;
            AgentPresetCatalog::new(
                crate::agent_preset::standard_preset_config(&self.paths)
                    .with_user_root(user_agent_preset_root(&self.paths)),
                compiler,
            )
            .map_err(|error| rsi_host::HostError::Bootstrap(error.to_string()))
        }
    }

    #[cfg(unix)]
    fn register_native_source(
        &self,
        builder: &mut StandardAddonBuilder,
        presets: AgentPresetCatalog,
        addons: &StandardAddonSet,
        reserved: crate::native_addons::bootstrap::Reservations,
    ) -> rsi_host::Result<()> {
        builder
            .register_local_contract::<rsi_agent_composition::AgentCompositionSourceContract>()?;
        builder.register_local_contract::<crate::NativeAddonControlContract>()?;
        let factory: Arc<dyn PluginFactory> = if let Some(staging) = &self.native_staging {
            Arc::new(crate::native_addons::SharedNativeAddonFactory {
                staging: staging.clone(),
                presets,
                paths: self.paths.clone(),
            })
        } else {
            Arc::new(crate::native_addons::NativeAddonFactory {
                paths: self.paths.clone(),
                linux_tools: self.coding_tools.is_some(),
                presets,
                base: addons.clone(),
                application_cache: false,
                require_service_owner: true,
                capture_service_inputs: true,
                source_watch: self.source_watch.clone(),
                reserved,
            })
        };
        builder.register_linked(
            "rsi.native-addons",
            env!("CARGO_PKG_VERSION"),
            UpdateMode::RestartRequired,
            factory,
        )?;
        Ok(())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "One exhaustive projection keeps related state transitions and ownership visible together"
    )]
    fn service_declarations(
        &self,
        agent_addons: &StandardAddonSet,
        local_api: Option<&str>,
    ) -> rsi_host::Result<ServiceDeclarations> {
        let coding_tools_enabled = self.coding_tools.is_some();
        let paths = &self.paths;
        let preset_settings = crate::agent_preset::ServicePresetSettingsFactory::new(
            paths.config().join("settings.json"),
        );
        let presets = self
            .preset_catalog(agent_addons)?
            .with_selection_store(preset_settings.selection_store());
        let preset_identity = presets.launch_identity();
        let scopes = ScopeRoot::new(ScopeRoot::MAXIMUM_ANCESTRY_DEPTH)
            .map_err(|error| rsi_host::HostError::Bootstrap(error.to_string()))?;
        let agent_composition = AgentCompositionFactory::from_source_contract(scopes)
            .with_base_domains(|preset| match preset.as_str() {
                "deploy-check" => &[],
                _ => rsi_workspace_review::domains(),
            });
        let mut builder = StandardAddonBuilder::new("rsi.standard.service");
        #[cfg(unix)]
        let reserved = Arc::new(std::sync::OnceLock::new());
        let inspector = Arc::new(crate::inspector::InspectorFactory::default());
        #[cfg(any(unix, windows))]
        crate::profile_management::register(
            &mut builder,
            self.clone(),
            crate::ProfileCatalog::new(paths.clone(), self.applications.clone()),
            local_api.map(str::to_owned),
        )?;
        #[cfg(all(target_os = "linux", feature = "full"))]
        crate::ssh_targets::register(&mut builder, paths.clone())?;
        builder.register_linked(
            "rsi.inspector.api",
            env!("CARGO_PKG_VERSION"),
            UpdateMode::RestartRequired,
            inspector.clone(),
        )?;
        register_contracts(&mut builder)?;
        crate::execution_access::register(
            &mut builder,
            self.coding_tools
                .as_ref()
                .map_or_else(std::collections::BTreeMap::new, |tools| {
                    tools.execution_programs.clone()
                }),
        )?;
        #[cfg(not(unix))]
        register(
            &mut builder,
            "rsi.agent.catalog",
            UpdateMode::RestartRequired,
            crate::integration_source::SourceFactory(
                Arc::new(rsi_agent_composition::AgentCompositionSnapshot::new(
                    presets,
                    agent_addons.agent_catalog()?,
                )),
                self.paths.clone(),
            ),
        )?;
        #[cfg(unix)]
        self.register_native_source(&mut builder, presets, agent_addons, reserved.clone())?;
        register_factories(
            &mut builder,
            Arc::clone(&self.credential_store),
            self.captured_environment.clone(),
            self.coding_tools.clone(),
            agent_composition,
            self.agent_store_factory.clone(),
        )?;
        register(
            &mut builder,
            "rsi.schedule.controller",
            UpdateMode::RestartRequired,
            rsi_schedule::ScheduleControllerFactory::default()
                .with_startup(self.schedule_startup.clone()),
        )?;
        let owner = self.service_owner_factory()?;
        builder.register_local_contract::<rsi_service_host::ServiceOwnerContract>()?;
        builder.register_local_contract::<rsi_api_protocol::HostGenerationContract>()?;
        register(
            &mut builder,
            "rsi.service.owner",
            UpdateMode::RestartRequired,
            owner,
        )?;
        builder.register_fragment(ProfileFragment::new(
            "rsi.standard.owner",
            [ProfileEntry::new(
                "rsi.service.owner",
                "rsi.service.owner",
                Value::Null,
            )],
        ))?;
        register_preset_settings(&mut builder, preset_settings)?;
        register(
            &mut builder,
            "rsi.spill.local",
            UpdateMode::RestartRequired,
            crate::spill::StandardSpillFactory(paths.cache().to_owned()),
        )?;
        let review_git = self
            .coding_tools
            .as_ref()
            .and_then(|tools| tools.review_git.as_deref());
        builder.register_fragment(base_fragment(
            paths,
            coding_tools_enabled,
            self.user_home.as_deref(),
            review_git,
        ))?;
        builder.register_local_contract::<rsi_session_protocol::SessionProtectionContract>()?;
        builder.register_local_contract::<rsi_session_protocol::FrozenSessionOwnerContract>()?;
        builder.register_fragment(ProfileFragment::program(
            "rsi.standard.node-runtime",
            [
                rsi_meta_profile::ProfileStep::Node(rsi_meta_profile::ProfileNode::Plugin(
                    ProfileEntry::new(
                        "node-runtime",
                        rsi_node_runtime::NODE_RUNTIME_PLUGIN_ID,
                        Value::Null,
                    ),
                )),
                rsi_meta_profile::ProfileStep::Patch(rsi_meta_profile::ProfilePatch::SetEnabled {
                    target: "node-runtime".into(),
                    enabled: false,
                }),
            ],
        ))?;
        builder.register_fragment(ProfileFragment::program(
            "rsi.standard.program",
            [
                rsi_meta_profile::ProfileStep::Node(rsi_meta_profile::ProfileNode::Plugin(
                    ProfileEntry::new(
                        "program-runtime",
                        rsi_agent_program::PROGRAM_RUNTIME_PLUGIN_ID,
                        Value::Null,
                    ),
                )),
                rsi_meta_profile::ProfileStep::Patch(rsi_meta_profile::ProfilePatch::SetEnabled {
                    target: "program-runtime".into(),
                    enabled: false,
                }),
            ],
        ))?;
        register(
            &mut builder,
            rsi_plugin_receipts::PLUGIN_RECEIPTS_ID,
            UpdateMode::RestartRequired,
            rsi_plugin_receipts::PluginReceiptsFactory::new(paths.state()),
        )?;
        builder.register_fragment(ProfileFragment::new(
            "rsi.standard.plugin-receipts",
            [ProfileEntry::new(
                "rsi-plugin-receipts",
                rsi_plugin_receipts::PLUGIN_RECEIPTS_ID,
                Value::Null,
            )],
        ))?;
        builder.register_local_contract::<rsi_plugin_host::PluginHttpIngressContract>()?;
        builder.register_local_contract::<rsi_plugin_host::PluginWebModulesContract>()?;
        builder.register_local_event_at::<rsi_plugin_host::PluginWebModulesChanged>(
            AddonScope::Service,
        )?;
        builder.register_local_contract::<rsi_plugin_host::PluginHostRuntimeContract>()?;
        register(
            &mut builder,
            rsi_plugin_host::PLUGIN_HOST_ID,
            UpdateMode::RestartRequired,
            rsi_plugin_host::PluginHostFactory::with_packages(
                paths.state(),
                paths.data().join("packages"),
            ),
        )?;
        let agent = SessionAgentConfig::new(paths.state().join("agent"))
            .map_err(|error| rsi_host::HostError::Bootstrap(error.to_string()))?
            .with_blank_backend("base")
            .map_err(|error| rsi_host::HostError::Bootstrap(error.to_string()))?
            .with_maximum_active_turns(STANDARD_MAXIMUM_ACTIVE_TURNS)
            .with_execution_observation(true);
        builder.register_fragment(session_fragment(&agent))?;
        builder.register_fragment(ProfileFragment::new(
            "rsi.standard.session",
            vec![
                ProfileEntry::new("rsi-goal-controller", GOAL_CONTROLLER_FACTORY, Value::Null),
                ProfileEntry::new(
                    "rsi-schedule-controller",
                    "rsi.schedule.controller",
                    Value::Null,
                ),
                ProfileEntry::new("rsi-session", SESSION_FACTORY, Value::Null),
            ],
        ))?;
        builder.register_fragment(ProfileFragment::new(
            "rsi.standard.plugin-host",
            [ProfileEntry::new(
                "rsi-plugin-host",
                rsi_plugin_host::PLUGIN_HOST_ID,
                Value::Null,
            )],
        ))?;
        crate::api_composition::register(
            &mut builder,
            self.user_home.clone(),
            self.documents_directory.clone(),
        )?;
        #[cfg(all(target_os = "linux", feature = "full"))]
        {
            builder.register_local_contract::<rsi_deploy_check::DeployCheckContract>()?;
            builder.register_fragment(ProfileFragment::program(
                "rsi.standard.session-browser",
                [
                    rsi_meta_profile::ProfileStep::Node(rsi_meta_profile::ProfileNode::Plugin(
                        ProfileEntry::new("session-browser", "rsi.browser.session", Value::Null),
                    )),
                    rsi_meta_profile::ProfileStep::Patch(
                        rsi_meta_profile::ProfilePatch::SetEnabled {
                            target: "session-browser".into(),
                            enabled: false,
                        },
                    ),
                    rsi_meta_profile::ProfileStep::Node(rsi_meta_profile::ProfileNode::Plugin(
                        ProfileEntry::new("session-browser-ui", "rsi.browser.ui", Value::Null),
                    )),
                    rsi_meta_profile::ProfileStep::Patch(
                        rsi_meta_profile::ProfilePatch::SetEnabled {
                            target: "session-browser-ui".into(),
                            enabled: false,
                        },
                    ),
                ],
            ))?;
            builder.register_local_contract::<rsi_deploy_check::BrowserRegistryContract>()?;
            register(
                &mut builder,
                "rsi.deploy-check",
                UpdateMode::RestartRequired,
                DaemonDeployCheckFactory {
                    daemon: local_api.is_some(),
                },
            )?;
            builder.register_fragment(ProfileFragment::program(
                "rsi.standard.deploy-check",
                [
                    rsi_meta_profile::ProfileStep::Node(rsi_meta_profile::ProfileNode::Plugin(
                        ProfileEntry::new(
                            "deploy-check",
                            "rsi.deploy-check",
                            json!({"directory":paths.state().join("deploy-check")}),
                        ),
                    )),
                    rsi_meta_profile::ProfileStep::Patch(
                        rsi_meta_profile::ProfilePatch::SetEnabled {
                            target: "deploy-check".into(),
                            enabled: false,
                        },
                    ),
                ],
            ))?;
        }

        if let Some(launch_key) = local_api {
            #[cfg(any(target_os = "linux", windows))]
            {
                register(
                    &mut builder,
                    "rsi.service.management",
                    UpdateMode::RestartRequired,
                    crate::local_control::Factory::new(
                        self.source_watch.clone(),
                        paths,
                        crate::ProfileCatalog::new(paths.clone(), self.applications.clone())
                            .protocols(),
                    ),
                )?;
            }
            builder.register_fragment(ProfileFragment::new(
                "rsi.standard.local-api",
                [
                    ProfileEntry::new(
                        "rsi.api.local",
                        "rsi.api.local",
                        json!({"launch_key": launch_key}),
                    ),
                    ProfileEntry::new(
                        "rsi.service.lifecycle",
                        "rsi.service.lifecycle",
                        Value::Null,
                    ),
                    ProfileEntry::new("rsi.service.acp", "rsi.service.acp", Value::Null),
                    ProfileEntry::new(
                        "rsi.service.management",
                        "rsi.service.management",
                        Value::Null,
                    ),
                ],
            ))?;
        }
        Ok(ServiceDeclarations {
            service: builder.build()?,
            presets: preset_identity,
            inspector,
            #[cfg(unix)]
            reserved,
        })
    }

    fn linked_service(&self, local_api: Option<&str>) -> rsi_host::Result<ServiceBuild> {
        let agent_addons = self.agent_addons()?;
        let ServiceDeclarations {
            service,
            presets,
            inspector,
            #[cfg(unix)]
            reserved,
        } = self.service_declarations(agent_addons, local_api)?;
        let digest = self.linked_agent_addons()?.digest_with(&service);
        let (host, addons) = self.bind_service(agent_addons, service, &inspector, &digest)?;
        Ok(ServiceBuild {
            host,
            #[cfg(unix)]
            identity: ServiceIdentity {
                launch_key: local_api.map(str::to_owned),
                digest,
            },
            presets,
            addons,
            #[cfg(unix)]
            reserved,
        })
    }

    #[cfg(unix)]
    pub(crate) fn staged_service(&self, identity: &ServiceIdentity) -> rsi_host::Result<Host> {
        let agent = self.agent_addons()?;
        let ServiceDeclarations {
            service, inspector, ..
        } = self.service_declarations(agent, identity.launch_key.as_deref())?;
        let (host, _) = self.bind_service(agent, service, &inspector, &identity.digest)?;
        Ok(host)
    }

    fn bind_service(
        &self,
        agent_addons: &StandardAddonSet,
        service: StandardAddon,
        inspector: &crate::inspector::InspectorFactory,
        digest: &str,
    ) -> rsi_host::Result<(Host, StandardAddonSet)> {
        let addons = agent_addons.merged(service)?;
        inspector.freeze(&addons)?;
        let mut host = HostBuilder::new(self.paths.clone())
            .runtime_limits(crate::runtime_policy::runtime_limits());
        addons.register_into(&mut host, AddonScope::Service)?;
        host.define("rsi_standard_addons", Value::String(digest.to_owned()))?;
        Ok((host.build()?, addons))
    }

    fn ready_host(&self, admit_storage: bool, local_api: Option<&str>) -> rsi_host::Result<Host> {
        if admit_storage {
            admit_base_storage(&self.paths)?;
        }
        let service = self.linked_service(local_api)?;
        #[cfg(unix)]
        if self.native_staging.is_none() {
            self.reserve_plugins(&service);
        }
        Ok(service.host)
    }

    #[cfg(unix)]
    fn reserve_plugins(&self, service: &ServiceBuild) {
        service
            .reserved
            .set(self.linked_plugins(&service.addons))
            .expect("new catalog reservation");
    }

    #[cfg(unix)]
    pub(crate) fn bootstrap_inputs(
        &self,
        service: ServiceBuild,
    ) -> (
        crate::native_addons::bootstrap::Reservations,
        ServiceIdentity,
    ) {
        self.reserve_plugins(&service);
        (service.reserved, service.identity)
    }

    #[cfg(unix)]
    fn native_linked_plugins(&self) -> rsi_host::Result<std::collections::BTreeSet<String>> {
        let agent = self.agent_addons()?;
        let declarations = self.service_declarations(agent, None)?;
        Ok(self.linked_plugins(&agent.merged(declarations.service)?))
    }

    #[cfg(unix)]
    fn linked_plugins(&self, addons: &StandardAddonSet) -> std::collections::BTreeSet<String> {
        addons
            .descriptions()
            .filter(|entry| matches!(entry.identity, rsi_meta::FactoryIdentity::Linked { .. }))
            .map(|entry| entry.plugin.to_owned())
            .chain(self.applications.plugins().iter().cloned())
            .chain(crate::client_composition::linked_plugins().map(str::to_owned))
            .chain(std::iter::once("rsi.meta.profile".into()))
            .collect()
    }
}

#[cfg(unix)]
#[derive(Debug)]
struct ServiceCatalog {
    composition: StandardComposition,
    staging: crate::native_addons::NativeStaging,
    identity: ServiceIdentity,
}
#[cfg(unix)]
impl rsi_application::ProfileCatalogSource for ServiceCatalog {
    fn snapshot(&self) -> rsi_host::Result<Arc<Host>> {
        let composition = self
            .composition
            .clone()
            .with_native_staging(self.staging.clone())
            .map_err(|error| rsi_host::HostError::Bootstrap(error.to_string()))?;
        composition.staged_service(&self.identity).map(Arc::new)
    }
    fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.staging.manager.changes()
    }
}

fn register_factories(
    builder: &mut StandardAddonBuilder,
    credential_store: Arc<dyn SecretStore>,
    captured_environment: BTreeMap<String, SecretValue>,
    coding_tools: Option<StandardCodingTools>,
    agent_composition: AgentCompositionFactory,
    agent_store_factory: rsi_agent_store_sqlite::SqliteStoreFactory,
) -> rsi_host::Result<()> {
    register(
        builder,
        FILES_FACTORY,
        UpdateMode::Replayable,
        rsi_files::FilesFactory,
    )?;
    register(
        builder,
        STORAGE_FACTORY,
        UpdateMode::Replayable,
        rsi_storage::StorageFactory,
    )?;
    register(
        builder,
        STORAGE_SQLITE_FACTORY,
        UpdateMode::RestartRequired,
        rsi_storage_sqlite::SqliteStorageFactory,
    )?;
    register(
        builder,
        STORAGE_JSON_FACTORY,
        UpdateMode::RestartRequired,
        rsi_storage_json::JsonStorageFactory,
    )?;
    register(
        builder,
        STORAGE_DOMAIN_FACTORY,
        UpdateMode::Replayable,
        rsi_storage_domain::DomainFactory,
    )?;
    register(
        builder,
        SETTINGS_LOCAL_FACTORY,
        UpdateMode::RestartRequired,
        rsi_settings_local::LocalSettingsFactory,
    )?;
    register(
        builder,
        SETTINGS_CORE_FACTORY,
        UpdateMode::Replayable,
        rsi_settings::SettingsFactory,
    )?;
    register(
        builder,
        SETTINGS_FACTORY,
        UpdateMode::Replayable,
        AgentSettingsFactory,
    )?;
    register(
        builder,
        "rsi.client.preferences",
        UpdateMode::Replayable,
        rsi_client_preferences::ClientPreferencesFactory,
    )?;
    register(
        builder,
        CREDENTIALS_FACTORY,
        UpdateMode::RestartRequired,
        CredentialsLocalFactory::with_store(credential_store, captured_environment),
    )?;
    register(
        builder,
        SESSION_FACTORY,
        UpdateMode::RestartRequired,
        rsi_session::SessionFactory::new(crate::application_services::LOCAL_WEB_SLOT),
    )?;
    register(
        builder,
        GOAL_CONTROLLER_FACTORY,
        UpdateMode::RestartRequired,
        rsi_goal::GoalControllerFactory,
    )?;
    register(
        builder,
        APPROVAL_BROKER_FACTORY,
        UpdateMode::RestartRequired,
        rsi_service_host::ApprovalBrokerFactory,
    )?;
    register(
        builder,
        rsi_node_runtime::NODE_RUNTIME_PLUGIN_ID,
        UpdateMode::RestartRequired,
        rsi_node_runtime::NodeRuntimeFactory,
    )?;
    register(
        builder,
        rsi_agent_program::PROGRAM_RUNTIME_PLUGIN_ID,
        UpdateMode::RestartRequired,
        rsi_agent_program::ProgramRuntimeFactory,
    )?;
    register_runtime_factories(builder, coding_tools, agent_composition)?;
    register_agent_ai_factories(builder, agent_store_factory)
}

#[allow(clippy::too_many_lines)] // The standard linked catalog is one product-owned composition boundary.
fn register_runtime_factories(
    builder: &mut StandardAddonBuilder,
    coding_tools: Option<StandardCodingTools>,
    agent_composition: AgentCompositionFactory,
) -> rsi_host::Result<()> {
    register(
        builder,
        QUESTIONS_FACTORY,
        UpdateMode::RestartRequired,
        rsi_service_host::QuestionBrokerFactory,
    )?;
    let sandbox_factory = if cfg!(target_os = "linux") && coding_tools.is_some() {
        rsi_sandbox_local::SandboxLocalFactory::default().require_restricted_backend()
    } else {
        rsi_sandbox_local::SandboxLocalFactory::default()
    };
    register(
        builder,
        MEDIA_LOCAL_FACTORY,
        UpdateMode::RestartRequired,
        rsi_media_local::LocalMediaBackendFactory,
    )?;
    register(
        builder,
        "rsi.media.attachments.local",
        UpdateMode::RestartRequired,
        rsi_media_local::LocalAttachmentReaderFactory,
    )?;
    register(
        builder,
        "rsi.media.attachments.writer",
        UpdateMode::RestartRequired,
        rsi_media_local::LocalAttachmentWriterFactory,
    )?;
    register(
        builder,
        MEDIA_FACTORY,
        UpdateMode::Replayable,
        rsi_media::MediaFactory,
    )?;
    register(
        builder,
        APPROVAL_FACTORY,
        UpdateMode::Replayable,
        rsi_approval::ApprovalFactory,
    )?;
    register(
        builder,
        SANDBOX_FACTORY,
        UpdateMode::RestartRequired,
        sandbox_factory,
    )?;
    register(
        builder,
        PROCESS_FACTORY,
        UpdateMode::RestartRequired,
        rsi_process_local::ProcessLocalFactory,
    )?;
    register(
        builder,
        "rsi.pty",
        UpdateMode::RestartRequired,
        rsi_pty::PtyFactory,
    )?;
    register(
        builder,
        "rsi.mcp",
        UpdateMode::RestartRequired,
        rsi_mcp::McpFactory,
    )?;
    #[cfg(feature = "full")]
    {
        register(
            builder,
            "rsi.lsp",
            UpdateMode::Replayable,
            rsi_lsp::LanguageFactory,
        )?;
        register(
            builder,
            "rsi.lsp.ui",
            UpdateMode::Replayable,
            rsi_lsp_ui::LanguageUiFactory,
        )?;
    }
    register(
        builder,
        "rsi.workspace-review",
        UpdateMode::RestartRequired,
        rsi_workspace_review::WorkspaceReviewFactory,
    )?;
    register(
        builder,
        "rsi.history",
        UpdateMode::RestartRequired,
        rsi_history::HistoryFactory,
    )?;
    #[cfg(all(target_os = "linux", feature = "full"))]
    {
        register(
            builder,
            "rsi.browser.runtime-pool",
            UpdateMode::RestartRequired,
            rsi_browser::RuntimePoolFactory,
        )?;
        register(
            builder,
            "rsi.browser.session",
            UpdateMode::RestartRequired,
            rsi_browser::SessionBrowserFactory,
        )?;
        register(
            builder,
            "rsi.browser.ui",
            UpdateMode::Replayable,
            rsi_browser::SessionBrowserUiFactory,
        )?;
    }

    register(
        builder,
        "rsi.acp.host",
        UpdateMode::RestartRequired,
        rsi_acp_host::Factory,
    )?;
    register(
        builder,
        "rsi.retrieval",
        UpdateMode::RestartRequired,
        rsi_retrieval::RetrievalFactory,
    )?;
    register(
        builder,
        "rsi.agent-presets.api",
        UpdateMode::Replayable,
        crate::agent_preset::api::AgentPresetsApiFactory,
    )?;
    register(
        builder,
        "rsi.retrieval.api",
        UpdateMode::RestartRequired,
        crate::retrieval_api::RetrievalApiFactory,
    )?;
    register(
        builder,
        "rsi.mcp.api",
        UpdateMode::RestartRequired,
        crate::mcp_api::McpApiFactory,
    )?;
    register(
        builder,
        COMMANDS_FACTORY,
        UpdateMode::Replayable,
        rsi_commands::CommandsFactory,
    )?;
    register(
        builder,
        JOBS_FACTORY,
        UpdateMode::Replayable,
        rsi_jobs_local::JobsLocalFactory,
    )?;
    register(
        builder,
        JOBS_FINALIZER_FACTORY,
        UpdateMode::Replayable,
        SessionJobsFinalizerFactory,
    )?;
    register(
        builder,
        WORKSPACE_FACTORY,
        UpdateMode::Replayable,
        rsi_workspace::WorkspaceFactory,
    )?;
    register(
        builder,
        TOOLS_FACTORY,
        UpdateMode::Replayable,
        rsi_tools::ToolsFactory,
    )?;
    if let Some(coding) = coding_tools {
        register(
            builder,
            SHELL_PRODUCER_FACTORY,
            UpdateMode::Replayable,
            coding.shell_producer,
        )?;
    }
    register(
        builder,
        rsi_agent_presets::CONTEXT_BUDGET_FACTORY,
        UpdateMode::RestartRequired,
        rsi_agent_context::ContextBudgetFactory,
    )?;
    register(
        builder,
        AGENT_COMPOSITION_FACTORY,
        UpdateMode::RestartRequired,
        agent_composition,
    )?;
    register(
        builder,
        AGENT_GENERATION_ROOT_FACTORY,
        UpdateMode::RestartRequired,
        rsi_agent_composition::AgentGenerationRootFactory,
    )?;
    register(
        builder,
        WORKSPACE_CONTEXT_FACTORY,
        UpdateMode::RestartRequired,
        WorkspaceContextFactory,
    )?;
    Ok(())
}

fn register_agent_ai_factories(
    builder: &mut StandardAddonBuilder,
    agent_store_factory: rsi_agent_store_sqlite::SqliteStoreFactory,
) -> rsi_host::Result<()> {
    register(
        builder,
        "rsi.ai.portable",
        UpdateMode::RestartRequired,
        rsi_ai_portable::PortableProviderFactory,
    )?;
    builder.describe_factory(
        "rsi.ai.portable",
        "Publish explicitly injected Portable Language and Image provider facets",
        None,
    )?;
    register(
        builder,
        LANGUAGE_FACTORY,
        UpdateMode::Replayable,
        rsi_ai::LanguageRouterFactory,
    )?;
    register(
        builder,
        IMAGE_FACTORY,
        UpdateMode::Replayable,
        rsi_ai_image::ImageRouterFactory,
    )?;
    register(
        builder,
        SQLITE_STORE_FACTORY,
        UpdateMode::RestartRequired,
        agent_store_factory,
    )?;
    register(
        builder,
        rsi_agent_presets::REFERENCES_FACTORY,
        UpdateMode::RestartRequired,
        rsi_agent_references::ReferencesFactory,
    )?;
    register(
        builder,
        KERNEL_FACTORY,
        UpdateMode::Replayable,
        rsi_agent_kernel::KernelFactory,
    )?;
    register(
        builder,
        EXECUTOR_FACTORY,
        UpdateMode::Replayable,
        rsi_agent_executor::ExecutorFactory,
    )?;
    for (kind, factory) in rsi_managed_providers::provider_factories() {
        builder.register_linked(
            kind.owner(),
            env!("CARGO_PKG_VERSION"),
            UpdateMode::Replayable,
            factory,
        )?;
    }
    register(
        builder,
        "rsi.session.surfaces",
        UpdateMode::RestartRequired,
        rsi_session_surfaces::SessionSurfacesFactory,
    )?;
    Ok(())
}

fn register(
    builder: &mut StandardAddonBuilder,
    id: &'static str,
    mode: UpdateMode,
    factory: impl PluginFactory,
) -> rsi_host::Result<()> {
    builder.register_linked(id, env!("CARGO_PKG_VERSION"), mode, Arc::new(factory))?;
    Ok(())
}

fn register_contracts(builder: &mut StandardAddonBuilder) -> rsi_host::Result<()> {
    #[cfg(any(target_os = "linux", windows))]
    builder.register_local_contract::<crate::acp_inputs::InputsContract>()?;
    builder.register_local_contract::<rsi_files_protocol::FilesContract>()?;
    builder.register_local_contract::<rsi_session_files::SessionFilesContract>()?;
    builder.register_local_contract::<rsi_storage::StorageRegistryContract>()?;
    builder.register_local_contract::<StorageHubContract>()?;
    builder.register_local_contract::<DomainFacilityContract>()?;
    builder.register_local_contract::<SettingsProviderContract>()?;
    builder.register_local_contract::<SettingsContract>()?;
    builder.register_local_contract::<rsi_settings_protocol::SettingsAccessContract>()?;
    builder.register_local_contract::<AgentSettingsContract>()?;
    builder.register_local_contract::<crate::AgentPresetDefaultsContract>()?;
    builder.register_local_contract::<rsi_session_protocol::SessionContract>()?;
    builder.register_local_contract::<rsi_session_protocol::SessionIngressContract>()?;
    builder.register_local_contract::<rsi_session_protocol::SessionTurnIngressContract>()?;
    builder.register_local_contract::<rsi_session_protocol::SessionReadContract>()?;
    builder.register_local_contract::<rsi_session_protocol::SessionDraftControlContract>()?;
    builder.register_local_contract::<rsi_session_protocol::SessionApprovalControlContract>()?;
    builder.register_local_contract::<rsi_service_host::ApprovalBrokerContract>()?;
    builder.register_local_contract::<CredentialsResolveContract>()?;
    builder.register_local_contract::<CredentialsAdminContract>()?;
    builder.register_local_contract::<CredentialsStatusContract>()?;
    builder.register_local_contract::<MediaBackendContract>()?;
    builder.register_local_contract::<MediaContract>()?;
    builder.register_local_contract::<MediaReadContract>()?;
    builder.register_local_contract::<rsi_media_protocol::FileReadContract>()?;
    builder.register_local_contract::<rsi_media_protocol::FilePublishContract>()?;
    builder.register_local_contract::<rsi_media_protocol::PublishedImagesContract>()?;
    builder.register_local_contract::<ApprovalContract>()?;
    builder.register_local_contract::<ApprovalAnswerersContract>()?;
    builder.register_local_contract::<SandboxContract>()?;
    builder.register_local_contract::<ProcessContract>()?;
    builder.register_local_contract::<rsi_process::DuplexProcessContract>()?;
    builder.register_local_contract::<rsi_process::PtyProcessContract>()?;
    builder.register_local_contract::<rsi_pty_protocol::PtyProviderContract>()?;
    builder.register_local_contract::<rsi_mcp::McpContract>()?;
    builder.register_local_contract::<rsi_mcp::McpOwnerContract>()?;
    builder
        .register_local_contract::<rsi_acp_protocol::service::ExternalConversationsContract>()?;
    builder.register_local_contract::<rsi_acp_protocol::service::ObservationHistoryContract>()?;
    builder.register_local_contract::<rsi_retrieval::RetrievalContract>()?;
    #[cfg(not(unix))]
    builder.register_local_contract::<rsi_agent_composition::AgentCompositionSourceContract>()?;
    builder.register_local_contract::<rsi_spill::SpillReaderContract>()?;
    builder.register_local_contract::<rsi_spill::SpillStoreContract>()?;
    builder.register_local_contract::<rsi_user_questions_protocol::UserQuestionsContract>()?;
    builder.register_local_contract::<CommandRuntimeContract>()?;
    builder.register_local_contract::<JobsContract>()?;
    builder.register_local_contract::<WorkspaceRegistryContract>()?;
    builder.register_local_contract::<rsi_workspace_protocol::WorkspaceIngressContract>()?;
    builder
        .register_local_contract::<rsi_workspace_protocol::WorkspaceRegistrationCleanupContract>(
        )?;
    builder.register_local_contract::<ToolCatalogProviderContract>()?;
    builder.register_local_contract::<ToolRegistrarContract>()?;
    builder.register_local_contract::<AgentCompositionContract>()?;
    builder.register_local_contract::<rsi_agent_composition::AgentGenerationRootContract>()?;
    builder.register_local_contract::<WorkspaceContextContract>()?;
    builder.register_local_contract::<LanguageCallContract>()?;
    builder.register_local_contract::<rsi_ai_protocol::LanguageModelsContract>()?;
    builder.register_local_contract::<ImageCallContract>()?;
    builder.register_local_contract::<LanguageRegistrarContract>()?;
    builder.register_local_contract::<ImageRegistrarContract>()?;
    builder.register_local_contract::<SessionStoreContract>()?;
    builder.register_local_contract::<rsi_session_protocol::SessionPurgeCleanupContract>()?;
    builder.register_local_contract::<rsi_session_protocol::SessionRetirementCleanupContract>()?;
    builder.register_local_contract::<rsi_session_surfaces::SessionSurfacesContract>()?;

    builder.register_local_contract::<rsi_agent_context::ContextBudgetContract>()?;
    builder.register_local_contract::<rsi_agent_references::ReferencesContract>()?;
    builder.register_local_contract::<rsi_history::HistoryContract>()?;
    #[cfg(all(feature = "full", target_os = "linux"))]
    {
        builder.register_local_contract::<rsi_browser::RuntimePoolContract>()?;
        builder.register_local_contract::<rsi_browser::SessionBrowserContract>()?;
    }
    #[cfg(feature = "full")]
    builder.register_local_contract::<rsi_lsp::LanguageContract>()?;
    builder.register_local_contract::<rsi_workspace_review::WorkspaceReviewContract>()?;
    builder.register_local_contract::<rsi_agent_turn_protocol::ExecutionObserverContract>()?;
    builder.register_local_contract::<TurnServiceContract>()?;
    builder.register_local_contract::<rsi_agent_turn_protocol::WorkspaceEnvironmentContract>()?;
    builder.register_local_contract::<rsi_agent_turn_protocol::SessionArchiveContract>()?;
    builder.register_local_contract::<rsi_agent_turn_protocol::ManualCompactorContract>()?;
    builder.register_local_contract::<rsi_agent_turn_protocol::TurnJobsContract>()?;
    builder.register_local_contract::<rsi_agent_turn_protocol::SessionContinuationsContract>()?;
    builder.register_local_contract::<rsi_goal::GoalControllerContract>()?;
    builder.register_local_contract::<rsi_agent_schedule::ScheduleControllerContract>()?;
    builder.register_local_contract::<rsi_schedule::WorkspaceScheduleContract>()?;
    builder.register_local_contract::<rsi_node_runtime::NodeRuntimeContract>()?;
    builder.register_local_contract::<rsi_agent_program::ProgramRuntimeContract>()?;
    builder
        .register_local_contract::<rsi_agent_composition_protocol::RequestToolSourceContract>()?;
    builder.register_local_contract::<rsi_agent_kernel::PluginToolReceiptReaderContract>()?;
    builder.register_local_contract::<rsi_agent_turn_protocol::SessionCommandsContract>()?;
    builder.register_local_contract::<rsi_agent_turn_protocol::SessionProjectionsContract>()?;
    builder.register_local_contract::<rsi_agent_turn_protocol::SessionResourcesContract>()?;
    builder.register_local_contract::<TurnExecutionContract>()?;
    builder.register_local_contract::<TurnFinalizationContract>()?;
    Ok(())
}

pub(crate) fn admit_base_storage(paths: &HostPaths) -> rsi_host::Result<()> {
    match std::fs::symlink_metadata(paths.state().join("base.sqlite3")) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(rsi_host::HostError::Bootstrap(format!(
            "cannot inspect the standard Base storage root: {error}"
        ))),
        Ok(_) => Err(rsi_host::HostError::Bootstrap(
            "existing base.sqlite3 belongs to an earlier Host. Use the matching build or a fresh home, or use --reset-state to archive the old state before starting.".into(),
        )),
    }
}

#[allow(clippy::too_many_lines)] // One ordered declaration keeps Base plugin dependencies reviewable.
fn base_fragment(
    paths: &HostPaths,
    coding_tools: bool,
    user_home: Option<&Path>,
    review_git: Option<&Path>,
) -> ProfileFragment {
    let mut entries = vec![
        ProfileEntry::new("rsi-files", FILES_FACTORY, Value::Null),
        ProfileEntry::new(
            "rsi-storage",
            STORAGE_FACTORY,
            json!({"required_backend": "base"}),
        ),
        ProfileEntry::new(
            "rsi-storage-json",
            STORAGE_JSON_FACTORY,
            json!({
                "name": "base", "path": paths.state().join("base"),
                "maximum_document_bytes": rsi_storage_json::MAXIMUM_DOCUMENT_BYTES,
                "consolidate_single_units": true,
            }),
        ),
        ProfileEntry::new("rsi-storage-domain", STORAGE_DOMAIN_FACTORY, Value::Null),
        ProfileEntry::new(
            "rsi-settings-local",
            SETTINGS_LOCAL_FACTORY,
            json!({ "path": paths.config().join("settings.json") }),
        ),
        ProfileEntry::new("rsi-settings", SETTINGS_CORE_FACTORY, Value::Null),
        ProfileEntry::new("rsi-agent-defaults", SETTINGS_FACTORY, Value::Null),
        ProfileEntry::new(
            "rsi-client-preferences",
            "rsi.client.preferences",
            Value::Null,
        ),
        ProfileEntry::new(
            "rsi-credentials",
            CREDENTIALS_FACTORY,
            json!({

                "environment": [
                    { "reference": { "owner": rsi_configuration_api::ProviderKind::Openai.owner(), "slot": "default" }, "variable": "OPENAI_API_KEY" },
                    { "reference": { "owner": rsi_configuration_api::ProviderKind::OpenaiCompatible.owner(), "slot": "default" }, "variable": "RSI_OPENAI_COMPATIBLE_API_KEY" },
                    { "reference": { "owner": rsi_configuration_api::ProviderKind::Deepseek.owner(), "slot": "default" }, "variable": "DEEPSEEK_API_KEY" },
                    { "reference": { "owner": rsi_configuration_api::ProviderKind::Anthropic.owner(), "slot": "default" }, "variable": "ANTHROPIC_API_KEY" },
                    { "reference": { "owner": rsi_configuration_api::ProviderKind::Gemini.owner(), "slot": "default" }, "variable": "GEMINI_API_KEY" }
                ]
            }),
        ),
        ProfileEntry::new(
            "rsi-media-local",
            MEDIA_LOCAL_FACTORY,
            json!({ "root": paths.data().join("media") }),
        ),
        ProfileEntry::new(
            "rsi-media-attachments",
            "rsi.media.attachments.local",
            json!({ "root": paths.data().join("attachments") }),
        ),
        ProfileEntry::new(
            "rsi-media-attachments-writer",
            "rsi.media.attachments.writer",
            json!({ "root": paths.data().join("attachments") }),
        ),
        ProfileEntry::new("rsi-media", MEDIA_FACTORY, Value::Null),
        ProfileEntry::new("rsi-approval", APPROVAL_FACTORY, Value::Null),
        ProfileEntry::new("rsi-approval-broker", APPROVAL_BROKER_FACTORY, Value::Null),
        ProfileEntry::new("rsi-user-questions", QUESTIONS_FACTORY, Value::Null),
        ProfileEntry::new(
            "rsi-sandbox",
            SANDBOX_FACTORY,
            if cfg!(target_os = "linux") {
                json!({"bubblewrap": ["/usr/bin/bwrap"], "landlock": [], "temporary_root": paths.tmp()})
            } else {
                json!({"temporary_root": paths.tmp()})
            },
        ),
        ProfileEntry::new("rsi-spill", "rsi.spill.local", Value::Null),
        ProfileEntry::new(
            "rsi-process",
            PROCESS_FACTORY,
            json!({"capture_output":true}),
        ),
        ProfileEntry::new("rsi-pty", "rsi.pty", Value::Null),
        ProfileEntry::new("rsi-mcp", "rsi.mcp", Value::Null),
        ProfileEntry::new(
            "rsi-acp",
            "rsi.acp.host",
            json!({"directory":paths.state().join("acp"),"endpoints":[]}),
        ),
        ProfileEntry::new(
            "rsi-workspace-review",
            "rsi.workspace-review",
            json!({"directory":paths.cache().join("workspace-review/v1"),"program":review_git.unwrap_or_else(|| if cfg!(windows){Path::new(r"C:\Program Files\Git\bin\git.exe")}else{Path::new("/usr/bin/git")})}),
        ),
        ProfileEntry::new(
            "rsi-history",
            "rsi.history",
            json!({"directory":paths.cache().join("history/v1")}),
        ),
        ProfileEntry::new("rsi-session-surfaces", "rsi.session.surfaces", Value::Null),
        ProfileEntry::new("rsi-retrieval", "rsi.retrieval", Value::Null),
        ProfileEntry::new("rsi-retrieval-api", "rsi.retrieval.api", Value::Null),
        ProfileEntry::new("rsi-mcp-api", "rsi.mcp.api", Value::Null),
        ProfileEntry::new("rsi-jobs", JOBS_FACTORY, Value::Null),
        ProfileEntry::new(
            "rsi-session-jobs-finalizer",
            JOBS_FINALIZER_FACTORY,
            Value::Null,
        ),
        ProfileEntry::new(
            "rsi-workspace",
            WORKSPACE_FACTORY,
            json!({ "backend": "base" }),
        ),
        ProfileEntry::new("rsi-tools", TOOLS_FACTORY, Value::Null),
        ProfileEntry::new(
            "rsi-agent-workspace-context",
            WORKSPACE_CONTEXT_FACTORY,
            json!({
                "user_instruction_file": paths.config().join("AGENTS.md"),
                "user_agent_roots": std::iter::once(paths.config().join("agents"))
                    .chain(user_home.map(|home| home.join(".agents/agents"))).collect::<Vec<_>>(),
                "user_skill_roots": std::iter::once(paths.config().join("skills"))
                    .chain(user_home.map(|home| home.join(".agents/skills"))).collect::<Vec<_>>()
            }),
        ),
        ProfileEntry::new(
            "rsi-agent-generation-root",
            AGENT_GENERATION_ROOT_FACTORY,
            Value::Null,
        ),
        ProfileEntry::new(
            "rsi-agent-composition",
            AGENT_COMPOSITION_FACTORY,
            Value::Null,
        ),
        ProfileEntry::new("rsi-ai-language", LANGUAGE_FACTORY, Value::Null),
        ProfileEntry::new("rsi-ai-image", IMAGE_FACTORY, Value::Null),
        ProfileEntry::new("rsi-inspector-api", "rsi.inspector.api", Value::Null),
        ProfileEntry::new(
            "rsi-agent-presets-api",
            "rsi.agent-presets.api",
            Value::Null,
        ),
    ];
    #[cfg(all(target_os = "linux", feature = "full"))]
    entries.push(ProfileEntry::new(
        "rsi-browser-runtime-pool",
        "rsi.browser.runtime-pool",
        Value::Null,
    ));
    #[cfg(unix)]
    entries.push(ProfileEntry::new(
        "rsi-native-addons",
        "rsi.native-addons",
        Value::Null,
    ));
    #[cfg(not(unix))]
    entries.push(ProfileEntry::new(
        "rsi-agent-catalog",
        "rsi.agent.catalog",
        Value::Null,
    ));
    if coding_tools {
        entries.push(ProfileEntry::new(
            "rsi-shell-producer",
            SHELL_PRODUCER_FACTORY,
            Value::Null,
        ));
    }
    ProfileFragment::new("rsi.standard.base", entries)
}

/// Formats a typed `rsi_host::ProfileError` with an edition/platform hint qualified
/// by the exact failing identity namespace (never scraping arbitrary strings).
pub(crate) fn format_profile_error_with_edition(error: &rsi_host::ProfileError) -> String {
    let spec = match error {
        rsi_host::ProfileError::UnknownPlugin { plugin } => {
            manifest::absent_enhancement_for_plugin(plugin.as_str())
        }
        rsi_host::ProfileError::MissingPatchTarget { target } => {
            manifest::absent_enhancement_for_instance(target)
        }
        _ => None,
    };
    let detail = error.to_string();
    match spec {
        Some(spec) => format!("{detail} ({})", manifest::format_spec_absent_hint(spec)),
        None => detail,
    }
}

/// Formats a typed `rsi_host::HostError` with a namespace-qualified edition/platform hint.
pub(crate) fn format_host_error_with_edition(error: &rsi_host::HostError) -> String {
    match error {
        rsi_host::HostError::Profile(profile_error) => {
            format_profile_error_with_edition(profile_error)
        }
        other => other.to_string(),
    }
}

/// Captures only the standard allowlisted credential environment variables.
pub fn capture_standard_environment() -> crate::Result<BTreeMap<String, SecretValue>> {
    let mut captured = BTreeMap::new();
    for name in [
        "OPENAI_API_KEY",
        "RSI_OPENAI_COMPATIBLE_API_KEY",
        "DEEPSEEK_API_KEY",
        "RSI_API_DEVICE_TOKEN",
    ] {
        if let Some(value) = std::env::var_os(name) {
            let value = value.into_string().map_err(|_| {
                crate::RsiError::Boot(format!(
                    "credential environment variable `{name}` is not UTF-8"
                ))
            })?;
            captured.insert(
                name.into(),
                SecretValue::new(value)
                    .map_err(|error| crate::RsiError::Boot(error.to_string()))?,
            );
        }
    }
    Ok(captured)
}

#[derive(Debug)]
struct SessionJobsFinalizerFactory;

#[derive(Debug)]
struct SessionJobsFinalizer {
    jobs: Arc<dyn Jobs>,
}

#[async_trait]
impl TurnFinalizer for SessionJobsFinalizer {
    async fn finalize(
        &self,
        context: &TurnFinalizationContext,
    ) -> rsi_agent_turn_protocol::FinalizationResult<TurnFinalizationReport> {
        let scope = context
            .job_scope
            .as_ref()
            .ok_or_else(|| TurnFinalizationError::Failed {
                code: "jobs.scope".into(),
                message: "Agent executor did not provide a Jobs scope authority".into(),
            })?;
        let finalization = self.jobs.finalize_scope(scope).await.map_err(|error| {
            TurnFinalizationError::Failed {
                code: match error {
                    rsi_jobs::JobsError::CancellationTimeout => "jobs.cancellation_timeout",
                    _ => "jobs.finalization",
                }
                .into(),
                message: error.to_string(),
            }
        })?;
        if finalization.outcome_unknown {
            return Err(TurnFinalizationError::OutcomeUnknown);
        }
        if finalization.unreported.is_empty() {
            return Ok(TurnFinalizationReport::complete());
        }
        let mut identities = finalization
            .unreported
            .iter()
            .take(16)
            .map(|job| job.id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        if finalization.unreported.len() > 16 {
            write!(
                &mut identities,
                ", and {} more",
                finalization.unreported.len() - 16
            )
            .expect("writing to a String cannot fail");
        }
        let blocker = TurnCompletionBlocker::new(
            "jobs.unreported_background_work",
            format!("background jobs completed without an explicit report: {identities}"),
        )?;
        Ok(TurnFinalizationReport::blocked(blocker))
    }
}

#[async_trait]
impl PluginFactory for SessionJobsFinalizerFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() {
            return Err(MetaError::InvalidInput(
                "Session Jobs finalizer configuration must be null".into(),
            ));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<JobsContract>()
            .requiring_local::<TurnFinalizationContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let finalizer = Arc::new(SessionJobsFinalizer {
            jobs: plan.local::<JobsContract>()?,
        });
        let lease = plan
            .local::<TurnFinalizationContract>()?
            .register(
                &plan.context().registration_context()?,
                "rsi.session.jobs".into(),
                finalizer,
            )
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        plan.defer(
            "withdraw Session Jobs finalizer",
            Box::new(move || {
                Box::pin(async move {
                    drop(lease);
                    Ok(())
                })
            }),
        )
    }
}

fn register_preset_settings(
    builder: &mut StandardAddonBuilder,
    preset_settings: crate::agent_preset::ServicePresetSettingsFactory,
) -> rsi_host::Result<()> {
    register(
        builder,
        crate::agent_preset::ServicePresetSettingsFactory::NAME,
        UpdateMode::RestartRequired,
        preset_settings,
    )?;
    builder.register_fragment(ProfileFragment::new(
        "rsi.standard.preset-settings",
        [ProfileEntry::new(
            "rsi-agent-preset-settings",
            crate::agent_preset::ServicePresetSettingsFactory::NAME,
            Value::Null,
        )],
    ))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[cfg(not(any(unix, windows)))]
    #[test]
    fn unsupported_service_boot_does_not_turn_pure_preview_into_readiness() {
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
            paths,
            BTreeMap::new(),
            None,
            crate::ApplicationCatalogMetadata::default(),
        );
        assert!(composition.build_for_preview().is_ok());
        assert!(
            composition
                .build()
                .unwrap_err()
                .to_string()
                .contains("unsupported")
        );
        assert_eq!(std::fs::read_dir(temporary.path()).unwrap().count(), 0);
    }

    #[cfg(not(any(unix, windows)))]
    #[test]
    fn unsupported_preset_materialization_preserves_missing_and_existing_cache() {
        let temporary = tempfile::tempdir().unwrap();
        for exists in [false, true] {
            let cache = temporary
                .path()
                .join(if exists { "existing" } else { "missing" });
            if exists {
                std::fs::create_dir(&cache).unwrap();
                std::fs::write(cache.join("retained"), b"old asset").unwrap();
            }
            let paths = HostPaths::new(
                temporary.path().join("config"),
                temporary.path().join("data"),
                temporary.path().join("state"),
                &cache,
                temporary.path().join("tmp"),
            )
            .unwrap();
            assert!(
                super::standard_agent_preset_root(&paths)
                    .unwrap_err()
                    .to_string()
                    .contains("unsupported")
            );
            if exists {
                assert_eq!(std::fs::read(cache.join("retained")).unwrap(), b"old asset");
                assert_eq!(std::fs::read_dir(cache).unwrap().count(), 1);
            } else {
                assert!(!cache.exists());
            }
        }
        assert_eq!(std::fs::read_dir(temporary.path()).unwrap().count(), 1);
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn local_execution_catalog_uses_the_shell_owners_scrubbed_environment() {
        let coding = super::StandardCodingTools::new(
            std::env::current_exe().unwrap(),
            std::env::current_exe().unwrap(),
            vec![
                ("DEEPSEEK_API_KEY".into(), "test-secret".into()),
                ("LD_PRELOAD".into(), "test-loader".into()),
                ("VISIBLE".into(), "yes".into()),
            ],
            None,
        )
        .unwrap();
        let selector = if cfg!(windows) { "pwsh" } else { "bash" };
        assert_eq!(coding.shell_tool.kind().name(), selector);
        assert!(!coding.execution_programs.contains_key(if cfg!(windows) {
            "bash"
        } else {
            "pwsh"
        }));
        let environment = &coding.execution_programs[selector].environment;
        assert_eq!(*environment, coding.shell_tool.environment().to_vec());
        assert!(
            !environment
                .iter()
                .any(|(key, _)| key == "DEEPSEEK_API_KEY" || key == "LD_PRELOAD")
        );
        assert!(
            environment
                .iter()
                .any(|(key, value)| key == "VISIBLE" && value == "yes")
        );
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    #[test]
    fn standard_coding_tools_reject_before_constructing_linux_catalog_inputs() {
        let root = tempfile::tempdir().unwrap();
        let error = super::StandardCodingTools::new(
            root.path().join("bash"),
            root.path().join("helper"),
            Vec::new(),
            None,
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("require native Linux or Windows")
        );
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    use super::*;
    #[cfg(unix)]
    use rsi_meta_profile::{
        ProfileCompiler, ProfileEnvironment, ProfileLimits, ProfileProgram, ProfileResolver,
    };
    #[cfg(any(unix, windows))]
    use std::fs;
    #[cfg(unix)]
    use std::sync::{Arc, Barrier};

    #[test]
    #[cfg(any(target_os = "linux", windows))]
    fn launch_and_explicit_preview_agree_without_materializing_storage() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let paths = HostPaths::new(
            root.join("config"),
            root.join("data"),
            root.join("state"),
            root.join("cache"),
            root.join("tmp"),
        )
        .unwrap();
        let applications = crate::ApplicationCatalogMetadata::default();
        let profile = crate::ProfileCatalog::new(paths.clone(), applications.clone())
            .host(&crate::HostProfileId::new("standard").unwrap())
            .unwrap();
        let composition = StandardComposition::new(paths, BTreeMap::new(), None, applications);
        let launch = composition.host_launch_key(&profile).unwrap();
        let preview = composition.preview_host(&profile).unwrap();
        assert_eq!(launch, preview.launch_key);
        assert_eq!(launch, composition.daemon_launch_key(&profile).unwrap());
        assert!(
            preview
                .factories
                .iter()
                .any(|entry| entry.plugin == SESSION_FACTORY)
        );
        assert!(root.read_dir().unwrap().next().is_none());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn daemon_key_leaves_native_selection_to_preflight_and_rejects_daemon_only_overlays() {
        use rsi_meta_profile::{ProfilePatch, ProfileStep};
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let paths = HostPaths::new(
            root.join("config"),
            root.join("data"),
            root.join("state"),
            root.join("cache"),
            root.join("tmp"),
        )
        .unwrap();
        let apps = crate::ApplicationCatalogMetadata::default();
        let profile = crate::ProfileCatalog::new(paths.clone(), apps.clone())
            .host(&crate::HostProfileId::new("standard").unwrap())
            .unwrap();
        let base = StandardComposition::new(paths.clone(), BTreeMap::new(), None, apps);
        let extend = |fragment| {
            let mut builder = StandardAddonBuilder::new("fixture.addon");
            builder
                .register_linked(
                    "fixture.service",
                    "1",
                    UpdateMode::Replayable,
                    Arc::new(SessionJobsFinalizerFactory),
                )
                .unwrap();
            builder.register_fragment(fragment).unwrap();
            base.clone()
                .with_addons(StandardAddonSet::new([builder.build().unwrap()]).unwrap())
        };
        for fragment in [
            ProfileFragment::new(
                "direct",
                [ProfileEntry::new(
                    "fixture.owner",
                    "rsi.service.management",
                    Value::Null,
                )],
            ),
            ProfileFragment::program(
                "patch",
                [ProfileStep::Patch(ProfilePatch::SetEnabled {
                    target: "rsi.service.management".into(),
                    enabled: false,
                })],
            ),
        ] {
            let app = extend(fragment);
            assert!(app.daemon_launch_key(&profile).is_err());
        }
        let app = extend(ProfileFragment::new(
            "owned",
            [ProfileEntry::new(
                "fixture.owner",
                "fixture.service",
                Value::Null,
            )],
        ));
        let expected = app.preview_host(&profile).unwrap().launch_key;
        fs::create_dir(paths.config()).unwrap();
        let invalid = paths.config().join("native-addons");
        fs::write(&invalid, b"not a directory").unwrap();
        assert_eq!(app.daemon_launch_key(&profile).unwrap(), expected);
        assert!(
            app.preflight_service(crate::service_program(&profile), Some(expected.as_str()))
                .is_err()
        );
        assert_eq!(fs::read(invalid).unwrap(), b"not a directory");
        assert!(!paths.data().exists());
        assert!(!paths.cache().exists());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn daemon_preflight_reserves_the_actual_linked_catalog_without_activation() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let paths = HostPaths::new(
            root.join("config"),
            root.join("data"),
            root.join("state"),
            root.join("cache"),
            root.join("tmp"),
        )
        .unwrap();
        let composition = StandardComposition::new(
            paths,
            BTreeMap::new(),
            None,
            crate::ApplicationCatalogMetadata::default(),
        );
        let linked = composition.native_linked_plugins().unwrap();
        assert!(linked.contains(SESSION_FACTORY));
        assert!(linked.contains("rsi.workspace.client"));
        assert!(!linked.contains("rsi.service.management"));
        let program = ProfileProgram::from_profile(rsi_host::Profile::default());
        let service = composition
            .preflight_service(program.clone(), None)
            .unwrap();
        let shared = service.host.composition_digest().unwrap();
        let (reserved, identity) = composition.bootstrap_inputs(service);
        assert_eq!(reserved.get(), Some(&linked));
        assert_eq!(
            composition
                .staged_service(&identity)
                .unwrap()
                .composition_digest()
                .unwrap(),
            shared,
        );
        let daemon = composition
            .preflight_service(program, Some("example"))
            .unwrap();
        let expected = daemon.host.composition_digest().unwrap();
        assert_ne!(expected, shared);
        let (reserved, daemon_identity) = composition.bootstrap_inputs(daemon);
        assert_ne!(identity.digest, daemon_identity.digest);
        assert_eq!(
            composition
                .staged_service(&daemon_identity)
                .unwrap()
                .composition_digest()
                .unwrap(),
            expected,
        );
        assert_ne!(
            composition
                .preview_service(Some("other"))
                .unwrap()
                .composition_digest()
                .unwrap(),
            expected,
        );
        let names = reserved.get().unwrap();
        assert!(names.contains("rsi.service.management"));
        assert!(names.is_superset(&linked));
        assert!(root.read_dir().unwrap().next().is_none());
    }

    #[test]
    #[cfg(unix)]
    fn clones_share_the_linked_agent_catalog_until_declarations_change() {
        let paths = HostPaths::new("/cfg", "/data", "/state", "/cache", "/tmp").unwrap();
        let original = StandardComposition::new(
            paths,
            BTreeMap::new(),
            None,
            crate::ApplicationCatalogMetadata::default(),
        );
        let copy = original.clone();
        let linked = original.agent_addons().unwrap();
        assert!(linked.same_generation(copy.agent_addons().unwrap()));
        let addon = StandardAddonBuilder::new("fixture.extra").build().unwrap();
        let extended = copy.with_addons(StandardAddonSet::new([addon]).unwrap());
        assert_ne!(linked.digest(), extended.agent_addons().unwrap().digest());
        assert!(linked.same_generation(original.agent_addons().unwrap()));
    }

    #[test]
    fn default_skill_roots_use_only_explicit_home_and_rsi_wins_user_collisions() {
        let temporary = tempfile::tempdir().unwrap();
        let paths = HostPaths::new(
            temporary.path().join("config"),
            temporary.path().join("data"),
            temporary.path().join("state"),
            temporary.path().join("cache"),
            temporary.path().join("tmp"),
        )
        .unwrap();
        let home = temporary.path().join("home");
        for (home, expected) in [
            (None, json!([paths.config().join("skills")])),
            (
                Some(home.as_path()),
                json!([paths.config().join("skills"), home.join(".agents/skills")]),
            ),
        ] {
            let fragment = base_fragment(&paths, false, home, None);
            let entry = fragment
                .entries()
                .iter()
                .find(|entry| entry.plugin().as_str() == WORKSPACE_CONTEXT_FACTORY)
                .unwrap();
            assert_eq!(entry.config()["user_skill_roots"], expected);
            assert_eq!(
                entry.config()["user_agent_roots"],
                match home {
                    None => json!([paths.config().join("agents")]),
                    Some(home) =>
                        json!([paths.config().join("agents"), home.join(".agents/agents")]),
                }
            );
        }
        assert!(
            StandardComposition::new(
                paths,
                BTreeMap::new(),
                None,
                crate::ApplicationCatalogMetadata::default()
            )
            .with_user_home(Some("relative".into()))
            .is_err()
        );
    }

    #[test]
    fn explicit_personal_root_replaces_both_platform_sources_without_creating_them() {
        let temporary = tempfile::tempdir().unwrap();
        let root =
            rsi_workspace_protocol::canonical_native_path(temporary.path().canonicalize().unwrap());
        let paths = HostPaths::new(
            root.join("config"),
            root.join("data"),
            root.join("state"),
            root.join("cache"),
            root.join("tmp"),
        )
        .unwrap();
        let compose = |home| {
            StandardComposition::new(
                paths.clone(),
                BTreeMap::new(),
                None,
                crate::ApplicationCatalogMetadata::default(),
            )
            .with_personal_root(Some(home))
        };
        let personal = root.join("personal 世界");
        let configured = compose(personal.clone()).unwrap();
        assert_eq!(configured.user_home.as_ref(), Some(&personal));
        assert_eq!(
            configured.documents_directory,
            Some(personal.join("Documents"))
        );
        assert!(!personal.exists());
        assert!(compose("relative".into()).is_err());
        assert!(compose(PathBuf::new()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn captured_home_rejects_non_utf8_before_profile_serialization() {
        use std::os::unix::ffi::OsStringExt as _;
        let paths = HostPaths::new("/config", "/data", "/state", "/cache", "/tmp").unwrap();
        let home = std::ffi::OsString::from_vec(vec![b'/', 0xff]);
        assert!(
            StandardComposition::new(
                paths,
                BTreeMap::new(),
                None,
                crate::ApplicationCatalogMetadata::default()
            )
            .with_user_home(Some(home.into()))
            .is_err()
        );
    }

    #[test]
    fn portable_ai_is_an_explicit_service_factory_with_restart_semantics() {
        let mut builder = StandardAddonBuilder::new("test.providers");
        register_agent_ai_factories(
            &mut builder,
            rsi_agent_store_sqlite::SqliteStoreFactory::default(),
        )
        .unwrap();
        let set = StandardAddonSet::new([builder.build().unwrap()]).unwrap();
        let description = set
            .descriptions()
            .find(|value| value.plugin == "rsi.ai.portable")
            .unwrap();
        assert_eq!(description.scope, AddonScope::Service);
        assert_eq!(description.update_mode, "restart_required");
        assert!(!description.summary.is_empty());
    }

    #[test]
    #[cfg(any(unix, windows))]
    fn standard_agent_preset_is_digest_addressed_and_byte_verified() {
        let temporary = tempfile::tempdir().unwrap();
        let paths = HostPaths::new(
            temporary.path().join("config"),
            temporary.path().join("data"),
            temporary.path().join("state"),
            temporary.path().join("cache"),
            temporary.path().join("tmp"),
        )
        .unwrap();
        let root = standard_agent_preset_root(&paths).unwrap();
        assert_eq!(root, standard_agent_preset_root_candidate(&paths));
        for preset in manifest::shipped_presets() {
            let source = root.join(preset.id);
            assert_eq!(
                fs::read(source.join("agent.profile.toml")).unwrap(),
                preset.profile
            );
            assert_eq!(
                fs::read(source.join("preset.toml")).unwrap(),
                preset.metadata
            );
        }
        let preset = root.join("standard");

        fs::write(preset.join("agent.profile.toml"), b"corrupt").unwrap();
        let error = standard_agent_preset_root(&paths).unwrap_err();
        assert!(error.to_string().contains("failed byte verification"));
        assert_eq!(
            fs::read(preset.join("agent.profile.toml")).unwrap(),
            b"corrupt"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn private_acp_preset_reuses_standard_sources_without_entering_the_public_roster() {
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
            BTreeMap::new(),
            None,
            crate::ApplicationCatalogMetadata::default(),
        );
        let addons = composition.agent_addons().unwrap();
        let public = composition.preset_catalog(addons).unwrap();
        let id = rsi_agent_presets::AgentPresetId::new("acp-internal").unwrap();
        assert!(public.compile(&id).is_err());
        let root = standard_agent_preset_root_candidate(&paths);
        let private = public
            .with_config(crate::agent_preset::shipped_preset_config(
                &paths,
                id.as_str(),
                &[id.as_str()],
            ))
            .unwrap();
        let compiled = private.compile(&id).unwrap();
        assert!(
            !compiled
                .leaves()
                .iter()
                .any(|leaf| leaf.plugin().as_str() == QUESTION_TOOLS_FACTORY)
        );
        assert!(
            compiled
                .leaves()
                .iter()
                .any(|leaf| leaf.plugin().as_str() == "rsi.mcp.tools")
        );
        assert_eq!(private.default_id().await.unwrap(), id);
        assert!(
            !private
                .launch_identity()
                .roots
                .iter()
                .any(|root| root.writable)
        );
        assert!(public.compile(&id).is_err());
        assert!(!root.exists());
        assert_eq!(private.location(&id).unwrap(), root.join(id.as_str()));
        std::fs::write(root.join("acp-internal/agent.profile.toml"), "format = 1\n").unwrap();
        assert!(standard_agent_preset_root(&paths).is_err());
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "One exhaustive projection keeps related state transitions and ownership visible together"
    )]
    #[cfg(unix)]
    fn standard_agent_profile_compiles_to_exactly_the_platform_enabled_contributions() {
        let temporary = tempfile::tempdir().unwrap();
        let paths = HostPaths::new(
            temporary.path().join("config"),
            temporary.path().join("data"),
            temporary.path().join("state"),
            temporary.path().join("cache"),
            temporary.path().join("tmp"),
        )
        .unwrap();
        let root = standard_agent_preset_root(&paths).unwrap();
        let profile = ProfileProgram::from_file(root.join("standard/agent.profile.toml"));
        let compiler = |coding_tools_enabled, unix_files| {
            ProfileCompiler::new(
                ProfileEnvironment::new(
                    paths.config(),
                    paths.data(),
                    paths.state(),
                    paths.cache(),
                    paths.tmp(),
                    "test-platform",
                    BTreeMap::from([
                        (
                            "standard_coding_tools".to_owned(),
                            Value::Bool(coding_tools_enabled),
                        ),
                        ("standard_native_files".to_owned(), Value::Bool(unix_files)),
                        (
                            "standard_apply_patch".to_owned(),
                            Value::Bool(coding_tools_enabled),
                        ),
                        (
                            "standard_host_profile_edits".to_owned(),
                            Value::Bool(unix_files),
                        ),
                    ]),
                )
                .unwrap(),
                ProfileLimits::default(),
            )
        };

        let enabled = compiler(true, true).compile(&profile).unwrap();
        assert_eq!(
            enabled
                .leaves()
                .iter()
                .map(|leaf| leaf.plugin().as_str())
                .collect::<Vec<_>>(),
            [
                CONTEXT_BUILDER_FACTORY,
                "rsi.agent.prompt-assembly",
                WORKSPACE_CONTRIBUTOR_FACTORY,
                "rsi.agent.workspace-context.tools",
                "rsi.agent.references.tools",
                TIME_CONTEXT_FACTORY,
                TODO_FACTORY,
                TEAM_FACTORY,
                CONTEXT_INPUT_FACTORY,
                MODEL_SELECTION_FACTORY,
                PERMISSION_FACTORY,
                PLAN_POLICY_FACTORY,
                GOAL_DOMAIN_FACTORY,
                "rsi.agent.schedule",
                REPEAT_REMINDER_FACTORY,
                OUTPUT_READ_FACTORY,
                SHELL_TOOL_FACTORY,
                JOBS_TOOLS_FACTORY,
                AGENT_TOOLS_FACTORY,
                APPLY_PATCH_FACTORY,
                QUESTION_TOOLS_FACTORY,
                FILES_TOOLS_FACTORY,
                "rsi.mcp.tools",
                "rsi.retrieval.tools",
                "rsi.acp.tools",
                "rsi.history.tools",
                "rsi.session.surfaces.tools",
                "rsi.profile-leaves.tools",
                "rsi.spill.policy",
                #[cfg(all(feature = "full", target_os = "linux"))]
                "rsi.browser.tools",
            ]
        );
        assert_eq!(
            compiler(false, false)
                .compile(&profile)
                .unwrap()
                .leaves()
                .iter()
                .map(|leaf| leaf.plugin().as_str())
                .collect::<Vec<_>>(),
            [
                CONTEXT_BUILDER_FACTORY,
                "rsi.agent.prompt-assembly",
                WORKSPACE_CONTRIBUTOR_FACTORY,
                "rsi.agent.workspace-context.tools",
                "rsi.agent.references.tools",
                TIME_CONTEXT_FACTORY,
                TODO_FACTORY,
                TEAM_FACTORY,
                CONTEXT_INPUT_FACTORY,
                MODEL_SELECTION_FACTORY,
                PERMISSION_FACTORY,
                PLAN_POLICY_FACTORY,
                GOAL_DOMAIN_FACTORY,
                "rsi.agent.schedule",
                REPEAT_REMINDER_FACTORY,
                OUTPUT_READ_FACTORY,
                JOBS_TOOLS_FACTORY,
                AGENT_TOOLS_FACTORY,
                QUESTION_TOOLS_FACTORY,
                "rsi.mcp.tools",
                "rsi.retrieval.tools",
                "rsi.acp.tools",
                "rsi.history.tools",
                "rsi.session.surfaces.tools",
                "rsi.spill.policy",
                #[cfg(all(feature = "full", target_os = "linux"))]
                "rsi.browser.tools",
            ]
        );

        let portable =
            StandardAddonSet::new([standard_agent_addon(None, Path::new("/packages")).unwrap()])
                .unwrap()
                .agent_catalog()
                .unwrap();
        let jobs = rsi_meta::PluginId::from(JOBS_TOOLS_FACTORY);
        assert!(portable.resolve(&jobs).is_ok());
        for name in [
            "rsi.extension.process",
            "rsi.extension.package",
            #[cfg(feature = "full")]
            "rsi.extension.agent",
        ] {
            assert!(portable.resolve(&rsi_meta::PluginId::from(name)).is_ok());
        }
        #[cfg(not(feature = "full"))]
        assert!(
            portable
                .resolve(&rsi_meta::PluginId::from("rsi.extension.agent"))
                .is_err()
        );
        assert!(
            portable
                .resolve(&rsi_meta::PluginId::from("rsi.tools.portable"))
                .is_ok()
        );
        for linux_only in [SHELL_TOOL_FACTORY, APPLY_PATCH_FACTORY] {
            assert!(
                portable
                    .resolve(&rsi_meta::PluginId::from(linux_only))
                    .is_err()
            );
        }
    }

    #[test]
    #[cfg(unix)]
    fn concurrent_standard_agent_preset_materialization_converges_without_staging() {
        let temporary = tempfile::tempdir().unwrap();
        let paths = Arc::new(
            HostPaths::new(
                temporary.path().join("config"),
                temporary.path().join("data"),
                temporary.path().join("state"),
                temporary.path().join("cache"),
                temporary.path().join("tmp"),
            )
            .unwrap(),
        );
        let barrier = Arc::new(Barrier::new(8));
        let workers = (0..8)
            .map(|_| {
                let paths = Arc::clone(&paths);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    standard_agent_preset_root(&paths).unwrap()
                })
            })
            .collect::<Vec<_>>();
        let roots = workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>();
        assert!(roots.windows(2).all(|pair| pair[0] == pair[1]));
        let cache = paths.cache().join("agent-presets/system");
        assert!(fs::read_dir(cache).unwrap().all(|row| {
            !row.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".staging-")
        }));
    }

    #[cfg(unix)]
    #[test]
    fn standard_agent_preset_rejects_an_intermediate_cache_symlink_without_writing_outside() {
        use std::os::unix::fs::symlink;

        let temporary = tempfile::tempdir().unwrap();
        let cache = temporary.path().join("cache");
        let outside = temporary.path().join("outside");
        fs::create_dir_all(&cache).unwrap();
        fs::create_dir(&outside).unwrap();
        symlink(&outside, cache.join("agent-presets")).unwrap();
        let paths = HostPaths::new(
            temporary.path().join("config"),
            temporary.path().join("data"),
            temporary.path().join("state"),
            &cache,
            temporary.path().join("tmp"),
        )
        .unwrap();

        let error = standard_agent_preset_root(&paths).unwrap_err();

        assert!(error.to_string().contains("no-follow directory"));
        assert!(!outside.join("system").exists());
    }

    #[cfg(unix)]
    #[test]
    fn standard_agent_preset_rejects_a_symlinked_digest_cache() {
        use std::os::unix::fs::symlink;

        let temporary = tempfile::tempdir().unwrap();
        let paths = HostPaths::new(
            temporary.path().join("config"),
            temporary.path().join("data"),
            temporary.path().join("state"),
            temporary.path().join("cache"),
            temporary.path().join("tmp"),
        )
        .unwrap();
        let root = standard_agent_preset_root(&paths).unwrap();
        let outside = temporary.path().join("outside");
        fs::rename(&root, &outside).unwrap();
        symlink(&outside, &root).unwrap();
        let error = standard_agent_preset_root(&paths).unwrap_err();
        assert!(error.to_string().contains("not a real directory"));
    }
}

#[cfg(all(target_os = "linux", feature = "full"))]
#[derive(Debug)]
struct DaemonDeployCheckFactory {
    daemon: bool,
}
#[cfg(all(target_os = "linux", feature = "full"))]
#[async_trait]
impl PluginFactory for DaemonDeployCheckFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        rsi_deploy_check::DeployCheckFactory::default().prepare(config)
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        if !self.daemon {
            return Err(MetaError::Activation(
                "Deploy Check requires the Linux daemon composition".into(),
            ));
        }
        rsi_deploy_check::DeployCheckFactory::default()
            .activate(plan)
            .await
    }
}
