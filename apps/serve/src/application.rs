//! An explicitly selected document and its leased application process.
use async_trait::async_trait;
use rsi_credentials_protocol::SecretValue;
use rsi_extension::ExtensionContract;
use rsi_host::HostPaths;
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use rsi_web_control::Assets;
use serde::Deserialize;
use std::{path::PathBuf, sync::Arc};

mod agent_settings;
mod deepseek_fields;
mod language;
#[cfg(test)]
mod lease_tests;
mod model_catalog;
mod presets;
mod session_capture;
mod session_command;
mod session_commands;
mod session_controls;
mod session_create;
mod session_fragments;
mod session_history;
mod session_inbox;
mod session_inherited;
mod session_interactions;
mod session_model;
mod session_page;
mod session_tree;
mod sidecar;
mod tools;
mod workspaces;

#[derive(Debug)]
pub(crate) struct Application {
    pub source: Assets,
    pub upstream: Arc<rsi_api_http::ApplicationRoutes>,
}
#[derive(Debug)]
pub(crate) struct ApplicationContract;
impl LocalContract for ApplicationContract {
    const KEY: &'static str = "rsi.web.application";
    type Service = Application;
}
#[derive(Debug)]
pub(crate) struct Factory(pub HostPaths);
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
enum DshRuntimeSelection {
    Enabled(bool),
    Directory { path: PathBuf },
}

