use crate::{
    discovery::discover,
    error::{McpError, Result},
    transport::{Connection, REQUEST_TIMEOUT},
};
use rsi_credentials_protocol::CredentialsResolve;
use rsi_mcp_protocol::{
    FrozenCatalog, FrozenServer, McpConfig, McpToolChoice, McpTransportKind, ServerConfig,
    ServerStatus, TransportConfig,
};
use rsi_process::DuplexProcess;
use rsi_sandbox::Sandbox;
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex, RwLock,
    atomic::{AtomicBool, Ordering},
};
use tokio::{sync::Semaphore, task::JoinHandle};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
#[derive(Debug)]
struct Epoch {
    number: u64,
    last: Option<Arc<FrozenServer>>,
    connection: Result<Arc<Connection>>,
}
impl Epoch {
    fn disconnect(&mut self) -> Option<Arc<Connection>> {
        std::mem::replace(&mut self.connection, Err(McpError::Disconnected)).ok()
    }
}
#[derive(Debug)]
struct Entry {
    config: ServerConfig,
    all_tools: bool,
    target_sha256: String,
    retired: AtomicBool,
    epoch: Mutex<Epoch>,
    refresh: Arc<Semaphore>,
    requests: Arc<Semaphore>,
    stop: CancellationToken,
    tasks: TaskTracker,
    settlement_failed: Arc<AtomicBool>,
    own_settlement_failed: AtomicBool,
}
impl Entry {
    fn new(config: ServerConfig, all_tools: bool, settlement_failed: Arc<AtomicBool>) -> Self {
        Self {
            target_sha256: config.target_sha256(),
            config,
            all_tools,
            retired: AtomicBool::new(false),
            epoch: Mutex::new(Epoch {
                number: 0,
                last: None,
                connection: Err(McpError::Disconnected),
            }),
            refresh: Arc::new(Semaphore::new(1)),
            requests: Arc::new(Semaphore::new(
                crate::transport::MAXIMUM_OUTSTANDING_REQUESTS,
            )),
            stop: CancellationToken::new(),
            tasks: TaskTracker::new(),
            settlement_failed,
            own_settlement_failed: AtomicBool::new(false),
        }
    }
    fn epoch(&self) -> std::sync::MutexGuard<'_, Epoch> {
        self.epoch.lock().expect("MCP epoch poisoned")
    }
    fn status(&self) -> (ServerStatus, Option<Arc<FrozenServer>>) {
        let (number, last, error) = {
            let epoch = self.epoch();
            (epoch.number, epoch.last.clone(), self.current(&epoch).err())
        };
        let status = ServerStatus {
            id: self.config.id.clone(),
            transport: match self.config.transport {
                TransportConfig::StreamableHttp { .. } => McpTransportKind::Http,
                TransportConfig::Stdio { .. } => McpTransportKind::Stdio,
                TransportConfig::SshStdio(_) => McpTransportKind::SshStdio,
            },
            credential: match &self.config.transport {
                TransportConfig::StreamableHttp { credential, .. } => credential.clone(),
                TransportConfig::Stdio { .. } | TransportConfig::SshStdio(_) => None,
            },
            tools: last.as_ref().map_or_else(Vec::new, |manifest| {
                manifest
                    .tools
                    .iter()
                    .map(|tool| McpToolChoice {
                        name: tool.definition.name.clone(),
                        selected: tool.selected,
                    })
                    .collect()
            }),
            enabled: self.config.enabled,
            epoch: number.to_string(),
            last_verified_sha256: last.as_ref().map(|manifest| manifest.sha256().to_owned()),
            ready: error.is_none(),
            error,
        };
        (status, last)
    }
    fn retire(&self) {
        self.retired.store(true, Ordering::Release);
        self.stop.cancel();
        if let Ok(connection) = &self.epoch().connection {
            connection.close();
        }
    }
    fn current<'a>(
        &self,
        epoch: &'a Epoch,
    ) -> Result<(&'a Arc<FrozenServer>, &'a Arc<Connection>)> {
        if !self.config.enabled || self.retired.load(Ordering::Acquire) {
            return Err(McpError::Disabled);
        }
        let connection = epoch.connection.as_ref().map_err(|error| *error)?;
        if let Some(error) = connection.failure() {
            return Err(error);
        }
        Ok((
            epoch
                .last
                .as_ref()
                .expect("verified MCP connection has a manifest"),
            connection,
        ))
    }
    async fn close_connection(&self, connection: &Connection) -> Result<()> {
        connection.shutdown().await.inspect_err(|_| {
            self.own_settlement_failed.store(true, Ordering::Release);
            self.settlement_failed.store(true, Ordering::Release);
        })
    }
    async fn finish_retirement(&self) -> bool {
        // A connecting refresh keeps its permit until its connection is closed.
        let _permit = self.refresh.acquire().await;
        let connection = self.epoch().disconnect();
        if let Some(connection) = connection {
            let _failed = self.close_connection(&connection).await;
        }
        self.tasks.close();
        self.tasks.wait().await;
        self.own_settlement_failed.load(Ordering::Acquire)
    }
}
/// Process-wide MCP owner. Only complete verified catalogs enter fresh compositions.
pub struct McpService {
    all_tools: bool,
    seed: Mutex<Option<SeedCache>>,
    entries: RwLock<Vec<Arc<Entry>>>,
    configure: Arc<Semaphore>,
    closed: AtomicBool,
    settlement_failed: Arc<AtomicBool>,
    credentials: Arc<dyn CredentialsResolve>,
    process: Arc<dyn DuplexProcess>,
    sandbox: Arc<dyn Sandbox>,
}
struct SeedCache {
    servers: Vec<Arc<FrozenServer>>,
    seed: rsi_agent_composition_protocol::AgentGenerationSeed,
}
impl std::fmt::Debug for McpService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpService")
            .field("closed", &self.closed.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}
