//! Active Settings namespace registry plugin.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

#[cfg(test)]
mod recovery_tests;
#[cfg(test)]
mod retirement_tests;

use async_trait::async_trait;
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_settings_protocol::{
    Result, Settings, SettingsAccess, SettingsAccessContract, SettingsContract,
    SettingsDescription, SettingsDocument, SettingsError, SettingsLease, SettingsPage,
    SettingsProvider, SettingsProviderContract, SettingsRegistration, SettingsScope,
    SettingsScopeId, SettingsSection, SettingsSnapshot, SettingsSpec, SettingsVersion,
    validate_namespace, validate_section, validate_settings_page,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::Mutex as AsyncMutex;

#[derive(Clone, Debug)]
struct Service {
    provider: Arc<dyn SettingsProvider>,
    state: Arc<ServiceState>,
}

#[derive(Debug)]
struct ServiceState {
    inner: Mutex<ServiceInner>,
    write_lock: Arc<AsyncMutex<()>>,
}

#[derive(Debug)]
struct ServiceInner {
    raw: SettingsDocument,
    pending: HashMap<String, Reconciliation>,
    migrations: HashSet<String>,
    next_registration: u64,
    namespaces: HashMap<String, NamespaceState>,
}

#[derive(Clone, Debug)]
struct Reconciliation {
    spec: Arc<SettingsSpec>,
    version: Option<(u64, u64)>,
}

struct PublicationGuard {
    state: Arc<ServiceState>,
    namespace: String,
    recovery: Reconciliation,
    armed: bool,
    _in_flight: Option<InFlightCommit>,
    _write: Option<tokio::sync::OwnedMutexGuard<()>>,
}
impl PublicationGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }

    fn uncertain(&mut self) {
        let mut inner = self
            .state
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let replaced = inner
            .pending
            .insert(self.namespace.clone(), self.recovery.clone());
        if let Some(entry) = inner.namespaces.get(&self.namespace) {
            entry.wake_readers();
        }
        self.armed = false;
        drop(inner);
        drop(replaced);
    }
}
impl Drop for PublicationGuard {
    fn drop(&mut self) {
        if self.armed {
            self.uncertain();
        }
    }
}

/// Caller holds `write_lock` through observation and publication.
async fn reconcile(
    state: &ServiceState,
    provider: &dyn SettingsProvider,
    namespace: &str,
) -> Result<()> {
    let pending = state
        .inner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .pending
        .get(namespace)
        .cloned();
    let Some(pending) = pending else {
        return Ok(());
    };
    let observed = tokio::time::timeout(std::time::Duration::from_secs(5), provider.load())
        .await
        .map_err(|_| SettingsError::RecoveryRequired(namespace.into()))?
        .map_err(|_| SettingsError::RecoveryRequired(namespace.into()))?
        .remove(namespace);
    let resolved = resolve(&pending.spec, observed.as_ref())
        .map_err(|_| SettingsError::RecoveryRequired(namespace.into()))?;
    let removed = {
        let mut inner = state
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match observed {
            Some(raw) => {
                inner.raw.insert(namespace.into(), raw);
            }
            None => {
                inner.raw.remove(namespace);
            }
        }
        if let Some((registration, revision)) = pending.version
            && let Some(entry) = inner
                .namespaces
                .get_mut(namespace)
                .filter(|entry| entry.registration == registration)
        {
            entry.resolved = resolved;
            entry.revision = revision;
            entry.wake_readers();
        }
        inner.pending.remove(namespace)
    };
    drop(removed);
    Ok(())
}

fn require_reconciled(inner: &ServiceInner, namespace: &str) -> Result<()> {
    if inner.pending.contains_key(namespace) {
        Err(SettingsError::RecoveryRequired(namespace.into()))
    } else {
        Ok(())
    }
}

#[derive(Debug)]
struct NamespaceState {
    registration: u64,
    scope_id: SettingsScopeId,
    revision: u64,
    changes: Option<tokio::sync::watch::Sender<()>>,
    resolved: SettingsSection,
    spec: Arc<SettingsSpec>,
    writing: bool,
    retiring: bool,
}

impl NamespaceState {
    fn snapshot(&self) -> SettingsSnapshot {
        SettingsSnapshot {
            scope_id: self.scope_id.clone(),
            revision: self.revision,
            value: self.resolved.clone(),
        }
    }

    fn wake_readers(&self) {
        if let Some(changes) = &self.changes {
            let _ = changes.send(());
        }
    }
}

