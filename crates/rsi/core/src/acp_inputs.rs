//! Product-owned private Session inputs; wire framing stays in ACP.
use rsi_acp::server::Failure;
use rsi_acp_protocol::schema;
use rsi_agent_composition::AgentCompositionFactory;
use rsi_agent_composition_protocol::{
    AgentCompositionContract, AgentCompositionError, AgentCompositionPin, AgentGenerationSeed,
};
use rsi_agent_presets::AgentPresetId;
use rsi_agent_session_protocol::{SessionHeader, SessionId};
use rsi_credentials_protocol::{
    CredentialRef, CredentialSource, CredentialsError, CredentialsResolve, ResolvedCredential,
    SecretValue,
};
use rsi_meta::{Context, FiberHandle, LocalContract, ResolvedFactory, UpdateMode};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::sync::{oneshot, watch};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const MAX_ROOTS: usize = 256;

pub(crate) const PRESET: &str = "acp-internal";
pub(crate) struct InputsContract;
impl LocalContract for InputsContract {
    const KEY: &'static str = "rsi.acp.private-inputs";
    type Service = PrivateInputs;
}
pub(crate) struct PrivateInputs {
    source: Arc<crate::integration_source::SeededSource>,
    context: Context,
    paths: rsi_host::HostPaths,
    process: Arc<dyn rsi_process::DuplexProcess>,
    sandbox: Arc<dyn rsi_sandbox::Sandbox>,
    state: Mutex<State>,
    builds: Arc<tokio::sync::Semaphore>,
    tasks: TaskTracker,
    stop: CancellationToken,
}
impl std::fmt::Debug for PrivateInputs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrivateAcpInputs").finish_non_exhaustive()
    }
}
struct Binding {
    cwd: String,
    servers_sha256: Option<[u8; 32]>,
    pin: AgentCompositionPin,
    fiber: FiberHandle,
    mcp: Arc<rsi_mcp::McpService>,
}
#[derive(Default)]
struct State {
    roots: BTreeMap<SessionId, Root>,
    claims: Claims,
}

#[derive(Default)]
struct Root {
    closing: Option<watch::Sender<Result<(), Failure>>>,
    preparing: Option<CancellationToken>,
    // A staged binding stays private until acceptance. Taking it reserves the slot for retirement.
    binding: Option<Binding>,
}
impl Root {
    fn begin_close(&mut self) -> (Option<Binding>, watch::Receiver<Result<(), Failure>>) {
        if let Some(done) = &self.closing {
            return (None, done.subscribe());
        }
        let (done, wait) = watch::channel(Ok(()));
        self.closing = Some(done);
        if let Some(cancel) = &self.preparing {
            cancel.cancel();
            (None, wait)
        } else {
            (self.binding.take(), wait)
        }
    }
    fn finish(self, result: Result<(), Failure>) {
        if let Some(done) = self.closing {
            let _ = done.send(result);
        }
    }

    fn ready(&self) -> Option<&Binding> {
        if self.preparing.is_some() {
            None
        } else {
            self.binding.as_ref()
        }
    }
}

#[derive(Default)]
struct Claims(BTreeMap<SessionId, std::sync::Weak<()>>);
impl Claims {
    fn claim(&mut self, id: &SessionId, owner: &Arc<()>) -> Result<(), Failure> {
        if let Some(existing) = self.0.get(id).and_then(std::sync::Weak::upgrade) {
            return if Arc::ptr_eq(&existing, owner) {
                Ok(())
            } else {
                Err(Failure::Busy)
            };
        }
        rsi_counters::observe!(Budgets);
        if self.0.len() >= MAX_ROOTS {
            self.0.retain(|_, owner| owner.strong_count() != 0);
            rsi_counters::observe!(Budgets);
            if self.0.len() >= MAX_ROOTS {
                return Err(Failure::Busy);
            }
        }
        self.0.insert(id.clone(), Arc::downgrade(owner));
        Ok(())
    }
    fn release(&mut self, id: &SessionId, owner: &Arc<()>) {
        if self
            .0
            .get(id)
            .and_then(std::sync::Weak::upgrade)
            .is_some_and(|existing| Arc::ptr_eq(&existing, owner))
        {
            self.0.remove(id);
        }
    }
}

