use arrayvec::ArrayString;
use async_trait::async_trait;
use rsi_api_protocol::{
    ApiError, AuthenticatedDevice, DeviceAdministration, DeviceAuthentication, DeviceId,
    DeviceRecord, EndpointId, RegisteredDevice, Result,
};
use rsi_credentials_protocol::SecretValue;
use rsi_meta::Execution;
use rsi_storage_domain::storage_error;
use rsi_storage_domain::{Domain, DomainFacility, DomainSpec, Schema};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

const MAX_DEVICES: usize = 64;
const STORAGE_VERSION: u32 = 2;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct StoredDevice {
    record: DeviceRecord,
    #[cfg_attr(test, schemars(with = "String"))]
    token_hash: ArrayString<64>,
    #[serde(default)]
    credential_retired: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    managed: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct Durable {
    endpoint: EndpointId,
    #[serde(deserialize_with = "deserialize_devices")]
    devices: Vec<StoredDevice>,
}

impl Durable {
    // An index at the end appends. No replacement removes the indexed registration.
    fn replacing(&self, index: usize, replacement: Option<StoredDevice>) -> Self {
        let (prefix, tail) = self.devices.split_at(index);
        let devices = prefix
            .iter()
            .cloned()
            .chain(replacement)
            .chain(tail.iter().skip(1).cloned())
            .collect();
        Self {
            endpoint: self.endpoint.clone(),
            devices,
        }
    }
}

#[derive(Debug)]
struct State {
    durable: Arc<Durable>,
    leases: BTreeMap<DeviceId, CancellationToken>,
    retired: bool,
}
#[derive(Debug)]
struct Inner {
    domain: Domain,
    state: Mutex<State>,
    commit: Arc<AsyncMutex<()>>,
}

impl Inner {
    fn admitted(&self) -> Result<MutexGuard<'_, State>> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.retired {
            return Err(ApiError::ShuttingDown);
        }
        self.domain.ensure_available().map_err(storage_error)?;
        Ok(state)
    }

    async fn begin_write(&self) -> Result<(OwnedMutexGuard<()>, Arc<Durable>)> {
        let writer = if let Ok(guard) = self.commit.clone().try_lock_owned() {
            guard
        } else {
            // Reject retired calls even while an older writer drains.
            drop(self.admitted()?);
            self.commit.clone().lock_owned().await
        };
        Ok((writer, self.admitted()?.durable.clone()))
    }
}

/// One exclusive deployment authentication generation over an explicit durable domain.
#[derive(Clone, Debug)]
pub struct DeviceRegistry {
    execution: Execution,
    inner: Arc<Inner>,
}

impl DeviceRegistry {
    /// Loads this owner's typed global from an explicitly selected backend.
    /// The caller retains exclusive deployment write authority for this lifetime.
    pub async fn open(
        execution: Execution,
        facility: &dyn DomainFacility,
        backend: &str,
        endpoint: EndpointId,
    ) -> Result<Self> {
        let domain = facility
            .open(
                DomainSpec {
                    id: "rsi.api.devices".into(),
                    backend: backend.into(),
                    version: STORAGE_VERSION,
                    maximum_records: 1,
                    maximum_bytes: 64 * 1024,
                    ..DomainSpec::default()
                },
                Schema::default()
                    .global::<Durable>()
                    .map_err(storage_error)?,
            )
            .await
            .map_err(storage_error)?;
        let global = domain.global::<Durable>().map_err(storage_error)?;
        let durable = if let Some(durable) = global.get().map_err(storage_error)? {
            if durable.endpoint != endpoint {
                return Err(ApiError::Invalid(
                    "device domain deployment identity differs".into(),
                ));
            }
            durable
        } else {
            global
                .set(Durable {
                    endpoint,
                    devices: Vec::new(),
                })
                .await
                .map_err(storage_error)?
        };
        let mut leases = BTreeMap::new();
        for device in &durable.devices {
            if !device.credential_retired {
                leases.insert(device.record.id.clone(), CancellationToken::new());
            }
        }
        Ok(Self {
            execution,
            inner: Arc::new(Inner {
                domain,
                state: Mutex::new(State {
                    durable,
                    leases,
                    retired: false,
                }),
                commit: Arc::new(AsyncMutex::new(())),
            }),
        })
    }

    /// Fences access and escaped read leases before awaiting owned publication.
    pub async fn close(&self) {
        let leases = {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.retired = true;
            std::mem::take(&mut state.leases)
        };
        for lease in leases.into_values() {
            lease.cancel();
        }
        let _commit = self.inner.commit.lock().await;
        self.inner.domain.close().await;
    }
}

