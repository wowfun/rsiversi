//! Durable host-local Workspace registry plugin.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_api_protocol::{ApiError, CallOrigin};
use rsi_execution::{ExecutionOperation, ExecutionResolver, ExecutionResolverContract};
use rsi_meta::{
    ActivationPlan, ConfigValue, Execution, LocalService, MetaError, PluginFactory,
    PreparedActivation,
};
use rsi_storage::StorageError;
use rsi_storage_domain::{Domain, DomainFacilityContract, DomainSpec, Schema};
use rsi_workspace_protocol::{DefaultWorkspacePolicy, WorkspaceIngress, WorkspaceIngressContract};
use rsi_workspace_protocol::{
    ExecutionCoordinates, ExecutionLocation, MAXIMUM_REGISTERED_WORKSPACES,
    MAXIMUM_WORKSPACE_FOLDERS, MAXIMUM_WORKSPACES_PER_PAGE, Result, WorkspaceCursor,
    WorkspaceDisplayOrder, WorkspaceError, WorkspaceId, WorkspaceKey, WorkspacePage,
    WorkspaceRecord, WorkspaceRegistry, WorkspaceRegistryContract, WorkspaceStatus,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::{Mutex, RwLock};

const DOMAIN_ID: &str = "rsi.workspace";
/// Current durable Workspace registry format.
pub const WORKSPACE_STORAGE_VERSION: u32 = 8;
const RECORDS: &str = "records";
const MAXIMUM_WORKSPACES: usize = MAXIMUM_REGISTERED_WORKSPACES;
const MAXIMUM_WORKSPACE_DOMAIN_BYTES: usize = 128 * 1024 * 1024;

/// Configuration accepted by [`WorkspaceFactory`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceConfig {
    /// Exact non-session storage backend route.
    pub backend: String,
}

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(Clone, schemars::JsonSchema))]
struct DurableWorkspaceRecord {
    order: u64,
    #[serde(deserialize_with = "deserialize_record")]
    record: WorkspaceRecord,
}

