//! Service-level out-of-process plugin host (`rsi.plugin.host` v1).

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

mod deepseek_fields;
mod drain;
mod http_ingress;
mod principals;
mod receipts;

pub use deepseek_fields::PluginHostFieldSource;
pub use drain::{
    CapturedStepView, CounterGuard, DEFAULT_CAPTURED_VIEW_TIMEOUT, DEFAULT_DRAIN_GRACE,
    DrainCounters, DrainError, HostGeneration, HostPeer, MAXIMUM_PENDING_VIEW_RELEASES,
    VIEW_RELEASE_RETRY_BACKOFFS,
};
pub use http_ingress::{
    MAXIMUM_PLUGIN_HTTP_BODY_BYTES, MAXIMUM_PLUGIN_HTTP_CONCURRENCY, MAXIMUM_PLUGIN_WS_CONCURRENCY,
    MAXIMUM_WEBHOOK_BODY_BYTES, PluginHttpIngress, PluginRouteAccess, WEBHOOK_REQUESTS_PER_MINUTE,
};
pub use principals::{
    BackgroundOwnerHandle, RequestScopedHandle, ScopedReaderHandle, expect_reply_message,
};
pub use receipts::{ColdReceiptStore, MAXIMUM_COLD_RECEIPT_BYTES, PluginHostReceiptReader};

use async_trait::async_trait;
use rsi_agent_kernel::PluginToolReceiptReaderContract;
use rsi_agent_program::NodeRuntimeContract;
use rsi_ai_deepseek::DeepSeekFieldSourceContract;
use rsi_api_protocol::ProtocolDescriptor;
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::PathBuf, sync::Arc};

/// Local contract exposing active `/plugins-http/<host_id>/<plugin_slug>` ingress to HTTP listeners.
#[derive(Debug)]
pub struct PluginHttpIngressContract;
impl LocalContract for PluginHttpIngressContract {
    const KEY: &'static str = "rsi.plugin.http_ingress";
    type Service = PluginHttpIngress;
}

/// Canonical plugin ID registered in `StandardComposition` and `HostProfileDocument`.
pub const PLUGIN_HOST_ID: &str = "rsi.plugin.host";

/// Wire contract descriptor (`rsi.plugin.host` v1).
#[must_use]
pub fn wire_contract() -> ProtocolDescriptor {
    rsi_api_protocol::wire_contract!()
}

/// Configuration for one `rsi.plugin.host` profile leaf.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginHostConfig {
    /// Host instance identifier used under `{state}/plugin-receipts/<host_id>` and `/plugins-http/<host_id>`.
    #[serde(default = "default_host_id")]
    pub host_id: String,
    /// Enabled plugin package identifiers; empty keeps the host default-off (zero Node subprocesses).
    #[serde(default)]
    pub enabled_bundles: Vec<String>,
    /// Preset tool names explicitly replaced by this host leaf.
    #[serde(default)]
    pub replace_preset_tools: BTreeSet<String>,
    /// Optional preset allowlist restricting `replace_preset_tools` to specific presets.
    #[serde(default)]
    pub replace_tools_in_presets: Option<BTreeSet<String>>,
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
        for tool in &self.replace_preset_tools {
            rsi_tools_protocol::validate_model_tool_name(tool).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

/// Standing factory supplying cold receipt recovery (`PluginToolReceiptReaderContract`)
/// and default-off `DeepSeekFieldSourceContract`, requiring `NodeRuntimeContract` only when bundles are enabled.
#[derive(Clone, Debug)]
pub struct PluginHostFactory {
    state_root: PathBuf,
}

impl PluginHostFactory {
    /// Creates a factory rooted at `{state}` for cold receipt recovery.
    #[must_use]
    pub fn new(state_root: impl Into<PathBuf>) -> Self {
        Self {
            state_root: state_root.into(),
        }
    }
}

#[async_trait]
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
            prepared.requiring_local::<NodeRuntimeContract>()
        } else {
            prepared
        })
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config = plan.take_state::<PluginHostConfig>()?;
        if !config.enabled_bundles.is_empty() {
            let _node = plan.local::<NodeRuntimeContract>()?;
        }
        let receipt_reader = Arc::new(PluginHostReceiptReader::new(self.state_root.clone()));
        let receipt_supply = plan
            .context()
            .provide_local::<PluginToolReceiptReaderContract>(receipt_reader)?;
        let field_supply = if !config.enabled_bundles.is_empty()
            && plan
                .context()
                .lookup_local::<DeepSeekFieldSourceContract>()
                .is_none()
        {
            Some(
                plan.context()
                    .provide_local::<DeepSeekFieldSourceContract>(Arc::new(
                        PluginHostFieldSource::new(),
                    ))?,
            )
        } else {
            None
        };
        plan.defer(
            "retire rsi.plugin.host supplies",
            Box::new(move || {
                Box::pin(async move {
                    drop(field_supply);
                    drop(receipt_supply);
                    Ok(())
                })
            }),
        )
    }
}
