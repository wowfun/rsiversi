//! Service-level out-of-process plugin host (`rsi.plugin.host` v1).

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

mod deepseek_fields;
mod drain;
mod http_ingress;
mod principals;
mod runtime;

pub use deepseek_fields::PluginHostFieldSource;
pub use drain::{
    CapturedStepView, CounterGuard, DEFAULT_CAPTURED_VIEW_TIMEOUT, DEFAULT_DRAIN_GRACE,
    DrainCounters, DrainError, HostGeneration, HostPeer, MAXIMUM_PENDING_VIEW_RELEASES,
    VIEW_RELEASE_RETRY_BACKOFFS,
};
pub use http_ingress::{
    HostReverseRouter, INLINE_PLUGIN_HTTP_BODY_BYTES, MAXIMUM_PLUGIN_HTTP_BODY_BYTES,
    MAXIMUM_PLUGIN_HTTP_CONCURRENCY, MAXIMUM_PLUGIN_OBSERVE_STREAMS, MAXIMUM_PLUGIN_WS_CONCURRENCY,
    MAXIMUM_WEBHOOK_BODY_BYTES, MAXIMUM_WS_OUTBOUND_QUEUE, PLUGIN_STREAM_CHANNEL_CAPACITY,
    PluginBodyStore, PluginHttpIngress, PluginRouteAccess, PluginStreamEvent, PluginStreamHub,
    PluginWsHub, ResolvedPluginDispatch, StagedPluginBody, WEBHOOK_REQUESTS_PER_MINUTE,
    WsServerCommand,
};
pub use principals::{
    AdmittedPublicRoute, BackgroundOwnerHandle, IngressCapabilityHandle, RequestHandleTable,
    RequestScopedHandle, ScopedReaderHandle, SubmitIngressTurnGrant, expect_reply_message,
};
pub use rsi_agent_composition_protocol::RequestToolSourceContract;
pub use rsi_agent_kernel::PluginToolReceiptReaderContract;
pub use rsi_ai_deepseek::DeepSeekFieldSourceContract;
pub use rsi_node_runtime::{
    NodeRuntime, NodeRuntimeConfiguration, NodeRuntimeContract, NodeRuntimeFactory,
};
pub use rsi_plugin_receipts::{ColdReceiptReader, ColdReceiptStore, MAXIMUM_COLD_RECEIPT_BYTES};
pub use rsi_tools_protocol::ToolCatalogProviderContract;
pub use runtime::PluginHostRequestToolSource;

use async_trait::async_trait;
use rsi_agent_composition_protocol::RequestToolSource;
use rsi_agent_session_protocol::AgentPresetId;
use rsi_api_http::validate_authenticated_prefix;
use rsi_api_protocol::ProtocolDescriptor;
use rsi_credentials_protocol::{CredentialRef, CredentialsResolveContract};
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, LocalSupplyHandle, MetaError, PluginFactory,
    PreparedActivation,
};
use rsi_process::DuplexProcessContract;
use rsi_sandbox::{SandboxContract, SandboxMode};
use rsi_session_protocol::SessionTurnIngressContract;
use rsi_web_assets::{EnabledWebModuleSpec, WebModuleAbi};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::PathBuf, sync::Arc};

/// Local contract exposing active `/plugins-http/<host_id>/<plugin_slug>` and admitted prefix ingress to HTTP listeners.
#[derive(Debug)]
pub struct PluginHttpIngressContract;
impl LocalContract for PluginHttpIngressContract {
    const KEY: &'static str = "rsi.plugin.http_ingress";
    type Service = PluginHttpIngress;
}

/// Active browser `web_module` exports and host-owned style trust policy published by `rsi.plugin.host`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PluginWebModules {
    /// Enabled browser module specifications with outer-package `pinned_digest` locked.
    pub modules: Vec<EnabledWebModuleSpec>,
    /// Host-owned inline-style trust grant (`true` iff an external runtime with a browser `web_export` is explicitly enabled; never manifest-declared).
    pub trusted_inline_styles: bool,
}

