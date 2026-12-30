use crate::{McpContract, McpError, McpService, ServerStatus};
use async_trait::async_trait;
use rsi_agent_composition_protocol::AgentGenerationSeed;
use rsi_credentials_protocol::{CredentialRef, CredentialsResolveContract};
use rsi_mcp_protocol::{EnvironmentValue, McpConfig, ServerConfig, SshServer, TransportConfig};
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use rsi_process::DuplexProcessContract;
use rsi_sandbox::SandboxContract;
use rsi_settings_protocol::{
    SettingsApply, SettingsContract, SettingsError, SettingsMetadata, SettingsScope, SettingsSpec,
    SettingsVersion, ValidateWith,
};
use serde::Deserialize as _;
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use tokio::sync::Semaphore;
use tokio_util::{sync::CancellationToken, task::TaskTracker};
/// Private managed server Settings namespace.
pub const SETTINGS_NAMESPACE: &str = "rsi.mcp";
fn credentials(server: &ServerConfig) -> impl Iterator<Item = &CredentialRef> {
    let (token, environment) = match &server.transport {
        TransportConfig::StreamableHttp { credential, .. } => (credential.as_ref(), None),
        TransportConfig::Stdio { environment, .. } => (None, Some(environment)),
        TransportConfig::SshStdio(ssh) => (None, Some(&ssh.environment)),
    };
    token.into_iter().chain(
        environment
            .into_iter()
            .flat_map(|env| env.values().filter_map(environment_credential)),
    )
}

fn environment_credential(entry: &EnvironmentValue) -> Option<&CredentialRef> {
    match entry {
        EnvironmentValue::Credential { reference } => Some(reference),
        EnvironmentValue::Literal { .. } => None,
    }
}

