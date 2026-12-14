//! Private-file and captured-environment credential provider.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_credentials_protocol::{
    CredentialAvailability, CredentialRef, CredentialSource, CredentialStatus,
    CredentialStoreFailure, CredentialsAdmin, CredentialsAdminContract, CredentialsError,
    CredentialsResolve, CredentialsResolveContract, CredentialsStatus, CredentialsStatusContract,
    ResolvedCredential, Result, SecretValue, validate_environment_name,
};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast};

const DEFAULT_MAXIMUM_CONCURRENT_STORE_OPERATIONS: usize = 8;
const MAXIMUM_CONCURRENT_STORE_OPERATIONS: usize = 64;
const DEFAULT_RESOLUTION_TIMEOUT_MS: u64 = 30_000;
const MAXIMUM_RESOLUTION_TIMEOUT_MS: u64 = 5 * 60 * 1_000;

mod file;
pub use file::FileSecretStore;

/// Exact-reference secret-store seam used by the local provider.
pub trait SecretStore: fmt::Debug + Send + Sync + 'static {
    /// Reads one full owner/slot reference.
    fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>>;
    /// Returns one membership result per requested reference, in input order.
    fn presence(&self, references: &[CredentialRef]) -> Vec<Result<bool>> {
        references
            .iter()
            .map(|reference| self.get(reference).map(|value| value.is_some()))
            .collect()
    }
    /// Takes ownership of a replacement for this exact entry.
    fn set(&self, reference: &CredentialRef, secret: SecretValue) -> Result<()>;
    /// Deletes a stored entry, allowing environment fallback again.
    fn unset(&self, reference: &CredentialRef) -> Result<bool>;
    /// Safe bounded filesystem location, absent for non-file test stores.
    fn location(&self) -> Option<String> {
        None
    }
}

/// Non-secret mapping from one credential reference to an allowed variable.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentBinding {
    /// Exact credential address.
    pub reference: CredentialRef,
    /// Allowed startup variable name.
    pub variable: String,
}

/// Configuration accepted by [`CredentialsLocalFactory`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialsLocalConfig {
    /// Explicit environment fallback mapping.
    #[serde(default)]
    pub environment: Vec<EnvironmentBinding>,
    /// Maximum synchronous secret-store operations admitted concurrently.
    #[serde(default = "default_maximum_concurrent_store_operations")]
    pub maximum_concurrent_store_operations: usize,
    /// Per-waiter credential resolution deadline in milliseconds.
    #[serde(default = "default_resolution_timeout_ms")]
    pub resolution_timeout_ms: u64,
}

const fn default_maximum_concurrent_store_operations() -> usize {
    DEFAULT_MAXIMUM_CONCURRENT_STORE_OPERATIONS
}

const fn default_resolution_timeout_ms() -> u64 {
    DEFAULT_RESOLUTION_TIMEOUT_MS
}