impl DeviceAuthentication for DeviceRegistry {
    fn authenticate(&self, token: &SecretValue) -> Result<AuthenticatedDevice> {
        let state = self.inner.admitted()?;
        let hash = token_hash(&state.durable.endpoint, token)?;
        let device = state
            .durable
            .devices
            .iter()
            .find(|device| !device.credential_retired && device.token_hash == hash)
            .ok_or(ApiError::Unauthorized)?;
        Ok(AuthenticatedDevice {
            id: device.record.id.clone(),
            revoked: state.leases[&device.record.id].clone(),
        })
    }
}

#[async_trait]
impl DeviceAdministration for DeviceRegistry {
    async fn register(&self, label: &str) -> Result<RegisteredDevice> {
        self.issue(None, label, Rotation::Any).await
    }

    async fn rotate_managed(&self, slot: &str, label: &str) -> Result<RegisteredDevice> {
        validate_slot(slot)?;
        self.issue(Some(slot), label, Rotation::Any).await
    }

    fn managed_device(&self, slot: &str) -> Result<Option<DeviceId>> {
        validate_slot(slot)?;
        let state = self.inner.admitted()?;
        Ok(state
            .durable
            .devices
            .iter()
            .find(|device| device.managed.as_deref() == Some(slot))
            .map(|device| device.record.id.clone()))
    }
    async fn rotate_managed_if(
        &self,
        slot: &str,
        label: &str,
        expected: Option<&DeviceId>,
    ) -> Result<RegisteredDevice> {
        validate_slot(slot)?;
        self.issue(Some(slot), label, Rotation::Matching(expected))
            .await
    }

    async fn revoke(&self, id: &DeviceId) -> Result<bool> {
        self.revoke_matching(id, None).await
    }
    async fn revoke_credential(&self, device: &RegisteredDevice) -> Result<bool> {
        self.revoke_matching(&device.record.id, Some(&device.token))
            .await
    }

    fn contains(&self, id: &DeviceId) -> Result<bool> {
        let state = self.inner.admitted()?;
        Ok(state
            .durable
            .devices
            .iter()
            .any(|device| &device.record.id == id))
    }

    fn list(&self, omit_slot: Option<&str>) -> Result<Vec<DeviceRecord>> {
        if let Some(slot) = omit_slot {
            validate_slot(slot)?;
        }
        let state = self.inner.admitted()?;
        let devices = &state.durable.devices;
        let mut records = Vec::with_capacity(devices.len());
        for device in devices {
            if omit_slot.is_none() || device.managed.as_deref() != omit_slot {
                records.push(device.record.clone());
            }
        }
        Ok(records)
    }
}

enum Rotation<'a> {
    Any,
    Matching(Option<&'a DeviceId>),
}

impl DeviceRegistry {
    async fn revoke_matching(&self, id: &DeviceId, token: Option<&SecretValue>) -> Result<bool> {
        let (commit, current) = self.inner.begin_write().await?;
        let expected = token
            .map(|token| token_hash(&current.endpoint, token))
            .transpose()?;
        let Some(index) = current.devices.iter().position(|device| {
            &device.record.id == id
                && expected
                    .as_ref()
                    .is_none_or(|hash| !device.credential_retired && hash == &device.token_hash)
        }) else {
            return Ok(false);
        };
        let previous = &current.devices[index];
        let retained = (expected.is_some() && previous.managed.is_some()).then(|| StoredDevice {
            credential_retired: true,
            ..previous.clone()
        });
        let durable = current.replacing(index, retained);
        let id = id.clone();
        let inner = self.inner.clone();
        self.execution
            .spawn(async move {
                let _commit = commit;
                let durable = publish(&inner.domain, durable).await?;
                let lease = {
                    let mut state = inner
                        .state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    state.durable = durable;
                    state.leases.remove(&id)
                };
                if let Some(lease) = lease {
                    lease.cancel();
                }
                Ok(true)
            })
            .await
            .map_err(|_| ApiError::Backend("device revocation task failed".into()))?
    }

