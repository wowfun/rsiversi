//! Durable form-managed provider configurations, applied through an ordinary child Profile.
#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use futures_util::future::BoxFuture;
use rsi_api_protocol::{ApiError, ApiRegistrarContract, CallOrigin, Result};
use rsi_application::ScopedProfile;
use rsi_configuration_access::{
    ConfigurationAccess, ConfigurationAccessContract, ProviderCredentialWrite,
};
use rsi_configuration_api::{
    MAXIMUM_PROVIDER_DEPLOYMENTS, ManagedProvider, ProviderKeyOutcome, ProviderKind,
    ProviderRemoval, ProvidersSnapshot,
};
use rsi_credentials_protocol::{
    CredentialRef, CredentialsAdmin, CredentialsAdminContract, CredentialsError,
};
use rsi_host::{
    Host, HostBuilder, Profile, ProfileEntry, ProfileInput, ProfileProgram, ProfileUpdateHandle,
    ReloadOutcome,
};
use rsi_meta::{
    ActivationPlan, ConfigValue, Context, Execution, LocalContract, MetaError, PluginFactory,
    PreparedActivation, UpdateMode,
};
use rsi_storage_domain::storage_error;
use rsi_storage_domain::{Domain, DomainFacilityContract, DomainSpec, Schema};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use tokio_util::task::TaskTracker;

mod discovery;
mod endpoint;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct Document {
    revision: u64,
    #[serde(deserialize_with = "deserialize_deployments")]
    deployments: Arc<Vec<ManagedProvider>>,
}
const STORAGE_VERSION: u32 = 3;
fn deserialize_deployments<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Arc<Vec<ManagedProvider>>, D::Error> {
    let deployments = Vec::<ManagedProvider>::deserialize(deserializer)?;
    validate_deployments(&deployments).map_err(serde::de::Error::custom)?;
    Ok(Arc::new(deployments))
}
#[derive(Debug)]
struct State {
    document: Arc<Document>,
    applied: u64,
    applying: bool,
    diagnostic: Option<&'static str>,
    closed: bool,
}

enum Change {
    Replace(Vec<ManagedProvider>),
    Remove {
        deployment: String,
        remove_credential: bool,
    },
}

fn provider_key(entry: &ManagedProvider) -> Result<CredentialRef> {
    let slot = entry.config["credential"]["slot"]
        .as_str()
        .ok_or(ApiError::Unavailable)?;
    CredentialRef::new(entry.provider.owner(), slot).map_err(|_| ApiError::Unavailable)
}

#[derive(Debug)]
struct ProviderProfile {
    host: Arc<Host>,
    profile: ScopedProfile,
}
type ProviderUpdate = (ProfileUpdateHandle, ProfileInput);