impl PrivateInputs {
    pub(crate) fn claim(&self, id: &SessionId, owner: &Arc<()>) -> Result<(), Failure> {
        rsi_counters::observe!(Locking);
        self.state
            .lock()
            .expect("private ACP inputs")
            .claims
            .claim(id, owner)
    }
    pub(crate) fn release_claim(&self, id: &SessionId, owner: &Arc<()>) {
        rsi_counters::observe!(Locking);
        self.state
            .lock()
            .expect("private ACP inputs")
            .claims
            .release(id, owner);
    }
    pub(crate) fn new(
        source: Arc<crate::integration_source::SeededSource>,
        context: Context,
        paths: rsi_host::HostPaths,
        process: Arc<dyn rsi_process::DuplexProcess>,
        sandbox: Arc<dyn rsi_sandbox::Sandbox>,
    ) -> Arc<Self> {
        Arc::new(Self {
            source,
            context,
            paths,
            process,
            sandbox,
            state: Mutex::new(State::default()),
            builds: Arc::new(tokio::sync::Semaphore::new(8)),
            tasks: TaskTracker::new(),
            stop: CancellationToken::new(),
        })
    }
    pub(crate) fn pin(
        &self,
        header: &SessionHeader,
        seed: Option<&AgentGenerationSeed>,
    ) -> rsi_agent_composition_protocol::Result<AgentCompositionPin> {
        let unavailable = || {
            AgentCompositionError::InvalidInput(
                "ACP Session inputs must be prepared again by its client".into(),
            )
        };
        if self.stop.is_cancelled() {
            return Err(AgentCompositionError::ShuttingDown);
        }
        let root = header
            .fork_origin()
            .map_or(header.session_id(), |origin| &origin.root_session_id);
        rsi_counters::observe!(Locking);
        let state = self.state.lock().expect("private ACP inputs");
        let binding = state
            .roots
            .get(root)
            .and_then(Root::ready)
            .ok_or_else(unavailable)?;
        if header.canonical_cwd() != binding.cwd || header.agent_preset_id().as_str() != PRESET {
            return Err(unavailable());
        }
        if !matches_seed(binding.pin.domains().baseline(), seed) {
            return Err(unavailable());
        }
        Ok(binding.pin.clone())
    }

    pub(crate) async fn prepare(
        self: &Arc<Self>,
        id: &SessionId,
        cwd: String,
        servers: Vec<schema::McpServer>,
        seed: Option<AgentGenerationSeed>,
    ) -> Result<(), Failure> {
        rsi_counters::observe!(Budgets);
        if cwd.len() > rsi_acp_protocol::MAX_CWD_BYTES {
            return Err(Failure::Parameters);
        }
        let servers_sha256 = server_digest(&servers)?;
        let (receive, accepted, cancel_on_drop) = {
            rsi_counters::observe!(Locking);
            let mut state = self.state.lock().expect("private ACP inputs");
            if self.stop.is_cancelled() {
                return Err(Failure::Backend);
            }
            if let Some(root) = state.roots.get(id) {
                let binding = root.ready().ok_or(Failure::Busy)?;
                return if binding.cwd == cwd
                    && binding.servers_sha256 == servers_sha256
                    && matches_seed(binding.pin.domains().baseline(), seed.as_ref())
                {
                    Ok(())
                } else {
                    Err(Failure::Parameters)
                };
            }
            rsi_counters::observe!(Budgets);
            if state.roots.len() >= MAX_ROOTS {
                return Err(Failure::Busy);
            }
            let permit = self
                .builds
                .clone()
                .try_acquire_owned()
                .map_err(|_| Failure::Busy)?;
            let cancellation = self.stop.child_token();
            let cancel_on_drop = cancellation.clone().drop_guard();
            let (response, receive) = oneshot::channel();
            let (accepted, acknowledgment) = oneshot::channel();
            state.roots.insert(
                id.clone(),
                Root {
                    preparing: Some(cancellation.clone()),
                    ..Root::default()
                },
            );
            let id = id.clone();
            let owner = self.clone();
            self.tasks.spawn(async move {
                let _permit = permit;
                let result = owner
                    .build(
                        &id,
                        cwd,
                        servers,
                        seed.as_ref(),
                        servers_sha256,
                        cancellation.clone(),
                    )
                    .await;
                owner
                    .publish(&id, result, cancellation, response, acknowledgment)
                    .await;
            });
            (receive, accepted, cancel_on_drop)
        };
        receive.await.map_err(|_| Failure::Backend)??;
        rsi_counters::observe!(Locking);
        let mut state = self.state.lock().expect("private ACP inputs");
        if cancel_on_drop.disarm().is_cancelled() {
            return Err(Failure::Backend);
        }
        accepted.send(()).map_err(|()| Failure::Backend)?;
        state.roots.get_mut(id).expect("reserved root").preparing = None;
        Ok(())
    }