fn deserialize_record<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<WorkspaceRecord, D::Error> {
    let record = WorkspaceRecord::deserialize(deserializer)?;
    record.validate().map_err(serde::de::Error::custom)?;
    Ok(record)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct Allocation {
    high_water: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default_order: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    display_order: Arc<Vec<u64>>,
}

#[derive(Debug, Default)]
struct RegistryData {
    allocation: Allocation,
    by_order: BTreeMap<u64, Arc<DurableWorkspaceRecord>>,
    by_id: BTreeMap<WorkspaceId, Arc<DurableWorkspaceRecord>>,
    coordinates: BTreeMap<WorkspaceKey, u64>,
}

impl RegistryData {
    fn eligible_for_default(&self) -> bool {
        self.allocation.default_order.is_none() && self.by_order.is_empty()
    }

    fn default_record(&self) -> Option<WorkspaceRecord> {
        let registration = self.by_order.get(&self.allocation.default_order?)?;
        Some(registration.record.clone())
    }

    // On load, both identity and position must be vacant.
    fn index(&mut self, registration: Arc<DurableWorkspaceRecord>) -> bool {
        let order = self
            .by_order
            .insert(registration.order, Arc::clone(&registration));
        let id = self
            .by_id
            .insert(registration.record.id.clone(), registration);
        order.is_none() && id.is_none()
    }

    fn registration(&self, id: &WorkspaceId) -> Result<(u64, &WorkspaceRecord)> {
        self.by_id
            .get(id)
            .map(|item| (item.order, &item.record))
            .ok_or_else(|| WorkspaceError::Unknown(id.clone()))
    }

    fn at(&self, key: &WorkspaceKey) -> Option<&WorkspaceRecord> {
        self.coordinates
            .get(key)
            .map(|order| &self.by_order[order].record)
    }
}

#[derive(Clone, Debug)]
struct Service {
    installation_root: Option<Arc<Path>>,
    context: rsi_meta::Context,
    resolver: Arc<dyn ExecutionResolver>,
    origin: CallOrigin,
    domain: Domain,
    state: Arc<RwLock<RegistryData>>,
    revision: tokio::sync::watch::Sender<u64>,
    commit: Arc<Mutex<()>>,
    execution: Execution,
    closed: Arc<AtomicBool>,
}

#[async_trait]
impl WorkspaceRegistry for Service {
    async fn display_order(&self) -> Result<WorkspaceDisplayOrder> {
        let state = self.state.read().await;
        self.ensure_available()?;
        visible_order(
            &state,
            &state.allocation.display_order,
            &mut Permissions::new(self),
        )
    }

    async fn insert_before(
        &self,
        id: &WorkspaceId,
        before: Option<&WorkspaceId>,
    ) -> Result<WorkspaceDisplayOrder> {
        let commit = Arc::clone(&self.commit).lock_owned().await;
        let current = self.state.read().await;
        self.ensure_available()?;
        let mut permissions = Permissions::new(self);
        let mut position = |id: &WorkspaceId| -> Result<u64> {
            let (position, record) = current.registration(id)?;
            if !permissions.permits(record.coordinates.location())? {
                return Err(WorkspaceError::Api(ApiError::Unauthorized));
            }
            Ok(position)
        };
        let moved = position(id)?;
        if before == Some(id) {
            return visible_order(
                &current,
                &current.allocation.display_order,
                &mut permissions,
            );
        }
        let anchor = before.map(&mut position).transpose()?;
        let mut next = current.allocation.display_order.as_ref().clone();
        next.retain(|position| *position != moved);
        let index = anchor.map_or(next.len(), |anchor| {
            next.iter()
                .position(|position| *position == anchor)
                .expect("registered anchor has a display position")
        });
        next.insert(index, moved);
        let result = visible_order(&current, &next, &mut permissions)?;
        if next == *current.allocation.display_order {
            return Ok(result);
        }
        let value = Allocation {
            display_order: Arc::new(next),
            ..current.allocation
        };
        let permits = permissions.locations;
        drop(current);
        let domain = self.domain.clone();
        let state = self.state.clone();
        let revision = self.revision.clone();
        self.execution
            .spawn(async move {
                let (_commit, _permits) = (commit, permits);
                let committed = domain
                    .global::<Allocation>()
                    .map_err(storage_error)?
                    .set(value)
                    .await
                    .map_err(storage_error)?;
                state.write().await.allocation = committed.as_ref().clone();
                revision.send_modify(|value| *value = value.wrapping_add(1));
                Ok(result)
            })
            .await
            .map_err(|_| WorkspaceError::Api(ApiError::OutcomeUnknown))?
    }

    async fn order_seed(&self) -> Result<rsi_workspace_protocol::WorkspaceOrderSeed> {
        let state = self.state.read().await;
        self.ensure_available()?;
        let mut permissions = Permissions::new(self);
        let mut error = None;
        let mut registrations = state.by_id.values();
        let visible = std::iter::from_fn(|| {
            loop {
                let record = &registrations.next()?.record;
                match permissions.permits(record.coordinates.location()) {
                    Ok(true) => return Some(record),
                    Ok(false) => {}
                    Err(failure) => {
                        error = Some(failure);
                        return None;
                    }
                }
            }
        });
        let seed = rsi_workspace_protocol::WorkspaceOrderSeed::from_records(visible);
        error.map_or(Ok(seed), Err)
    }
    async fn get(&self, id: &WorkspaceId) -> Result<WorkspaceRecord> {
        let state = self.state.read().await;
        let (record, _permit) = self.admitted_record(&state, &self.origin, id)?;
        Ok(record.clone())
    }

    async fn find(&self, key: &WorkspaceKey) -> Result<Option<WorkspaceRecord>> {
        let state = self.state.read().await;
        self.ensure_available()?;
        let Some(record) = state.at(key) else {
            return Ok(None);
        };
        let _permit = self.admit(record.coordinates.location())?;
        Ok(Some(record.clone()))
    }

    async fn list(&self, after: Option<WorkspaceCursor>, limit: usize) -> Result<WorkspacePage> {
        if limit == 0 || limit > MAXIMUM_WORKSPACES_PER_PAGE {
            return Err(WorkspaceError::InvalidInput(format!(
                "workspace page limit must be in 1..={MAXIMUM_WORKSPACES_PER_PAGE}"
            )));
        }
        let state = self.state.read().await;
        self.ensure_available()?;
        let start = after.map_or(0, |cursor| cursor.after_order);
        let mut permissions = Permissions::new(self);
        let mut records = Vec::with_capacity(limit.min(state.by_order.len()));
        let mut remaining = MAXIMUM_WORKSPACES_PER_PAGE;
        let mut last = start;
        let mut next = None;
        for (order, registration) in state
            .by_order
            .range((std::ops::Bound::Excluded(start), std::ops::Bound::Unbounded))
        {
            let record = &registration.record;
            if !permissions.permits(record.coordinates.location())? {
                continue;
            }
            if records.len() == limit || remaining <= record.extra_paths.len() {
                next = Some(WorkspaceCursor { after_order: last });
                break;
            }
            remaining -= record.extra_paths.len() + 1;
            records.push(record.clone());
            last = *order;
        }
        Ok(WorkspacePage { records, next })
    }

    async fn register_at(
        &self,
        location: &ExecutionLocation,
        path: &Path,
        accepted_installation_paths: Vec<String>,
    ) -> Result<WorkspaceRecord> {
        self.register(location, path, accepted_installation_paths)
            .await
            .map(|(record, _)| record)
    }

    async fn update(
        &self,
        id: &WorkspaceId,
        name: Option<rsi_workspace_protocol::WorkspaceName>,
        folders: Option<Vec<String>>,
        accepted_installation_paths: Vec<String>,
    ) -> Result<WorkspaceRecord> {
        // Slow target I/O must not hold the registry's global mutation slot.
        let environment = if let Some(folders) = folders {
            let resolved = self.resolve_folders(id, folders).await?;
            self.confirm_installation(resolved.iter().flatten(), &accepted_installation_paths)?;
            let mut resolved = resolved.into_iter();
            let main = resolved.next().flatten().ok_or_else(invalid_folder)?;
            let mut extras = Vec::with_capacity(resolved.len());
            for folder in resolved {
                let folder = folder.ok_or_else(invalid_folder)?;
                if folder == main || extras.iter().any(|other| other == folder.path()) {
                    return Err(WorkspaceError::InvalidInput("duplicate folder".into()));
                }
                extras.push(folder.path().to_owned());
            }
            Some((main, extras))
        } else if accepted_installation_paths.is_empty() {
            None
        } else {
            return Err(WorkspaceError::InvalidInput(
                "unexpected folder consent".into(),
            ));
        };
        self.commit_update(id, name, environment).await
    }

    async fn check_folders(
        &self,
        id: &WorkspaceId,
        folders: Vec<String>,
    ) -> Result<rsi_workspace_protocol::WorkspaceFolderCheck> {
        let resolved = self.resolve_folders(id, folders).await?;
        let inside_installation_directory = self
            .installation_paths(resolved.iter().flatten())
            .map(str::to_owned)
            .collect();
        let statuses = resolved
            .into_iter()
            .map(|folder| {
                if folder.is_some() {
                    WorkspaceStatus::Ok
                } else {
                    WorkspaceStatus::MissingDirectory
                }
            })
            .collect();
        Ok(rsi_workspace_protocol::WorkspaceFolderCheck {
            statuses,
            inside_installation_directory,
        })
    }

    async fn status(&self, id: &WorkspaceId) -> Result<WorkspaceStatus> {
        let (coordinates, permit) = {
            let state = self.state.read().await;
            let (record, permit) = self.admitted_record(&state, &self.origin, id)?;
            (record.coordinates.clone(), permit)
        };
        if coordinates.location() != &ExecutionLocation::Local {
            let actual = self
                .resolver
                .lease(self.origin.clone(), coordinates.location())
                .map_err(WorkspaceError::Api)?
                .canonicalize(coordinates.path())
                .await;
            return match actual {
                Ok(current) if current == coordinates => Ok(WorkspaceStatus::Ok),
                Ok(_) | Err(rsi_process::ProcessError::InvalidInput(_)) => {
                    Ok(WorkspaceStatus::MissingDirectory)
                }
                Err(error) => Err(execution_error(error)),
            };
        }
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            match std::fs::symlink_metadata(coordinates.path()) {
                Ok(metadata) if metadata.is_dir() => WorkspaceStatus::Ok,
                _ => WorkspaceStatus::MissingDirectory,
            }
        })
        .await
        .map_err(|_| WorkspaceError::Api(ApiError::Unavailable))
    }

    async fn delete_registration(&self, id: &WorkspaceId) -> Result<bool> {
        let commit = Arc::clone(&self.commit).lock_owned().await;
        let state = self.state.read().await;
        self.ensure_available()?;
        let Some(registration) = state.by_id.get(id) else {
            drop(state);
            drop(commit);
            forget_registration(&self.context, id).await?;
            return Ok(false);
        };
        let order = registration.order;
        let record = &registration.record;
        let _permit = self.admit(record.coordinates.location())?;
        let coordinates = WorkspaceKey::from_coordinates(&record.coordinates);
        let allocation = Allocation {
            display_order: Arc::new(
                state
                    .allocation
                    .display_order
                    .iter()
                    .copied()
                    .filter(|position| *position != order)
                    .collect(),
            ),
            ..state.allocation
        };
        drop(state);
        let domain = self.domain.clone();
        let state = Arc::clone(&self.state);
        let id = id.clone();
        let revision = self.revision.clone();
        let context = self.context.clone();
        self.execution
            .spawn(async move {
                let _permit = _permit;
                domain
                    .batch(vec![
                        domain
                            .table::<DurableWorkspaceRecord>(RECORDS)
                            .map_err(storage_error)?
                            .delete_change(id.as_str())
                            .map_err(storage_error)?,
                        domain
                            .global::<Allocation>()
                            .map_err(storage_error)?
                            .change(allocation.clone())
                            .map_err(storage_error)?,
                    ])
                    .await
                    .map_err(storage_error)?;
                let mut state = state.write().await;
                state.by_id.remove(&id);
                state.coordinates.remove(&coordinates);
                state.by_order.remove(&order);
                state.allocation = allocation;
                revision.send_modify(|value| *value = value.wrapping_add(1));
                drop(state);
                drop(commit);
                forget_registration(&context, &id).await?;
                Ok(true)
            })
            .await
            .map_err(|_| WorkspaceError::Api(ApiError::OutcomeUnknown))?
    }
}