#[derive(Debug)]
struct Scope {
    namespace: String,
    registration: u64,
    provider: Arc<dyn SettingsProvider>,
    state: Weak<ServiceState>,
}

struct InFlightCommit {
    state: Arc<ServiceState>,
    namespace: String,
}

impl Drop for InFlightCommit {
    fn drop(&mut self) {
        let removed = {
            let mut inner = self
                .state
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = inner
                .namespaces
                .get_mut(&self.namespace)
                .expect("in-flight Settings registration");
            entry.writing = false;
            if entry.retiring {
                inner.namespaces.remove(&self.namespace)
            } else {
                None
            }
        };
        drop(removed);
    }
}

#[async_trait]
impl SettingsAccess for Service {
    async fn list(&self, after: Option<&str>, limit: usize) -> Result<SettingsPage> {
        validate_settings_page(after, limit)?;
        let state = self
            .state
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut names = std::collections::BTreeSet::new();
        for (name, entry) in &state.namespaces {
            if entry.retiring || after.is_some_and(|after| name.as_str() <= after) {
                continue;
            }
            names.insert(name.as_str());
            if names.len() > limit + 1 {
                names.pop_last();
            }
        }
        let more = names.len() > limit;
        let namespaces: Vec<String> = names.into_iter().take(limit).map(str::to_owned).collect();
        let next = more.then(|| namespaces.last().expect("nonempty lookahead page").clone());
        Ok(SettingsPage { namespaces, next })
    }
    async fn describe(&self, namespace: &str) -> Result<SettingsDescription> {
        validate_namespace(namespace)?;
        let state = self
            .state
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        require_reconciled(&state, namespace)?;
        let entry = state
            .namespaces
            .get(namespace)
            .filter(|entry| !entry.retiring)
            .ok_or_else(|| SettingsError::UnknownNamespace(namespace.into()))?;
        let mut overridden = Vec::new();
        if let Some(properties) = entry
            .spec
            .metadata
            .schema
            .get("properties")
            .and_then(Value::as_object)
            && let Some(user) = state.raw.get(namespace).and_then(|value| value.as_object())
        {
            overridden.extend(
                properties
                    .keys()
                    .filter(|key| user.contains_key(*key))
                    .cloned(),
            );
            overridden.sort_unstable();
        }
        Ok(SettingsDescription {
            overridden,
            namespace: namespace.into(),
            version: SettingsVersion {
                scope_id: entry.scope_id.clone(),
                revision: entry.revision,
            },
            defaults: entry.spec.defaults.clone(),
            metadata: entry.spec.metadata.clone(),
            writable: self.provider.writable(),
        })
    }
    async fn read(&self, namespace: &str) -> Result<SettingsSnapshot> {
        validate_namespace(namespace)?;
        let snapshot = || {
            let inner = self
                .state
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            require_reconciled(&inner, namespace)?;
            inner
                .namespaces
                .get(namespace)
                .filter(|entry| !entry.retiring)
                .map(NamespaceState::snapshot)
                .ok_or_else(|| SettingsError::UnknownNamespace(namespace.into()))
        };
        match snapshot() {
            Err(SettingsError::RecoveryRequired(_)) => {
                let _write = self.state.write_lock.lock().await;
                reconcile(&self.state, self.provider.as_ref(), namespace).await?;
                snapshot()
            }
            result => result,
        }
    }
    async fn replace(
        &self,
        namespace: &str,
        expected: &SettingsVersion,
        value: Value,
    ) -> Result<SettingsSnapshot> {
        let scope = self.resolve_scope(namespace, Some(expected))?;
        scope.replace(expected.revision, value).await
    }
    async fn observe(&self, namespace: &str) -> Result<rsi_settings_protocol::SettingsObservation> {
        let scope = self.resolve_scope(namespace, None)?;
        reconcile_pending(&self.state, self.provider.as_ref(), namespace).await?;
        Ok(Box::pin(futures_util::stream::try_unfold(
            (scope, None),
            |(scope, after)| async move {
                let snapshot = scope.when_changed(after).await?;
                let revision = snapshot.revision;
                Ok(Some((snapshot, (scope, Some(revision)))))
            },
        )))
    }
    async fn clear(&self, namespace: &str, expected: &SettingsVersion) -> Result<SettingsSnapshot> {
        let scope = self.resolve_scope(namespace, Some(expected))?;
        scope.clear(expected.revision).await
    }
    async fn reset_field(
        &self,
        namespace: &str,
        expected: &SettingsVersion,
        field: &str,
    ) -> Result<SettingsSnapshot> {
        let scope = self.resolve_scope(namespace, Some(expected))?;
        scope
            .update(expected.revision, |raw| {
                let Some(raw) = raw else { return Ok(None) };
                let mut section = raw
                    .as_object()
                    .ok_or_else(|| {
                        SettingsError::InvalidInput("field reset requires an object section".into())
                    })?
                    .clone();
                section.remove(field);
                Ok((!section.is_empty()).then_some(Value::Object(section)))
            })
            .await
    }

