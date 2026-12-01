//! Service-level out-of-process plugin host (`rsi.plugin.host` v1).

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

mod deepseek_fields;
mod drain;
mod http_ingress;
mod principals;
mod receipts;
mod runtime;

pub use deepseek_fields::PluginHostFieldSource;
pub use drain::{
    CapturedStepView, CounterGuard, DEFAULT_CAPTURED_VIEW_TIMEOUT, DEFAULT_DRAIN_GRACE,
    DrainCounters, DrainError, HostGeneration, HostPeer, MAXIMUM_PENDING_VIEW_RELEASES,
    VIEW_RELEASE_RETRY_BACKOFFS,
};
pub use http_ingress::{
    INLINE_PLUGIN_HTTP_BODY_BYTES, MAXIMUM_PLUGIN_HTTP_BODY_BYTES, MAXIMUM_PLUGIN_HTTP_CONCURRENCY,
    MAXIMUM_PLUGIN_WS_CONCURRENCY, MAXIMUM_WEBHOOK_BODY_BYTES, PluginBodyStore, PluginHttpIngress,
    PluginRouteAccess, StagedPluginBody, WEBHOOK_REQUESTS_PER_MINUTE,
};
pub use principals::{
    BackgroundOwnerHandle, RequestScopedHandle, ScopedReaderHandle, expect_reply_message,
};
pub use receipts::{ColdReceiptStore, MAXIMUM_COLD_RECEIPT_BYTES, PluginHostReceiptReader};
pub use rsi_agent_composition_protocol::RequestToolSourceContract;
pub use rsi_agent_kernel::PluginToolReceiptReaderContract;
pub use rsi_agent_program::{NodeRuntime, NodeRuntimeContract, NodeRuntimeFactory};
pub use rsi_ai_deepseek::DeepSeekFieldSourceContract;
pub use rsi_tools_protocol::ToolCatalogProviderContract;
pub use runtime::PluginHostRequestToolSource;

use async_trait::async_trait;
use rsi_agent_composition_protocol::RequestToolSource;
use rsi_api_protocol::ProtocolDescriptor;
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use rsi_process::DuplexProcessContract;
use rsi_sandbox::SandboxContract;
use rsi_web_assets::EnabledWebModuleSpec;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::PathBuf, sync::Arc};

/// Local contract exposing active `/plugins-http/<host_id>/<plugin_slug>` ingress to HTTP listeners.
#[derive(Debug)]
pub struct PluginHttpIngressContract;
impl LocalContract for PluginHttpIngressContract {
    const KEY: &'static str = "rsi.plugin.http_ingress";
    type Service = PluginHttpIngress;
}

/// Active browser `web_module` exports configured on the `rsi.plugin.host` profile leaf.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PluginWebModules(pub Vec<EnabledWebModuleSpec>);

/// Local contract exposing configured browser `web_module` exports to `Serve` / `WebModuleGraph`.
#[derive(Debug)]
pub struct PluginWebModulesContract;
impl LocalContract for PluginWebModulesContract {
    const KEY: &'static str = "rsi.plugin.web_modules";
    type Service = PluginWebModules;
}

/// Canonical plugin ID registered in `StandardComposition` and `HostProfileDocument`.
pub const PLUGIN_HOST_ID: &str = "rsi.plugin.host";

/// Wire contract descriptor (`rsi.plugin.host` v1).
#[must_use]
pub fn wire_contract() -> ProtocolDescriptor {
    rsi_api_protocol::wire_contract!()
}

/// Configuration for one `rsi.plugin.host` profile leaf.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginHostConfig {
    /// Host instance identifier used under `{state}/plugin-receipts/<host_id>` and `/plugins-http/<host_id>`.
    #[serde(default = "default_host_id")]
    pub host_id: String,
    /// Enabled plugin package identifiers; empty keeps the host default-off (zero Node subprocesses).
    #[serde(default)]
    pub enabled_bundles: Vec<String>,
    /// Enabled browser `web_module` exports delivered by `/document/` (`WebModuleGraph`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled_web_modules: Vec<EnabledWebModuleSpec>,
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
            enabled_bundles: Vec::new(),
            enabled_web_modules: Vec::new(),
            replace_preset_tools: BTreeSet::new(),
            replace_tools_in_presets: None,
        }
    }
}

fn default_host_id() -> String {
    "default".into()
}

