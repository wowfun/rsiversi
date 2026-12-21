use crate::{Connection, Handler};
use async_trait::async_trait;
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use rsi_process::{DuplexProcessContract, DuplexProcessSpec};
use rsi_sandbox::{ProcessRequest, ProcessStdio, SandboxContract, SandboxMode};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

const EXTENSION_WIRE_CONTRACT: (&str, u32) =
    rsi_api_contract_build::parse_wire_contract_const(include_str!("../wire-contract.json"));
/// Canonical wire contract name owned by `crates/rsi-extension/core/wire-contract.json`.
pub const EXTENSION_PROTOCOL_NAME: &str = EXTENSION_WIRE_CONTRACT.0;
/// Required `extension.hello` protocol version (`3`).
pub const EXTENSION_PROTOCOL_VERSION: u32 = EXTENSION_WIRE_CONTRACT.1;

/// Validates an `extension.hello` reply against `rsi.extension.transport` v3.
///
/// # Errors
/// Returns an explicit reinstall/upgrade diagnostic when the peer speaks legacy v2 or another protocol.
pub fn verify_handshake_reply(reply: &serde_json::Value) -> Result<(), String> {
    debug_assert_eq!(EXTENSION_PROTOCOL_NAME, "rsi.extension.transport");
    debug_assert_eq!(EXTENSION_PROTOCOL_VERSION, 3);
    if reply == &serde_json::json!({"protocol": EXTENSION_PROTOCOL_VERSION}) {
        return Ok(());
    }
    if let Some(version) = reply.get("protocol").and_then(serde_json::Value::as_u64) {
        return Err(format!(
            "incompatible extension transport protocol v{version}; {EXTENSION_PROTOCOL_NAME} v{EXTENSION_PROTOCOL_VERSION} is required — reinstall or upgrade the extension package"
        ));
    }
    Err(format!(
        "extension handshake mismatch: {EXTENSION_PROTOCOL_NAME} v{EXTENSION_PROTOCOL_VERSION} is required"
    ))
}

/// Fully explicit trusted process launch. Secrets must not be stored in Profiles.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    /// Installed executable; command-shell shims are not accepted.
    pub program: PathBuf,
    /// Literal arguments with no shell parsing.
    pub arguments: Vec<String>,
    /// Absolute working directory.
    pub cwd: PathBuf,
    /// Complete environment, never merged with ambient values.
    pub environment: BTreeMap<String, String>,
    /// Exact immutable generation identity.
    pub generation: String,
}
impl std::fmt::Debug for Launch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Launch").finish_non_exhaustive()
    }
}
impl Launch {
    /// Checks the executable, working directory, environment and generation boundary.
    pub fn validate(&self) -> rsi_meta::Result<()> {
        Self::validate_selection(&self.program, &self.cwd, &self.environment)?;
        crate::wire::validate_generation(&self.generation).map_err(meta)
    }

    /// Checks the configured inputs before a package generation has been resolved.
    ///
    /// # Errors
    /// Rejects relative paths, command scripts or invalid environment pairs.
    pub fn validate_selection(
        program: &Path,
        cwd: &Path,
        environment: &BTreeMap<String, String>,
    ) -> rsi_meta::Result<()> {
        if !program.is_absolute()
            || !cwd.is_absolute()
            || program.extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat")
            })
        {
            return Err(MetaError::InvalidInput(
                "extension requires absolute executable and cwd".into(),
            ));
        }
        rsi_process::validate_environment_pairs(environment.iter())
            .map(|_| ())
            .map_err(meta)
    }
}
fn meta(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}
/// Exact process-generation connection published by an ordinary plugin.
#[derive(Debug)]
pub struct ExtensionContract;
impl LocalContract for ExtensionContract {
    const KEY: &'static str = "rsi.extension.connection";
    type Service = Connection;
}
/// Factory with explicitly supplied inbound authority.
#[derive(Debug)]
pub struct ExtensionFactory {
    handler: Arc<dyn Handler>,
    resources: Option<Arc<dyn crate::LaunchResources>>,
    launch: Option<Launch>,
}
impl ExtensionFactory {
    /// Binds a family adapter; it is not acquired from untrusted request data.
    pub fn new(handler: Arc<dyn Handler>) -> Self {
        Self {
            handler,
            resources: None,
            launch: None,
        }
    }
    /// Binds an already resolved process selection. The Profile must supply null.
    ///
    /// # Errors
    /// Rejects a launch outside the executable, environment or generation bounds.
    pub fn with_launch(mut self, launch: Launch) -> rsi_meta::Result<Self> {
        launch.validate()?;
        self.launch = Some(launch);
        Ok(self)
    }