    async fn set_fields(
        &self,
        namespace: &str,
        expected: &SettingsVersion,
        parent: Option<&str>,
        fields: serde_json::Map<String, Value>,
    ) -> Result<SettingsSnapshot> {
        let scope = self.resolve_scope(namespace, Some(expected))?;
        scope
            .update(expected.revision, |raw| {
                let mut section = match raw {
                    None => serde_json::Map::new(),
                    Some(Value::Object(section)) => section.clone(),
                    Some(_) => {
                        return Err(SettingsError::InvalidInput(
                            "field assignment requires an object section".into(),
                        ));
                    }
                };
                if let Some(parent) = parent {
                    match section.get_mut(parent) {
                        Some(Value::Object(target)) => target.extend(fields),
                        None => {
                            section.insert(parent.to_owned(), Value::Object(fields));
                        }
                        Some(_) => {
                            return Err(SettingsError::InvalidInput(
                                "field assignment requires an object parent".into(),
                            ));
                        }
                    }
                } else {
                    section.extend(fields);
                }
                Ok(Some(Value::Object(section)))
            })
            .await
    }
}

impl Service {
    async fn migrate_section(
        &self,
        spec: &Arc<SettingsSpec>,
        migration: &dyn rsi_settings_protocol::SettingsMigration,
        mut raw: Option<SettingsSection>,
    ) -> Result<(Option<SettingsSection>, SettingsSection)> {
        for attempt in 0..3 {
            let replacement = migration
                .migrate(raw.as_deref())?
                .map(SettingsSection::try_from)
                .transpose()?;
            let resolved = resolve(spec, replacement.as_ref())?;
            if replacement == raw {
                return Ok((replacement, resolved));
            }
            if !self.provider.writable() {
                return Err(SettingsError::ReadOnly);
            }
            let mut publication = PublicationGuard {
                state: Arc::clone(&self.state),
                namespace: spec.namespace.clone(),
                recovery: Reconciliation {
                    spec: Arc::clone(spec),
                    version: None,
                },
                armed: true,
                _in_flight: None,
                _write: None,
            };
            let result = self
                .provider
                .compare_and_set(&spec.namespace, raw, replacement.clone())
                .await;
            if let Err(error @ SettingsError::OutcomeUnknown(_)) = result {
                publication.uncertain();
                let _ = reconcile(&self.state, self.provider.as_ref(), &spec.namespace).await;
                return Err(error);
            }
            publication.disarm();
            match result {
                Err(SettingsError::ConcurrentDocumentChange) if attempt < 2 => {
                    raw = self.provider.load().await?.remove(&spec.namespace);
                }
                result => return result.map(|()| (replacement, resolved)),
            }
        }
        unreachable!("last CAS attempt returns its result")
    }

    fn resolve_scope(&self, namespace: &str, expected: Option<&SettingsVersion>) -> Result<Scope> {
        validate_namespace(namespace)?;
        let state = self
            .state
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = state
            .namespaces
            .get(namespace)
            .filter(|entry| !entry.retiring)
            .ok_or_else(|| SettingsError::UnknownNamespace(namespace.into()))?;
        if expected.is_some_and(|version| version.scope_id != entry.scope_id) {
            return Err(SettingsError::StaleRegistration(namespace.into()));
        }
        Ok(Scope {
            namespace: namespace.into(),
            registration: entry.registration,
            provider: self.provider.clone(),
            state: Arc::downgrade(&self.state),
        })
    }
}

#[async_trait]
impl Settings for Service {
    fn scope(&self, namespace: &str) -> Result<Arc<dyn SettingsScope>> {
        Ok(Arc::new(self.resolve_scope(namespace, None)?))
    }