impl DshRuntimeSelection {
    fn is_enabled(&self) -> bool {
        !matches!(self, Self::Enabled(false))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "The Host can grant each application capability independently"
)]
struct Config {
    source: Assets,
    profile: String,
    process: ConfigValue,
    importer: Option<Importer>,
    #[serde(default)]
    dsh_runtime: Option<DshRuntimeSelection>,
    #[serde(default)]
    host_desktop: bool,
    #[serde(default)]
    deepseek_request_fields: bool,
    #[serde(default)]
    tools: bool,
    #[serde(default)]
    presets: bool,
    #[serde(default)]
    replace_preset_tools: std::collections::BTreeSet<String>,
    replace_tools_in_presets:
        Option<std::collections::BTreeSet<rsi_agent_session_protocol::AgentPresetId>>,
    #[serde(default)]
    routes: Vec<String>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Importer {
    package: String,
    digest: String,
    export: String,
    program: PathBuf,
}
#[derive(Debug)]
struct Imports {
    profile: String,
    selection: Importer,
    workspace: PathBuf,
    temporary_root: PathBuf,
    store: Arc<rsi_packages::PackageStore>,
    lane: tokio::sync::Mutex<()>,
    leases: tokio::sync::Mutex<ImportLeases>,
}
#[derive(Debug, Default)]
struct ImportLeases {
    payloads: std::collections::BTreeMap<String, Arc<rsi_packages::PackageLease>>,
    stages: std::collections::BTreeMap<String, rsi_packages::StagedPackages>,
    next: u64,
}
impl ImportLeases {
    fn digests(&self) -> std::collections::BTreeSet<&str> {
        self.payloads
            .keys()
            .map(String::as_str)
            .chain(
                self.stages
                    .values()
                    .flat_map(|stage| stage.leases.keys().map(String::as_str)),
            )
            .collect()
    }
}
fn register_methods(
    connection: &rsi_extension::Connection,
    handler: &Arc<dyn rsi_extension::Handler>,
    methods: &[&str],
) -> rsi_meta::Result<Vec<rsi_extension::HandlerRegistration>> {
    methods
        .iter()
        .map(|method| {
            connection
                .register_handler(method, handler.clone())
                .map_err(failure)
        })
        .collect()
}
impl Imports {
    fn attach(
        connection: &rsi_extension::Connection,
        profile: String,
        selection: Importer,
        workspace: PathBuf,
        temporary_root: PathBuf,
        store: Arc<rsi_packages::PackageStore>,
    ) -> rsi_meta::Result<Vec<rsi_extension::HandlerRegistration>> {
        let imports = Arc::new(Self {
            profile,
            selection,
            workspace,
            temporary_root,
            store,
            lane: tokio::sync::Mutex::new(()),
            leases: tokio::sync::Mutex::default(),
        });
        connection.retain_until_settled(imports.clone());
        let handler: Arc<dyn rsi_extension::Handler> = imports;
        register_methods(
            connection,
            &handler,
            &[
                "application.stage",
                "application.stage.release",
                "application.payloads",
                "application.release",
                "application.roots",
            ],
        )
    }
    async fn retain_stage(
        &self,
        result: rsi_packages::StagedPackages,
        stop: &tokio_util::sync::CancellationToken,
    ) -> rsi_extension::Result<ConfigValue> {
        let mut leases = tokio::select! { biased;
            () = stop.cancelled() => return Ok(serde_json::json!({"cancelled":true})),
            leases = self.leases.lock() => leases,
        };
        let mut digests = leases.digests();
        digests.extend(result.leases.keys().map(String::as_str));
        if digests.len() > 32 || leases.stages.len() >= 32 {
            return Err(rsi_extension::Error::Capacity);
        }
        leases.next = leases
            .next
            .checked_add(1)
            .ok_or(rsi_extension::Error::Capacity)?;
        let stage = leases.next.to_string();
        let reply = serde_json::json!({"packages":result.packages,"stage":stage});
        leases.stages.insert(stage, result);
        Ok(reply)
    }
    async fn payloads(
        &self,
        payload: ConfigValue,
        stop: &tokio_util::sync::CancellationToken,
    ) -> rsi_extension::Result<ConfigValue> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            package: String,
            digest: String,
            export: String,
            dependency_export: String,
        }
        let input: Request =
            serde_json::from_value(payload).map_err(|_| rsi_extension::Error::Protocol)?;
        let mut leases = self.leases.lock().await;
        let lease = if let Some(lease) = leases.payloads.get(&input.digest) {
            lease.clone()
        } else {
            let held = leases.digests();
            if !held.contains(input.digest.as_str()) && held.len() >= 32 {
                return Err(rsi_extension::Error::Capacity);
            }
            let store = self.store.clone();
            let package = input.package.clone();
            let digest = input.digest.clone();
            tokio::task::spawn_blocking(move || store.acquire_for_process(&package, &digest))
                .await
                .map_err(|_| rsi_extension::Error::Disconnected)?
                .map_err(|error| package_error(&error))?
        };
        if lease.manifest().name != input.package {
            return Err(rsi_extension::Error::Protocol);
        }
        let profile = lease
            .payload(&input.export)
            .map_err(|error| package_error(&error))?;
        let mut roots = std::collections::BTreeMap::new();
        for dependency in &lease.manifest().dependencies {
            let held = lease
                .dependency_payload(&dependency.name, &input.dependency_export)
                .map_err(|error| package_error(&error))?;
            roots.insert(&dependency.name, held.path().to_path_buf());
        }
        if stop.is_cancelled() {
            return Err(rsi_extension::Error::Cancelled);
        }
        let reply = serde_json::json!({"profile":profile.path(),"roots":roots});
        leases.payloads.insert(input.digest, lease);
        Ok(reply)
    }
    async fn release(&self, payload: ConfigValue) -> rsi_extension::Result<ConfigValue> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            digest: String,
        }
        let request: Request =
            serde_json::from_value(payload).map_err(|_| rsi_extension::Error::Protocol)?;
        self.leases.lock().await.payloads.remove(&request.digest);
        Ok(ConfigValue::Null)
    }
    async fn release_stage(&self, payload: ConfigValue) -> rsi_extension::Result<ConfigValue> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            stage: String,
        }
        let request: Request =
            serde_json::from_value(payload).map_err(|_| rsi_extension::Error::Protocol)?;
        if request.stage.len() > 20 {
            return Err(rsi_extension::Error::Protocol);
        }
        self.leases.lock().await.stages.remove(&request.stage);
        Ok(ConfigValue::Null)
    }
    async fn roots(&self, payload: ConfigValue) -> rsi_extension::Result<ConfigValue> {
        type Roots = std::collections::BTreeMap<String, String>;
        #[derive(Deserialize)]
        #[serde(untagged, deny_unknown_fields)]
        enum Request {
            Replace { expected: Roots, next: Roots },
            Read {},
        }
        let request: Request =
            serde_json::from_value(payload).map_err(|_| rsi_extension::Error::Protocol)?;
        let store = self.store.clone();
        let profile = self.profile.clone();
        tokio::task::spawn_blocking(move || match request {
            Request::Read {} => store
                .profile_roots(&profile)
                .map(|roots| serde_json::json!(roots)),
            Request::Replace { expected, next } => store
                .replace_profile_roots(&profile, &expected, &next)
                .map(|()| ConfigValue::Null),
        })
        .await
        .map_err(|_| rsi_extension::Error::Disconnected)?
        .map_err(|error| package_error(&error))
    }
}
fn package_error(error: &rsi_packages::Error) -> rsi_extension::Error {
    rsi_extension::Error::Remote(error.to_string().chars().take(1000).collect())
}
#[derive(Clone, Debug)]
struct Sessions {
    fields: Option<Arc<deepseek_fields::Source>>,
    history_pages: session_fragments::Pages,
    owner: Arc<dyn rsi_api_http::BrowserOwner>,
    models: Option<Arc<dyn rsi_ai_protocol::LanguageModels>>,
    language: Option<Arc<dyn rsi_ai_protocol::LanguageCall>>,
    defaults: Option<Arc<dyn rsi_session_protocol::AgentSettingsSource>>,
    context: rsi_meta::Context,
    tools: Option<Arc<tools::Publisher>>,
    preset_peer: Option<tokio::sync::watch::Sender<presets::PresetSourceState>>,
    ingress: Arc<dyn rsi_session_protocol::SessionIngress>,
    projections: Arc<dyn rsi_agent_turn_protocol::SessionProjections>,
    workspaces: Arc<dyn rsi_workspace_protocol::WorkspaceIngress>,
    navigation: Arc<rsi_navigation::Navigation>,
    dispatch: Arc<dyn rsi_api_protocol::ApiDispatch>,
    store: Arc<dyn rsi_agent_store_protocol::SessionStore>,
    routes: Arc<rsi_api_http::ApplicationUpstream>,
}
#[derive(Debug)]
struct BoundSessions {
    fields_enabled: Option<Arc<std::sync::atomic::AtomicBool>>,
    sessions: Sessions,
    plugin_callback: Arc<rsi_api_http::ApplicationCallback>,
    connection: std::sync::Weak<rsi_extension::Connection>,
    submissions: tokio::sync::Semaphore,
}
impl std::ops::Deref for BoundSessions {
    type Target = Sessions;
    fn deref(&self) -> &Sessions {
        &self.sessions
    }
}
impl Sessions {
    async fn owner_callback(
        &self,
        connection: &rsi_extension::Connection,
    ) -> rsi_meta::Result<rsi_api_http::ApplicationCallback> {
        self.routes
            .open_callback(&rsi_api_protocol::AuthenticatedDevice {
                id: self.owner.owner_id().await.map_err(failure)?,
                revoked: connection.disconnect_token(),
            })
            .map_err(failure)
    }