/// One Host-owned durable desired document and its child Profile convergence.
#[derive(Debug)]
pub struct ManagedProviders {
    discovery: discovery::Discovery,
    credentials: Arc<dyn CredentialsAdmin>,
    domain: Domain,
    access: Arc<ConfigurationAccess>,
    parent: Context,
    state: Mutex<State>,
    writer: Arc<AsyncMutex<Option<ProviderProfile>>>,
    tasks: TaskTracker,
}
impl ManagedProviders {
    /// Reads desired and applied state without claiming provider connectivity.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned this owner's state lock.
    pub fn snapshot(&self, origin: &CallOrigin) -> Result<ProvidersSnapshot> {
        let _admission = self.access.admit(origin)?;
        self.admitted_snapshot()
    }
    fn admitted_snapshot(&self) -> Result<ProvidersSnapshot> {
        self.domain
            .ensure_available()
            .map_err(rsi_storage_domain::storage_error)?;
        let state = self.state.lock().expect("managed providers state poisoned");
        Ok(ProvidersSnapshot {
            desired_revision: state.document.revision.to_string(),
            applied_revision: state.applied.to_string(),
            deployments: state.document.deployments.clone(),
            applying: state.applying,
            diagnostic: state.diagnostic.map(str::to_owned),
        })
    }
    /// Admits one exact replacement; the owner retains execution if its waiter is lost.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned this owner's state lock.
    pub fn replace(
        self: &Arc<Self>,
        origin: &CallOrigin,
        expected: &str,
        deployments: Vec<ManagedProvider>,
    ) -> Result<BoxFuture<'static, Result<ProvidersSnapshot>>> {
        let update = self.change(origin, expected, Change::Replace(deployments))?;
        Ok(Box::pin(async move { Ok(update.await?.snapshot) }))
    }
    fn prepare_change(
        &self,
        change: Change,
        current: &[ManagedProvider],
    ) -> Result<(Vec<ManagedProvider>, Option<ProviderCredentialWrite>)> {
        match change {
            Change::Replace(deployments) => {
                validate_deployments(&deployments)?;
                Ok((deployments, None))
            }
            Change::Remove {
                deployment,
                remove_credential,
            } => {
                let index = current
                    .iter()
                    .position(|entry| entry.config["deployment"] == deployment)
                    .ok_or_else(|| ApiError::Invalid("unknown deployment".into()))?;
                let cleanup = if remove_credential {
                    let key = provider_key(&current[index])?;
                    Some(self.access.reserve_provider_credential(key)?)
                } else {
                    None
                };
                let deployments = current[..index]
                    .iter()
                    .chain(&current[index + 1..])
                    .cloned()
                    .collect();
                Ok((deployments, cleanup))
            }
        }
    }
    fn change(
        self: &Arc<Self>,
        origin: &CallOrigin,
        expected: &str,
        change: Change,
    ) -> Result<impl Future<Output = Result<ProviderRemoval>> + use<>> {
        self.domain
            .ensure_available()
            .map_err(rsi_storage_domain::storage_error)?;
        let expected = rsi_api_protocol::parse_decimal_u64(expected)
            .ok_or_else(|| ApiError::Invalid("invalid provider revision".into()))?;
        let lease = self.access.admit(origin)?;
        let state = self.state.lock().expect("managed providers state poisoned");
        if state.closed {
            return Err(ApiError::ShuttingDown);
        }
        if state.document.revision != expected {
            return Err(ApiError::Invalid(
                "provider revision conflict; refresh configuration".into(),
            ));
        }
        let writer = self
            .writer
            .clone()
            .try_lock_owned()
            .map_err(|_| ApiError::Capacity)?;
        let revision = expected
            .checked_add(1)
            .ok_or_else(|| ApiError::Invalid("provider revision exhausted".into()))?;
        let (deployments, cleanup) = self.prepare_change(change, &state.document.deployments)?;
        let document = Document {
            revision,
            deployments: Arc::new(deployments),
        };
        let owner = self.clone();
        let execution = self.parent.runtime().execution();
        let task = execution.spawn(self.tasks.track_future(async move {
            let (mut child, _lease) = (writer, lease);
            let input = owner.preflight(&mut child, &document).await?;
            let document = owner
                .domain
                .global::<Document>()
                .map_err(storage_error)?
                .set(document)
                .await
                .map_err(storage_error)?;
            {
                let mut state = owner
                    .state
                    .lock()
                    .expect("managed providers state poisoned");
                state.document = document;
                state.applying = true;
                state.diagnostic = None;
            }
            owner.converge(input).await;
            let snapshot = owner.admitted_snapshot()?;
            let credential = if let Some(write) = cleanup
                && snapshot.applied_revision == snapshot.desired_revision
                && !snapshot.deployments.iter().any(|entry| {
                    entry.provider.owner() == write.reference().owner().as_str()
                        && entry.config["credential"]["slot"] == write.reference().slot()
                }) {
                match owner.credentials.unset(write.reference()).await {
                    Ok(true) => ProviderKeyOutcome::Removed,
                    Ok(false) => ProviderKeyOutcome::Absent,
                    Err(CredentialsError::Store(_) | CredentialsError::InvalidInput(_)) => {
                        ProviderKeyOutcome::Failed
                    }
                    Err(_) => ProviderKeyOutcome::Unknown,
                }
            } else {
                ProviderKeyOutcome::Kept
            };
            Ok(ProviderRemoval {
                snapshot,
                credential,
            })
        }));
        drop(state);
        Ok(async move { task.await.map_err(|_| ApiError::OutcomeUnknown)? })
    }
    async fn preflight(
        &self,
        child: &mut Option<ProviderProfile>,
        document: &Document,
    ) -> Result<Option<ProviderUpdate>> {
        // An existing child must still withdraw its last deployment.
        if child.is_none() && document.deployments.is_empty() {
            return Ok(None);
        }
        let execution = self.parent.runtime().execution();
        let host = match child {
            Some(active) => active.host.clone(),
            None => Arc::new(catalog(execution.clone()).map_err(|_| ApiError::Unavailable)?),
        };
        let deployments = document.deployments.clone();
        let (host, input) = execution
            .prepare(move || {
                let input = host
                    .profile_input(program(&deployments))
                    .map_err(|_| ApiError::Invalid("invalid managed provider profile".into()))?;
                input
                    .preflight_linked(&BTreeSet::new(), |_, _| true)
                    .map_err(|_| {
                        ApiError::Invalid("provider configuration rejected by its factory".into())
                    })?;
                Ok::<_, ApiError>((host, input))
            })
            .await
            .map_err(|_| ApiError::Unavailable)??;
        let active = if let Some(active) = child {
            active
        } else {
            let empty = ProfileProgram::from_profile(Profile::default());
            let profile = ScopedProfile::start(&host, &self.parent, empty)
                .await
                .map_err(|_| ApiError::Unavailable)?;
            child.insert(ProviderProfile { host, profile })
        };
        Ok(Some((active.profile.updater(), input)))
    }
    async fn converge(&self, update: Option<ProviderUpdate>) {
        let diagnostic = match update {
            Some(update) => apply_routes(update).await.err(),
            None => None,
        };
        let mut state = self.state.lock().expect("managed providers state poisoned");
        state.applying = false;
        if diagnostic.is_none() {
            state.applied = state.document.revision;
        }
        state.diagnostic = diagnostic;
    }
    async fn close(&self) -> rsi_meta::CleanupReport {
        {
            let mut state = self.state.lock().expect("managed providers state poisoned");
            state.closed = true;
            self.discovery.close();
            self.tasks.close();
        }
        self.tasks.wait().await;
        self.domain.close().await;
        let child = self.writer.lock().await.take();
        match child {
            Some(active) => active.profile.shutdown().await,
            None => rsi_meta::CleanupReport::default(),
        }
    }
}
async fn apply_routes((updater, input): ProviderUpdate) -> std::result::Result<(), &'static str> {
    let outcome = match updater.submit(updater.input_revision(), input) {
        Ok(ticket) => ticket.wait().await,
        Err(error) => Err(error),
    };
    match outcome {
        Ok(ReloadOutcome::Applied(_) | ReloadOutcome::Unchanged(_)) => Ok(()),
        Ok(ReloadOutcome::RestartRequired(_)) => Err("Managed provider requires restart"),
        Ok(ReloadOutcome::Partial { .. }) => {
            Err("Provider changes applied partially; inspect current Models before retrying.")
        }
        Ok(ReloadOutcome::RolledBack { .. }) => {
            Err("Provider activation failed; previous routes restored. Check deployment conflicts.")
        }
        Ok(ReloadOutcome::Degraded { .. }) => {
            Err("Provider activation and recovery failed; inspect current Models before retrying.")
        }
        Err(_) => {
            Err("Provider application did not complete; refresh before making another change.")
        }
    }
}
fn validate_deployments(deployments: &[ManagedProvider]) -> Result<()> {
    if deployments.len() > MAXIMUM_PROVIDER_DEPLOYMENTS {
        return Err(ApiError::Invalid(format!(
            "managed providers exceed {MAXIMUM_PROVIDER_DEPLOYMENTS} deployments"
        )));
    }
    let mut names = BTreeSet::new();
    for deployment in deployments {
        let name = deployment
            .config
            .get("deployment")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| ApiError::Invalid("provider deployment name is required".into()))?;
        if !names.insert(name) {
            return Err(ApiError::Invalid("duplicate managed deployment".into()));
        }
        if deployment
            .config
            .pointer("/credential/owner")
            .and_then(serde_json::Value::as_str)
            != Some(deployment.provider.owner())
        {
            return Err(ApiError::Invalid(
                "managed credentials must belong to the selected provider".into(),
            ));
        }
    }
    Ok(())
}
fn program(deployments: &[ManagedProvider]) -> ProfileProgram {
    ProfileProgram::from_profile(Profile::new(deployments.iter().map(|definition| {
        ProfileEntry::new(
            format!(
                "managed.{}",
                definition.config["deployment"].as_str().unwrap_or_default()
            ),
            definition.provider.owner(),
            definition.config.clone(),
        )
    })))
}
/// The linked provider definitions available to standard and form-managed profiles.
#[must_use]
pub fn provider_factories() -> [(ProviderKind, Arc<dyn PluginFactory>); 5] {
    [
        (
            ProviderKind::Openai,
            Arc::new(rsi_ai_openai::OpenAiFactory::default()),
        ),
        (
            ProviderKind::OpenaiCompatible,
            Arc::new(rsi_ai_openai_compatible::OpenAiCompatibleFactory::default()),
        ),
        (
            ProviderKind::Deepseek,
            Arc::new(rsi_ai_deepseek::DeepSeekFactory::default()),
        ),
        (
            ProviderKind::Anthropic,
            Arc::new(rsi_ai_anthropic::AnthropicFactory::default()),
        ),
        (
            ProviderKind::Gemini,
            Arc::new(rsi_ai_gemini::GeminiFactory::default()),
        ),
    ]
}

