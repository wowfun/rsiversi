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
    SettingsDescription, SettingsDocument, SettingsError, SettingsLease, SettingsMetadata,
    SettingsPage, SettingsProvider, SettingsProviderContract, SettingsRegistration, SettingsScope,
    SettingsScopeId, SettingsSnapshot, SettingsSpec, SettingsVersion, validate_namespace,
    validate_section, validate_settings_page,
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
    defaults: Value,
    base: Value,
    validator: Arc<dyn rsi_settings_protocol::SettingsValidator>,
    version: Option<(u64, u64)>,
}

struct PublicationGuard {
    state: Arc<ServiceState>,
    namespace: String,
    recovery: Reconciliation,
    armed: bool,
    in_flight: Option<InFlightCommit>,
    write: Option<tokio::sync::OwnedMutexGuard<()>>,
}
impl PublicationGuard {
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
    if let Some(raw) = &observed {
        validate_section(raw).map_err(|_| SettingsError::RecoveryRequired(namespace.into()))?;
    }
    let resolved = resolve(&pending.defaults, &pending.base, observed.as_ref());
    validate_section(&resolved)
        .and_then(|_| pending.validator.validate(&resolved))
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
    resolved: Value,
    defaults: Value,
    base: Value,
    metadata: SettingsMetadata,
    validator: Arc<dyn rsi_settings_protocol::SettingsValidator>,
    in_flight: usize,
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
    registration: u64,
}

impl Drop for InFlightCommit {
    fn drop(&mut self) {
        let removed = {
            let mut inner = self
                .state
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let remove = inner
                .namespaces
                .get_mut(&self.namespace)
                .filter(|entry| entry.registration == self.registration)
                .is_some_and(|entry| {
                    entry.in_flight = entry.in_flight.saturating_sub(1);
                    entry.retiring && entry.in_flight == 0
                });
            if remove {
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
        Ok(SettingsDescription {
            namespace: namespace.into(),
            version: SettingsVersion {
                scope_id: entry.scope_id.clone(),
                revision: entry.revision,
            },
            defaults: entry.defaults.clone(),
            metadata: entry.metadata.clone(),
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
                let snapshot = scope.when_changed(after, NamespaceState::snapshot).await?;
                let revision = snapshot.revision;
                Ok(Some((snapshot, (scope, Some(revision)))))
            },
        )))
    }
    async fn clear(&self, namespace: &str, expected: &SettingsVersion) -> Result<SettingsSnapshot> {
        let scope = self.resolve_scope(namespace, Some(expected))?;
        scope.clear(expected.revision).await
    }
    async fn set_fields(
        &self,
        namespace: &str,
        expected: &SettingsVersion,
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
                section.extend(fields);
                let section = Value::Object(section);
                validate_section(&section)?;
                Ok(Some(section))
            })
            .await
    }
}