/// Local contract exposing configured browser `web_module` exports and host-owned style policy to `Serve` / `WebModuleGraph`.
#[derive(Debug)]
pub struct PluginWebModulesContract;
impl LocalContract for PluginWebModulesContract {
    const KEY: &'static str = "rsi.plugin.web_modules";
    type Service = PluginWebModules;
}

/// Post-commit notification emitted whenever `rsi.plugin.host` publishes or withdraws
/// `PluginWebModulesContract`, carrying the host-owned `trusted_inline_styles` policy so
/// active Web listeners and workbench graphs synchronize across activation orderings and
/// live profile reloads.
#[derive(Debug)]
pub struct PluginWebModulesChanged;
impl rsi_meta::LocalEvent for PluginWebModulesChanged {
    const KEY: &'static str = "rsi.plugin.web_modules.changed";
    type Value = bool;
    type Error = std::convert::Infallible;
    type Mode = rsi_meta::ContainedEmit;
}

/// Live active runtime generation and reverse router exposed to thin API surfaces (`rsi-plugin-host-api`).
#[derive(Clone, Debug)]
pub struct PluginHostRuntime {
    /// Supervised Node process generation.
    pub generation: Arc<HostGeneration>,
    /// Reverse RPC router holding host-issued request, stream, and ingress handles.
    pub reverse_router: Arc<HostReverseRouter>,
    /// Explicitly operator-admitted non-owner read-only `plugin-host/query/1` endpoints (empty by default).
    pub public_read_endpoints: BTreeSet<String>,
    /// Explicitly operator-admitted non-owner read-only `plugin-host/observe/1` topics (empty by default).
    pub public_observe_topics: BTreeSet<String>,
}

/// Local contract exposing an active [`PluginHostRuntime`] generation to `rsi-plugin-host-api`.
#[derive(Debug)]
pub struct PluginHostRuntimeContract;
impl LocalContract for PluginHostRuntimeContract {
    const KEY: &'static str = "rsi.plugin.host.runtime";
    type Service = PluginHostRuntime;
}

/// Canonical plugin ID registered in `StandardComposition` and `HostProfileDocument`.
pub const PLUGIN_HOST_ID: &str = "rsi.plugin.host";

/// Wire contract descriptor (`rsi.plugin.host` v1).
#[must_use]
pub fn wire_contract() -> ProtocolDescriptor {
    rsi_api_protocol::wire_contract!()
}

/// Browser entry export declared inside [`RuntimePackageBinding`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeWebExport {
    /// Named `web_assets` export inside the outer runtime package manifest.
    pub export: String,
    /// Relative native ESM (`rsi-esm-v1`) entry path inside `export`.
    pub entry: String,
    /// Optional relative CSS stylesheet paths inside `export`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub styles: Vec<String>,
    /// Public browser-safe JSON configuration physically isolated from `process_config`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_public_config: Option<serde_json::Value>,
}

/// Single explicit outer runtime package binding resolved once by `PluginHostFactory`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimePackageBinding {
    /// Installed outer package identifier in `PackageStore`.
    pub package: String,
    /// Named `process_extension` export inside the package manifest.
    pub process_export: String,
    /// Optional single native ESM browser export delivered with the exact same `pinned_digest`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_export: Option<RuntimeWebExport>,
    /// Private host-side process configuration passed exclusively to `plugin_host.activate` (never to browser).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_config: Option<serde_json::Value>,
}