/// Ordinary factory for one Workspace registry generation.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceFactory {
    /// Canonical installation prefix admitted by the embedding product.
    pub installation_root: Option<Arc<Path>>,
}

#[async_trait]
impl PluginFactory for WorkspaceFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config: WorkspaceConfig = WorkspaceConfig::deserialize(desired)
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        rsi_storage::validate_identifier("workspace backend", &config.backend)
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        let retained = config.backend.len();
        Ok(PreparedActivation::unchanged_with_state(config, retained)
            .requiring_local::<DomainFacilityContract>()
            .requiring_local::<ExecutionResolverContract>())
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config = plan.take_state::<WorkspaceConfig>()?;
        let domain = plan
            .local::<DomainFacilityContract>()?
            .open(
                DomainSpec {
                    id: DOMAIN_ID.into(),
                    backend: config.backend,
                    version: WORKSPACE_STORAGE_VERSION,
                    maximum_records: MAXIMUM_WORKSPACES + 1,
                    maximum_bytes: MAXIMUM_WORKSPACE_DOMAIN_BYTES,
                    ..DomainSpec::default()
                },
                Schema::default()
                    .global::<Allocation>()
                    .and_then(|schema| schema.table::<DurableWorkspaceRecord>(RECORDS))
                    .map_err(|error| storage_meta(&error))?,
            )
            .await
            .map_err(|error| storage_meta(&error))?;
        let state =
            load_registry(&domain).map_err(|error| MetaError::Activation(error.to_string()))?;
        let service = Arc::new(Service {
            installation_root: self.installation_root.clone(),
            context: plan.context().clone(),
            resolver: plan.local::<ExecutionResolverContract>()?,
            origin: CallOrigin::Local,
            domain,
            state: Arc::new(RwLock::new(state)),
            revision: tokio::sync::watch::channel(0).0,
            commit: Arc::new(Mutex::new(())),
            execution: plan.context().runtime().execution().clone(),
            closed: Arc::new(AtomicBool::new(false)),
        });
        plan.provide_locals([
            LocalService::new::<WorkspaceRegistryContract>(service.clone()),
            LocalService::new::<WorkspaceIngressContract>(service.clone()),
        ])?;
        plan.defer(
            "withdraw Workspace registry",
            Box::new(move || {
                Box::pin(async move {
                    service.closed.store(true, Ordering::Release);
                    // Admission and its retained task hold this same slot; a
                    // dropped requester cannot let retirement miss the commit.
                    let _drained = service.commit.lock().await;
                    service.domain.close().await;
                    Ok(())
                })
            }),
        )
    }
}