impl CredentialsLocalConfig {
    fn validate(&self) -> Result<()> {
        if self.maximum_concurrent_store_operations == 0
            || self.maximum_concurrent_store_operations > MAXIMUM_CONCURRENT_STORE_OPERATIONS
        {
            return Err(CredentialsError::InvalidInput(format!(
                "maximum_concurrent_store_operations must be within 1..={MAXIMUM_CONCURRENT_STORE_OPERATIONS}"
            )));
        }
        if self.resolution_timeout_ms == 0
            || self.resolution_timeout_ms > MAXIMUM_RESOLUTION_TIMEOUT_MS
        {
            return Err(CredentialsError::InvalidInput(format!(
                "resolution_timeout_ms must be within 1..={MAXIMUM_RESOLUTION_TIMEOUT_MS}"
            )));
        }
        let mut references = HashSet::new();
        for binding in &self.environment {
            validate_environment_name(&binding.variable)?;
            if !references.insert(&binding.reference) {
                return Err(CredentialsError::InvalidInput(format!(
                    "duplicate environment binding for {}",
                    binding.reference.account()
                )));
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Service {
    store: Arc<dyn SecretStore>,
    environment: HashMap<CredentialRef, EnvironmentValue>,
    flights: Flights,
    admission: Arc<Semaphore>,
    resolution_timeout: Duration,
}

type ReadResult = Result<Option<Arc<SecretValue>>>;
type Flights = Arc<Mutex<HashMap<CredentialRef, broadcast::Sender<ReadResult>>>>;

#[derive(Debug)]
struct EnvironmentValue {
    variable: String,
    secret: SecretValue,
}

enum Effective<'a> {
    File(Arc<SecretValue>),
    Environment(&'a EnvironmentValue),
}

impl Effective<'_> {
    fn source(&self) -> CredentialSource {
        match self {
            Self::File(_) => CredentialSource::File,
            Self::Environment(value) => CredentialSource::Environment {
                variable: value.variable.clone(),
            },
        }
    }
}

#[async_trait]
impl CredentialsResolve for Service {
    async fn resolve(&self, reference: &CredentialRef) -> Result<ResolvedCredential> {
        let value = self
            .lookup(reference)
            .await?
            .ok_or_else(|| CredentialsError::NotConfigured(reference.account()))?;
        Ok(ResolvedCredential {
            source: value.source(),
            secret: match value {
                Effective::File(secret) => Arc::unwrap_or_clone(secret),
                Effective::Environment(value) => value.secret.clone(),
            },
        })
    }
}

#[async_trait]
impl CredentialsStatus for Service {
    async fn status(&self, reference: &CredentialRef) -> Result<CredentialStatus> {
        let value = self.lookup(reference).await;
        self.redacted(value.map(|value| value.map(|v| v.source())))
    }

    async fn statuses(&self, references: Vec<CredentialRef>) -> Result<Vec<CredentialStatus>> {
        let count = references.len();
        match references.as_slice() {
            [] => return Ok(Vec::new()),
            [one] => return Ok(vec![self.status(one).await?]),
            _ => {}
        }
        let read = async {
            let permit = self.admit().await;
            let store = Arc::clone(&self.store);
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let presence = store.presence(&references);
                (references, presence)
            })
            .await
        };
        let failed = |reason| {
            self.redacted(Err(CredentialsError::Store(reason)))
                .map(|status| vec![status; count])
        };
        let (references, presence) = match tokio::time::timeout(self.resolution_timeout, read).await
        {
            Ok(Ok(rows)) => rows,
            Ok(Err(_)) => return failed(CredentialStoreFailure::Io),
            Err(_) => return failed(CredentialStoreFailure::Timeout),
        };
        references
            .iter()
            .zip(presence)
            .map(|(reference, result)| {
                self.redacted(result.map(|stored| {
                    if stored {
                        Some(CredentialSource::File)
                    } else {
                        self.environment
                            .get(reference)
                            .map(|e| Effective::Environment(e).source())
                    }
                }))
            })
            .collect()
    }
}

impl Service {
    fn redacted(&self, source: Result<Option<CredentialSource>>) -> Result<CredentialStatus> {
        let availability = match source {
            Ok(Some(source)) => CredentialAvailability::Configured { source },
            Ok(None) | Err(CredentialsError::NotConfigured(_)) => CredentialAvailability::Missing,
            Err(CredentialsError::Store(reason)) => CredentialAvailability::Unavailable { reason },
            Err(CredentialsError::Timeout(_)) => CredentialAvailability::Unavailable {
                reason: CredentialStoreFailure::Timeout,
            },
            Err(error) => return Err(error),
        };
        let editable = !matches!(availability, CredentialAvailability::Unavailable { .. });
        Ok(CredentialStatus {
            availability,
            editable,
            store_path: self.store.location(),
        })
    }

    async fn lookup(&self, reference: &CredentialRef) -> Result<Option<Effective<'_>>> {
        let stored = tokio::time::timeout(self.resolution_timeout, self.read(reference))
            .await
            .map_err(|_| CredentialsError::Timeout(reference.account()))??;
        Ok(match stored {
            Some(secret) => Some(Effective::File(secret)),
            None => self.environment.get(reference).map(Effective::Environment),
        })
    }

    async fn admit(&self) -> OwnedSemaphorePermit {
        Arc::clone(&self.admission)
            .acquire_owned()
            .await
            .expect("the provider never closes admission")
    }

    async fn read(&self, reference: &CredentialRef) -> ReadResult {
        self.subscribe(reference)
            .await
            .recv()
            .await
            .map_err(|_| CredentialsError::Store(CredentialStoreFailure::Io))?
    }

    async fn subscribe(&self, reference: &CredentialRef) -> broadcast::Receiver<ReadResult> {
        let mut admitted = None;
        let (permit, sender, receiver) = loop {
            {
                let mut flights = self
                    .flights
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(flight) = flights.get(reference) {
                    return flight.subscribe();
                }
                if let Some(slot) =
                    admitted.or_else(|| Arc::clone(&self.admission).try_acquire_owned().ok())
                {
                    let (sender, receiver) = broadcast::channel(1);
                    flights.insert(reference.clone(), sender.clone());
                    break (slot, sender, receiver);
                }
            }
            // Recheck the map after waiting without its lock.
            admitted = Some(self.admit().await);
        };
        let operation = Operation {
            reference: reference.clone(),
            flights: Arc::clone(&self.flights),
            read: Some(sender.clone()),
            _permit: permit,
        };
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || {
            let stored = store
                .get(&operation.reference)
                .map(|entry| entry.map(Arc::new));
            // Retire before publishing so a subscriber cannot miss the only result.
            drop(operation);
            let _ = sender.send(stored);
        });
        receiver
    }

    async fn write<T: Send + 'static>(
        &self,
        reference: &CredentialRef,
        change: impl FnOnce(&dyn SecretStore, &CredentialRef) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let operation = Operation {
            _permit: self.admit().await,
            reference: reference.clone(),
            flights: Arc::clone(&self.flights),
            read: None,
        };
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || change(store.as_ref(), &operation.reference))
            .await
            .map_err(|_| CredentialsError::OutcomeUnknown)?
    }
}