    async fn issue(
        &self,
        managed: Option<&str>,
        label: &str,
        rotation: Rotation<'_>,
    ) -> Result<RegisteredDevice> {
        DeviceRecord::validate_label(label)?;
        let (commit, current) = self.inner.begin_write().await?;
        let existing = managed.and_then(|slot| {
            current
                .devices
                .iter()
                .position(|device| device.managed.as_deref() == Some(slot))
        });
        if existing.is_none() && current.devices.len() == MAX_DEVICES {
            return Err(ApiError::Capacity);
        }
        if let Rotation::Matching(expected) = rotation
            && existing.map(|index| &current.devices[index].record.id) != expected
        {
            return Err(ApiError::Invalid(
                "managed device slot changed before credential rotation".into(),
            ));
        }
        let mut entropy = Zeroizing::new([0; 32]);
        getrandom::fill(entropy.as_mut())
            .map_err(|_| ApiError::Backend("OS entropy failed".into()))?;
        let token = SecretValue::new(hex::encode(entropy.as_ref()))
            .map_err(|_| ApiError::Backend("token construction failed".into()))?;
        let record = DeviceRecord {
            id: match existing {
                Some(index) => current.devices[index].record.id.clone(),
                None => DeviceId::generate()?,
            },
            label: label.into(),
        };
        let token_hash = verifier(&current.endpoint, token.expose_secret());
        if current.devices.iter().any(|other| {
            other.token_hash == token_hash || (existing.is_none() && other.record.id == record.id)
        }) {
            return Err(ApiError::Backend("device credential collision".into()));
        }
        let stored = StoredDevice {
            record: record.clone(),
            token_hash,
            credential_retired: false,
            managed: managed.map(str::to_owned),
        };
        let durable = current.replacing(existing.unwrap_or(current.devices.len()), Some(stored));
        let inner = self.inner.clone();
        self.execution
            .spawn(async move {
                let _commit = commit;
                let durable = publish(&inner.domain, durable).await?;
                let previous = {
                    let mut state = inner
                        .state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    state.durable = durable;
                    if state.retired {
                        None
                    } else {
                        state
                            .leases
                            .insert(record.id.clone(), CancellationToken::new())
                    }
                };
                if let Some(previous) = previous {
                    previous.cancel();
                }
                Ok(RegisteredDevice { record, token })
            })
            .await
            .map_err(|_| ApiError::Backend("device registration task failed".into()))?
    }
}

fn validate_slot(slot: &str) -> Result<()> {
    if slot.is_empty()
        || slot.len() > 64
        || !slot
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(ApiError::Invalid("invalid managed device slot".into()));
    }
    Ok(())
}

fn canonical_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn verifier(endpoint: &EndpointId, secret: &str) -> ArrayString<64> {
    let mut hash = Sha256::new();
    hash.update(b"rsi.api.device-token.v1\0");
    hash.update(endpoint.as_str());
    hash.update(secret);
    let mut encoded = [0; 64];
    hex::encode_to_slice(hash.finalize(), &mut encoded).expect("two hexadecimal digits per byte");
    ArrayString::from_byte_string(&encoded).expect("hexadecimal is ASCII")
}

fn token_hash(endpoint: &EndpointId, token: &SecretValue) -> Result<ArrayString<64>> {
    let secret = token.expose_secret();
    if !canonical_hex(secret) {
        return Err(ApiError::Unauthorized);
    }
    Ok(verifier(endpoint, secret))
}

fn deserialize_devices<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<StoredDevice>, D::Error> {
    let devices = Vec::<StoredDevice>::deserialize(deserializer)?;
    validate_devices(&devices).map_err(serde::de::Error::custom)?;
    Ok(devices)
}
fn validate_devices(devices: &[StoredDevice]) -> Result<()> {
    if devices.len() > MAX_DEVICES {
        return Err(ApiError::Invalid(
            "device domain capacity is invalid".into(),
        ));
    }
    let mut ids = BTreeSet::new();
    let mut hashes = BTreeSet::new();
    let mut slots = BTreeSet::new();
    for device in devices {
        DeviceRecord::validate_label(&device.record.label)?;
        if let Some(slot) = &device.managed {
            validate_slot(slot)?;
            if !slots.insert(slot) {
                return Err(ApiError::Invalid("duplicate managed device slot".into()));
            }
        }
        if (device.credential_retired && device.managed.is_none())
            || !ids.insert(&device.record.id)
            || !hashes.insert(&device.token_hash)
            || !canonical_hex(&device.token_hash)
        {
            return Err(ApiError::Invalid(
                "device domain has invalid or duplicate identities".into(),
            ));
        }
    }
    Ok(())
}

async fn publish(domain: &Domain, durable: Durable) -> Result<Arc<Durable>> {
    domain
        .global::<Durable>()
        .map_err(storage_error)?
        .set(durable)
        .await
        .map_err(storage_error)
}

#[cfg(test)]
rsi_persistence_testkit::payload_contract!(
    persistence,
    Durable,
    STORAGE_VERSION,
    format!("tests/fixtures/persistence/global-v{STORAGE_VERSION}.json"),
    vec![
        Durable {
            endpoint: EndpointId::from_bytes([1; 16]),
            devices: vec![],
        },
        Durable {
            endpoint: EndpointId::from_bytes([1; 16]),
            devices: vec![
                StoredDevice {
                    record: DeviceRecord {
                        id: DeviceId::from_bytes([2; 16]),
                        label: "fixture 中🦀".into(),
                    },
                    token_hash: ArrayString::from(&"a".repeat(64)).unwrap(),
                    credential_retired: false,
                    managed: None,
                },
                StoredDevice {
                    record: DeviceRecord {
                        id: DeviceId::from_bytes([3; 16]),
                        label: "retired fixture".into(),
                    },
                    token_hash: ArrayString::from(&"b".repeat(64)).unwrap(),
                    credential_retired: true,
                    managed: Some("web".into()),
                },
            ],
        },
    ]
);