async fn forget_registration(context: &rsi_meta::Context, id: &WorkspaceId) -> Result<()> {
    if let Some(cleanup) =
        context.lookup_local::<rsi_workspace_protocol::WorkspaceRegistrationCleanupContract>()
    {
        cleanup.forget(id).await.map_err(WorkspaceError::Api)?;
    }
    Ok(())
}

fn canonical_directory(path: &Path) -> Result<ExecutionCoordinates> {
    if !path.is_absolute() {
        return Err(WorkspaceError::InvalidInput(
            "workspace path must be absolute".into(),
        ));
    }
    let canonical = std::fs::canonicalize(path)
        .map_err(|error| WorkspaceError::InvalidInput(error.to_string()))?;
    let canonical = rsi_workspace_protocol::canonical_native_path(canonical);
    rsi_files_native_fs::open_absolute_directory_no_follow(&canonical)
        .map_err(|error| WorkspaceError::InvalidInput(error.to_string()))?;
    let canonical = canonical
        .into_os_string()
        .into_string()
        .map_err(|_| WorkspaceError::InvalidInput("workspace path is not UTF-8".into()))?;
    ExecutionCoordinates::new(ExecutionLocation::Local, canonical)
        .map_err(|error| WorkspaceError::InvalidInput(error.to_string()))
}