    async fn register_migrating(
        &self,
        spec: SettingsSpec,
        migration: Arc<dyn rsi_settings_protocol::SettingsMigration>,
    ) -> Result<SettingsRegistration> {
        validate_spec(&spec)?;
        let service = self.clone();
        let spec = Arc::new(spec);
        tokio::spawn(async move {
            let _write = service.state.write_lock.clone().lock_owned().await;
            reconcile(&service.state, service.provider.as_ref(), &spec.namespace).await?;
            let raw = {
                let mut state = service
                    .state
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if state.namespaces.contains_key(&spec.namespace)
                    || !state.migrations.insert(spec.namespace.clone())
                {
                    return Err(SettingsError::DuplicateNamespace(spec.namespace.clone()));
                }
                state.raw.get(&spec.namespace).cloned()
            };
            let _reservation = MigrationReservation {
                state: service.state.clone(),
                namespace: spec.namespace.clone(),
            };
            let (raw, resolved) = service
                .migrate_section(&spec, migration.as_ref(), raw)
                .await?;
            let mut state = service
                .state
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match raw {
                Some(value) => {
                    state.raw.insert(spec.namespace.clone(), value);
                }
                None => {
                    state.raw.remove(&spec.namespace);
                }
            }
            service.publish_registration(spec, resolved, state)
        })
        .await
        .map_err(|error| {
            SettingsError::OutcomeUnknown(format!("Settings migration task failed: {error}"))
        })?
    }

    fn register(&self, spec: SettingsSpec) -> Result<SettingsRegistration> {
        validate_spec(&spec)?;
        let state = self
            .state
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        check_namespace_vacant(&state, &spec.namespace)?;
        let raw = state.raw.get(&spec.namespace).cloned();
        drop(state);
        let resolved = resolve(&spec, raw.as_ref())?;
        let state = self
            .state
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        check_namespace_vacant(&state, &spec.namespace)?;
        if state.raw.get(&spec.namespace) != raw.as_ref() {
            return Err(SettingsError::StaleRegistration(spec.namespace));
        }
        self.publish_registration(Arc::new(spec), resolved, state)
    }
}

struct MigrationReservation {
    state: Arc<ServiceState>,
    namespace: String,
}
impl Drop for MigrationReservation {
    fn drop(&mut self) {
        self.state
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .migrations
            .remove(&self.namespace);
    }
}

fn validate_spec(spec: &SettingsSpec) -> Result<()> {
    validate_namespace(&spec.namespace)?;
    validate_section(&spec.defaults)?;
    validate_section(&spec.base)?;
    spec.metadata.validate()
}

impl Service {
    fn publish_registration(
        &self,
        spec: Arc<SettingsSpec>,
        resolved: SettingsSection,
        mut state: std::sync::MutexGuard<'_, ServiceInner>,
    ) -> Result<SettingsRegistration> {
        state.next_registration = state
            .next_registration
            .checked_add(1)
            .ok_or_else(|| SettingsError::InvalidInput("registration identity exhausted".into()))?;
        let registration = state.next_registration;
        let mut entropy = [0_u8; 16];
        getrandom::fill(&mut entropy).map_err(|error| {
            SettingsError::Io(format!("settings registration entropy: {error}"))
        })?;
        let scope_id = SettingsScopeId::parse(hex::encode(entropy))?;
        let namespace = spec.namespace.clone();
        state.namespaces.insert(
            namespace.clone(),
            NamespaceState {
                registration,
                scope_id,
                revision: 0,
                changes: None,
                resolved,
                spec,
                writing: false,
                retiring: false,
            },
        );
        drop(state);
        let weak = Arc::downgrade(&self.state);
        let scope: Arc<dyn SettingsScope> = Arc::new(Scope {
            namespace: namespace.clone(),
            registration,
            provider: Arc::clone(&self.provider),
            state: weak.clone(),
        });
        let lease = SettingsLease::new(move || {
            let Some(state) = weak.upgrade() else {
                return;
            };
            let removed = {
                let mut inner = state
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(entry) = inner
                    .namespaces
                    .get_mut(&namespace)
                    .filter(|entry| entry.registration == registration)
                {
                    if entry.writing {
                        entry.retiring = true;
                        entry.wake_readers();
                        None
                    } else {
                        inner.namespaces.remove(&namespace)
                    }
                } else {
                    None
                }
            };
            drop(removed);
        });
        Ok(SettingsRegistration { scope, lease })
    }
}

fn check_namespace_vacant(state: &ServiceInner, namespace: &str) -> Result<()> {
    require_reconciled(state, namespace)?;
    if state.namespaces.contains_key(namespace) || state.migrations.contains(namespace) {
        Err(SettingsError::DuplicateNamespace(namespace.to_owned()))
    } else {
        Ok(())
    }
}