    fn attach(
        self,
        connection: &Arc<rsi_extension::Connection>,
        plugin_callback: Arc<rsi_api_http::ApplicationCallback>,
        fields_enabled: Option<Arc<std::sync::atomic::AtomicBool>>,
    ) -> rsi_meta::Result<Vec<rsi_extension::HandlerRegistration>> {
        if let Some(peer) = &self.preset_peer {
            peer.send_replace(presets::PresetSourceState::Ready(Arc::downgrade(connection)));
        }
        let sessions: Arc<dyn rsi_extension::Handler> = Arc::new(BoundSessions {
            fields_enabled,
            sessions: self,
            plugin_callback,
            connection: Arc::downgrade(connection),
            submissions: tokio::sync::Semaphore::new(2),
        });
        register_methods(
            connection,
            &sessions,
            &[
                "application.session",
                "application.sessions",
                "application.models",
                "application.presets",
                "application.loop-settings",
                "application.permission-settings",
                "application.language",
                "application.deepseek.fields",
                "application.model.select",
                "application.command",
                "application.inbox",
                "application.create",
                "application.child.create",
                "application.directory",
                "application.workspaces",
                "application.descendants",
                "application.submit",
                "application.cancel",
                "application.terminal",
                "application.actor",
                "application.terminal.release",
                "application.terminal.wait",
                "application.history",
                "application.interactions",
            ],
        )
    }
}
#[async_trait]
impl rsi_extension::Handler for BoundSessions {
    async fn call(
        &self,
        method: &str,
        payload: ConfigValue,
        stop: tokio_util::sync::CancellationToken,
    ) -> rsi_extension::Result<ConfigValue> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            request: String,
            session_id: rsi_agent_session_protocol::SessionId,
        }
        if method != "application.session" {
            return tokio::select! {
                biased;
                () = stop.cancelled() => Err(rsi_extension::Error::Cancelled),
                result = async {match method{
                    "application.sessions"=>self.page(payload).await,
                    "application.create"=>self.create(payload).await,
                    "application.child.create"=>self.create_plugin_child(payload).await,
                    "application.directory"=>self.working_directory(payload).await,
                    "application.workspaces"=>self.workspace_operation(payload).await,
                    "application.models"=>self.model_catalog(payload).await,
                    "application.presets"=>self.presets(payload).await,
                    "application.loop-settings"=>self.agent_settings(agent_settings::Field::ToolConcurrency,payload).await,
                    "application.permission-settings"=>self.agent_settings(agent_settings::Field::DefaultPermission,payload).await,
                    "application.language"=>self.language(payload,&stop).await,
                    "application.deepseek.fields"=>{
                        let flag=self.fields_enabled.as_ref().ok_or(rsi_extension::Error::Protocol)?;
                        flag.store(payload.as_bool().ok_or(rsi_extension::Error::Protocol)?,std::sync::atomic::Ordering::Release);
                        Ok(ConfigValue::Null)
                    },
                    "application.model.select"=>self.select_model(payload).await,
                    "application.command"=>self.command(payload).await,
                    "application.inbox"=>self.inbox(payload).await,
                    "application.descendants"=>self.descendants(payload).await,
                    "application.history"=>self.history(payload).await,
                    "application.interactions"=>self.interactions(payload).await,
                    "application.submit"=>self.submit(payload, &stop).await,
                    "application.cancel"=>self.cancel(payload).await,
                    "application.terminal"=>self.terminal(payload).await,
                    "application.actor"=>self.actor(payload).await,
                    "application.terminal.release"=>self.release_terminal(payload),
                    "application.terminal.wait"=>self.wait_terminal(payload).await,
                    _=>Err(rsi_extension::Error::Protocol),
                }} => result,
            };
        }
        let input: Request =
            serde_json::from_value(payload).map_err(|_| rsi_extension::Error::Protocol)?;
        let origin = self
            .routes
            .caller(&input.request)
            .map_err(|_| rsi_extension::Error::Remote("request has retired".into()))?;
        let service = self.ingress.scoped(origin);
        let read = async {
            match service.read_summary(&input.session_id).await {
                Err(rsi_session_protocol::SessionError::NotFound(_)) => {
                    service.attach(&input.session_id).await?.header().await
                }
                result => result.map(|summary| summary.header),
            }
        };
        let header = tokio::select! {biased;()=stop.cancelled()=>return Err(rsi_extension::Error::Cancelled),
            header=read=>header.map_err(|_|rsi_extension::Error::Remote("Session unavailable to caller".into()))?,
        };
        self.routes
            .caller(&input.request)
            .map_err(|_| rsi_extension::Error::Cancelled)?;
        if header.coordinates().location() != &rsi_execution_protocol::ExecutionLocation::Local {
            return Err(rsi_extension::Error::Remote(
                "Session uses a remote workspace".into(),
            ));
        }
        Ok(
            serde_json::json!({"id":header.session_id(),"cwd":header.canonical_cwd(),"createdAt":header.created_at_ms()}),
        )
    }
}
#[async_trait]
impl rsi_extension::Handler for Imports {
    fn drain_on_cancel(&self, method: &str) -> bool {
        method == "application.stage"
    }
    async fn call(
        &self,
        method: &str,
        payload: ConfigValue,
        stop: tokio_util::sync::CancellationToken,
    ) -> rsi_extension::Result<ConfigValue> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            specifications: Vec<String>,
            options: Option<ConfigValue>,
        }
        if method == "application.payloads" {
            return self.payloads(payload, &stop).await;
        }
        if method == "application.release" {
            return self.release(payload).await;
        }
        if method == "application.roots" {
            return self.roots(payload).await;
        }
        if method == "application.stage.release" {
            return self.release_stage(payload).await;
        }
        if method != "application.stage" {
            return Err(rsi_extension::Error::Protocol);
        }
        let request: Request =
            serde_json::from_value(payload).map_err(|_| rsi_extension::Error::Protocol)?;
        let _lane = tokio::select! { biased; () = stop.cancelled() => return Ok(serde_json::json!({"cancelled":true})), lane=self.lane.lock()=>lane };
        let result = rsi::stage_packages(
            self.store.clone(),
            rsi::PackageImport {
                package: self.selection.package.clone(),
                digest: Some(self.selection.digest.clone()),
                export: self.selection.export.clone(),
                program: self.selection.program.clone(),
                workspace: self.workspace.clone(),
                temporary_root: self.temporary_root.clone(),
                specifications: request.specifications,
                options: request.options,
            },
            super::supported_protocols(),
            stop.clone(),
            self.profile.clone(),
        )
        .await
        .map_err(|error| {
            rsi_extension::Error::Remote(error.to_string().chars().take(1000).collect())
        })?;
        let Some(result) = result else {
            return Ok(serde_json::json!({"cancelled":true}));
        };
        self.retain_stage(result, &stop).await
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ready {
    protocol: u32,
    port: u16,
    prefixes: Vec<String>,
    timings: Option<OpenTimings>,
    tools: Option<tools::Listener>,
}
impl Ready {
    fn publish(
        self,
        upstream: &rsi_api_http::ApplicationUpstream,
        source: Option<&tools::Publisher>,
        key: SecretValue,
        retired: tokio_util::sync::CancellationToken,
    ) -> rsi_meta::Result<()> {
        let listener = if let Some(source) = source {
            let listener = self
                .tools
                .ok_or_else(|| failure("application tool listener unavailable"))?;
            listener.validate()?;
            Some((source, listener))
        } else {
            None
        };
        upstream
            .publish(([127, 0, 0, 1], self.port).into(), self.prefixes)
            .map_err(failure)?;
        if let Some((source, listener)) = listener {
            source.publish(listener, key, retired);
        }
        Ok(())
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenTimings {
    #[serde(rename = "setup_ms")]
    setup: u64,
    #[serde(rename = "composition_ms")]
    composition: u64,
    #[serde(rename = "reconcile_ms")]
    reconcile: u64,
}

async fn open_application(
    connection: &rsi_extension::Connection,
    profile: &std::path::Path,
    key: &SecretValue,
    importer: bool,
    tools: Option<&tools::Publisher>,
    capabilities: &OpenCapabilities,
    owner: &rsi_api_http::ApplicationCallback,
) -> rsi_meta::Result<Ready> {
    const PROTOCOL: u32 = 16;
    let mut payload = serde_json::json!({"protocol":PROTOCOL,"profile":profile,"key":key.expose_secret(),"importer":importer,"owner":owner.id()});
    if capabilities.fields {
        payload["deepseekFields"] = true.into();
    }
    if capabilities.language {
        payload["language"] = true.into();
    }
    if tools.is_some() {
        payload["tools"] = true.into();
    }
    let timing =
        std::env::var_os("RSI_PACKAGE_TIMINGS").as_deref() == Some(std::ffi::OsStr::new("1"));
    if timing {
        payload["timings"] = true.into();
    }
    let started = std::time::Instant::now();
    let reply = connection
        .request("application.open", payload, connection.disconnect_token())
        .await
        .map_err(failure)?;
    let ready: Ready = serde_json::from_value(reply).map_err(failure)?;
    if ready.protocol != PROTOCOL {
        return Err(failure("incompatible application endpoint"));
    }
    if timing && let Some(row) = &ready.timings {
        eprintln!(
            "application_timing open {} ms, setup {} ms, composition {} ms, reconcile {} ms",
            started.elapsed().as_millis(),
            row.setup,
            row.composition,
            row.reconcile
        );
    }
    Ok(ready)
}
fn failure(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}

struct OpenCapabilities {
    language: bool,
    fields: bool,
}

#[async_trait]
impl PluginFactory for Factory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let input: Config = serde_json::from_value(config.clone()).map_err(failure)?;
        rsi_packages::validate_identifier(&input.profile).map_err(failure)?;
        if input.presets && !input.tools {
            return Err(failure("application presets require application tools"));
        }
        if let Some(importer) = &input.importer {
            rsi_packages::validate_identifier(&importer.package).map_err(failure)?;
            rsi_packages::validate_identifier(&importer.export).map_err(failure)?;
            if !importer.program.is_absolute() {
                return Err(failure("importer program must be absolute"));
            }
        }
        rsi::package_extension_factory(self.0.data().join("packages")).prepare(&input.process)?;
        let use_tools = input.tools;
        let activation = PreparedActivation::with_state(config.clone(), input, 0)
            .requiring_local::<rsi_api_http::BrowserOwnerContract>()
            .requiring_local::<rsi_session_protocol::SessionIngressContract>()
            .requiring_local::<rsi_agent_turn_protocol::SessionProjectionsContract>()
            .requiring_local::<rsi_workspace_protocol::WorkspaceIngressContract>()
            .requiring_local::<rsi_navigation::NavigationContract>()
            .requiring_local::<rsi_api_protocol::ApiDispatchContract>()
            .requiring_local::<rsi_agent_store_protocol::SessionStoreContract>()
            .requiring_local::<rsi_process::DuplexProcessContract>()
            .requiring_local::<rsi_sandbox::SandboxContract>();
        Ok(if use_tools {
            activation.requiring_local::<rsi_tools_protocol::ToolCatalogProviderContract>()
        } else {
            activation
        })
    }
    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let mut config: Config = plan.take_state()?;
        if config.host_desktop {
            let environment = config.process["environment"]
                .as_object_mut()
                .expect("prepare validated the package process environment");
            for &name in desktop_environment_names() {
                if let Ok(value) = std::env::var(name) {
                    environment.entry(name).or_insert_with(|| value.into());
                }
            }
            if let Some(home) = rsi::capture_standard_home().map_err(failure)?
                && let Some(path) = home.to_str()
            {
                environment
                    .entry("RSI_HOST_HOME")
                    .or_insert_with(|| path.into());
            }
        }
        let paths = self.0.clone();
        let profile = self
            .0
            .state()
            .join("web-applications")
            .join(&config.profile);
        let scope = plan.context().clone();
        let lifetime = tokio_util::sync::CancellationToken::new();
        let (mut key, first) = preparing(&config.routes, &lifetime)?;
        let upstream = Arc::new(rsi_api_http::ApplicationRoutes::new(first.clone()));
        let listener = upstream.clone();
        let stop = lifetime.clone();
        let tools = if config.tools {
            let (source, publisher) = tools::Source::new(
                plan.local::<rsi_tools_protocol::ToolCatalogProviderContract>()?,
                lifetime.clone(),
                config.replace_preset_tools,
                config.replace_tools_in_presets,
            )?;
            plan.context()
                .provide_local::<rsi_agent_composition_protocol::RequestToolSourceContract>(
                    Arc::new(source),
                )?;
            Some(Arc::new(publisher))
        } else {
            None
        };
        let preset_peer = if config.presets {
            let (peer, connection) =
                tokio::sync::watch::channel(presets::PresetSourceState::Preparing);
            plan.context()
                .provide_local::<rsi_agent_composition::ApplicationPresetSourceContract>(
                    Arc::new(presets::Source {
                        receiver: connection,
                    }),
                )?;
            Some(peer)
        } else {
            None
        };
        let fields = if config.deepseek_request_fields {
            let source = Arc::new(deepseek_fields::Source::default());
            plan.context()
                .provide_local::<rsi_ai_deepseek::DeepSeekFieldSourceContract>(source.clone())?;
            Some(source)
        } else {
            None
        };
        let mut sessions = Sessions {
            fields,
            history_pages: session_fragments::Pages::default(),
            owner: plan.local::<rsi_api_http::BrowserOwnerContract>()?,
            models: plan
                .context()
                .lookup_local::<rsi_ai_protocol::LanguageModelsContract>(),
            language: plan
                .context()
                .lookup_local::<rsi_ai_protocol::LanguageCallContract>(),
            defaults: plan
                .context()
                .lookup_local::<rsi_session_protocol::AgentSettingsContract>(),
            context: plan.context().clone(),
            tools,
            preset_peer,
            ingress: plan.local::<rsi_session_protocol::SessionIngressContract>()?,
            projections: plan.local::<rsi_agent_turn_protocol::SessionProjectionsContract>()?,
            workspaces: plan.local::<rsi_workspace_protocol::WorkspaceIngressContract>()?,
            navigation: plan.local::<rsi_navigation::NavigationContract>()?,
            dispatch: plan.local::<rsi_api_protocol::ApiDispatchContract>()?,
            store: plan.local::<rsi_agent_store_protocol::SessionStoreContract>()?,
            routes: first,
        };
        if let Some(dsh_sel) = config.dsh_runtime.as_ref().filter(|sel| sel.is_enabled()) {
            let mut explicit_roots = Vec::new();
            let mut retained_leases = Vec::new();
            let web_assets_dir = match &config.source {
                Assets::Directory { path } => Some(path.clone()),
                Assets::Package { package, .. } => {
                    let store_dir = paths.data().join("packages");
                    let package = package.clone();
                    let lease = tokio::task::spawn_blocking(move || {
                        rsi_packages::PackageStore::open(&store_dir)
                            .and_then(|s| s.acquire(&package).map(Arc::new))
                    })
                    .await
                    .map_err(failure)?
                    .map_err(failure)?;
                    if let Ok(wb) = lease.payload("workbench") {
                        explicit_roots.push(wb.path().to_path_buf());
                        retained_leases.push(lease);
                    }
                    None
                }
            };
            match dsh_sel {
                DshRuntimeSelection::Directory { path } => {
                    explicit_roots.push(path.clone());
                }
                DshRuntimeSelection::Enabled(true) => {
                    let pkg_proc = rsi::resolve_package_process(
                        paths.data().join("packages"),
                        config.process.clone(),
                    )
                    .await?;
                    if let Ok(direct) = pkg_proc.resolved.package.payload("runtime") {
                        explicit_roots.push(direct.path().to_path_buf());
                    }
                    let mut runtime_deps: Vec<_> = pkg_proc
                        .resolved
                        .package
                        .manifest()
                        .dependencies
                        .iter()
                        .map(|d| d.name.clone())
                        .collect();
                    runtime_deps.sort_by_key(|name| {
                        name.strip_prefix("rsi-dsh-runtime-")
                            .and_then(|n| n.parse::<u32>().ok())
                            .unwrap_or(u32::MAX)
                    });
                    for dep_name in runtime_deps {
                        if let Ok(payload) = pkg_proc
                            .resolved
                            .package
                            .dependency_payload(&dep_name, "runtime")
                        {
                            explicit_roots.push(payload.path().to_path_buf());
                        }
                    }
                    retained_leases.push(pkg_proc.resolved.package.clone());
                }
                DshRuntimeSelection::Enabled(false) => {}
            }
            let gateway = crate::dsh_gateway::DshGateway::try_new(
                &scope,
                &paths,
                web_assets_dir.as_deref(),
                &explicit_roots,
                retained_leases,
                lifetime.clone(),
            )
            .map_err(failure)?;
            if !gateway.has_boot_assets() {
                return Err(failure(
                    "configured DSH web application is missing verified DSH runtime boot assets",
                ));
            }
            gateway.set_profile_dir(profile.clone());
            let has_initial_plugins = sidecar::profile_has_enabled_third_party_plugins(&profile);
            let initial_preparing = has_initial_plugins.then(|| (key, sessions.routes.clone()));
            let sidecar = sidecar::CordisPluginSidecar::new(
                scope.clone(),
                paths,
                profile.clone(),
                config.process,
                config.importer,
                config.routes.clone(),
                gateway.clone(),
                listener.clone(),
                sessions,
                initial_preparing,
                lifetime.clone(),
            )?;
            gateway.set_sidecar(Some(Arc::downgrade(&sidecar) as _));
            if has_initial_plugins {
                let boot_sidecar = sidecar.clone();
                let boot_stop = stop;
                let _ = scope.runtime().execution().clone().spawn(async move {
                    tokio::select! {
                        biased;
                        () = boot_stop.cancelled() => {}
                        result = boot_sidecar.ensure_started_and_routed() => {
                            if let Err(err) = result {
                                eprintln!("Cordis plugin sidecar startup failed: {err}");
                            }
                        }
                    }
                });
            } else {
                sidecar.set_native_mode();
                let in_proc = Arc::new(
                    rsi_api_http::ApplicationUpstream::in_process(
                        gateway,
                        sidecar::merged_route_prefixes(&config.routes),
                        lifetime.child_token(),
                    )
                    .map_err(failure)?,
                );
                listener.replace(in_proc);
            }
            let shutdown_sidecar = sidecar;
            plan.defer(
                "drain on-demand Cordis plugin sidecar",
                Box::new(move || Box::pin(async move { shutdown_sidecar.shutdown().await })),
            )?;
        } else {
            let task = scope.runtime().execution().clone().spawn(async move {
                loop {
                    let child = scope.clone().isolate_local_fresh::<ExtensionContract>()?.0;
                    let public_upstream = sessions.routes.clone();
                    let operation = start_process(
                        child,
                        paths.clone(),
                        profile.clone(),
                        config.process.clone(),
                        config.importer.clone(),
                        key,
                        public_upstream,
                        sessions.clone(),
                        stop.clone(),
                        None,
                    );
                    let result = tokio::select! {biased; ()=stop.cancelled()=>return Ok(()), result=operation=>result};
                    sessions.routes.retire();
                    if stop.is_cancelled() {
                        return Ok(());
                    }
                    if let Err(error) = &result {
                        eprintln!("Web application stopped: {error}");
                    }
                    if !sessions.routes.published() {
                        return result;
                    }
                    let (next_key, next) = preparing(&config.routes, &stop)?;
                    listener.replace(next.clone());
                    sessions.routes = next;
                    key = next_key;
                    tokio::select! {biased; ()=stop.cancelled()=>return Ok(()), ()=tokio::time::sleep(std::time::Duration::from_secs(1))=>{}}
                }
            });
            plan.defer(
                "drain application process preparation",
                Box::new(move || {
                    Box::pin(async move {
                        lifetime.cancel();
                        task.await
                            .map_err(|err| err.to_string())?
                            .map_err(|err| err.to_string())
                    })
                }),
            )?;
        }
        plan.context()
            .provide_local::<ApplicationContract>(Arc::new(Application {
                source: config.source,
                upstream,
            }))?;
        Ok(())
    }
}