impl PluginHostConfig {
    /// Validates `host_id` and enabled bundle names before activation.
    pub fn validate(&self) -> Result<(), String> {
        rsi_tools_protocol::validate_identifier("plugin host id", &self.host_id)
            .map_err(|e| e.to_string())?;
        for bundle in &self.enabled_bundles {
            rsi_packages::validate_identifier(bundle).map_err(|e| e.to_string())?;
        }
        for module in &self.enabled_web_modules {
            rsi_packages::validate_identifier(&module.package).map_err(|e| e.to_string())?;
            rsi_packages::validate_identifier(&module.export).map_err(|e| e.to_string())?;
        }
        for tool in &self.replace_preset_tools {
            rsi_tools_protocol::validate_model_tool_name(tool).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

/// Standing factory supplying cold receipt recovery (`PluginToolReceiptReaderContract`),
/// and when `enabled_bundles` is non-empty starting the supervised Node generation and publishing
/// `PluginHttpIngressContract`, `DeepSeekFieldSourceContract`, and `RequestToolSourceContract`.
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

#[async_trait]
#[allow(clippy::too_many_lines)]
impl PluginFactory for PluginHostFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config = if desired.is_null() {
            PluginHostConfig::default()
        } else {
            serde_json::from_value::<PluginHostConfig>(desired.clone())
                .map_err(|e| MetaError::InvalidInput(e.to_string()))?
        };
        config.validate().map_err(MetaError::InvalidInput)?;
        let serialized =
            serde_json::to_value(&config).map_err(|e| MetaError::InvalidInput(e.to_string()))?;
        let needs_node = !config.enabled_bundles.is_empty();
        let bytes = std::mem::size_of::<PluginHostConfig>() + config.host_id.len();
        let prepared = PreparedActivation::with_state(serialized, config, bytes);
        Ok(if needs_node {
            prepared
                .requiring_local::<NodeRuntimeContract>()
                .requiring_local::<SandboxContract>()
                .requiring_local::<DuplexProcessContract>()
                .requiring_local::<ToolCatalogProviderContract>()
        } else {
            prepared
        })
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config = plan.take_state::<PluginHostConfig>()?;
        let receipt_reader = Arc::new(PluginHostReceiptReader::new(self.state_root.clone()));
        let receipt_supply = plan
            .context()
            .provide_local::<PluginToolReceiptReaderContract>(receipt_reader)?;
        let web_modules_supply = if plan
            .context()
            .lookup_local::<PluginWebModulesContract>()
            .is_none()
        {
            match plan
                .context()
                .provide_local::<PluginWebModulesContract>(Arc::new(PluginWebModules(
                    config.enabled_web_modules.clone(),
                ))) {
                Ok(supply) => Some(supply),
                Err(MetaError::DuplicateLocalProvider { .. }) => None,
                Err(err) => {
                    drop(receipt_supply);
                    return Err(err);
                }
            }
        } else {
            None
        };

        if config.enabled_bundles.is_empty() {
            return plan.defer(
                "retire idle rsi.plugin.host supplies",
                Box::new(move || {
                    Box::pin(async move {
                        drop(web_modules_supply);
                        drop(receipt_supply);
                        Ok(())
                    })
                }),
            );
        }

        let node = plan.local::<NodeRuntimeContract>()?;
        let sandbox = plan.local::<SandboxContract>()?;
        let duplex = plan.local::<DuplexProcessContract>()?;
        let catalogs = plan.local::<ToolCatalogProviderContract>()?;

        let activated = match runtime::activate_host_generation(
            &self.state_root,
            &self.packages_root,
            &config,
            node.as_ref(),
            &sandbox,
            &duplex,
        )
        .await
        {
            Ok(activated) => activated,
            Err(err) => {
                drop(web_modules_supply);
                drop(receipt_supply);
                return Err(err);
            }
        };

        let generation = Arc::clone(&activated.generation);
        let ingress = Arc::new(PluginHttpIngress::with_body_store(
            &config.host_id,
            Arc::clone(&generation),
            activated.body_store,
            activated.routes,
        ));
        let ingress_supply = match plan
            .context()
            .provide_local::<PluginHttpIngressContract>(ingress)
        {
            Ok(s) => s,
            Err(err) => {
                let _ = generation.drain_and_retire(DEFAULT_DRAIN_GRACE).await;
                drop(web_modules_supply);
                drop(receipt_supply);
                return Err(err);
            }
        };

        let tool_source: Arc<dyn RequestToolSource> = Arc::new(PluginHostRequestToolSource::new(
            config,
            Arc::clone(&generation),
            activated.cold_store,
            catalogs,
        ));
        let tool_supply = if plan
            .context()
            .lookup_local::<RequestToolSourceContract>()
            .is_none()
        {
            match plan
                .context()
                .provide_local::<RequestToolSourceContract>(tool_source)
            {
                Ok(s) => Some(s),
                Err(err) => {
                    drop(ingress_supply);
                    let _ = generation.drain_and_retire(DEFAULT_DRAIN_GRACE).await;
                    drop(web_modules_supply);
                    drop(receipt_supply);
                    return Err(err);
                }
            }
        } else {
            None
        };

        let field_source = Arc::new(PluginHostFieldSource::new());
        field_source.set_generation(Some(Arc::clone(&generation)));
        let field_supply = if plan
            .context()
            .lookup_local::<DeepSeekFieldSourceContract>()
            .is_none()
        {
            match plan
                .context()
                .provide_local::<DeepSeekFieldSourceContract>(Arc::clone(&field_source) as _)
            {
                Ok(s) => Some(s),
                Err(err) => {
                    drop(tool_supply);
                    drop(ingress_supply);
                    let _ = generation.drain_and_retire(DEFAULT_DRAIN_GRACE).await;
                    drop(web_modules_supply);
                    drop(receipt_supply);
                    return Err(err);
                }
            }
        } else {
            None
        };

        plan.defer(
            "drain and retire rsi.plugin.host generation",
            Box::new(move || {
                Box::pin(async move {
                    field_source.set_generation(None);
                    drop(field_supply);
                    drop(tool_supply);
                    drop(ingress_supply);
                    let _ = generation.drain_and_retire(DEFAULT_DRAIN_GRACE).await;
                    drop(web_modules_supply);
                    drop(receipt_supply);
                    Ok(())
                })
            }),
        )
    }
}