fn load_registry(domain: &Domain) -> Result<RegistryData> {
    let snapshot = domain
        .table::<DurableWorkspaceRecord>(RECORDS)
        .map_err(storage_error)?
        .snapshot()
        .map_err(storage_error)?;
    let allocation = domain
        .global::<Allocation>()
        .map_err(storage_error)?
        .get()
        .map_err(storage_error)?;
    let allocation = match allocation {
        Some(value) => value,
        None if snapshot.is_empty() => return Ok(RegistryData::default()),
        None => {
            return Err(WorkspaceError::Corrupt(
                "workspace allocation is missing".into(),
            ));
        }
    };
    let high_water = allocation.high_water;
    if allocation
        .default_order
        .is_some_and(|position| position == 0 || position > high_water)
    {
        return Err(WorkspaceError::Corrupt(
            "invalid default Workspace position".into(),
        ));
    }
    let display_order = &allocation.display_order;
    if display_order.len() > MAXIMUM_WORKSPACES
        || display_order
            .iter()
            .any(|position| *position == 0 || *position > high_water)
    {
        return Err(WorkspaceError::Corrupt(
            "invalid Workspace display positions".into(),
        ));
    }
    let known = display_order.iter().copied().collect::<HashSet<_>>();
    if known.len() != display_order.len() {
        return Err(WorkspaceError::Corrupt(
            "duplicated Workspace display positions".into(),
        ));
    }
    if snapshot.len() > MAXIMUM_WORKSPACES {
        return Err(WorkspaceError::Corrupt(
            "workspace record bound is exceeded".into(),
        ));
    }
    let mut state = RegistryData {
        allocation: allocation.as_ref().clone(),
        ..RegistryData::default()
    };
    for (key, durable) in snapshot.shared_entries() {
        let record = &durable.record;
        if durable.order == 0
            || durable.order > high_water
            || (Some(durable.order) == allocation.default_order
                && record.coordinates.location() != &ExecutionLocation::Local)
            || key != record.id.as_str()
            || state
                .coordinates
                .insert(
                    WorkspaceKey::from_coordinates(&record.coordinates),
                    durable.order,
                )
                .is_some()
        {
            return Err(WorkspaceError::Corrupt(
                "workspace record identity or path is inconsistent".into(),
            ));
        }
        if !state.index(durable) {
            return Err(WorkspaceError::Corrupt(
                "workspace order or identity is duplicated".into(),
            ));
        }
    }
    let mut unlisted = state
        .by_order
        .keys()
        .rev()
        .copied()
        .filter(|position| !known.contains(position))
        .peekable();
    if known.len() != state.by_order.len() || unlisted.peek().is_some() {
        let kept = display_order
            .iter()
            .copied()
            .filter(|position| state.by_order.contains_key(position));
        state.allocation.display_order = Arc::new(unlisted.chain(kept).collect());
    }
    Ok(state)
}

fn invalid_folder() -> WorkspaceError {
    WorkspaceError::InvalidInput("workspace folder is unavailable".into())
}

fn storage_error(error: StorageError) -> WorkspaceError {
    WorkspaceError::Api(rsi_storage_domain::storage_error(error))
}

fn storage_meta(error: &StorageError) -> MetaError {
    MetaError::Activation(error.to_string())
}