/// Configuration for one `rsi.plugin.host` profile leaf.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginHostConfig {
    /// Host instance identifier used under `{state}/plugin-receipts/<host_id>` and `/plugins-http/<host_id>`.
    #[serde(default = "default_host_id")]
    pub host_id: String,
    /// Single explicit external runtime binding; `None` keeps the host default-off (0 Node processes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<RuntimePackageBinding>,
    /// Operator-admitted unauthenticated public webhook routes with explicit admission-time capabilities.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub admitted_public_routes: Vec<AdmittedPublicRoute>,
    /// Operator-admitted extra authenticated `OwnerOnly` prefixes (e.g. `/sidebar`), validated against `RESERVED_NATIVE_PREFIXES`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub admitted_authenticated_prefixes: Vec<String>,
    /// Explicitly authorized host credential accounts (`"owner/slot"`) readable via `plugin.credentials.read` (empty by default).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub authorized_credentials: BTreeSet<String>,
    /// Explicitly operator-admitted non-owner read-only `plugin-host/query/1` endpoints (empty by default).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub public_read_endpoints: BTreeSet<String>,
    /// Explicitly operator-admitted non-owner read-only `plugin-host/observe/1` topics (empty by default).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub public_observe_topics: BTreeSet<String>,
    /// Preset tool names explicitly replaced by this host leaf.
    #[serde(default)]
    pub replace_preset_tools: BTreeSet<String>,
    /// Optional preset allowlist restricting `replace_preset_tools` to specific presets.
    #[serde(default)]
    pub replace_tools_in_presets: Option<BTreeSet<String>>,
}

impl Default for PluginHostConfig {
    fn default() -> Self {
        Self {
            host_id: default_host_id(),
            runtime: None,
            admitted_public_routes: Vec::new(),
            admitted_authenticated_prefixes: Vec::new(),
            authorized_credentials: BTreeSet::new(),
            public_read_endpoints: BTreeSet::new(),
            public_observe_topics: BTreeSet::new(),
            replace_preset_tools: BTreeSet::new(),
            replace_tools_in_presets: None,
        }
    }
}

fn default_host_id() -> String {
    "default".into()
}

fn validate_relative_web_asset_path(field: &str, path: &str) -> Result<(), String> {
    let trimmed = path.trim();
    if trimmed.is_empty()
        || trimmed != path
        || path.starts_with('/')
        || path.starts_with('\\')
        || path.contains('\0')
        || path
            .split(['/', '\\'])
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(format!("invalid runtime {field} `{path}`"));
    }
    Ok(())
}

impl PluginHostConfig {
    /// Validates `host_id`, runtime binding, admitted public routes, extra prefixes, credentials, and tool overrides.
    pub fn validate(&self) -> Result<(), String> {
        self.validate_and_collect_credentials().map(drop)
    }