impl McpService {
    /// Constructs a disabled owner; configuration is explicit and separately authorized.
    pub fn new(
        credentials: Arc<dyn CredentialsResolve>,
        process: Arc<dyn DuplexProcess>,
        sandbox: Arc<dyn Sandbox>,
    ) -> Self {
        Self {
            all_tools: false,
            entries: RwLock::new(Vec::new()),
            seed: Mutex::new(None),
            configure: Arc::new(Semaphore::new(1)),
            closed: AtomicBool::new(false),
            settlement_failed: Arc::new(AtomicBool::new(false)),
            credentials,
            process,
            sandbox,
        }
    }
    /// Selects all discovered Tools for an explicitly private service owner.
    pub fn new_with_all_discovered_tools(
        credentials: Arc<dyn CredentialsResolve>,
        process: Arc<dyn DuplexProcess>,
        sandbox: Arc<dyn Sandbox>,
    ) -> Self {
        let mut owner = Self::new(credentials, process, sandbox);
        owner.all_tools = true;
        owner
    }
    fn entry(&self, id: &str) -> Result<Arc<Entry>> {
        if self.closed.load(Ordering::Acquire) {
            return Err(McpError::Disabled);
        }
        let entries = self.entries.read().expect("MCP entries poisoned");
        let index = entries
            .binary_search_by(|entry| entry.config.id.as_str().cmp(id))
            .map_err(|_| McpError::NotFound)?;
        Ok(Arc::clone(&entries[index]))
    }
    /// Replaces explicit owner configuration, draining old epochs before returning.
    /// The caller must enforce Local-only changes to stdio entries.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned the owner state lock.
    pub async fn configure(&self, config: McpConfig) -> Result<()> {
        Self::settle_configuration(self.begin_configuration(config)?).await
    }
    // All rejection is synchronous and precedes publication. The Settings owner
    // publishes its matching inputs before yielding to retirement.
    pub(crate) fn begin_configuration(
        &self,
        config: McpConfig,
    ) -> Result<Option<JoinHandle<bool>>> {
        config.validate().map_err(|_| McpError::Protocol)?;
        let permit = self
            .configure
            .clone()
            .try_acquire_owned()
            .map_err(|_| McpError::Busy)?;
        if self.closed.load(Ordering::Acquire) {
            return Err(McpError::Disabled);
        }
        let mut servers = config.servers;
        servers.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        let old = {
            let mut entries = self.entries.write().expect("MCP entries poisoned");
            if entries.iter().map(|entry| &entry.config).eq(&servers) {
                return Ok(None);
            }
            let create = |config| {
                Arc::new(Entry::new(
                    config,
                    self.all_tools,
                    self.settlement_failed.clone(),
                ))
            };
            // Merge by server ID. Move unchanged entries into the new catalog
            // and collect only the displaced connections for retirement.
            let mut next = Vec::with_capacity(servers.len());
            let mut incoming = servers.into_iter().peekable();
            let old: Vec<_> = std::mem::take(&mut *entries)
                .into_iter()
                .filter_map(|entry| {
                    while let Some(added) = incoming.next_if(|config| config.id < entry.config.id) {
                        next.push(create(added));
                    }
                    if incoming.next_if(|config| config == &entry.config).is_some() {
                        next.push(entry);
                        None
                    } else {
                        Some(entry)
                    }
                })
                .collect();
            next.extend(incoming.map(create));
            *entries = next;
            for entry in &old {
                entry.retire();
            }
            old
        };
        if old.is_empty() {
            return Ok(None);
        }
        // The permit also joins abandoned retirements at service shutdown.
        Ok(Some(tokio::spawn(async move {
            let _permit = permit;
            let mut failed = false;
            for entry in old {
                failed |= entry.finish_retirement().await;
            }
            failed
        })))
    }
    pub(crate) async fn settle_configuration(retirement: Option<JoinHandle<bool>>) -> Result<()> {
        let Some(job) = retirement else {
            return Ok(());
        };
        let failed = tokio::time::timeout(std::time::Duration::from_secs(30), job)
            .await
            .map_err(|_| McpError::Timeout)?
            .map_err(|_| McpError::Disconnected)?;
        if failed {
            Err(McpError::Disconnected)
        } else {
            Ok(())
        }
    }
    /// Encodes the live frozen catalog directly as the private owner's Domain state.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned the owner state lock.
    pub fn manifest_snapshot(&self) -> Result<rsi_agent_session_protocol::DomainSnapshot> {
        FrozenCatalog::new(&self.current_servers()?)?.snapshot()
    }
    pub(crate) fn generation_seed(
        &self,
    ) -> Result<rsi_agent_composition_protocol::AgentGenerationSeed> {
        let servers = self.current_servers()?;
        let mut cached = self.seed.lock().expect("MCP seed poisoned");
        if let Some(cached) = cached.as_ref()
            && cached.servers.len() == servers.len()
            && cached
                .servers
                .iter()
                .zip(&servers)
                .all(|(old, new)| Arc::ptr_eq(old, new))
        {
            return Ok(cached.seed.clone());
        }
        let snapshot = FrozenCatalog::new(&servers)?.snapshot()?;
        let seed = rsi_agent_composition_protocol::AgentGenerationSeed::new(vec![snapshot])
            .map_err(|_| McpError::Capacity)?;
        *cached = Some(SeedCache {
            servers,
            seed: seed.clone(),
        });
        Ok(seed)
    }
    pub(crate) fn observation(
        &self,
        pending: impl FnOnce() -> bool,
    ) -> rsi_mcp_protocol::McpStatus {
        let mut fresh_error = self
            .closed
            .load(Ordering::Acquire)
            .then_some(McpError::Disabled);
        let mut current = Vec::new();
        let servers = self
            .entries
            .read()
            .expect("MCP entries poisoned")
            .iter()
            .map(|entry| {
                let (status, last) = entry.status();
                if status.enabled && fresh_error.is_none() {
                    if status.ready {
                        current.extend(last);
                    } else {
                        fresh_error = status.error;
                    }
                }
                status
            })
            .collect();
        let settings_pending = pending();
        let fresh_error = if settings_pending {
            Some(McpError::CatalogChanged)
        } else {
            fresh_error.or_else(|| FrozenCatalog::new(&current).err())
        };
        rsi_mcp_protocol::McpStatus {
            settings_pending,
            fresh_ready: fresh_error.is_none(),
            fresh_error,
            servers,
        }
    }
    fn current_servers(&self) -> Result<Vec<Arc<FrozenServer>>> {
        if self.closed.load(Ordering::Acquire) {
            return Err(McpError::Disabled);
        }
        let entries = self.entries.read().expect("MCP entries poisoned");
        entries
            .iter()
            .filter(|entry| entry.config.enabled)
            .map(|entry| {
                entry
                    .current(&entry.epoch())
                    .map(|(manifest, _)| manifest.clone())
            })
            .collect()
    }
    /// Observes actual bounded endpoint state; no network request is made.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned the owner state lock.
    pub fn status(&self) -> Vec<ServerStatus> {
        self.entries
            .read()
            .expect("MCP entries poisoned")
            .iter()
            .map(|entry| entry.status().0)
            .collect()
    }
    pub(crate) async fn probe(
        &self,
        server: ServerConfig,
        cancellation: CancellationToken,
    ) -> Result<ServerStatus> {
        if !server.enabled || self.closed.load(Ordering::Acquire) {
            return Err(McpError::Disabled);
        }
        let trial = Arc::new(Entry::new(server, false, Arc::new(AtomicBool::new(false))));
        let outcome = refresh_owned(
            trial.clone(),
            self.credentials.clone(),
            self.process.clone(),
            self.sandbox.clone(),
            None,
            cancellation,
        )
        .await
        .map(|_| trial.status().0);
        trial.retire();
        if trial.finish_retirement().await {
            return Err(McpError::Disconnected);
        }
        outcome
    }
    /// Explicitly reconnects and atomically verifies an entire catalog within 30 seconds.
    pub async fn refresh(
        &self,
        id: &str,
        execution: Option<rsi_execution::ExecutionLease>,
        cancellation: CancellationToken,
    ) -> Result<Arc<FrozenServer>> {
        self.refresh_entry(self.entry(id)?, execution, cancellation)
            .await
    }