impl Service {
    fn installation_paths<'a>(
        &'a self,
        folders: impl Iterator<Item = &'a ExecutionCoordinates> + 'a,
    ) -> impl Iterator<Item = &'a str> {
        folders.filter_map(|folder| {
            let root = self.installation_root.as_deref()?;
            (matches!(folder.location(), ExecutionLocation::Local)
                && Path::new(folder.path()).starts_with(root))
            .then(|| folder.path())
        })
    }

    fn confirm_installation<'a>(
        &'a self,
        folders: impl Iterator<Item = &'a ExecutionCoordinates> + Clone + 'a,
        accepted: &[String],
    ) -> Result<()> {
        if self
            .installation_paths(folders.clone())
            .eq(accepted.iter().map(String::as_str))
        {
            Ok(())
        } else {
            Err(WorkspaceError::InstallationDirectory {
                paths: self
                    .installation_paths(folders)
                    .map(str::to_owned)
                    .collect(),
            })
        }
    }

    async fn resolve_folders(
        &self,
        id: &WorkspaceId,
        folders: Vec<String>,
    ) -> Result<Vec<Option<ExecutionCoordinates>>> {
        if !(1..=MAXIMUM_WORKSPACE_FOLDERS).contains(&folders.len()) {
            return Err(WorkspaceError::InvalidInput(
                "expected 1 to 16 folders".into(),
            ));
        }
        let location = {
            let state = self.state.read().await;
            let (_, record) = state.registration(id)?;
            record.coordinates.location().clone()
        };
        let _permit = self.admit(&location)?;
        if matches!(location, ExecutionLocation::Ssh { .. }) {
            for path in &folders {
                rsi_workspace_protocol::validate_registration_path(&location, Path::new(path))?;
            }
            return self
                .resolver
                .lease(self.origin.clone(), &location)
                .map_err(WorkspaceError::Api)?
                .canonicalize_directories(folders)
                .await
                .map_err(execution_error);
        }
        tokio::task::spawn_blocking(move || {
            folders
                .into_iter()
                .map(|folder| {
                    let path = Path::new(&folder);
                    rsi_workspace_protocol::validate_registration_path(&location, path)
                        .and_then(|_| canonical_directory(path))
                        .ok()
                })
                .collect()
        })
        .await
        .map_err(|_| WorkspaceError::Api(ApiError::Unavailable))
    }

    async fn commit_update(
        &self,
        id: &WorkspaceId,
        name: Option<rsi_workspace_protocol::WorkspaceName>,
        environment: Option<(ExecutionCoordinates, Vec<String>)>,
    ) -> Result<WorkspaceRecord> {
        let commit = Arc::clone(&self.commit).lock_owned().await;
        let state = self.state.read().await;
        let (order, current) = state.registration(id)?;
        let permit = self.admit(current.coordinates.location())?;
        let mut record = current.clone();
        let mut moved = None;
        if let Some(name) = name.filter(|name| current.display_title() != name.as_str()) {
            record.name = Some(name);
            record.renamed_at_ms = Some(unix_millis()?);
        }
        if let Some((main, extras)) = environment
            && (main != current.coordinates || extras != current.extra_paths)
        {
            if main != current.coordinates {
                let key = WorkspaceKey::from_coordinates(&main);
                if state.coordinates.contains_key(&key) {
                    return Err(WorkspaceError::InvalidInput(
                        "main directory already registered".into(),
                    ));
                }
                moved = Some((WorkspaceKey::from_coordinates(&current.coordinates), key));
                record.coordinates = main;
            }
            record.extra_paths = extras;
            record.environment_revision =
                current.environment_revision.checked_add(1).ok_or_else(|| {
                    WorkspaceError::InvalidInput("environment revision exhausted".into())
                })?;
        }
        if record.environment_revision == current.environment_revision
            && record.name == current.name
        {
            return Ok(record);
        }
        drop(state);
        let value = Arc::new(DurableWorkspaceRecord {
            order,
            record: record.clone(),
        });
        let domain = self.domain.clone();
        let state = self.state.clone();
        let revision = self.revision.clone();
        self.execution
            .spawn(async move {
                let (_commit, _permit) = (commit, permit);
                domain
                    .table::<DurableWorkspaceRecord>(RECORDS)
                    .map_err(storage_error)?
                    .put(record.id.as_str(), value.clone())
                    .await
                    .map_err(storage_error)?;
                let mut state = state.write().await;
                if let Some((previous, next)) = moved {
                    state.coordinates.remove(&previous);
                    state.coordinates.insert(next, order);
                }
                state.index(value);
                revision.send_modify(|value| *value = value.wrapping_add(1));
                Ok(record)
            })
            .await
            .map_err(|_| WorkspaceError::Api(ApiError::OutcomeUnknown))?
    }

    async fn registration_coordinates(
        &self,
        location: &ExecutionLocation,
        path: &Path,
    ) -> Result<ExecutionCoordinates> {
        let text = rsi_workspace_protocol::validate_registration_path(location, path)?;
        match location {
            ExecutionLocation::Local => {
                let path = path.to_owned();
                tokio::task::spawn_blocking(move || canonical_directory(&path))
                    .await
                    .map_err(|_| WorkspaceError::Api(ApiError::Unavailable))?
            }
            ExecutionLocation::Ssh { .. } => self
                .resolver
                .lease(self.origin.clone(), location)
                .map_err(WorkspaceError::Api)?
                .canonicalize(text)
                .await
                .map_err(execution_error),
        }
    }
    async fn register(
        &self,
        location: &ExecutionLocation,
        path: &Path,
        accepted: Vec<String>,
    ) -> Result<(WorkspaceRecord, bool)> {
        let permit = self.admit(location)?;
        let coordinates = self.registration_coordinates(location, path).await?;
        self.confirm_installation(std::iter::once(&coordinates), &accepted)?;
        let key = WorkspaceKey::from_coordinates(&coordinates);
        let current = self.state.read().await;
        self.ensure_available()?;
        if let Some(record) = current.at(&key) {
            return Ok((record.clone(), false));
        }
        drop(current);
        let commit = Arc::clone(&self.commit).lock_owned().await;
        self.insert(commit, permit, coordinates, key, false).await
    }

    async fn initialize(
        &self,
        policy: &dyn DefaultWorkspacePolicy,
    ) -> Result<Option<WorkspaceRecord>> {
        let permit = self.admit(&ExecutionLocation::Local)?;
        let current = self.state.read().await;
        if !current.eligible_for_default() {
            return Ok(current.default_record());
        }
        drop(current);

        let commit = Arc::clone(&self.commit).lock_owned().await;
        let current = self.state.read().await;
        self.ensure_available()?;
        if !current.eligible_for_default() {
            return Ok(current.default_record());
        }
        drop(current);
        let Some(path) = policy.create_directory().await? else {
            return Ok(None);
        };
        let coordinates = self
            .registration_coordinates(&ExecutionLocation::Local, &path)
            .await?;
        if self
            .installation_paths(std::iter::once(&coordinates))
            .next()
            .is_some()
            || policy.has_sessions().await?
        {
            return Ok(None);
        }
        let key = WorkspaceKey::from_coordinates(&coordinates);
        self.insert(commit, permit, coordinates, key, true)
            .await
            .map(|(record, _)| Some(record))
    }

    async fn insert(
        &self,
        commit: tokio::sync::OwnedMutexGuard<()>,
        permit: ExecutionOperation,
        coordinates: ExecutionCoordinates,
        key: WorkspaceKey,
        is_default: bool,
    ) -> Result<(WorkspaceRecord, bool)> {
        let state = self.state.read().await;
        self.ensure_available()?;
        if let Some(record) = state.at(&key) {
            return Ok((record.clone(), false));
        }
        if state.by_order.len() == MAXIMUM_WORKSPACES {
            return Err(WorkspaceError::Capacity);
        }
        let mut bytes = [0_u8; 32];
        getrandom::fill(&mut bytes).map_err(|error| WorkspaceError::Storage(error.to_string()))?;
        let mut record = WorkspaceRecord::new(WorkspaceId::from_bytes(bytes), coordinates);
        record.created_at_ms = Some(unix_millis()?);
        let order = state
            .allocation
            .high_water
            .checked_add(1)
            .ok_or_else(|| WorkspaceError::InvalidInput("workspace order exhausted".into()))?;
        let default_order = if is_default {
            Some(order)
        } else {
            state.allocation.default_order
        };
        let mut display_order = Vec::with_capacity(state.by_order.len() + 1);
        display_order.push(order);
        display_order.extend_from_slice(&state.allocation.display_order);
        let allocation = Allocation {
            high_water: order,
            default_order,
            display_order: Arc::new(display_order),
        };
        drop(state);
        let durable = Arc::new(DurableWorkspaceRecord {
            order,
            record: record.clone(),
        });
        let domain = self.domain.clone();
        let state = Arc::clone(&self.state);
        let revision = self.revision.clone();
        self.execution
            .spawn(async move {
                let _commit = commit;
                let _permit = permit;
                // Reserve even an uncertain allocation locally; an error cannot prove
                // that the durable write did not happen. No registration is published
                // until its atomic registration batch has been acknowledged.
                state.write().await.allocation.high_water = order;
                domain
                    .batch(vec![
                        domain
                            .global::<Allocation>()
                            .map_err(storage_error)?
                            .change(allocation.clone())
                            .map_err(storage_error)?,
                        domain
                            .table::<DurableWorkspaceRecord>(RECORDS)
                            .map_err(storage_error)?
                            .put_change(record.id.as_str(), durable.clone())
                            .map_err(storage_error)?,
                    ])
                    .await
                    .map_err(storage_error)?;
                let mut state = state.write().await;
                state.coordinates.insert(key, order);
                state.index(durable);
                state.allocation = allocation;
                revision.send_modify(|value| *value = value.wrapping_add(1));
                Ok((record, true))
            })
            .await
            .map_err(|_| WorkspaceError::Api(ApiError::OutcomeUnknown))?
    }
    fn ensure_available(&self) -> Result<()> {
        if self.closed.load(Ordering::Acquire) {
            return Err(WorkspaceError::Api(ApiError::ShuttingDown));
        }
        if self.origin.is_revoked() {
            return Err(WorkspaceError::Api(ApiError::Unauthorized));
        }
        self.domain.ensure_available().map_err(storage_error)
    }
    fn admit(&self, location: &ExecutionLocation) -> Result<ExecutionOperation> {
        self.ensure_available()?;
        self.resolver
            .admit(&self.origin, location)
            .map_err(WorkspaceError::Api)
    }

    fn admitted_record<'a>(
        &self,
        state: &'a RegistryData,
        origin: &CallOrigin,
        id: &WorkspaceId,
    ) -> Result<(&'a WorkspaceRecord, ExecutionOperation)> {
        self.ensure_available()?;
        let (_, record) = state.registration(id)?;
        let permit = self
            .resolver
            .admit(origin, record.coordinates.location())
            .map_err(WorkspaceError::Api)?;
        Ok((record, permit))
    }
}
#[async_trait]
impl WorkspaceIngress for Service {
    async fn admit_use(
        &self,
        origin: &CallOrigin,
        id: &WorkspaceId,
    ) -> Result<Box<dyn Send + Sync>> {
        let state = self.state.read().await;
        let (_, permit) = self.admitted_record(&state, origin, id)?;
        Ok(permit.into_guard())
    }