    async fn publish(
        &self,
        id: &SessionId,
        result: Result<Binding, Failure>,
        cancellation: CancellationToken,
        response: oneshot::Sender<Result<(), Failure>>,
        acknowledgment: oneshot::Receiver<()>,
    ) {
        let binding = match result {
            Err(error) => {
                self.release_root(id, Ok(()));
                let _ = response.send(Err(error));
                return;
            }
            Ok(binding) if cancellation.is_cancelled() => {
                let _ = response.send(Err(Failure::Backend));
                binding
            }
            Ok(binding) => {
                rsi_counters::observe!(Locking, self.state.lock())
                    .expect("private ACP inputs")
                    .roots
                    .get_mut(id)
                    .expect("reserved root")
                    .binding = Some(binding);
                if response.send(Ok(())).is_ok() && accepted(acknowledgment, &cancellation).await {
                    return;
                }
                rsi_counters::observe!(Locking);
                self.state
                    .lock()
                    .expect("private ACP inputs")
                    .roots
                    .get_mut(id)
                    .expect("reserved root")
                    .binding
                    .take()
                    .expect("unaccepted binding")
            }
        };
        self.release_root(id, retire(binding).await);
    }

    fn release_root(&self, id: &SessionId, result: Result<(), Failure>) {
        rsi_counters::observe!(Locking);
        let root = self
            .state
            .lock()
            .expect("private ACP inputs")
            .roots
            .remove(id)
            .expect("reserved root");
        root.finish(result);
    }