    pub(crate) async fn refresh_enabled(
        &self,
        include_stdio: bool,
        cancellation: CancellationToken,
    ) -> Result<()> {
        let refreshes = {
            let entries = self.entries.read().expect("MCP entries poisoned");
            let enabled = entries.iter().filter(|entry| {
                entry.config.enabled
                    && match entry.config.transport {
                        TransportConfig::StreamableHttp { .. } => true,
                        TransportConfig::Stdio { .. } => include_stdio,
                        TransportConfig::SshStdio(_) => false,
                    }
            });
            // Collect the exact selected entries before releasing the catalog.
            // Each endpoint owns its own cancellation and settlement.
            futures_util::future::join_all(
                enabled.map(|entry| self.refresh_entry(entry.clone(), None, cancellation.clone())),
            )
        };
        refreshes
            .await
            .into_iter()
            .try_for_each(|result| result.map(drop))
    }

    async fn refresh_entry(
        &self,
        entry: Arc<Entry>,
        execution: Option<rsi_execution::ExecutionLease>,
        cancellation: CancellationToken,
    ) -> Result<Arc<FrozenServer>> {
        if let TransportConfig::SshStdio(ssh) = &entry.config.transport {
            let lease = execution.as_ref().ok_or(McpError::ProcessUnavailable)?;
            if lease.binding().location()
                != &(rsi_execution::ExecutionLocation::Ssh {
                    target: ssh.target.clone(),
                })
            {
                return Err(McpError::ProcessUnavailable);
            }
            drop(
                lease
                    .admit()
                    .map_err(crate::transport::process::process_error)?,
            );
        }
        let permit = entry
            .refresh
            .clone()
            .try_acquire_owned()
            .map_err(|_| McpError::Busy)?;
        if !entry.config.enabled || entry.retired.load(Ordering::Acquire) {
            return Err(McpError::Disabled);
        }
        let credentials = self.credentials.clone();
        let process = self.process.clone();
        let sandbox = self.sandbox.clone();
        let cancelled = cancellation.child_token();
        let _cancel_on_drop = cancelled.clone().drop_guard();
        let owned = entry.clone();
        entry
            .tasks
            .spawn(async move {
                let _permit = permit;
                refresh_owned(owned, credentials, process, sandbox, execution, cancelled).await
            })
            .await
            .map_err(|_| McpError::Disconnected)?
    }
    /// Invokes an exact frozen Tool only while its full catalog still matches this target.
    pub async fn call(
        &self,
        frozen: &FrozenServer,
        raw_name: &str,
        arguments: Value,
        execution: Option<rsi_execution::ExecutionLease>,
        cancellation: CancellationToken,
    ) -> Result<Value> {
        let deadline = tokio::time::Instant::now() + REQUEST_TIMEOUT;
        if !frozen
            .tools
            .iter()
            .any(|tool| tool.selected && tool.definition.name == raw_name)
        {
            return Err(McpError::NotFound);
        }
        self.request(
            frozen,
            "tools/call",
            Value::Object(serde_json::Map::from_iter([
                ("name".into(), Value::from(raw_name)),
                ("arguments".into(), arguments),
            ])),
            execution,
            cancellation,
            deadline,
        )
        .await
    }
    /// Reads one resource declared in this frozen catalog; URIs grant no ambient fetch authority.
    pub async fn resource(
        &self,
        frozen: &FrozenServer,
        uri: &str,
        execution: Option<rsi_execution::ExecutionLease>,
        cancellation: CancellationToken,
    ) -> Result<Value> {
        let deadline = tokio::time::Instant::now() + REQUEST_TIMEOUT;
        if !frozen.resources.iter().any(|resource| resource.uri == uri) {
            return Err(McpError::NotFound);
        }
        self.request(
            frozen,
            "resources/read",
            json!({"uri":uri}),
            execution,
            cancellation,
            deadline,
        )
        .await
    }
    /// Expands one frozen, explicitly enabled template and reads it on that same server.
    pub async fn template_resource(
        &self,
        frozen: &FrozenServer,
        index: usize,
        parameters: &rsi_mcp_protocol::TemplateParameters,
        execution: Option<rsi_execution::ExecutionLease>,
        cancellation: CancellationToken,
    ) -> Result<(String, Value)> {
        let template = frozen
            .templates
            .entries()
            .get(index)
            .ok_or(McpError::NotFound)?;
        let uri = template
            .expand(parameters)
            .map_err(|_| McpError::Protocol)?;
        let value = self
            .request(
                frozen,
                "resources/read",
                json!({"uri":uri}),
                execution,
                cancellation,
                tokio::time::Instant::now() + REQUEST_TIMEOUT,
            )
            .await?;
        Ok((uri, value))
    }

