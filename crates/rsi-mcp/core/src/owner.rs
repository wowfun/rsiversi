use crate::{McpContract, McpError, McpService, ServerStatus};
use async_trait::async_trait;
use rsi_agent_composition_protocol::AgentGenerationSeed;
use rsi_credentials_protocol::CredentialsResolveContract;
use rsi_mcp_protocol::{McpConfig, ServerConfig, SshServer, TransportConfig};
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use rsi_process::DuplexProcessContract;
use rsi_sandbox::SandboxContract;
use rsi_settings_protocol::{
    SettingsApply, SettingsContract, SettingsError, SettingsMetadata, SettingsScope,
    SettingsSection, SettingsSpec, ValidateWith,
};
use serde::Deserialize as _;
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::Semaphore;
use tokio_util::{sync::CancellationToken, task::TaskTracker};
/// Owner-local HTTP Settings namespace; stdio remains Local Profile configuration.
pub const SETTINGS_NAMESPACE: &str = "rsi.mcp";
fn meta(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}
fn http(value: &Value) -> std::result::Result<McpConfig, McpError> {
    McpConfig::deserialize(value).map_err(|_| McpError::Protocol)
}
fn validate_http(value: &Value) -> std::result::Result<(), String> {
    let config = http(value).map_err(|_| "Invalid HTTP MCP settings".to_owned())?;
    config.validate()?;
    if config
        .servers
        .iter()
        .any(|server| !matches!(server.transport, TransportConfig::StreamableHttp { .. }))
    {
        return Err(
            "MCP Settings admit HTTP endpoints only; stdio requires Local Profile configuration"
                .into(),
        );
    }
    Ok(())
}
/// Settings-aware owner. Current input capture is synchronous and performs no discovery.
#[derive(Debug)]
pub struct McpOwner {
    service: Arc<McpService>,
    settings: Arc<dyn SettingsScope>,
    stdio: Vec<ServerConfig>,
    remote: Mutex<Vec<SshServer>>,
    remote_pending: AtomicBool,
    applied: Mutex<Option<SettingsSection>>,
    refresh: Semaphore,
    stop: CancellationToken,
    tasks: TaskTracker,
}
impl McpOwner {
    /// Whether saved HTTP settings have been applied to actual endpoint connections.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned the owner state lock.
    pub fn settings_pending(&self) -> bool {
        self.remote_pending.load(Ordering::Acquire)
            || self.settings.get().map_or(true, |snapshot| {
                self.applied.lock().expect("MCP settings poisoned").as_ref()
                    != Some(&snapshot.value)
            })
    }
    /// Reads actual bounded endpoint observations without endpoint addresses or launch paths.
    pub fn status(&self) -> Vec<ServerStatus> {
        self.service.status()
    }
    /// Captures bounded overall readiness separately from each endpoint's last observation.
    pub fn observation(&self) -> rsi_mcp_protocol::McpStatus {
        let settings_pending = self.settings_pending();
        let ready = if settings_pending {
            Err(McpError::CatalogChanged)
        } else {
            self.service.readiness()
        };
        rsi_mcp_protocol::McpStatus {
            settings_pending,
            fresh_ready: ready.is_ok(),
            fresh_error: ready.err(),
            servers: self.status(),
        }
    }
    /// Captures the complete verified Domain input for fresh composition.
    pub fn seed(&self) -> std::result::Result<AgentGenerationSeed, McpError> {
        if self.settings_pending() {
            return Err(McpError::CatalogChanged);
        }
        self.service.generation_seed()
    }
    /// Reads one saved HTTP transport, including changes pending refresh.
    pub fn http_transport(
        &self,
        id: &str,
    ) -> std::result::Result<Option<TransportConfig>, McpError> {
        let snapshot = self.settings.get().map_err(|_| McpError::Protocol)?;
        snapshot.value["servers"]
            .as_array()
            .and_then(|servers| servers.iter().find(|server| server["id"] == id))
            .map(|server| TransportConfig::deserialize(&server["transport"]))
            .transpose()
            .map_err(|_| McpError::Protocol)
    }
    /// Whether this exact configured endpoint is Local stdio.
    pub fn is_stdio(&self, id: &str) -> bool {
        self.stdio.iter().any(|server| server.id == id)
    }
    /// Whether a server belongs to the separately authorized SSH configuration owner.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned configuration ownership.
    pub fn is_ssh_stdio(&self, id: &str) -> bool {
        self.remote
            .lock()
            .expect("MCP SSH configuration")
            .iter()
            .any(|server| server.id == id)
    }
    fn merged(
        &self,
        http: &Value,
        remote: &[SshServer],
    ) -> std::result::Result<McpConfig, McpError> {
        let mut config = self::http(http)?;
        config.servers.extend_from_slice(&self.stdio);
        config
            .servers
            .extend(remote.iter().cloned().map(ServerConfig::from));
        config.servers.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(config)
    }
    /// Preflights the complete configuration before its product owner commits a document.
    pub fn validate_remote_stdio(&self, config: &[SshServer]) -> std::result::Result<(), McpError> {
        self.merged(
            &self.settings.get().map_err(|_| McpError::Protocol)?.value,
            config,
        )?
        .validate()
        .map_err(|_| McpError::Protocol)
    }
    /// Applies already authorized durable SSH configuration without launching processes.
    /// The product retains admission and reports durable success separately from apply failure.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned configuration ownership.
    pub async fn set_remote_stdio(
        &self,
        remote: Vec<SshServer>,
    ) -> std::result::Result<(), McpError> {
        let _permit = self
            .refresh
            .acquire()
            .await
            .map_err(|_| McpError::Disabled)?;
        let snapshot = self.settings.get().map_err(|_| McpError::Protocol)?;
        let config = self.merged(&snapshot.value, &remote)?;
        let unchanged = !self.remote_pending.load(Ordering::Acquire)
            && *self.remote.lock().expect("MCP SSH configuration") == remote
            && self.applied.lock().expect("MCP settings poisoned").as_ref()
                == Some(&snapshot.value);
        let retirement = self.service.begin_configuration(config)?;
        if unchanged {
            return McpService::settle_configuration(retirement).await;
        }
        self.remote_pending.store(true, Ordering::Release);
        *self.remote.lock().expect("MCP SSH configuration") = remote;
        McpService::settle_configuration(retirement).await?;
        *self.applied.lock().expect("MCP settings poisoned") = Some(snapshot.value);
        self.remote_pending.store(false, Ordering::Release);
        Ok(())
    }
    /// Refreshes one configured SSH server using current exact target authority.
    pub async fn refresh_ssh(
        &self,
        id: &str,
        execution: rsi_execution::ExecutionLease,
        cancellation: CancellationToken,
    ) -> std::result::Result<(), McpError> {
        let _permit = self.refresh.try_acquire().map_err(|_| McpError::Busy)?;
        if !self.is_ssh_stdio(id) || self.settings_pending() {
            return Err(McpError::CatalogChanged);
        }
        self.service
            .refresh(id, Some(execution), cancellation)
            .await
            .map(|_| ())
    }
    /// Applies saved HTTP settings and explicitly verifies selected endpoints.
    /// `None` refreshes HTTP endpoints; explicit stdio refresh requires a Local caller.
    pub async fn refresh(
        &self,
        id: Option<&str>,
        cancellation: CancellationToken,
    ) -> std::result::Result<(), McpError> {
        self.refresh_selected(id, false, cancellation).await
    }
    async fn refresh_selected(
        &self,
        id: Option<&str>,
        all_stdio: bool,
        cancellation: CancellationToken,
    ) -> std::result::Result<(), McpError> {
        let _permit = self.refresh.try_acquire().map_err(|_| McpError::Busy)?;
        let snapshot = self.settings.get().map_err(|_| McpError::Protocol)?;
        if id.is_some_and(|id| self.is_ssh_stdio(id)) {
            return Err(McpError::ProcessUnavailable);
        }
        let config = self.merged(
            &snapshot.value,
            &self.remote.lock().expect("MCP SSH configuration"),
        )?;
        if id.is_some_and(|id| {
            !config
                .servers
                .iter()
                .any(|server| server.id == id && server.enabled)
        }) {
            return Err(McpError::NotFound);
        }
        let targets = config
            .servers
            .iter()
            .filter(|server| {
                server.enabled
                    && id.map_or(
                        all_stdio && matches!(server.transport, TransportConfig::Stdio { .. })
                            || matches!(server.transport, TransportConfig::StreamableHttp { .. }),
                        |id| server.id == id,
                    )
            })
            .map(|server| server.id.clone())
            .collect::<Vec<_>>();
        self.service.configure(config).await?;
        *self.applied.lock().expect("MCP settings poisoned") = Some(snapshot.value);
        self.remote_pending.store(false, Ordering::Release);
        let mut failure = None;
        // Per-endpoint service work owns cancellation and retirement; all eight may progress independently.
        let results = futures_util::future::join_all(
            targets
                .iter()
                .map(|id| self.service.refresh(id, None, cancellation.child_token())),
        )
        .await;
        for result in results {
            if let Err(error) = result {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }
    /// Retires startup refresh and all protocol/process ownership.
    pub async fn shutdown(&self) -> crate::error::Result<()> {
        self.stop.cancel();
        self.tasks.close();
        self.tasks.wait().await;
        self.service.shutdown().await
    }
}
/// Local owner capability for product status, configuration and composition wiring.
#[derive(Debug)]
pub struct McpOwnerContract;
impl LocalContract for McpOwnerContract {
    const KEY: &'static str = "rsi.mcp.owner";
    type Service = McpOwner;
}
/// Ordinary disabled-by-default Host integration, with Local-only stdio configuration.
#[derive(Debug, Default)]
pub struct McpFactory;
#[async_trait]
impl PluginFactory for McpFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config = if config.is_null() {
            json!({"servers":[]})
        } else {
            config.clone()
        };
        let stdio =
            McpConfig::deserialize(&config).map_err(|_| meta("Invalid Local MCP configuration"))?;
        stdio.validate().map_err(meta)?;
        if stdio
            .servers
            .iter()
            .any(|server| !matches!(server.transport, TransportConfig::Stdio { .. }))
        {
            return Err(meta(
                "Local MCP plugin configuration owns stdio entries; use rsi.mcp Settings for HTTP",
            ));
        }
        Ok(PreparedActivation::new(config)
            .requiring_local::<SettingsContract>()
            .requiring_local::<CredentialsResolveContract>()
            .requiring_local::<DuplexProcessContract>()
            .requiring_local::<SandboxContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let stdio = McpConfig::deserialize(plan.config().as_ref()).map_err(meta)?;
        let registration = plan.local::<SettingsContract>()?.register(SettingsSpec {
            namespace: SETTINGS_NAMESPACE.into(), defaults: json!({"servers":[]}), base: json!({}),
            metadata: SettingsMetadata { applies: SettingsApply::Live, description: "Save HTTP endpoints, then refresh their connections in Plugins. New Sessions capture verified catalogs; existing Sessions retain their original schemas. Configure stdio only in the Local Host Profile. Store secrets through Credentials, never in URL or settings text.".into(), schema: json!({"type":"object","properties":{"servers":{"type":"array","maxItems":rsi_mcp_protocol::MAXIMUM_SERVERS,"items":{"type":"object","required":["id","transport"],"properties":{"id":{"type":"string","maxLength":64},"enabled":{"type":"boolean","default":false},"resource_templates":{"type":"boolean","default":false},"tools":{"type":"array","maxItems":rsi_mcp_protocol::MAXIMUM_TOOLS,"items":{"type":"string"}},"transport":{"type":"object","required":["kind","url"],"properties":{"kind":{"const":"streamable_http"},"url":{"type":"string"},"oauth":{"type":"object","required":["authorization_endpoint","token_endpoint","client_id"],"properties":{"authorization_endpoint":{"type":"string"},"token_endpoint":{"type":"string"},"client_id":{"type":"string"},"scope":{"type":"string"}},"additionalProperties":false},"credential":{"type":"object","required":["owner","slot"],"properties":{"owner":{"const":"rsi.mcp"},"slot":{"type":"string"}},"additionalProperties":false}},"additionalProperties":false}},"additionalProperties":false}}},"additionalProperties":false}), sensitive_fields: vec![] },
            validator: Arc::new(ValidateWith(|value: &Value| validate_http(value).map_err(SettingsError::InvalidInput))),
        }).map_err(meta)?;
        let service = Arc::new(McpService::new(
            plan.local::<CredentialsResolveContract>()?,
            plan.local::<DuplexProcessContract>()?,
            plan.local::<SandboxContract>()?,
        ));
        let owner = Arc::new(McpOwner {
            service: service.clone(),
            settings: registration.scope.clone(),
            stdio: stdio.servers,
            remote: Mutex::default(),
            remote_pending: AtomicBool::new(false),
            applied: Mutex::new(None),
            refresh: Semaphore::new(1),
            stop: CancellationToken::new(),
            tasks: TaskTracker::new(),
        });
        let cleanup = owner.clone();
        plan.defer(
            "retire MCP owner and settings",
            Box::new(move || {
                Box::pin(async move {
                    let result = cleanup.shutdown().await;
                    drop(registration);
                    result.map_err(|error| error.to_string())
                })
            }),
        )?;
        // Publish configured disabled state synchronously; enabled targets remain unavailable until verified.
        let initial = owner.settings.get().map_err(meta)?;
        let mut config = http(&initial.value).map_err(meta)?;
        config.servers.extend(owner.stdio.clone());
        config.servers.sort_by(|a, b| a.id.cmp(&b.id));
        service.configure(config).await.map_err(meta)?;
        *owner.applied.lock().expect("MCP settings poisoned") = Some(initial.value);
        plan.context().provide_local::<McpContract>(service)?;
        plan.context()
            .provide_local::<McpOwnerContract>(owner.clone())?;
        if owner.status().iter().any(|server| server.enabled) {
            let active = owner.clone();
            owner.tasks.spawn(async move {
                let _ = active
                    .refresh_selected(None, true, active.stop.child_token())
                    .await;
            });
        }
        Ok(())
    }
}