    async fn build(
        &self,
        id: &SessionId,
        cwd: String,
        servers: Vec<schema::McpServer>,
        seed: Option<&AgentGenerationSeed>,
        servers_sha256: Option<[u8; 32]>,
        cancellation: CancellationToken,
    ) -> Result<Binding, Failure> {
        let (config, credentials) = configuration(id, &cwd, servers)?;
        let mcp = Arc::new(rsi_mcp::McpService::new_with_all_discovered_tools(
            Arc::new(credentials),
            self.process.clone(),
            self.sandbox.clone(),
        ));
        let result = async {
            if !config.servers.is_empty() {
                let ids = config
                    .servers
                    .iter()
                    .map(|server| server.id.clone())
                    .collect::<Vec<_>>();
                mcp.configure(config).await.map_err(|error| match error {
                    rsi_mcp::McpError::Protocol => Failure::Parameters,
                    _ => Failure::Backend,
                })?;
                for id in ids {
                    mcp.refresh(&id, None, cancellation.clone())
                        .await
                        .map_err(|_| Failure::Backend)?;
                }
            }
            let manifest = mcp.manifest_snapshot().map_err(|_| Failure::Backend)?;
            if let Some(seed) = seed
                && rsi_counters::observe!(
                    Verification,
                    seed.find(manifest.identity()) != Some(&manifest)
                )
            {
                return Err(Failure::Parameters);
            }
            self.compose(&mcp, manifest, seed).await
        }
        .await;
        match result {
            Ok((pin, fiber)) => Ok(Binding {
                cwd,
                servers_sha256,
                pin,
                fiber,
                mcp,
            }),
            Err(error) => {
                mcp.shutdown().await.map_err(|_| Failure::Backend)?;
                Err(error)
            }
        }
    }
    async fn compose(
        &self,
        mcp: &Arc<rsi_mcp::McpService>,
        manifest: rsi_agent_session_protocol::DomainSnapshot,
        seed: Option<&AgentGenerationSeed>,
    ) -> Result<(AgentCompositionPin, FiberHandle), Failure> {
        let source = self.source.private_snapshot(manifest)?;
        let preset = AgentPresetId::new(PRESET).expect("private preset identity");
        let presets = source
            .presets()
            .with_config(crate::agent_preset::shipped_preset_config(
                &self.paths,
                PRESET,
                &[PRESET],
            ))
            .map_err(|_| Failure::Backend)?;
        let snapshot = source
            .derive_private(
                presets,
                [ResolvedFactory::linked(
                    "rsi.mcp.tools",
                    "acp-private-1",
                    UpdateMode::RestartRequired,
                    Arc::new(rsi_mcp::McpToolsFactory::with_service(mcp.clone())),
                )],
                source
                    .generation_seed()
                    .map_err(|_| Failure::Backend)?
                    .clone(),
            )
            .map_err(|_| Failure::Backend)?;
        let (context, _) = self
            .context
            .clone()
            .isolate_local_fresh::<AgentCompositionContract>()
            .map_err(|_| Failure::Backend)?;
        let fiber = context
            .apply(
                ResolvedFactory::linked(
                    "rsi.acp.private-composition",
                    "1",
                    UpdateMode::RestartRequired,
                    Arc::new(AgentCompositionFactory::with_source(
                        Arc::new(snapshot),
                        rsi_meta_scope::ScopeRoot::new(128).map_err(|_| Failure::Backend)?,
                    )),
                ),
                serde_json::Value::Null,
            )
            .await
            .map_err(|_| Failure::Backend)?;
        let pin = match context.lookup_local::<AgentCompositionContract>() {
            Some(composition) => composition
                .pin(&preset, seed)
                .await
                .map_err(|_| Failure::Backend),
            None => Err(Failure::Backend),
        };
        match pin {
            Ok(pin) => Ok((pin, fiber)),
            Err(error) => {
                let _cleanup = fiber.dispose().await;
                Err(error)
            }
        }
    }
    pub(crate) async fn close(self: &Arc<Self>, id: &SessionId) -> Result<(), Failure> {
        let mut wait = {
            rsi_counters::observe!(Locking);
            let mut state = self.state.lock().expect("private ACP inputs");
            if self.stop.is_cancelled() {
                return Err(Failure::Backend);
            }
            let Some(root) = state.roots.get_mut(id) else {
                return Ok(());
            };
            let (binding, wait) = root.begin_close();
            if let Some(binding) = binding {
                let owner = self.clone();
                let id = id.clone();
                self.tasks.spawn(async move {
                    owner.release_root(&id, retire(binding).await);
                });
            }
            wait
        };
        wait.changed().await.map_err(|_| Failure::Backend)?;
        *wait.borrow()
    }
    pub(crate) async fn shutdown(&self) -> Result<(), Failure> {
        {
            rsi_counters::observe!(Locking);
            let _state = self.state.lock().expect("private ACP inputs");
            self.stop.cancel();
            self.tasks.close();
        }
        self.tasks.wait().await;
        let roots = std::mem::take(
            &mut rsi_counters::observe!(Locking, self.state.lock())
                .expect("private ACP inputs")
                .roots,
        );
        let mut clean = true;
        for root in roots.into_values() {
            let binding = root.binding.expect("all pending root tasks joined");
            clean &= retire(binding).await.is_ok();
        }
        if clean { Ok(()) } else { Err(Failure::Backend) }
    }
}
async fn accepted(
    mut acknowledgment: oneshot::Receiver<()>,
    cancellation: &CancellationToken,
) -> bool {
    tokio::select! {
        result=&mut acknowledgment => result.is_ok(),
        ()=cancellation.cancelled()=>{
            // Close rejects late sends but preserves acceptance that won the race.
            acknowledgment.close();
            acknowledgment.await.is_ok()
        }
    }
}

fn matches_seed(
    baseline: &[rsi_agent_session_protocol::DomainSnapshot],
    seed: Option<&AgentGenerationSeed>,
) -> bool {
    seed.is_none_or(|seed| {
        baseline
            .iter()
            .filter(|domain| {
                rsi_counters::observe!(Verification, domain.identity().id() == "rsi.mcp.manifest")
            })
            .all(|domain| {
                rsi_counters::observe!(Verification, seed.find(domain.identity()) == Some(domain))
            })
    })
}
async fn retire(binding: Binding) -> Result<(), Failure> {
    let Binding {
        pin, fiber, mcp, ..
    } = binding;
    drop(pin);
    let outcome = fiber.dispose().await;
    let settled = mcp.shutdown().await;
    if outcome.is_clean() && settled.is_ok() {
        Ok(())
    } else {
        Err(Failure::Backend)
    }
}