impl Scope {
    async fn when_changed(&self, after: Option<u64>) -> Result<SettingsSnapshot> {
        loop {
            let mut receiver = {
                let state = self
                    .state
                    .upgrade()
                    .ok_or_else(|| SettingsError::StaleRegistration(self.namespace.clone()))?;
                let mut inner = state
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let entry = active_entry_mut(&mut inner, &self.namespace, self.registration)?;
                if after != Some(entry.revision) {
                    return Ok(entry.snapshot());
                }
                entry
                    .changes
                    .get_or_insert_with(|| tokio::sync::watch::channel(()).0)
                    .subscribe()
            };
            // Removal closes the channel. Rechecking the scope also covers retirement and recovery.
            let _ = receiver.changed().await;
        }
    }
}

#[async_trait]
impl SettingsScope for Scope {
    async fn wait_for_change(&self, after: Option<u64>) -> Result<SettingsSnapshot> {
        self.when_changed(after).await
    }

    fn get(&self) -> Result<SettingsSnapshot> {
        let state = self
            .state
            .upgrade()
            .ok_or_else(|| SettingsError::StaleRegistration(self.namespace.clone()))?;
        let inner = state
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = active_entry(&inner, &self.namespace, self.registration)?;
        Ok(entry.snapshot())
    }

    async fn replace(&self, expected_revision: u64, value: Value) -> Result<SettingsSnapshot> {
        self.update(expected_revision, |_| Ok(Some(value))).await
    }

    async fn user_value(&self, field: Option<&str>) -> Result<(SettingsVersion, Option<Value>)> {
        let state = self
            .state
            .upgrade()
            .ok_or_else(|| SettingsError::StaleRegistration(self.namespace.clone()))?;
        reconcile_pending(&state, self.provider.as_ref(), &self.namespace).await?;
        let inner = state
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = active_entry(&inner, &self.namespace, self.registration)?;
        let section = inner.raw.get(&self.namespace).map(|section| &**section);
        let value = match field {
            Some(key) => section.and_then(|value| value.get(key)),
            None => section,
        };
        Ok((
            SettingsVersion {
                scope_id: entry.scope_id.clone(),
                revision: entry.revision,
            },
            value.cloned(),
        ))
    }

    async fn clear(&self, expected_revision: u64) -> Result<SettingsSnapshot> {
        self.update(expected_revision, |_| Ok(None)).await
    }
}

async fn reconcile_pending(
    state: &ServiceState,
    provider: &dyn SettingsProvider,
    namespace: &str,
) -> Result<()> {
    let pending = state
        .inner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .pending
        .contains_key(namespace);
    if pending {
        let _write = state.write_lock.lock().await;
        reconcile(state, provider, namespace).await?;
    }
    Ok(())
}

impl Scope {
    async fn update(
        &self,
        expected_revision: u64,
        edit: impl FnOnce(Option<&Value>) -> Result<Option<Value>> + Send,
    ) -> Result<SettingsSnapshot> {
        if !self.provider.writable() {
            return Err(SettingsError::ReadOnly);
        }
        let state = self
            .state
            .upgrade()
            .ok_or_else(|| SettingsError::StaleRegistration(self.namespace.clone()))?;
        let write_guard = Arc::clone(&state.write_lock).lock_owned().await;
        let (raw, spec) = {
            let inner = state
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = active_entry(&inner, &self.namespace, self.registration)?;
            if entry.revision != expected_revision {
                return Err(SettingsError::Conflict {
                    expected: expected_revision,
                    actual: entry.revision,
                });
            }
            entry
                .revision
                .checked_add(1)
                .ok_or_else(|| SettingsError::InvalidInput("settings revision exhausted".into()))?;
            (
                inner.raw.get(&self.namespace).cloned(),
                Arc::clone(&entry.spec),
            )
        };
        let replacement = edit(raw.as_deref())?
            .map(SettingsSection::try_from)
            .transpose()?;
        let resolved = resolve(&spec, replacement.as_ref())?;
        {
            let mut inner = state
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = active_entry_mut(&mut inner, &self.namespace, self.registration)?;
            entry.writing = true;
        }
        let provider = Arc::clone(&self.provider);
        let namespace = self.namespace.clone();
        let registration = self.registration;
        let mut publication = PublicationGuard {
            state: Arc::clone(&state),
            namespace: namespace.clone(),
            recovery: Reconciliation {
                spec,
                version: Some((registration, expected_revision + 1)),
            },
            armed: false,
            _in_flight: Some(InFlightCommit {
                state: Arc::clone(&state),
                namespace: namespace.clone(),
            }),
            _write: Some(write_guard),
        };
        tokio::spawn(async move {
            publication.armed = true;
            let result = provider
                .compare_and_set(&namespace, raw, replacement.clone())
                .await;
            if let Err(error) = result {
                if matches!(error, SettingsError::OutcomeUnknown(_)) {
                    publication.uncertain();
                    let _ = reconcile(&state, provider.as_ref(), &namespace).await;
                }
                publication.disarm();
                return Err(error);
            }
            let mut inner = state
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match replacement {
                Some(value) => {
                    inner.raw.insert(namespace.clone(), value);
                }
                None => {
                    inner.raw.remove(&namespace);
                }
            }
            // The in-flight commit retains the registration and the write lock owns its revision.
            let entry = inner
                .namespaces
                .get_mut(&namespace)
                .expect("in-flight Settings registration");
            entry.resolved = resolved;
            entry.revision = expected_revision + 1;
            entry.wake_readers();
            publication.disarm();
            Ok(entry.snapshot())
        })
        .await
        .map_err(|error| {
            SettingsError::OutcomeUnknown(format!("Settings commit task failed: {error}"))
        })?
    }
}