impl Service {
    async fn migrate_section(
        &self,
        spec: &SettingsSpec,
        migration: &dyn rsi_settings_protocol::SettingsMigration,
        mut raw: Option<Value>,
    ) -> Result<Option<Value>> {
        for attempt in 0..3 {
            let replacement = migration.migrate(raw.as_ref())?;
            if let Some(value) = &replacement {
                validate_section(value)?;
            }
            let resolved = resolve(&spec.defaults, &spec.base, replacement.as_ref());
            validate_section(&resolved)?;
            spec.validator.validate(&resolved)?;
            if replacement == raw {
                return Ok(replacement);
            }
            if !self.provider.writable() {
                return Err(SettingsError::ReadOnly);
            }
            let mut publication = PublicationGuard {
                state: Arc::clone(&self.state),
                namespace: spec.namespace.clone(),
                recovery: Reconciliation {
                    defaults: spec.defaults.clone(),
                    base: spec.base.clone(),
                    validator: Arc::clone(&spec.validator),
                    version: None,
                },
                armed: true,
                in_flight: None,
                write: None,
            };
            let result = self
                .provider
                .compare_and_set(&spec.namespace, raw.as_ref(), replacement.as_ref())
                .await;
            if matches!(result, Err(SettingsError::OutcomeUnknown(_))) {
                publication.uncertain();
                let _ = reconcile(&self.state, self.provider.as_ref(), &spec.namespace).await;
                return result;
            }
            publication.armed = false;
            match result {
                Err(SettingsError::ConcurrentDocumentChange) if attempt < 2 => {
                    raw = self.provider.load().await?.remove(&spec.namespace);
                }
                result => return result,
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
                    return Err(SettingsError::DuplicateNamespace(spec.namespace));
                }
                state.raw.get(&spec.namespace).cloned()
            };
            let _reservation = MigrationReservation {
                state: service.state.clone(),
                namespace: spec.namespace.clone(),
            };
            let committed = service
                .migrate_section(&spec, migration.as_ref(), raw)
                .await?;
            {
                let mut state = service
                    .state
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match committed {
                    Some(value) => {
                        state.raw.insert(spec.namespace.clone(), value);
                    }
                    None => {
                        state.raw.remove(&spec.namespace);
                    }
                }
            }
            service.register_inner(spec, true)
        })
        .await
        .map_err(|error| {
            SettingsError::OutcomeUnknown(format!("Settings migration task failed: {error}"))
        })?
    }

    fn register(&self, spec: SettingsSpec) -> Result<SettingsRegistration> {
        self.register_inner(spec, false)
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
    fn register_inner(&self, spec: SettingsSpec, migrating: bool) -> Result<SettingsRegistration> {
        validate_namespace(&spec.namespace)?;
        validate_section(&spec.defaults)?;
        validate_section(&spec.base)?;
        spec.metadata.validate()?;
        let state = self
            .state
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        check_namespace_vacant(&state, &spec.namespace, migrating)?;
        let raw = state.raw.get(&spec.namespace).cloned();
        drop(state);
        if let Some(raw) = &raw {
            validate_section(raw)?;
        }
        let resolved = resolve(&spec.defaults, &spec.base, raw.as_ref());
        validate_section(&resolved)?;
        spec.validator.validate(&resolved)?;
        let mut state = self
            .state
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        check_namespace_vacant(&state, &spec.namespace, migrating)?;
        if state.raw.get(&spec.namespace) != raw.as_ref() {
            return Err(SettingsError::StaleRegistration(spec.namespace));
        }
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
        state.namespaces.insert(
            spec.namespace.clone(),
            NamespaceState {
                registration,
                scope_id,
                revision: 0,
                changes: None,
                resolved,
                defaults: spec.defaults,
                base: spec.base,
                metadata: spec.metadata,
                validator: spec.validator,
                in_flight: 0,
                retiring: false,
            },
        );
        let namespace = spec.namespace;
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
                    if entry.in_flight == 0 {
                        inner.namespaces.remove(&namespace)
                    } else {
                        entry.retiring = true;
                        entry.wake_readers();
                        None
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

fn check_namespace_vacant(state: &ServiceInner, namespace: &str, migrating: bool) -> Result<()> {
    require_reconciled(state, namespace)?;
    if state.namespaces.contains_key(namespace)
        || (!migrating && state.migrations.contains(namespace))
    {
        Err(SettingsError::DuplicateNamespace(namespace.to_owned()))
    } else {
        Ok(())
    }
}

impl Scope {
    async fn when_changed<T>(
        &self,
        after: Option<u64>,
        project: impl Fn(&NamespaceState) -> T,
    ) -> Result<T> {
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
                    return Ok(project(entry));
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
    async fn wait_for_revision(&self, after: Option<u64>) -> Result<u64> {
        self.when_changed(after, |entry| entry.revision).await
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
        validate_section(&value)?;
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
        let section = inner.raw.get(&self.namespace);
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
        let (raw, defaults, base, validator) = {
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
                entry.defaults.clone(),
                entry.base.clone(),
                Arc::clone(&entry.validator),
            )
        };
        let replacement = edit(raw.as_ref())?;
        let resolved = resolve(&defaults, &base, replacement.as_ref());
        validate_section(&resolved)?;
        validator.validate(&resolved)?;
        {
            let mut inner = state
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = active_entry_mut(&mut inner, &self.namespace, self.registration)?;
            if entry.revision != expected_revision {
                return Err(SettingsError::Conflict {
                    expected: expected_revision,
                    actual: entry.revision,
                });
            }
            entry.in_flight = entry.in_flight.checked_add(1).ok_or_else(|| {
                SettingsError::InvalidInput("settings operation count exhausted".into())
            })?;
        }
        let provider = Arc::clone(&self.provider);
        let namespace = self.namespace.clone();
        let registration = self.registration;
        let mut publication = PublicationGuard {
            state: Arc::clone(&state),
            namespace: namespace.clone(),
            recovery: Reconciliation {
                defaults,
                base,
                validator,
                version: Some((registration, expected_revision + 1)),
            },
            armed: false,
            in_flight: Some(InFlightCommit {
                state: Arc::clone(&state),
                namespace: namespace.clone(),
                registration,
            }),
            write: Some(write_guard),
        };
        tokio::spawn(async move {
            publication.armed = true;
            let committed = provider
                .compare_and_set(&namespace, raw.as_ref(), replacement.as_ref())
                .await;
            if matches!(committed, Err(SettingsError::OutcomeUnknown(_))) {
                publication.uncertain();
                let _ = reconcile(&state, provider.as_ref(), &namespace).await;
                drop(publication.in_flight.take());
                drop(publication.write.take());
                return Err(committed.unwrap_err());
            }
            let result = publish_settings_commit(
                &state,
                &namespace,
                registration,
                expected_revision,
                committed,
                &mut publication,
            );
            drop(publication.in_flight.take());
            drop(publication.write.take());
            result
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

fn publish_settings_commit(
    state: &ServiceState,
    namespace: &str,
    registration: u64,
    expected_revision: u64,
    committed: Result<Option<Value>>,
    publication: &mut PublicationGuard,
) -> Result<SettingsSnapshot> {
    let mut inner = state
        .inner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    publication.armed = false;
    if let Ok(committed) = &committed {
        match committed {
            Some(value) => {
                inner.raw.insert(namespace.to_owned(), value.clone());
            }
            None => {
                inner.raw.remove(namespace);
            }
        }
    }

    match inner
        .namespaces
        .get_mut(namespace)
        .filter(|entry| entry.registration == registration)
    {
        Some(entry) => match committed {
            Ok(committed) => {
                if entry.revision == expected_revision {
                    entry.revision = expected_revision
                        .checked_add(1)
                        .expect("write admission checked revision capacity");
                    entry.resolved = resolve(&entry.defaults, &entry.base, committed.as_ref());
                    entry.wake_readers();
                    Ok(entry.snapshot())
                } else {
                    Err(SettingsError::Conflict {
                        expected: expected_revision,
                        actual: entry.revision,
                    })
                }
            }
            Err(error) => Err(error),
        },
        None => Err(SettingsError::StaleRegistration(namespace.to_owned())),
    }
}

fn resolve(defaults: &Value, base: &Value, user: Option<&Value>) -> Value {
    let mut value = defaults.clone();
    merge(&mut value, base);
    if let Some(user) = user {
        merge(&mut value, user);
    }
    value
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
            .load()
            .await
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        for (namespace, section) in &raw {
            validate_namespace(namespace)
                .and_then(|()| validate_section(section).map(|_| ()))
                .map_err(|error| MetaError::Activation(error.to_string()))?;
        }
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