fn catalog(execution: Execution) -> rsi_host::Result<Host> {
    let mut builder = HostBuilder::without_paths(std::env::consts::OS).execution(execution);
    for (kind, factory) in provider_factories() {
        builder.register_linked(
            kind.owner(),
            env!("CARGO_PKG_VERSION"),
            UpdateMode::Replayable,
            factory,
        )?;
    }
    builder.build()
}
/// Nominal management capability; it has no credential resolution authority.
#[derive(Debug)]
pub struct ManagedProvidersContract;
impl LocalContract for ManagedProvidersContract {
    const KEY: &'static str = "rsi.managed-providers";
    type Service = ManagedProviders;
}

/// Ordinary Host plugin with an explicit Storage backend.
#[derive(Clone, Debug, Default)]
pub struct ManagedProvidersFactory {
    transport: Option<Arc<dyn rsi_ai_transport::HttpTransport>>,
}
impl ManagedProvidersFactory {
    fn transport(&self) -> rsi_meta::Result<Arc<dyn rsi_ai_transport::HttpTransport>> {
        match &self.transport {
            Some(transport) => Ok(transport.clone()),
            None => Ok(Arc::new(
                rsi_ai_transport::ReqwestTransport::new().map_err(activation)?,
            )),
        }
    }
    /// Injects bounded HTTP transport for deterministic discovery tests and embedders.
    pub fn with_transport(transport: Arc<dyn rsi_ai_transport::HttpTransport>) -> Self {
        Self {
            transport: Some(transport),
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    backend: String,
}
#[async_trait]
impl PluginFactory for ManagedProvidersFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let input: Config = Config::deserialize(config).map_err(|_| {
            MetaError::InvalidInput("invalid managed provider owner configuration".into())
        })?;
        if input.backend.is_empty() || input.backend.len() > 256 {
            return Err(MetaError::InvalidInput(
                "invalid managed provider backend".into(),
            ));
        }
        let retained = size_of::<Config>() + input.backend.capacity();
        Ok(PreparedActivation::unchanged_with_state(input, retained)
            .requiring_local::<rsi_credentials_protocol::CredentialsResolveContract>()
            .requiring_local::<CredentialsAdminContract>()
            .requiring_local::<DomainFacilityContract>()
            .requiring_local::<ConfigurationAccessContract>()
            .requiring_local::<rsi_host::ProfileControlContract>()
            .requiring_local::<ApiRegistrarContract>()
            .requiring_local::<rsi_ai_provider::LanguageRegistrarContract>()
            .requiring_local::<rsi_ai_provider::ImageRegistrarContract>())
    }
    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let input = plan.take_state::<Config>()?;
        let domain = plan
            .local::<DomainFacilityContract>()?
            .open(
                domain_spec(input.backend),
                Schema::default().global::<Document>().map_err(activation)?,
            )
            .await
            .map_err(activation)?;
        let document = domain
            .global::<Document>()
            .map_err(activation)?
            .get()
            .map_err(activation)?
            .unwrap_or_default();
        let owner = Arc::new(ManagedProviders {
            credentials: plan.local::<CredentialsAdminContract>()?,
            discovery: discovery::Discovery::new(
                plan.local::<rsi_credentials_protocol::CredentialsResolveContract>()?,
                self.transport()?,
            ),
            domain,
            access: plan.local::<ConfigurationAccessContract>()?,
            parent: plan.context().clone(),
            state: Mutex::new(State {
                document: document.clone(),
                applied: 0,
                applying: true,
                diagnostic: None,
                closed: false,
            }),
            writer: Arc::new(AsyncMutex::new(None)),
            tasks: TaskTracker::new(),
        });
        {
            let mut child = owner.writer.lock().await;
            let update = owner
                .preflight(&mut child, &document)
                .await
                .map_err(activation)?;
            owner.converge(update).await;
        }
        // Register cleanup before fallible publication so partial activation also drains.
        let closing = owner.clone();
        plan.defer(
            "drain managed providers",
            Box::new(move || {
                Box::pin(async move {
                    let report = closing.close().await;
                    if report.is_clean() {
                        Ok(())
                    } else {
                        Err("managed provider cleanup failed".into())
                    }
                })
            }),
        )?;
        let registrations = endpoint::register(
            plan.local::<ApiRegistrarContract>()?.as_ref(),
            owner.clone(),
        )
        .map_err(activation)?;
        let supply = plan
            .context()
            .provide_local::<ManagedProvidersContract>(owner)?;
        plan.defer(
            "close managed provider API",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    futures_util::future::join_all(
                        registrations
                            .into_iter()
                            .map(rsi_api_protocol::ApiRegistration::close),
                    )
                    .await;
                    Ok(())
                })
            }),
        )
    }
}
fn activation(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}