fn active_entry<'a>(
    inner: &'a ServiceInner,
    namespace: &str,
    registration: u64,
) -> Result<&'a NamespaceState> {
    require_reconciled(inner, namespace)?;
    inner
        .namespaces
        .get(namespace)
        .filter(|entry| entry.registration == registration && !entry.retiring)
        .ok_or_else(|| SettingsError::StaleRegistration(namespace.to_owned()))
}

fn active_entry_mut<'a>(
    inner: &'a mut ServiceInner,
    namespace: &str,
    registration: u64,
) -> Result<&'a mut NamespaceState> {
    require_reconciled(inner, namespace)?;
    inner
        .namespaces
        .get_mut(namespace)
        .filter(|entry| entry.registration == registration && !entry.retiring)
        .ok_or_else(|| SettingsError::StaleRegistration(namespace.to_owned()))
}

fn resolve(spec: &SettingsSpec, user: Option<&SettingsSection>) -> Result<SettingsSection> {
    let mut inherited = spec.defaults.clone();
    merge(&mut inherited, &spec.base);
    let resolved = match user {
        Some(value)
            if !value.is_object()
                || inherited.as_object().is_none_or(serde_json::Map::is_empty) =>
        {
            value.clone()
        }
        Some(value) => {
            merge(&mut inherited, value);
            SettingsSection::try_from(inherited)?
        }
        None => SettingsSection::try_from(inherited)?,
    };
    spec.validator.validate(&resolved)?;
    Ok(resolved)
}

fn merge(target: &mut Value, overlay: &Value) {
    match (target, overlay) {
        (Value::Object(target), Value::Object(overlay)) => {
            for (key, value) in overlay {
                if let Some(existing) = target.get_mut(key) {
                    merge(existing, value);
                } else {
                    target.insert(key.clone(), value.clone());
                }
            }
        }
        (target, overlay) => {
            *target = overlay.clone();
        }
    }
}

/// Ordinary plugin factory for one Settings registry generation.
#[derive(Clone, Debug, Default)]
pub struct SettingsFactory;

#[async_trait]
impl PluginFactory for SettingsFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() && !desired.as_object().is_some_and(serde_json::Map::is_empty) {
            return Err(MetaError::InvalidInput(
                "Settings configuration must be null or empty".into(),
            ));
        }
        Ok(PreparedActivation::new(Value::Null).requiring_local::<SettingsProviderContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let provider = plan.local::<SettingsProviderContract>()?;
        let raw = provider
            .initial_document()
            .await
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        let settings = Arc::new(Service {
            provider,
            state: Arc::new(ServiceState {
                inner: Mutex::new(ServiceInner {
                    raw,
                    pending: HashMap::new(),
                    migrations: HashSet::new(),
                    next_registration: 0,
                    namespaces: HashMap::new(),
                }),
                write_lock: Arc::new(AsyncMutex::new(())),
            }),
        });
        let supply = plan
            .context()
            .provide_local::<SettingsContract>(settings.clone())?;
        let access = plan
            .context()
            .provide_local::<SettingsAccessContract>(settings)?;
        plan.defer(
            "withdraw Settings registry",
            Box::new(move || {
                Box::pin(async move {
                    drop(access);
                    drop(supply);
                    Ok(())
                })
            }),
        )
    }
}