    async fn initialize_default(
        &self,
        origin: CallOrigin,
        policy: &dyn DefaultWorkspacePolicy,
    ) -> Result<Option<WorkspaceRecord>> {
        Self {
            origin,
            ..self.clone()
        }
        .initialize(policy)
        .await
    }

    async fn local_coordinates(
        &self,
        origin: CallOrigin,
        path: &Path,
    ) -> Result<ExecutionCoordinates> {
        let scoped = Self {
            origin,
            ..self.clone()
        };
        let _permit = scoped.admit(&ExecutionLocation::Local)?;
        scoped
            .registration_coordinates(&ExecutionLocation::Local, path)
            .await
    }
    fn directory_changes(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        Some(self.revision.subscribe())
    }
    fn visibility_changes(
        &self,
        origin: &CallOrigin,
    ) -> futures_util::stream::BoxStream<'static, ()> {
        self.resolver.visibility_changes(origin)
    }
    async fn register_local(
        &self,
        origin: CallOrigin,
        path: &Path,
    ) -> Result<(WorkspaceRecord, bool)> {
        Self {
            origin,
            ..self.clone()
        }
        .register(&ExecutionLocation::Local, path, Vec::new())
        .await
    }

    fn scoped(&self, origin: CallOrigin) -> Arc<dyn WorkspaceRegistry> {
        Arc::new(Self {
            origin,
            ..self.clone()
        })
    }
}
// Keep each location's accepted operation alive for the entire bounded snapshot.
struct Permissions<'a> {
    service: &'a Service,
    locations: BTreeMap<ExecutionLocation, Option<ExecutionOperation>>,
}
fn visible_order(
    state: &RegistryData,
    positions: &[u64],
    permissions: &mut Permissions<'_>,
) -> Result<WorkspaceDisplayOrder> {
    let mut ids = Vec::with_capacity(positions.len());
    for position in positions {
        let record = &state.by_order[position].record;
        if permissions.permits(record.coordinates.location())? {
            ids.push(record.id.clone());
        }
    }
    Ok(WorkspaceDisplayOrder { ids })
}
impl<'a> Permissions<'a> {
    fn new(service: &'a Service) -> Self {
        Self {
            service,
            locations: BTreeMap::new(),
        }
    }
    fn permits(&mut self, location: &ExecutionLocation) -> Result<bool> {
        if let Some(permit) = self.locations.get(location) {
            return Ok(permit.is_some());
        }
        let permit = match self.service.admit(location) {
            Ok(permit) => Some(permit),
            Err(WorkspaceError::Api(ApiError::Unauthorized)) => None,
            Err(error) => return Err(error),
        };
        let allowed = permit.is_some();
        self.locations.insert(location.clone(), permit);
        Ok(allowed)
    }
}
fn unix_millis() -> Result<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| WorkspaceError::Storage("system clock precedes Unix epoch".into()))?
        .as_millis()
        .try_into()
        .map_err(|_| WorkspaceError::Storage("system clock is out of range".into()))
}