fn domain_spec(backend: String) -> DomainSpec {
    DomainSpec {
        id: "rsi.managed-providers".into(),
        backend,
        version: STORAGE_VERSION,
        maximum_records: 1,
        maximum_bytes: 1024 * 1024,
        ..DomainSpec::default()
    }
}

#[cfg(test)]
rsi_persistence_testkit::payload_contract!(
    persistence, Document, STORAGE_VERSION,
    format!("tests/fixtures/persistence/global-v{STORAGE_VERSION}.json"),
    vec![Document::default(), Document { revision: 7, deployments: provider_factories().into_iter().enumerate().map(|(i, (provider, _))| ManagedProvider { provider, config: serde_json::json!({"deployment":format!("fixture-{i}"),"credential":{"owner":provider.owner(),"key":"synthetic-reference"},"models":["中","model"],"ordered":{"z":1,"a":2}}) }).collect::<Vec<_>>().into() }],
    |_: &std::path::Path, stored: u32| {
        let spec = domain_spec("memory".into());
        let descriptor = rsi_storage::UnitDescriptor::new(
            spec.id, spec.version, spec.compatible_versions, std::collections::BTreeMap::new(), true, spec.layout
        ).unwrap();
        assert!(matches!(
            descriptor.admit_version(stored),
            Err(rsi_storage::StorageError::DomainVersionMismatch { requested: STORAGE_VERSION, .. })
        ));
    }
);