    async fn request(
        &self,
        frozen: &FrozenServer,
        method: &'static str,
        params: Value,
        execution: Option<rsi_execution::ExecutionLease>,
        cancellation: CancellationToken,
        deadline: tokio::time::Instant,
    ) -> Result<Value> {
        let entry = self.entry(&frozen.id).map_err(|error| {
            if error == McpError::NotFound {
                McpError::CatalogChanged
            } else {
                error
            }
        })?;
        if entry.target_sha256 != frozen.target_sha256 {
            return Err(McpError::CatalogChanged);
        }
        let connection = {
            let epoch = entry.epoch();
            let (current, connection) = entry.current(&epoch)?;
            if current.sha256() != frozen.sha256() {
                return Err(McpError::CatalogChanged);
            }
            connection.clone()
        };
        let permit = entry
            .requests
            .clone()
            .try_acquire_owned()
            .map_err(|_| McpError::Busy)?;
        let cancelled = cancellation.child_token();
        let _cancel_on_drop = cancelled.clone().drop_guard();
        let owned = entry.clone();
        entry
            .tasks
            .spawn(async move {
                let _permit = permit;
                request_owned(
                    owned, connection, method, params, execution, cancelled, deadline,
                )
                .await
            })
            .await
            .map_err(|_| McpError::OutcomeUnknown)?
    }