// A write retires any older lookup. A reader only retires its own channel,
// even if the backend panics or finishes after a replacement read.
struct Operation {
    reference: CredentialRef,
    flights: Flights,
    read: Option<broadcast::Sender<ReadResult>>,
    _permit: OwnedSemaphorePermit,
}

impl Drop for Operation {
    fn drop(&mut self) {
        let mut flights = self
            .flights
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.read.as_ref().is_none_or(|read| {
            flights
                .get(&self.reference)
                .is_some_and(|current| current.same_channel(read))
        }) {
            flights.remove(&self.reference);
        }
    }
}

#[async_trait]
impl CredentialsAdmin for Service {
    async fn set(&self, reference: &CredentialRef, secret: SecretValue) -> Result<()> {
        self.write(reference, move |store, key| store.set(key, secret))
            .await
    }

    async fn unset(&self, reference: &CredentialRef) -> Result<bool> {
        self.write(reference, SecretStore::unset).await
    }
}

/// Ordinary plugin factory for the local credentials provider.
#[derive(Clone, Debug)]
pub struct CredentialsLocalFactory {
    store: Arc<dyn SecretStore>,
    captured_environment: BTreeMap<String, SecretValue>,
}

impl CredentialsLocalFactory {
    /// Creates a provider with an explicit store and captured environment.
    pub fn with_store(
        store: Arc<dyn SecretStore>,
        captured_environment: BTreeMap<String, SecretValue>,
    ) -> Self {
        Self {
            store,
            captured_environment,
        }
    }
}

#[async_trait]
impl PluginFactory for CredentialsLocalFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config: CredentialsLocalConfig = serde_json::from_value(desired.clone())
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        config
            .validate()
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        let retained = config
            .environment
            .iter()
            .map(|binding| {
                binding.reference.owner().as_str().len()
                    + 1
                    + binding.reference.slot().len()
                    + binding.variable.len()
            })
            .sum::<usize>();
        Ok(PreparedActivation::with_state(
            desired.clone(),
            config,
            retained,
        ))
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config = plan.take_state::<CredentialsLocalConfig>()?;
        let mut environment = HashMap::new();
        for binding in config.environment {
            if let Some(secret) = self.captured_environment.get(&binding.variable) {
                environment.insert(
                    binding.reference,
                    EnvironmentValue {
                        variable: binding.variable,
                        secret: secret.clone(),
                    },
                );
            }
        }
        let service = Arc::new(Service {
            store: Arc::clone(&self.store),
            environment,
            flights: Arc::new(Mutex::new(HashMap::new())),
            admission: Arc::new(Semaphore::new(config.maximum_concurrent_store_operations)),
            resolution_timeout: Duration::from_millis(config.resolution_timeout_ms),
        });
        let resolve: Arc<dyn CredentialsResolve> = service.clone();
        let admin: Arc<dyn CredentialsAdmin> = service.clone();
        let status: Arc<dyn CredentialsStatus> = service;
        let resolve_supply = plan
            .context()
            .provide_local::<CredentialsResolveContract>(resolve)?;
        let admin_supply = plan
            .context()
            .provide_local::<CredentialsAdminContract>(admin)?;
        let status_supply = plan
            .context()
            .provide_local::<CredentialsStatusContract>(status)?;
        plan.defer(
            "withdraw local credential services",
            Box::new(move || {
                Box::pin(async move {
                    drop(status_supply);
                    drop(admin_supply);
                    drop(resolve_supply);
                    Ok(())
                })
            }),
        )
    }
}

/// Memory store used to inject deterministic local-provider tests.
#[derive(Debug, Default)]
pub struct MemorySecretStore {
    values: Mutex<HashMap<CredentialRef, SecretValue>>,
}

impl SecretStore for MemorySecretStore {
    fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>> {
        Ok(self
            .values
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(reference)
            .cloned())
    }

    fn presence(&self, references: &[CredentialRef]) -> Vec<Result<bool>> {
        let values = self
            .values
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        references
            .iter()
            .map(|key| Ok(values.contains_key(key)))
            .collect()
    }

    fn set(&self, reference: &CredentialRef, secret: SecretValue) -> Result<()> {
        self.values
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(reference.clone(), secret);
        Ok(())
    }

    fn unset(&self, reference: &CredentialRef) -> Result<bool> {
        Ok(self
            .values
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(reference)
            .is_some())
    }
}