    /// Binds immutable launch resources supplied by the owning product.
    #[must_use]
    pub fn retaining(mut self, resources: Arc<dyn crate::LaunchResources>) -> Self {
        self.resources = Some(resources);
        self
    }
}
#[async_trait]
impl PluginFactory for ExtensionFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if self.launch.is_some() {
            if !config.is_null() {
                return Err(MetaError::InvalidInput(
                    "bound extension configuration must be null".into(),
                ));
            }
        } else {
            Launch::deserialize(config).map_err(meta)?.validate()?;
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<DuplexProcessContract>()
            .requiring_local::<SandboxContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let launch = match &self.launch {
            Some(launch) => launch.clone(),
            None => Launch::deserialize(plan.config().as_ref()).map_err(meta)?,
        };
        self.start(plan, launch).await
    }
}
impl ExtensionFactory {
    /// Starts a product-resolved launch through the same admission and cleanup path.
    pub async fn activate_launch(
        &self,
        plan: ActivationPlan,
        launch: Launch,
    ) -> rsi_meta::Result<()> {
        launch.validate()?;
        self.start(plan, launch).await
    }

    async fn start(&self, plan: ActivationPlan, launch: Launch) -> rsi_meta::Result<()> {
        let confined = plan
            .local::<SandboxContract>()?
            .confine(ProcessRequest {
                stdio: ProcessStdio::Pipes,
                mode: SandboxMode::DangerFullAccess,
                program: launch.program,
                arguments: launch.arguments,
                cwd: launch.cwd.clone(),
                workspace: launch.cwd,
            })
            .await
            .map_err(meta)?;
        let process = plan
            .local::<DuplexProcessContract>()?
            .spawn(DuplexProcessSpec {
                process: rsi_process::NativeLaunch {
                    plan: confined,
                    environment: launch
                        .environment
                        .into_iter()
                        .map(|(k, v)| (k.into(), v.into()))
                        .collect(),
                },
                stdout_buffer_bytes: 64 * 1024,
                stderr_max_bytes: 64 * 1024,
                termination_grace_ms: 1000,
            })
            .await
            .map_err(meta)?;
        let connection = Arc::new(
            Connection::new(process, launch.generation, self.handler.clone()).map_err(meta)?,
        );
        if let Some(resources) = &self.resources {
            connection.retain_until_settled(resources.clone());
        }
        let cleanup = connection.clone();
        plan.defer(
            "settle extension process",
            Box::new(move || {
                Box::pin(async move { cleanup.shutdown().await.map_err(|error| error.to_string()) })
            }),
        )?;
        let hello = tokio::time::timeout(
            Duration::from_secs(10),
            connection.request(
                "extension.hello",
                serde_json::json!({"protocol": EXTENSION_PROTOCOL_VERSION}),
                CancellationToken::new(),
            ),
        )
        .await
        .map_err(meta)?
        .map_err(meta)?;
        verify_handshake_reply(&hello).map_err(meta)?;
        connection.start_watchdog();
        plan.context()
            .provide_local::<ExtensionContract>(connection)?;
        Ok(())
    }
}