fn private_slot(reference: &CredentialRef) -> bool {
    reference.owner().as_str() == rsi_mcp_protocol::CREDENTIAL_OWNER
        && reference
            .slot()
            .strip_prefix("managed-")
            .is_some_and(|slot| {
                slot.len() == 32
                    && slot
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
}

fn meta(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}
fn managed(value: &Value) -> std::result::Result<McpConfig, McpError> {
    McpConfig::deserialize(value).map_err(|_| McpError::Protocol)
}
fn validate_managed(value: &Value) -> std::result::Result<(), String> {
    let config = managed(value).map_err(|_| "Invalid MCP settings".to_owned())?;
    config.validate()?;
    if config
        .servers
        .iter()
        .any(|server| matches!(server.transport, TransportConfig::SshStdio(_)))
    {
        return Err("SSH servers require the target configuration owner".into());
    }
    Ok(())
}
/// Which connections a managed refresh may open.
#[derive(Clone, Copy, Debug)]
pub enum Refresh<'a> {
    /// Boot-time verification of saved local and HTTP servers.
    Startup,
    /// Explicitly refresh HTTP servers or a single authorized endpoint.
    Explicit {
        /// Exact requested server. Absent selects all HTTP endpoints.
        server: Option<&'a str>,
        /// The caller holds local process authority.
        allow_stdio: bool,
    },
    /// Apply this exact Settings revision and verify only the named managed server.
    Saved {
        /// Committed revision from this owner.
        version: &'a SettingsVersion,
        /// Empty after an import of disabled entries or removal.
        server: Option<&'a str>,
    },
}
/// Settings-aware owner. Current input capture is synchronous and performs no discovery.
#[derive(Debug)]
pub struct McpOwner {
    service: Arc<McpService>,
    settings: Arc<dyn SettingsScope>,
    stdio: Vec<ServerConfig>,
    remote: Mutex<Vec<SshServer>>,
    remote_pending: AtomicBool,
    applied_revision: AtomicU64,
    refresh: Semaphore,
    stop: CancellationToken,
    tasks: TaskTracker,
}
impl McpOwner {
    /// Whether saved server settings have been applied to actual endpoint connections.
    pub fn settings_pending(&self) -> bool {
        self.pending(self.applied_revision.load(Ordering::Acquire), None)
    }
    fn pending(&self, applied: u64, expected: Option<&SettingsVersion>) -> bool {
        self.remote_pending.load(Ordering::Acquire)
            || self.settings.get().map_or(true, |snapshot| {
                applied != snapshot.revision
                    || expected.is_some_and(|version| {
                        version.revision != snapshot.revision
                            || version.scope_id != snapshot.scope_id
                    })
            })
    }
    /// Reads actual bounded endpoint observations without endpoint addresses or launch paths.
    pub fn status(&self) -> Vec<ServerStatus> {
        self.service.status()
    }
    /// Derives overall readiness from the reported endpoint observations.
    /// Pass the saved version when pairing observations with editable definitions.
    pub fn observation(&self, expected: Option<&SettingsVersion>) -> rsi_mcp_protocol::McpStatus {
        // Read the applied revision before the endpoints and the monotonic
        // Settings revision after them so a concurrent commit stays visible.
        let applied = self.applied_revision.load(Ordering::Acquire);
        self.service.observation(|| self.pending(applied, expected))
    }
    /// Captures the complete verified Domain input for fresh composition.
    pub fn seed(&self) -> std::result::Result<AgentGenerationSeed, McpError> {
        if self.settings_pending() {
            return Err(McpError::CatalogChanged);
        }
        self.service.generation_seed()
    }
    /// Reads editable entries and their exact CAS version. Reconciles an uncertain previous write.
    pub async fn saved(&self) -> Result<(SettingsVersion, McpConfig), SettingsError> {
        let current = match self.settings.get() {
            Err(SettingsError::RecoveryRequired(_)) => {
                self.settings.user_value(None).await?;
                self.settings.get()?
            }
            snapshot => snapshot?,
        };
        let config = McpConfig::deserialize(&*current.value)
            .map_err(|_| SettingsError::Corrupt("Invalid managed MCP configuration".into()))?;
        Ok((current.version(), config))
    }
    /// Commits authorized inputs. The caller separately applies the returned version.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned the SSH configuration lock.
    pub async fn save(
        &self,
        expected: &SettingsVersion,
        config: &McpConfig,
    ) -> Result<SettingsVersion, SettingsError> {
        let _permit = self
            .refresh
            .acquire()
            .await
            .map_err(|_| SettingsError::StaleRegistration(SETTINGS_NAMESPACE.into()))?;
        if self.settings.get()?.scope_id != expected.scope_id {
            return Err(SettingsError::StaleRegistration(SETTINGS_NAMESPACE.into()));
        }
        let value = serde_json::to_value(config)
            .map_err(|_| SettingsError::InvalidInput("Invalid managed MCP configuration".into()))?;
        {
            let remote = self.remote.lock().expect("MCP SSH configuration");
            if !remote.is_empty() || !self.stdio.is_empty() {
                self.merged(&value, &remote)
                    .map_err(|_| {
                        SettingsError::InvalidInput("Invalid managed MCP configuration".into())
                    })?
                    .validate()
                    .map_err(SettingsError::InvalidInput)?;
            }
        }
        Ok(self
            .settings
            .replace(expected.revision, value)
            .await?
            .version())
    }
    /// Superseded secrets eligible for deletion after a committed edit.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned the SSH configuration lock.
    pub fn retired_credentials(
        &self,
        previous: &ServerConfig,
        saved: &McpConfig,
    ) -> Vec<CredentialRef> {
        let mut retired: Vec<_> = credentials(previous)
            .filter(|reference| {
                private_slot(reference)
                    && !saved
                        .servers
                        .iter()
                        .chain(&self.stdio)
                        .flat_map(credentials)
                        .any(|other| other == *reference)
            })
            .cloned()
            .collect();
        if !retired.is_empty() {
            let remote = self.remote.lock().expect("MCP SSH configuration");
            retired.retain(|reference| {
                !remote
                    .iter()
                    .flat_map(|server| {
                        server
                            .transport
                            .environment
                            .values()
                            .filter_map(environment_credential)
                    })
                    .any(|other| other == reference)
            });
        }
        retired
    }

    /// Tests one saved enabled server without altering its active connection.
    pub async fn probe(
        &self,
        server: ServerConfig,
        cancellation: CancellationToken,
    ) -> Result<ServerStatus, McpError> {
        self.service.probe(server, cancellation).await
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
            .filter(|server| server["transport"]["kind"] == "streamable_http")
            .map(|server| TransportConfig::deserialize(&server["transport"]))
            .transpose()
            .map_err(|_| McpError::Protocol)
    }
    /// Whether this exact configured endpoint is Local stdio.
    pub fn is_stdio(&self, id: &str) -> bool {
        self.stdio.iter().any(|server| server.id == id)
            || self.settings.get().is_ok_and(|snapshot| {
                snapshot.value["servers"].as_array().is_some_and(|servers| {
                    servers
                        .iter()
                        .any(|server| server["id"] == id && server["transport"]["kind"] == "stdio")
                })
            })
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
        settings: &Value,
        remote: &[SshServer],
    ) -> std::result::Result<McpConfig, McpError> {
        let mut config = managed(settings)?;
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
        if !self.remote_pending.load(Ordering::Acquire)
            && self.applied_revision.load(Ordering::Acquire) == snapshot.revision
            && *self.remote.lock().expect("MCP SSH configuration") == remote
        {
            return Ok(());
        }
        let config = self.merged(&snapshot.value, &remote)?;
        let retirement = self.service.begin_configuration(config)?;
        self.remote_pending.store(true, Ordering::Release);
        *self.remote.lock().expect("MCP SSH configuration") = remote;
        McpService::settle_configuration(retirement).await?;
        self.applied_revision
            .store(snapshot.revision, Ordering::Release);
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
    /// Applies the current managed settings and verifies only authorized connections.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned owner state.
    pub async fn refresh(
        &self,
        request: Refresh<'_>,
        cancellation: CancellationToken,
    ) -> std::result::Result<(), McpError> {
        let _permit = self.refresh.try_acquire().map_err(|_| McpError::Busy)?;
        let snapshot = self.settings.get().map_err(|_| McpError::Protocol)?;
        if let Refresh::Saved { version, server } = request {
            if snapshot.scope_id != version.scope_id || snapshot.revision != version.revision {
                return Err(McpError::CatalogChanged);
            }
            if server.is_some_and(|id| self.stdio.iter().any(|fixed| fixed.id == id)) {
                return Err(McpError::NotFound);
            }
        }
        let config = self.merged(
            &snapshot.value,
            &self.remote.lock().expect("MCP SSH configuration"),
        )?;
        let mut targets = Vec::new();
        match request {
            Refresh::Saved { server: None, .. } => {}
            Refresh::Saved {
                server: Some(id), ..
            }
            | Refresh::Explicit {
                server: Some(id), ..
            } => {
                let server = config
                    .servers
                    .iter()
                    .find(|s| s.id == id && s.enabled)
                    .ok_or(McpError::NotFound)?;
                match server.transport {
                    TransportConfig::SshStdio(_) => return Err(McpError::ProcessUnavailable),
                    TransportConfig::Stdio { .. }
                        if matches!(
                            request,
                            Refresh::Explicit {
                                allow_stdio: false,
                                ..
                            }
                        ) =>
                    {
                        return Err(McpError::ProcessUnavailable);
                    }
                    _ => targets.push(id.to_owned()),
                }
            }
            Refresh::Startup | Refresh::Explicit { server: None, .. } => {
                targets.extend(
                    config
                        .servers
                        .iter()
                        .filter(|s| {
                            s.enabled
                                && match s.transport {
                                    TransportConfig::Stdio { .. } => {
                                        matches!(request, Refresh::Startup)
                                    }
                                    TransportConfig::StreamableHttp { .. } => true,
                                    TransportConfig::SshStdio(_) => false,
                                }
                        })
                        .map(|server| server.id.clone()),
                );
            }
        }
        self.service.configure(config).await?;
        self.applied_revision
            .store(snapshot.revision, Ordering::Release);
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
fn local_config(value: &ConfigValue) -> rsi_meta::Result<McpConfig> {
    Option::<McpConfig>::deserialize(value)
        .map(Option::unwrap_or_default)
        .map_err(|_| meta("Invalid Local MCP configuration"))
}

/// Ordinary disabled-by-default Host integration, with Local-only stdio configuration.
#[derive(Debug, Default)]
pub struct McpFactory;
#[async_trait]
impl PluginFactory for McpFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let stdio = local_config(config)?;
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
        Ok(PreparedActivation::unchanged()
            .requiring_local::<SettingsContract>()
            .requiring_local::<CredentialsResolveContract>()
            .requiring_local::<DuplexProcessContract>()
            .requiring_local::<SandboxContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let stdio = local_config(plan.config())?;
        let registration = plan
            .local::<SettingsContract>()?
            .register_private(SettingsSpec {
                namespace: SETTINGS_NAMESPACE.into(),
                defaults: json!({"servers":[]}),
                base: json!({}),
                metadata: SettingsMetadata {
                    applies: SettingsApply::Live,
                    description: "Manage servers and credentials through Connectors.".into(),
                    schema: json!({"type":"object"}),
                    sensitive_fields: vec![],
                },
                validator: Arc::new(ValidateWith(|value: &Value| {
                    validate_managed(value).map_err(SettingsError::InvalidInput)
                })),
            })
            .map_err(meta)?;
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
            applied_revision: AtomicU64::new(0),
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
        let config = owner.merged(&initial.value, &[]).map_err(meta)?;
        let enabled = config.servers.iter().any(|server| server.enabled);
        service.configure(config).await.map_err(meta)?;
        owner
            .applied_revision
            .store(initial.revision, Ordering::Release);
        plan.provide_local::<McpContract>(service)?;
        plan.provide_local::<McpOwnerContract>(owner.clone())?;
        if enabled {
            let active = owner.clone();
            owner.tasks.spawn(async move {
                let _ = active
                    .refresh(Refresh::Startup, active.stop.child_token())
                    .await;
            });
        }
        Ok(())
    }
}