struct Secrets(BTreeMap<String, SecretValue>);
impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AcpEphemeralCredentials")
    }
}
#[async_trait::async_trait]
impl CredentialsResolve for Secrets {
    async fn resolve(
        &self,
        reference: &CredentialRef,
    ) -> rsi_credentials_protocol::Result<ResolvedCredential> {
        if reference.owner().as_str() != rsi_mcp::CREDENTIAL_OWNER {
            return Err(CredentialsError::NotConfigured(
                "ACP session credential".into(),
            ));
        }
        let secret = self
            .0
            .get(reference.slot())
            .cloned()
            .ok_or_else(|| CredentialsError::NotConfigured("ACP session credential".into()))?;
        Ok(ResolvedCredential {
            secret,
            source: CredentialSource::Environment {
                variable: "ACP_SESSION_ENV".into(),
            },
        })
    }
}
fn server_digest(servers: &[schema::McpServer]) -> Result<Option<[u8; 32]>, Failure> {
    rsi_counters::observe!(Fingerprinting);
    if servers.is_empty() {
        return Ok(None);
    }
    rsi_counters::observe!(Hashing);
    let mut hash = Sha256::new();
    rsi_counters::observe!(Serialization);
    serde_json::to_writer(&mut hash, servers).map_err(|_| Failure::Parameters)?;
    Ok(Some(hash.finalize().into()))
}

fn configuration(
    id: &SessionId,
    cwd: &str,
    servers: Vec<schema::McpServer>,
) -> Result<(rsi_mcp::McpConfig, Secrets), Failure> {
    let mut secrets = BTreeMap::new();
    let mut config = rsi_mcp::McpConfig {
        servers: Vec::with_capacity(servers.len()),
    };
    for server in servers {
        let schema::McpServer::Stdio(server) = server else {
            return Err(Failure::Parameters);
        };
        let mut environment = BTreeMap::new();
        for entry in server.env {
            if entry.value.is_empty() {
                environment.insert(
                    entry.name,
                    rsi_mcp::EnvironmentValue::Literal {
                        value: String::new(),
                    },
                );
                continue;
            }
            rsi_counters::observe!(Hashing);
            let digest = Sha256::new()
                .chain_update(id.as_str())
                .chain_update([0])
                .chain_update(&server.name)
                .chain_update([0])
                .chain_update(&entry.name)
                .finalize();
            let slot = format!("acp-{digest:x}");
            secrets.insert(
                slot.clone(),
                SecretValue::new(entry.value).map_err(|_| Failure::Parameters)?,
            );
            environment.insert(
                entry.name,
                rsi_mcp::EnvironmentValue::Credential {
                    reference: CredentialRef::new(rsi_mcp::CREDENTIAL_OWNER, slot)
                        .map_err(|_| Failure::Parameters)?,
                },
            );
        }
        config.servers.push(rsi_mcp::ServerConfig {
            resource_templates: false,
            id: server.name,
            enabled: true,
            tools: vec![],
            transport: rsi_mcp::TransportConfig::Stdio {
                program: server.command,
                arguments: server.args,
                cwd: cwd.into(),
                environment,
            },
        });
    }
    Ok((config, Secrets(secrets)))
}

#[cfg(test)]
mod claim_tests {
    use super::*;
    #[tokio::test]
    async fn closing_waiters_see_the_same_retirement_failure() {
        let cancel = CancellationToken::new();
        let mut root = Root {
            preparing: Some(cancel.clone()),
            ..Root::default()
        };
        let (_, mut first) = root.begin_close();
        let (_, mut second) = root.begin_close();
        assert!(cancel.is_cancelled());
        root.finish(Err(Failure::Backend));
        for wait in [&mut first, &mut second] {
            wait.changed().await.unwrap();
            assert_eq!(*wait.borrow(), Err(Failure::Backend));
        }
    }

    #[test]
    fn closing_an_unaccepted_root_does_not_wait_for_a_paused_caller() {
        use futures_util::FutureExt;
        let cancel = CancellationToken::new();
        let (caller, worker) = oneshot::channel();
        cancel.cancel();
        assert_eq!(accepted(worker, &cancel).now_or_never(), Some(false));
        assert!(caller.send(()).is_err());

        let (caller, worker) = oneshot::channel();
        caller.send(()).unwrap();
        assert_eq!(accepted(worker, &cancel).now_or_never(), Some(true));

        let (caller, worker) = oneshot::channel();
        drop(caller);
        assert_eq!(
            accepted(worker, &CancellationToken::new()).now_or_never(),
            Some(false)
        );
    }