    fn validate_and_collect_credentials(&self) -> Result<BTreeSet<CredentialRef>, String> {
        rsi_tools_protocol::validate_identifier("plugin host id", &self.host_id)
            .map_err(|e| e.to_string())?;
        if let Some(binding) = &self.runtime {
            rsi_packages::validate_identifier(&binding.package).map_err(|e| e.to_string())?;
            rsi_packages::validate_identifier(&binding.process_export)
                .map_err(|e| e.to_string())?;
            if let Some(web) = &binding.web_export {
                rsi_packages::validate_identifier(&web.export).map_err(|e| e.to_string())?;
                validate_relative_web_asset_path("web_export.entry", &web.entry)?;
                for style in &web.styles {
                    validate_relative_web_asset_path("web_export.styles", style)?;
                }
                if let Some(cfg) = &web.web_public_config {
                    let bytes = serde_json::to_vec(cfg).map_err(|e| e.to_string())?;
                    if bytes.len() > rsi_web_assets::MAXIMUM_WEB_PUBLIC_CONFIG_BYTES {
                        return Err(format!(
                            "runtime web_export.web_public_config exceeds {} bytes",
                            rsi_web_assets::MAXIMUM_WEB_PUBLIC_CONFIG_BYTES
                        ));
                    }
                }
            }
        }
        let mut seen_public = BTreeSet::new();
        let mut seen_ingress_ids = BTreeSet::new();
        for route in &self.admitted_public_routes {
            rsi_tools_protocol::validate_identifier("admitted public route slug", &route.slug)
                .map_err(|e| e.to_string())?;
            if !seen_public.insert(&route.slug) {
                return Err(format!(
                    "duplicate admitted public route slug `{}`",
                    route.slug
                ));
            }
            let grant = &route.grant;
            rsi_tools_protocol::validate_identifier("ingress id", &grant.ingress_id)
                .map_err(|e| e.to_string())?;
            if !seen_ingress_ids.insert(&grant.ingress_id) {
                return Err(format!(
                    "duplicate admitted public route ingress_id `{}`",
                    grant.ingress_id
                ));
            }
            if grant.allowed_workspaces.is_empty() {
                return Err(format!(
                    "admitted public route `{}` must specify at least one allowed_workspace",
                    route.slug
                ));
            }
            for workspace in &grant.allowed_workspaces {
                if workspace.trim().is_empty() || workspace.contains('\0') {
                    return Err(format!(
                        "invalid allowed_workspace entry in route `{}`",
                        route.slug
                    ));
                }
            }
            if grant.max_turns_per_hour == 0 {
                return Err("ingress max_turns_per_hour must be >= 1".into());
            }
            if grant.max_sandbox == SandboxMode::DangerFullAccess {
                return Err(format!(
                    "admitted public route `{}` cannot allow danger-full-access sandbox",
                    route.slug
                ));
            }
            if let Some(preset) = &grant.agent_preset {
                AgentPresetId::new(preset).map_err(|e| e.to_string())?;
            }
        }
        let mut seen_prefixes = BTreeSet::new();
        for prefix in &self.admitted_authenticated_prefixes {
            validate_authenticated_prefix(prefix).map_err(|e| e.to_string())?;
            if !seen_prefixes.insert(prefix) {
                return Err(format!(
                    "duplicate admitted authenticated prefix `{prefix}`"
                ));
            }
        }
        for tool in &self.replace_preset_tools {
            rsi_tools_protocol::validate_model_tool_name(tool).map_err(|e| e.to_string())?;
        }
        let mut parsed = BTreeSet::new();
        for account in &self.authorized_credentials {
            let Some((owner, slot)) = account.split_once('/') else {
                return Err(format!(
                    "authorized credential `{account}` must be formatted as `owner/slot`"
                ));
            };
            parsed.insert(CredentialRef::new(owner, slot).map_err(|e| e.to_string())?);
        }
        Ok(parsed)
    }
}

/// Standing factory that stays idle with zero Node processes when `runtime` is `None`,
/// and when `runtime` is configured resolves the outer package once, starts the supervised Node
/// generation, locks the exact `pinned_digest` for any web export, and publishes
/// `PluginHttpIngressContract`, `PluginWebModulesContract`, `PluginHostRuntimeContract`,
/// `DeepSeekFieldSourceContract`, and `RequestToolSourceContract`.
#[derive(Clone, Debug)]
pub struct PluginHostFactory {
    state_root: PathBuf,
    packages_root: PathBuf,
}

impl PluginHostFactory {
    /// Creates a factory rooted at `state_root` with default `{state_root}/packages` fallback.
    #[must_use]
    pub fn new(state_root: impl Into<PathBuf>) -> Self {
        let state_root = state_root.into();
        let packages_root = state_root.join("packages");
        Self {
            state_root,
            packages_root,
        }
    }

    /// Creates a factory rooted at `{state}` for cold receipts and `{packages_root}` (`{data}/packages`) for admitted bundles.
    #[must_use]
    pub fn with_packages(
        state_root: impl Into<PathBuf>,
        packages_root: impl Into<PathBuf>,
    ) -> Self {
        Self {
            state_root: state_root.into(),
            packages_root: packages_root.into(),
        }
    }
}