fn execution_error(error: rsi_process::ProcessError) -> WorkspaceError {
    WorkspaceError::Api(match error {
        rsi_process::ProcessError::Api(error) => error,
        rsi_process::ProcessError::Capacity => ApiError::Capacity,
        rsi_process::ProcessError::ShuttingDown => ApiError::ShuttingDown,
        rsi_process::ProcessError::OutcomeUnknown => ApiError::OutcomeUnknown,
        rsi_process::ProcessError::InvalidInput(message) => {
            return WorkspaceError::InvalidInput(message);
        }
        _ => ApiError::Unavailable,
    })
}

#[cfg(test)]
fn reject_prior_payload(_path: &Path, version: u32) {
    let descriptor = rsi_storage::UnitDescriptor::new(
        DOMAIN_ID.into(),
        WORKSPACE_STORAGE_VERSION,
        std::collections::BTreeSet::default(),
        BTreeMap::from([(RECORDS.into(), rsi_storage::RecordPolicy::Reject)]),
        true,
        rsi_storage::Layout::Single,
    )
    .unwrap();
    assert!(matches!(
        descriptor.admit_version(version),
        Err(StorageError::DomainVersionMismatch { .. })
    ));
}

#[cfg(test)]
rsi_persistence_testkit::payload_contract!(
    persistence_allocation,
    Allocation,
    WORKSPACE_STORAGE_VERSION,
    format!(
        "tests/fixtures/persistence/allocation-v{}.json",
        WORKSPACE_STORAGE_VERSION
    ),
    {
        let samples: Vec<Allocation> = vec![
            Allocation::default(),
            Allocation {
                high_water: 9,
                default_order: Some(3),
                display_order: Arc::new(vec![7, 3]),
            },
            Allocation {
                high_water: 3,
                default_order: Some(3),
                display_order: Arc::default(),
            },
        ];

        samples
    },
    reject_prior_payload
);

#[cfg(test)]
rsi_persistence_testkit::payload_contract!(
    persistence_records,
    DurableWorkspaceRecord,
    WORKSPACE_STORAGE_VERSION,
    format!(
        "tests/fixtures/persistence/records-v{}.json",
        WORKSPACE_STORAGE_VERSION
    ),
    {
        let mut sample = DurableWorkspaceRecord {
            order: 3,
            record: WorkspaceRecord {
                id: rsi_workspace_protocol::WorkspaceId::from_bytes([2; 32]),
                coordinates: rsi_workspace_protocol::ExecutionCoordinates::new(
                    rsi_workspace_protocol::ExecutionLocation::Local,
                    "/fixture/中",
                )
                .unwrap(),
                extra_paths: Vec::new(),
                environment_revision: 1,
                name: Some(rsi_workspace_protocol::WorkspaceName::parse("fixture 中🦀").unwrap()),
                created_at_ms: Some(123_456),
                renamed_at_ms: Some(123_789),
            },
        };
        let single = sample.clone();
        sample.record.extra_paths = vec!["/other".into(), "/資料".into()];
        sample.record.environment_revision = 3;
        vec![single, sample]
    },
    reject_prior_payload
);