fn desktop_environment_names() -> &'static [&'static str] {
    #[cfg(target_os = "linux")]
    {
        &[
            "SSH_TTY",
            "SSH_CONNECTION",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XDG_RUNTIME_DIR",
            "XAUTHORITY",
            "DBUS_SESSION_BUS_ADDRESS",
        ]
    }
    #[cfg(not(target_os = "linux"))]
    {
        &["SSH_TTY", "SSH_CONNECTION"]
    }
}

fn preparing(
    routes: &[String],
    lifetime: &tokio_util::sync::CancellationToken,
) -> rsi_meta::Result<(SecretValue, Arc<rsi_api_http::ApplicationUpstream>)> {
    let mut entropy = [0; 32];
    getrandom::fill(&mut entropy).map_err(failure)?;
    let key = SecretValue::new(hex::encode(entropy)).map_err(failure)?;
    let upstream = rsi_api_http::ApplicationUpstream::preparing(
        key.clone(),
        routes.to_vec(),
        lifetime.child_token(),
    )
    .map_err(failure)?;
    Ok((key, Arc::new(upstream)))
}

struct RetireUpstreamsOnDrop {
    public_upstream: Arc<rsi_api_http::ApplicationUpstream>,
    callback_upstream: Arc<rsi_api_http::ApplicationUpstream>,
}
impl Drop for RetireUpstreamsOnDrop {
    fn drop(&mut self) {
        self.public_upstream.retire();
        self.callback_upstream.retire();
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "One scope owns process startup, import leases, route publication and child cleanup."
)]
#[expect(
    clippy::too_many_arguments,
    reason = "Direct process supervision inputs and readiness channel."
)]
async fn start_process(
    scope: rsi_meta::Context,
    paths: HostPaths,
    profile: PathBuf,
    process: ConfigValue,
    importer: Option<Importer>,
    key: SecretValue,
    public_upstream: Arc<rsi_api_http::ApplicationUpstream>,
    sessions: Sessions,
    sidecar_stop: tokio_util::sync::CancellationToken,
    ready_tx: Option<tokio::sync::oneshot::Sender<u16>>,
) -> rsi_meta::Result<()> {
    let _retire_guard = RetireUpstreamsOnDrop {
        public_upstream: public_upstream.clone(),
        callback_upstream: sessions.routes.clone(),
    };
    let rsi::PackageProcess {
        launch,
        resolved,
        store,
    } = rsi::resolve_package_process(paths.data().join("packages"), process).await?;
    let profile_name = profile
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| failure("missing application profile name"))?;
    let engine = format!("application/{profile_name}");
    let packages = format!("imports/{profile_name}");
    let mut bootstrap = std::collections::BTreeMap::from([(
        resolved.package.digest().to_owned(),
        resolved.package.manifest().name.clone(),
    )]);
    if let Some(selection) = &importer {
        bootstrap.insert(selection.digest.clone(), selection.package.clone());
    }
    let old_bootstrap = tokio::task::spawn_blocking({
        let store = store.clone();
        let engine = engine.clone();
        move || store.profile_roots(&engine)
    })
    .await
    .map_err(failure)?
    .map_err(failure)?;
    let directory = tokio::task::spawn_blocking({
        let profile = profile.clone();
        move || rsi_files_native_fs::create_absolute_directory_no_follow(&profile)
    })
    .await
    .map_err(failure)?
    .map_err(failure)?;
    let factory = rsi_extension::ExtensionFactory::new(Arc::new(rsi_extension::RejectRequests))
        .retaining(resolved);
    let child = scope
        .apply(
            super::resident::linked("rsi.web.application.process", Arc::new(factory)),
            serde_json::to_value(launch).map_err(failure)?,
        )
        .await?;
    let result = async {
        let connection = scope
            .lookup_local::<ExtensionContract>()
            .ok_or_else(|| failure("missing application connection"))?;
        let disconnected = connection.disconnect_token();
        let owner = Arc::new(sessions.owner_callback(&connection).await?);
        let tools = sessions.tools.clone();
        let fields = sessions.fields.clone();
        let enabled = fields
            .as_ref()
            .map(|_| Arc::new(std::sync::atomic::AtomicBool::new(false)));
        let capabilities = OpenCapabilities {
            language: sessions.language.is_some() && sessions.models.is_some(),
            fields: fields.is_some(),
        };
        let _directory = session_page::watch_directory(&sessions, &connection, owner.id())?;
        let _sessions = sessions.attach(&connection, owner.clone(), enabled.clone())?;
        let import_available = importer.is_some();
        let _handle = importer
            .map(|selection| {
                Imports::attach(
                    &connection,
                    packages,
                    selection,
                    profile.clone(),
                    paths.tmp().to_owned(),
                    store.clone(),
                )
            })
            .transpose()?;
        let ready = open_application(
            &connection,
            &profile,
            &key,
            import_available,
            tools.as_deref(),
            &capabilities,
            &owner,
        )
        .await?;
        tokio::task::spawn_blocking(move || {
            store.replace_profile_roots(&engine, &old_bootstrap, &bootstrap)
        })
        .await
        .map_err(failure)?
        .map_err(failure)?;
        let port = ready.port;
        ready.publish(
            &public_upstream,
            tools.as_deref(),
            key.clone(),
            disconnected.clone(),
        )?;
        if let (Some(source), Some(enabled)) = (fields, enabled) {
            source.publish(port, key, disconnected.clone(), enabled);
        }
        if let Some(tx) = ready_tx {
            let _ = tx.send(port);
        }
        tokio::select! {
            biased;
            () = sidecar_stop.cancelled() => {},
            () = disconnected.cancelled() => {},
        }
        public_upstream.retire();
        if sidecar_stop.is_cancelled() {
            Ok(())
        } else {
            match connection.disconnect_cause() {
                Some((op, error)) if op != "shutdown" => {
                    Err(failure(format!("application connection ({op}): {error}")))
                }
                _ => Ok(()),
            }
        }
    }
    .await;
    let cleanup = child.dispose().await;
    drop(directory);
    if !cleanup.is_clean() && result.is_ok() {
        return Err(failure(format!(
            "application cleanup failed: {:?}",
            cleanup.failures()
        )));
    }
    result
}