fn provide_optional_local<C: LocalContract>(
    plan: &ActivationPlan,
    value: Arc<C::Service>,
    supplies: &mut Vec<LocalSupplyHandle>,
) -> rsi_meta::Result<()>
where
    C::Service: 'static,
{
    if plan.context().lookup_local::<C>().is_none() {
        match plan.context().provide_local::<C>(value) {
            Ok(supply) => supplies.push(supply),
            Err(MetaError::DuplicateLocalProvider { .. }) => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

#[derive(Debug)]
struct PreparedHost {
    config: PluginHostConfig,
    authorized_credentials: BTreeSet<CredentialRef>,
}

fn publish_generation(
    plan: &ActivationPlan,
    config: PluginHostConfig,
    binding: RuntimePackageBinding,
    activated: runtime::ActivatedPluginHost,
    session_turn_ingress: Option<Arc<dyn rsi_session_protocol::SessionTurnIngress>>,
    catalogs: Arc<dyn rsi_tools_protocol::ToolCatalogProvider>,
) -> rsi_meta::Result<(Vec<LocalSupplyHandle>, Arc<PluginHostFieldSource>)> {
    let generation = activated.generation;
    let reverse_router = activated.reverse_router;

    let mut supplies = Vec::new();
    let field_source = Arc::new(PluginHostFieldSource::new());
    let has_web_export = binding.web_export.is_some();
    let mut modules = Vec::new();
    if let Some(web) = binding.web_export {
        modules.push(EnabledWebModuleSpec {
            package: binding.package,
            export: web.export,
            abi: WebModuleAbi::RsiEsmV1,
            entry: web.entry,
            styles: web.styles,
            config: web.web_public_config,
            pinned_digest: Some(activated.runtime_digest),
        });
    }
    provide_optional_local::<PluginWebModulesContract>(
        plan,
        Arc::new(PluginWebModules {
            modules,
            trusted_inline_styles: has_web_export,
        }),
        &mut supplies,
    )?;

    let ingress = Arc::new(PluginHttpIngress::with_admission(
        &config.host_id,
        Arc::clone(&generation),
        activated.body_store,
        activated.ws_hub,
        activated.routes,
        config.admitted_public_routes,
        config.admitted_authenticated_prefixes,
        activated.authenticated_prefixes,
        Some(Arc::clone(&reverse_router)),
        session_turn_ingress,
    ));
    reverse_router.attach_ingress(&ingress);
    supplies.push(
        plan.context()
            .provide_local::<PluginHttpIngressContract>(ingress)?,
    );

    provide_optional_local::<PluginHostRuntimeContract>(
        plan,
        Arc::new(PluginHostRuntime {
            generation: Arc::clone(&generation),
            reverse_router,
            public_read_endpoints: config.public_read_endpoints,
            public_observe_topics: config.public_observe_topics,
        }),
        &mut supplies,
    )?;

    let tool_source: Arc<dyn RequestToolSource> = Arc::new(PluginHostRequestToolSource::new(
        config.replace_preset_tools,
        config.replace_tools_in_presets,
        Arc::clone(&generation),
        activated.cold_store,
        catalogs,
    ));
    provide_optional_local::<RequestToolSourceContract>(plan, tool_source, &mut supplies)?;

    field_source.set_generation(Some(Arc::clone(&generation)));
    provide_optional_local::<DeepSeekFieldSourceContract>(
        plan,
        Arc::clone(&field_source) as _,
        &mut supplies,
    )?;
    Ok((supplies, field_source))
}

#[async_trait]
impl PluginFactory for PluginHostFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let mut config = if desired.is_null() {
            PluginHostConfig::default()
        } else {
            PluginHostConfig::deserialize(desired)
                .map_err(|e| MetaError::InvalidInput(e.to_string()))?
        };
        let authorized_credentials = config
            .validate_and_collect_credentials()
            .map_err(MetaError::InvalidInput)?;
        let serialized =
            serde_json::to_value(&config).map_err(|e| MetaError::InvalidInput(e.to_string()))?;
        let needs_node = config.runtime.is_some();
        let needs_session_ingress = needs_node && !config.admitted_public_routes.is_empty();
        let needs_credentials = needs_node && !authorized_credentials.is_empty();
        config.authorized_credentials.clear();
        let bytes = std::mem::size_of::<PreparedHost>() + config.host_id.len();
        let mut prepared = PreparedActivation::with_state(
            serialized,
            PreparedHost {
                config,
                authorized_credentials,
            },
            bytes,
        );
        if needs_node {
            prepared = prepared
                .requiring_local::<NodeRuntimeContract>()
                .requiring_local::<SandboxContract>()
                .requiring_local::<DuplexProcessContract>()
                .requiring_local::<ToolCatalogProviderContract>();
            if needs_session_ingress {
                prepared = prepared.requiring_local::<SessionTurnIngressContract>();
            }
            if needs_credentials {
                prepared = prepared.requiring_local::<CredentialsResolveContract>();
            }
        }
        Ok(prepared)
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let PreparedHost {
            mut config,
            authorized_credentials,
        } = plan.take_state::<PreparedHost>()?;

        let Some(binding) = config.runtime.take() else {
            let mut supplies = Vec::new();
            provide_optional_local::<PluginWebModulesContract>(
                &plan,
                Arc::new(PluginWebModules::default()),
                &mut supplies,
            )?;
            let retire_context = plan.context().clone();
            plan.defer(
                "retire idle rsi.plugin.host supplies",
                Box::new(move || {
                    Box::pin(async move {
                        drop(supplies);
                        let _ = retire_context.dispatch_local::<PluginWebModulesChanged>(false);
                        Ok(())
                    })
                }),
            )?;
            let _ = plan
                .context()
                .dispatch_local::<PluginWebModulesChanged>(false);
            return Ok(());
        };

        let node = plan.local::<NodeRuntimeContract>()?;
        let sandbox = plan.local::<SandboxContract>()?;
        let duplex = plan.local::<DuplexProcessContract>()?;
        let catalogs = plan.local::<ToolCatalogProviderContract>()?;
        let session_turn_ingress = if config.admitted_public_routes.is_empty() {
            None
        } else {
            Some(plan.local::<SessionTurnIngressContract>()?)
        };
        let credentials = if authorized_credentials.is_empty() {
            None
        } else {
            Some(plan.local::<CredentialsResolveContract>()?)
        };

        let activated = runtime::activate_host_generation(
            &self.state_root,
            &self.packages_root,
            &config,
            &binding,
            node.as_ref(),
            &sandbox,
            &duplex,
            credentials,
            authorized_credentials,
        )
        .await?;

        let generation = Arc::clone(&activated.generation);
        let has_web_export = binding.web_export.is_some();
        let (mut supplies, field_source) = match publish_generation(
            &plan,
            config,
            binding,
            activated,
            session_turn_ingress,
            catalogs,
        ) {
            Ok(published) => published,
            Err(err) => {
                let _ = generation.drain_and_retire(DEFAULT_DRAIN_GRACE).await;
                return Err(err);
            }
        };

        let retire_context = plan.context().clone();

        plan.defer(
            "drain and retire rsi.plugin.host generation",
            Box::new(move || {
                Box::pin(async move {
                    field_source.set_generation(None);
                    // Drop contracts in reverse order (fields -> tools -> runtime -> ingress -> web_modules).
                    while let Some(supply) = supplies.pop() {
                        drop(supply);
                    }
                    let _ = retire_context.dispatch_local::<PluginWebModulesChanged>(false);
                    let _ = generation.drain_and_retire(DEFAULT_DRAIN_GRACE).await;
                    Ok(())
                })
            }),
        )?;
        let _ = plan
            .context()
            .dispatch_local::<PluginWebModulesChanged>(has_web_export);
        Ok(())
    }
}