    /// Stops admission and awaits all endpoint/child settlement.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned the owner state lock.
    pub async fn shutdown(&self) -> Result<()> {
        self.closed.store(true, Ordering::Release);
        let _permit = self.configure.acquire().await;
        let entries = self.entries.read().expect("MCP entries poisoned").clone();
        for entry in &entries {
            entry.retire();
        }
        for entry in entries {
            entry.finish_retirement().await;
        }
        if self.settlement_failed.load(Ordering::Acquire) {
            Err(McpError::Disconnected)
        } else {
            Ok(())
        }
    }
}
impl Drop for McpService {
    fn drop(&mut self) {
        for entry in self.entries.get_mut().expect("MCP entries poisoned").iter() {
            entry.retire();
        }
    }
}
/// Local integration owner, distinct from any remote status/control operations.
#[derive(Debug)]
pub struct McpContract;
impl rsi_meta::LocalContract for McpContract {
    const KEY: &'static str = "rsi.mcp";
    type Service = McpService;
}

async fn refresh_owned(
    entry: Arc<Entry>,
    credentials: Arc<dyn CredentialsResolve>,
    process: Arc<dyn DuplexProcess>,
    sandbox: Arc<dyn Sandbox>,
    execution: Option<rsi_execution::ExecutionLease>,
    cancellation: CancellationToken,
) -> Result<Arc<FrozenServer>> {
    let previous = {
        let mut epoch = entry.epoch();
        epoch.number = epoch.number.wrapping_add(1);
        epoch.disconnect()
    };
    if let Some(previous) = previous {
        entry.close_connection(&previous).await?;
    }
    // Until publication this is the only owner. Dropping it closes the
    // connection. Normal cancellation also waits for transport settlement.
    let mut candidate = None;
    let work = async {
        let mut connection = candidate.insert(
            Connection::connect(
                &entry.config,
                credentials.clone(),
                process.clone(),
                sandbox.clone(),
                execution.as_ref(),
            )
            .await?,
        );
        let mut discovered = discover(connection, &entry.config, false, entry.all_tools).await;
        if connection.silent_probe()
            && discovered == Err(McpError::Timeout)
            && matches!(
                entry.config.transport,
                rsi_mcp_protocol::TransportConfig::Stdio { .. }
                    | rsi_mcp_protocol::TransportConfig::SshStdio(_)
            )
        {
            // Only a silent discovery probe permits one legacy restart. It has
            // executed no Tool, and its process is reaped before reconnecting.
            entry.close_connection(connection).await?;
            connection = candidate.insert(
                Connection::connect(
                    &entry.config,
                    credentials,
                    process,
                    sandbox,
                    execution.as_ref(),
                )
                .await?,
            );
            discovered = discover(connection, &entry.config, true, entry.all_tools).await;
        }
        let manifest = discovered?;
        if entry.retired.load(Ordering::Acquire) {
            return Err(McpError::Disabled);
        }
        connection.seal_bootstrap();
        Ok(manifest)
    };
    let outcome = tokio::select! {
        biased;
        () = entry.stop.cancelled() => Err(McpError::Disabled),
        () = cancellation.cancelled() => Err(McpError::Cancelled),
        outcome = tokio::time::timeout(std::time::Duration::from_secs(30), work) => outcome.map_err(|_| McpError::Timeout).and_then(|result| result),
    };
    match outcome {
        Ok(manifest) => {
            let mut epoch = entry.epoch();
            epoch.last = Some(manifest.clone());
            epoch.connection = Ok(candidate.expect("discovery verified an open MCP connection"));
            Ok(manifest)
        }
        Err(error) => {
            if let Some(connection) = &candidate {
                entry.close_connection(connection).await?;
            }
            entry.epoch().connection = Err(error);
            Err(error)
        }
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;

async fn request_owned(
    entry: Arc<Entry>,
    connection: Arc<Connection>,
    method: &'static str,
    params: Value,
    execution: Option<rsi_execution::ExecutionLease>,
    cancellation: CancellationToken,
    deadline: tokio::time::Instant,
) -> Result<Value> {
    let mut dispatched = false;
    let result = tokio::select! { biased; () = cancellation.cancelled() => Err(McpError::Cancelled), value = connection.request_authorized(method, params, deadline, Some(&mut dispatched), execution.as_ref()) => value };
    let result = result.map_err(|error| {
        if dispatched
            && !matches!(
                error,
                McpError::RemoteError
                    | McpError::MethodNotFound
                    | McpError::HeaderMismatch
                    | McpError::RequiredCapability
                    | McpError::UnsupportedVersion
                    | McpError::InputRequired
                    | McpError::CredentialUnavailable
            )
        {
            McpError::OutcomeUnknown
        } else {
            error
        }
    });
    // Dropping an unconfirmed started exchange retires its epoch. Return only
    // after the controlled writer has settled; queued cancellation stays cheap.
    if !connection.valid() {
        let closed = entry.close_connection(&connection).await;
        if result != Err(McpError::OutcomeUnknown) {
            closed?;
        }
    }
    result
}