    #[test]
    fn resident_server_identity_covers_private_fields_and_metadata() {
        let mut server = schema::McpServerStdio::new("fixture", std::env::current_exe().unwrap());
        server
            .env
            .push(schema::EnvVariable::new("SETTING", "first"));
        let digest = |s: &schema::McpServerStdio| {
            server_digest(&[schema::McpServer::Stdio(s.clone())]).unwrap()
        };
        assert_eq!(server_digest(&[]).unwrap(), None);
        let first = digest(&server);
        assert!(first.is_some());
        assert_eq!(first, digest(&server));
        server.env[0].value = "next".into();
        assert_ne!(first, digest(&server));
        server.env[0].value = "first".into();
        server.meta = Some(serde_json::Map::from_iter([("flag".into(), true.into())]));
        assert_ne!(first, digest(&server));
    }

    #[test]
    fn credential_slots_keep_the_exact_target_identity_without_exposing_values() {
        let id = SessionId::new("acp-private").unwrap();
        let mut server = schema::McpServerStdio::new("fixture", std::env::current_exe().unwrap());
        server
            .env
            .push(schema::EnvVariable::new("SETTING", "private-value"));
        server.env.push(schema::EnvVariable::new("EMPTY", ""));
        let (config, secrets) =
            configuration(&id, "/tmp", vec![schema::McpServer::Stdio(server)]).unwrap();
        let expected = format!(
            "acp-{}",
            hex::encode(Sha256::digest(b"acp-private\0fixture\0SETTING"))
        );
        assert_eq!(secrets.0.len(), 1);
        assert_eq!(secrets.0[&expected].expose_secret(), "private-value");
        let visible = serde_json::to_string(&config).unwrap();
        assert!(visible.contains(&expected));
        assert!(!visible.contains("private-value"));
    }

    #[test]
    fn private_manifest_equality_does_not_freeze_historical_output_declarations() {
        use rsi_agent_session_protocol::{DomainIdentity, DomainSnapshot, DomainStateValue};
        let snapshot = |id, value| {
            DomainSnapshot::new(
                DomainIdentity::new(id, 1).unwrap(),
                DomainStateValue::new(serde_json::json!(value)).unwrap(),
            )
        };
        let manifest = snapshot("rsi.mcp.manifest", "private MCP");
        let old =
            AgentGenerationSeed::new(vec![manifest.clone(), snapshot("rsi.tools.outputs", "old")])
                .unwrap();
        let current = [manifest, snapshot("rsi.tools.outputs", "new")];
        assert!(matches_seed(&current, Some(&old)));
        assert!(!matches_seed(
            &[snapshot("rsi.mcp.manifest", "changed MCP")],
            Some(&old)
        ));
    }
    #[test]
    fn abandoned_connection_releases_all_claims_before_capacity_admission() {
        let mut claims = Claims::default();
        let owner = Arc::new(());
        for index in 0..256 {
            claims
                .claim(&SessionId::new(format!("session-{index}")).unwrap(), &owner)
                .unwrap();
        }
        drop(owner);
        let successor = Arc::new(());
        claims
            .claim(&SessionId::new("new-session").unwrap(), &successor)
            .unwrap();
        assert_eq!(claims.0.len(), 1);
        claims
            .claim(&SessionId::new("session-0").unwrap(), &successor)
            .unwrap();
    }
    #[test]
    fn an_expired_claim_can_be_replaced_without_waiting_for_capacity() {
        let mut claims = Claims::default();
        let id = SessionId::new("abandoned").unwrap();
        claims.claim(&id, &Arc::new(())).unwrap();
        let owner = Arc::new(());
        claims.claim(&id, &owner).unwrap();
        assert!(matches!(
            claims.claim(&id, &Arc::new(())),
            Err(Failure::Busy)
        ));
    }
    #[test]
    fn one_editor_cannot_take_or_release_another_editors_session_resources() {
        let mut claims = Claims::default();
        let session = SessionId::new("shared-session").unwrap();
        let first = Arc::new(());
        let second = Arc::new(());
        claims.claim(&session, &first).unwrap();
        claims.claim(&session, &first).unwrap();
        assert!(matches!(
            claims.claim(&session, &second),
            Err(Failure::Busy)
        ));
        claims.release(&session, &second);
        assert!(matches!(
            claims.claim(&session, &second),
            Err(Failure::Busy)
        ));
        claims.release(&session, &first);
        claims.claim(&session, &second).unwrap();
    }
}
