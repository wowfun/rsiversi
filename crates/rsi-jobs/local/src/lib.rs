//! Tokio-backed process-local Jobs ordinary plugin.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use futures_util::FutureExt;
use rsi_jobs::{
    DEFAULT_MAXIMUM_ACTIVE_JOBS, DEFAULT_MAXIMUM_ACTIVE_JOBS_PER_SCOPE,
    DEFAULT_MAXIMUM_RETAINED_JOBS, DEFAULT_MAXIMUM_RETAINED_JOBS_PER_SCOPE, JobControl,
    JobFinalization, JobOutputRead, JobProducer, JobProducerLease, JobProducerRegistration,
    JobRead, JobScopeAuthority, JobScopeAuthorityState, JobScopeId, JobStatus, JobStream,
    JobSubmission, JobSummary, JobTerminal, Jobs, JobsContract, JobsError, MAXIMUM_JOBS_PER_LIST,
    Result, validate_job_identifier,
};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;
use tokio::sync::Notify;

static NEXT_PROVIDER_ID: AtomicU64 = AtomicU64::new(0);

/// Configuration accepted by [`JobsLocalFactory`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobsLocalConfig {
    /// Maximum simultaneous live jobs in one exact scope generation.
    #[serde(default = "default_maximum_active_jobs_per_scope")]
    pub maximum_active_jobs_per_scope: usize,
    /// Maximum simultaneous live jobs provider-wide.
    #[serde(default = "default_maximum_active_jobs")]
    pub maximum_active_jobs: usize,
    /// Maximum retained records in one exact scope generation.
    #[serde(default = "default_maximum_retained_jobs_per_scope")]
    pub maximum_retained_jobs_per_scope: usize,
    /// Maximum retained records provider-wide.
    #[serde(default = "default_maximum_retained_jobs")]
    pub maximum_retained_jobs: usize,
    /// Maximum current scope mappings, including empty scopes.
    #[serde(default = "default_maximum_scopes")]
    pub maximum_scopes: usize,
    /// Explicit lifecycle wait bound in milliseconds.
    #[serde(default = "default_shutdown_timeout_ms")]
    pub shutdown_timeout_ms: u64,
}

const fn default_maximum_active_jobs_per_scope() -> usize {
    DEFAULT_MAXIMUM_ACTIVE_JOBS_PER_SCOPE
}

const fn default_maximum_active_jobs() -> usize {
    DEFAULT_MAXIMUM_ACTIVE_JOBS
}

const fn default_maximum_retained_jobs_per_scope() -> usize {
    DEFAULT_MAXIMUM_RETAINED_JOBS_PER_SCOPE
}

const fn default_maximum_retained_jobs() -> usize {
    DEFAULT_MAXIMUM_RETAINED_JOBS
}

const fn default_maximum_scopes() -> usize {
    1024
}

const fn default_shutdown_timeout_ms() -> u64 {
    10_000
}

impl Default for JobsLocalConfig {
    fn default() -> Self {
        Self {
            maximum_active_jobs_per_scope: default_maximum_active_jobs_per_scope(),
            maximum_active_jobs: default_maximum_active_jobs(),
            maximum_retained_jobs_per_scope: default_maximum_retained_jobs_per_scope(),
            maximum_retained_jobs: default_maximum_retained_jobs(),
            maximum_scopes: default_maximum_scopes(),
            shutdown_timeout_ms: default_shutdown_timeout_ms(),
        }
    }
}

impl JobsLocalConfig {
    fn validate(&self) -> Result<()> {
        for (name, value) in [
            (
                "maximum_active_jobs_per_scope",
                self.maximum_active_jobs_per_scope,
            ),
            ("maximum_active_jobs", self.maximum_active_jobs),
            (
                "maximum_retained_jobs_per_scope",
                self.maximum_retained_jobs_per_scope,
            ),
            ("maximum_retained_jobs", self.maximum_retained_jobs),
            ("maximum_scopes", self.maximum_scopes),
        ] {
            if value == 0 || value > 65_536 {
                return Err(JobsError::InvalidInput(format!(
                    "{name} must be within 1..=65536"
                )));
            }
        }
        if self.maximum_active_jobs_per_scope > self.maximum_active_jobs {
            return Err(JobsError::InvalidInput(
                "maximum_active_jobs_per_scope cannot exceed maximum_active_jobs".into(),
            ));
        }
        if self.maximum_retained_jobs_per_scope > self.maximum_retained_jobs {
            return Err(JobsError::InvalidInput(
                "maximum_retained_jobs_per_scope cannot exceed maximum_retained_jobs".into(),
            ));
        }
        if self.maximum_retained_jobs_per_scope > MAXIMUM_JOBS_PER_LIST {
            return Err(JobsError::InvalidInput(format!(
                "maximum_retained_jobs_per_scope cannot exceed the list bound of {MAXIMUM_JOBS_PER_LIST}"
            )));
        }
        if self.maximum_active_jobs > self.maximum_retained_jobs
            || self.maximum_active_jobs_per_scope > self.maximum_retained_jobs_per_scope
        {
            return Err(JobsError::InvalidInput(
                "active job capacity cannot exceed retained record capacity".into(),
            ));
        }
        if self.shutdown_timeout_ms == 0 || self.shutdown_timeout_ms > 300_000 {
            return Err(JobsError::InvalidInput(
                "shutdown_timeout_ms must be within 1..=300000".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Service {
    config: JobsLocalConfig,
    provider_id: u64,
    registry: Mutex<Registry>,
    changed: Notify,
    self_weak: Weak<Service>,
}

#[derive(Debug, Default)]
struct Registry {
    closed: bool,
    next_id: u64,
    next_scope_generation: u64,
    next_producer_generation: u64,
    producers: HashMap<String, ProducerEntry>,
    scopes: HashMap<JobScopeId, Weak<JobScopeAuthorityState>>,
    #[cfg(test)]
    scope_sweep_capacity: usize,
    jobs: BTreeMap<String, JobRecord>,
    retention_by_scope: HashMap<u64, ScopeRetention>,
    evictable: BTreeMap<u64, String>,
    #[cfg(test)]
    eviction_candidates_examined: usize,
    #[cfg(test)]
    scope_records_examined: std::cell::Cell<usize>,
    reservations_global: usize,
    active_global: usize,
    active_by_producer: HashMap<u64, usize>,
}

#[derive(Debug, Default, Eq, PartialEq)]
struct ScopeRetention {
    active: usize,
    starting: usize,
    members: BTreeMap<u64, String>,
    evictable: BTreeSet<u64>,
}

impl Registry {
    fn scope_records(&self, generation: u64) -> impl Iterator<Item = (&String, &JobRecord)> {
        self.retention_by_scope
            .get(&generation)
            .into_iter()
            .flat_map(|scope| scope.members.values())
            .map(|id| {
                #[cfg(test)]
                self.scope_records_examined
                    .set(self.scope_records_examined.get() + 1);
                (id, self.jobs.get(id).expect("scope member is retained"))
            })
            .filter(move |(_, record)| record.visible_in(generation))
    }

    fn release_scope(&mut self, generation: u64) {
        let scope = self
            .retention_by_scope
            .get_mut(&generation)
            .expect("active scope");
        scope.active -= 1;
        if scope.active == 0 && scope.members.is_empty() {
            self.retention_by_scope.remove(&generation);
        }
    }

    fn unlink_scope(&mut self, generation: u64, sequence: u64) {
        let scope = self
            .retention_by_scope
            .get_mut(&generation)
            .expect("every retained job has a scope");
        scope.members.remove(&sequence);
        scope.evictable.remove(&sequence);
        if scope.active == 0 && scope.members.is_empty() {
            self.retention_by_scope.remove(&generation);
        }
    }

    fn insert_record(&mut self, id: &str, record: JobRecord) {
        if let Retention::Attached(turn) = &record.retention {
            self.retention_by_scope
                .entry(turn.generation())
                .or_default()
                .members
                .insert(record.sequence, id.to_owned());
        }
        self.retention_by_scope
            .entry(record.scope.generation())
            .or_default()
            .members
            .insert(record.sequence, id.to_owned());
        record.notify_roster();
        let previous = self.jobs.insert(id.to_owned(), record);
        assert!(previous.is_none(), "published job identities are unique");
    }

    fn refresh_eligibility(&mut self, id: &str) {
        let record = self
            .jobs
            .get(id)
            .expect("eligibility requires a retained job");
        let scope = self
            .retention_by_scope
            .get_mut(&record.scope.generation())
            .expect("every retained job has a scope count");
        if record.status.is_terminal()
            && (record.reported || record.announced)
            && record.readers == 0
        {
            scope.evictable.insert(record.sequence);
            self.evictable
                .entry(record.sequence)
                .or_insert_with(|| id.to_owned());
        } else {
            scope.evictable.remove(&record.sequence);
            self.evictable.remove(&record.sequence);
        }
    }

    fn remove_record(&mut self, id: &str) {
        let record = self
            .jobs
            .remove(id)
            .expect("eviction candidate is retained");
        if let Retention::Attached(turn) = &record.retention {
            self.unlink_scope(turn.generation(), record.sequence);
        }
        record.notify_roster();
        self.unlink_scope(record.scope.generation(), record.sequence);
        self.evictable.remove(&record.sequence);
    }

    fn oldest_evictable(&mut self, scope_generation: Option<u64>) -> Option<String> {
        let sequence = match scope_generation {
            Some(generation) => *self
                .retention_by_scope
                .get(&generation)?
                .evictable
                .first()?,
            None => *self.evictable.first_key_value()?.0,
        };
        #[cfg(test)]
        {
            self.eviction_candidates_examined += 1;
        }
        self.evictable.get(&sequence).cloned()
    }
}

struct JobReadLease<'a> {
    service: &'a Service,
    id: &'a str,
}

impl Drop for JobReadLease<'_> {
    fn drop(&mut self) {
        let mut registry = lock(&self.service.registry);
        let record = registry
            .jobs
            .get_mut(self.id)
            .expect("an admitted reader prevents record eviction");
        record.readers = record
            .readers
            .checked_sub(1)
            .expect("every admitted read has one release");
        if record.readers == 0 && record.status.is_terminal() {
            record.settled.notify_waiters();
            if record.reported && matches!(record.retention, Retention::Attached(_)) {
                registry.remove_record(self.id);
            } else if record.reported || record.announced {
                registry.refresh_eligibility(self.id);
            }
        }
    }
}

#[derive(Clone, Debug)]
struct ProducerEntry {
    generation: u64,
    producer: Arc<dyn JobProducer>,
}

struct Publication {
    name: String,
    producer: String,
    origin: Option<String>,
    reporting: rsi_jobs::JobReporting,
}

#[derive(Debug)]
enum Retention {
    Automatic,
    Required,
    Attached(JobScopeAuthority),
    Background(Option<Box<[Vec<u8>; 2]>>),
}

#[derive(Debug)]
struct JobRecord {
    sequence: u64,
    scope: JobScopeAuthority,
    name: String,
    description: Option<String>,
    producer: String,
    origin: Option<String>,
    producer_generation: u64,
    status: JobStatus,
    control: Option<Arc<dyn JobControl>>,
    terminal: Option<JobTerminal>,
    retention: Retention,
    reported: bool,
    announced: bool,
    started_ms: u64,
    finished_ms: Option<u64>,
    readers: usize,
    stream_ends: [u64; 2],
    settled: Arc<Notify>,
}

fn now_ms() -> u64 {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

impl JobRecord {
    fn visible_in(&self, generation: u64) -> bool {
        match &self.retention {
            Retention::Attached(turn) => turn.generation() == generation,
            _ => self.scope.generation() == generation,
        }
    }

    fn request_stop(&mut self) -> Option<Arc<dyn JobControl>> {
        if self.status != JobStatus::Running {
            return None;
        }
        self.status = JobStatus::Stopping;
        self.notify_roster();
        self.control.clone()
    }

    fn notify_roster(&self) {
        match &self.retention {
            Retention::Attached(turn) => turn.notify_roster(),
            _ => self.scope.notify_roster(),
        }
    }

    fn retained_preview(&self, id: &str, limits: [usize; 2]) -> Option<JobRead> {
        let Retention::Background(Some(tail)) = &self.retention else {
            return None;
        };
        let sample = |index: usize| {
            let end = self.stream_ends[index];
            let bytes = &tail[index];
            let start = bytes.len().saturating_sub(limits[index]);
            let oldest_offset = end - (bytes.len() - start) as u64;
            JobOutputRead {
                bytes: bytes[start..].to_vec(),
                oldest_offset,
                next_offset: end,
                lossy: oldest_offset > 0,
                full_output: None,
            }
        };
        Some(JobRead {
            job: self.summary(id),
            stdout: sample(0),
            stderr: sample(1),
        })
    }

    fn summary(&self, id: &str) -> JobSummary {
        JobSummary {
            id: id.to_owned(),
            name: self.name.clone(),
            producer: self.producer.clone(),
            origin: self.origin.clone(),
            status: self.status,
            requires_report: matches!(self.retention, Retention::Required | Retention::Attached(_)),
            reported: self.reported,
            terminal: self.terminal.clone(),
            output_retained: self.control.is_some(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Reservation {
    scope: u64,
    foreground: Option<u64>,
    producer: u64,
}

impl Reservation {
    fn scopes(self) -> impl Iterator<Item = u64> {
        std::iter::once(self.scope).chain(self.foreground)
    }
}

fn mark_uncertain(scope: &JobScopeAuthority, foreground: Option<&JobScopeAuthority>) {
    scope.mark_outcome_unknown();
    if let Some(turn) = foreground {
        turn.mark_outcome_unknown();
    }
}

#[async_trait]
impl Jobs for Service {
    fn register_producer(&self, registration: JobProducerRegistration) -> Result<JobProducerLease> {
        validate_job_identifier("job producer name", &registration.name)?;
        let generation = {
            let mut registry = lock(&self.registry);
            if registry.closed {
                return Err(JobsError::ShuttingDown);
            }
            let Registry {
                producers,
                next_producer_generation,
                ..
            } = &mut *registry;
            let std::collections::hash_map::Entry::Vacant(slot) =
                producers.entry(registration.name.clone())
            else {
                return Err(JobsError::DuplicateProducer(registration.name));
            };
            let generation = next_generation(
                next_producer_generation,
                "job producer generation exhausted",
            )?;
            slot.insert(ProducerEntry {
                generation,
                producer: registration.producer,
            });
            generation
        };

        let name = registration.name;
        let withdraw_service = self.self_weak.clone();
        let withdraw_name = name.clone();
        let settle_service = self.self_weak.clone();
        Ok(JobProducerLease::new(
            move || {
                if let Some(service) = withdraw_service.upgrade() {
                    service.withdraw_producer(&withdraw_name, generation);
                }
            },
            move || async move {
                let Some(service) = settle_service.upgrade() else {
                    return Ok(());
                };
                service
                    .wait_for_producer(generation, service.config.shutdown_timeout_ms)
                    .await
            },
        ))
    }

    fn find_scope(&self, id: &JobScopeId) -> Option<JobScopeAuthority> {
        let state = lock(&self.registry).scopes.get(id)?.upgrade()?;
        state
            .is_active()
            .then(|| JobScopeAuthority::from_provider_state(state))
    }

    fn acquire_scope(&self, id: JobScopeId) -> Result<JobScopeAuthority> {
        let mut registry = lock(&self.registry);
        if registry.closed {
            return Err(JobsError::ShuttingDown);
        }
        if let Some(state) = registry.scopes.get(&id).and_then(Weak::upgrade) {
            let authority = JobScopeAuthority::from_provider_state(state);
            if authority.is_active() {
                return Ok(authority);
            }
        }
        registry.scopes.remove(&id);
        if registry.scopes.len() >= self.config.maximum_scopes {
            #[cfg(test)]
            {
                registry.scope_sweep_capacity += registry.scopes.capacity();
            }
            prune_dead_scopes(&mut registry.scopes);
        }
        if registry.scopes.len() >= self.config.maximum_scopes {
            return Err(JobsError::Capacity);
        }
        let generation = next_generation(
            &mut registry.next_scope_generation,
            "job scope generation exhausted",
        )?;
        let authority = JobScopeAuthority::provider_owned(id.clone(), self.provider_id, generation);
        registry.scopes.insert(id, authority.provider_state());
        Ok(authority)
    }

    async fn submit(&self, scope: &JobScopeAuthority, submission: JobSubmission) -> Result<String> {
        rsi_jobs::validate_job_label(&submission.name)?;
        validate_job_identifier("job producer name", &submission.producer)?;
        if let Some(origin) = &submission.origin {
            validate_job_identifier("job origin", origin)?;
        }
        let foreground = if let rsi_jobs::JobReporting::Notify {
            description,
            foreground,
            ..
        } = &submission.reporting
        {
            if let Some(description) = description {
                rsi_jobs::validate_job_label(description)?;
            }
            foreground.as_ref()
        } else {
            None
        };
        let executor = tokio::runtime::Handle::try_current()
            .map_err(|_| JobsError::Execution("Tokio runtime is unavailable".into()))?;

        let owner = self.self_weak.upgrade().ok_or(JobsError::ShuttingDown)?;
        let (producer, reservation) = {
            let mut registry = lock(&self.registry);
            self.validate_scope(&registry, scope)?;
            if let Some(turn) = foreground {
                self.validate_scope(&registry, turn)?;
                if turn.same_generation(scope) {
                    return Err(JobsError::InvalidInput(
                        "foreground and resident scopes must differ".into(),
                    ));
                }
            }
            let producer = registry
                .producers
                .get(&submission.producer)
                .cloned()
                .ok_or_else(|| JobsError::UnknownProducer(submission.producer.clone()))?;
            let reservation = Reservation {
                scope: scope.generation(),
                foreground: foreground.map(JobScopeAuthority::generation),
                producer: producer.generation,
            };
            self.reserve(&mut registry, reservation)?;
            (producer.producer, reservation)
        };

        // Dropping the receipt cannot cancel an admitted producer.
        let (reply, receipt) = tokio::sync::oneshot::channel();
        executor.spawn(owner.run_submission(
            scope.clone(),
            submission,
            producer,
            reservation,
            reply,
        ));
        receipt
            .await
            .map_err(|_| JobsError::Execution("job admission task failed".into()))?
    }

    fn promote(
        &self,
        scope: &JobScopeAuthority,
        id: &str,
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> Result<bool> {
        let mut registry = lock(&self.registry);
        self.validate_scope(&registry, scope)?;
        let record = visible_record_mut(&mut registry, scope, id)?;
        let Retention::Attached(_) = record.retention else {
            return Err(JobsError::InvalidInput("job is not attached".into()));
        };
        if record.status != JobStatus::Running || cancellation.is_cancelled() {
            return Ok(false);
        }
        record.retention = Retention::Background(None);
        record.scope.notify_roster();
        let sequence = record.sequence;
        registry.release_scope(scope.generation());
        registry.unlink_scope(scope.generation(), sequence);
        scope.notify_roster();
        Ok(true)
    }

    fn list(&self, scope: &JobScopeAuthority) -> Result<Vec<JobSummary>> {
        let registry = lock(&self.registry);
        self.validate_scope(&registry, scope)?;
        let records = registry
            .scope_records(scope.generation())
            .map(|(id, record)| record.summary(id))
            .collect::<Vec<_>>();
        debug_assert!(records.len() <= MAXIMUM_JOBS_PER_LIST);
        Ok(records)
    }

    fn roster(&self, scope: &JobScopeAuthority) -> Result<Vec<rsi_jobs::JobRosterRow>> {
        let registry = lock(&self.registry);
        self.validate_scope(&registry, scope)?;
        Ok(registry
            .scope_records(scope.generation())
            .map(|(id, record)| rsi_jobs::JobRosterRow {
                id: id.clone(),
                name: record.name.clone(),
                description: record.description.clone(),
                origin: record.origin.clone(),
                status: record.status,
                started_ms: record.started_ms,
                finished_ms: record.finished_ms,
                output_retained: !record.status.is_terminal()
                    || record.control.is_some() && record.stream_ends != [0; 2]
                    || matches!(record.retention, Retention::Background(Some(_))),
            })
            .collect())
    }

    fn request_stop(&self, scope: &JobScopeAuthority, id: &str, origin: &str) -> Result<()> {
        let control = {
            let mut registry = lock(&self.registry);
            self.validate_scope(&registry, scope)?;
            let record = visible_record_mut(&mut registry, scope, id)?;
            if record.origin.as_deref() != Some(origin) {
                return Err(JobsError::UnknownJob(id.into()));
            }
            record.request_stop()
        };
        if let Some(control) = control {
            contained_cancel(&control)?;
        }
        Ok(())
    }

    fn active_count(&self) -> usize {
        lock(&self.registry).active_global
    }

    fn active(&self, scope: &JobScopeAuthority) -> Result<Vec<rsi_jobs::ActiveJob>> {
        let registry = lock(&self.registry);
        self.validate_scope(&registry, scope)?;
        Ok(registry
            .scope_records(scope.generation())
            .filter(|(_, record)| !record.status.is_terminal())
            .map(|(id, record)| rsi_jobs::ActiveJob {
                id: id.clone(),
                label: record
                    .description
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&record.name)
                    .to_owned(),
            })
            .collect())
    }

    fn get(&self, scope: &JobScopeAuthority, id: &str) -> Result<JobSummary> {
        validate_job_identifier("job identity", id)?;
        let registry = lock(&self.registry);
        self.validate_scope(&registry, scope)?;
        let record = visible_record(&registry, scope, id)?;
        Ok(record.summary(id))
    }

    fn output_watch(
        &self,
        scope: &JobScopeAuthority,
        id: Option<&str>,
        origin: &str,
    ) -> Result<Option<rsi_jobs::JobOutputWatch>> {
        let (id, control) = {
            let registry = lock(&self.registry);
            self.validate_scope(&registry, scope)?;
            if let Some(id) = id {
                let record = originating_record(&registry, scope, id, origin)?;
                (id.to_owned(), record.control.clone())
            } else {
                let Some((id, record)) = registry
                    .scope_records(scope.generation())
                    .find(|(_, record)| record.origin.as_deref() == Some(origin))
                else {
                    return Ok(None);
                };
                (id.clone(), record.control.clone())
            }
        };
        let changes = std::panic::catch_unwind(AssertUnwindSafe(|| {
            control.and_then(|control| control.output_changes())
        }))
        .map_err(|_| JobsError::Execution("job output subscription panicked".into()))?;
        Ok(Some(rsi_jobs::JobOutputWatch { id, changes }))
    }

    fn peek(
        &self,
        scope: &JobScopeAuthority,
        id: &str,
        origin: &str,
        limits: [usize; 2],
    ) -> Result<Option<JobRead>> {
        validate_job_identifier("job identity", id)?;
        validate_job_identifier("job origin", origin)?;
        if limits.iter().any(|limit| !(1..=32 * 1024).contains(limit)) {
            return Err(JobsError::InvalidInput("invalid peek bound".into()));
        }
        let (control, sequence) = {
            let registry = lock(&self.registry);
            self.validate_scope(&registry, scope)?;
            let record = originating_record(&registry, scope, id, origin)?;
            let Some(control) = &record.control else {
                return Ok(record.retained_preview(id, limits));
            };
            (Arc::clone(control), record.sequence)
        };
        let sample = |stream, maximum| {
            std::panic::catch_unwind(AssertUnwindSafe(|| control.peek(stream, maximum)))
                .map_err(|_| JobsError::Execution("job preview panicked".into()))?
        };
        let (Some(stdout), Some(stderr)) = (
            sample(JobStream::Stdout, limits[0])?,
            sample(JobStream::Stderr, limits[1])?,
        ) else {
            return Ok(None);
        };
        for (read, limit) in [(&stdout, limits[0]), (&stderr, limits[1])] {
            if read.bytes.len() > limit
                || read.oldest_offset.checked_add(read.bytes.len() as u64) != Some(read.next_offset)
            {
                return Err(JobsError::Execution("invalid job preview".into()));
            }
        }
        let registry = lock(&self.registry);
        self.validate_scope(&registry, scope)?;
        let record = originating_record(&registry, scope, id, origin)?;
        if record.sequence != sequence {
            return Err(JobsError::UnknownJob(id.into()));
        }
        if !record
            .control
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &control))
        {
            return Ok(record.retained_preview(id, limits));
        }
        Ok(Some(JobRead {
            job: record.summary(id),
            stdout,
            stderr,
        }))
    }

    fn read(
        &self,
        scope: &JobScopeAuthority,
        id: &str,
        stdout_offset: u64,
        stderr_offset: u64,
    ) -> Result<JobRead> {
        validate_job_identifier("job identity", id)?;
        let (control, terminal, background) = {
            let mut registry = lock(&self.registry);
            self.validate_scope(&registry, scope)?;
            let record = visible_record_mut(&mut registry, scope, id)?;
            let Some(control) = &record.control else {
                return Ok(JobRead {
                    job: record.summary(id),
                    stdout: compacted_read(record.stream_ends[0], stdout_offset),
                    stderr: compacted_read(record.stream_ends[1], stderr_offset),
                });
            };
            record.readers = record.readers.checked_add(1).ok_or(JobsError::Capacity)?;
            let snapshot = (
                control.clone(),
                record.status.is_terminal(),
                matches!(record.retention, Retention::Background(_)),
            );
            if record.announced && record.readers == 1 {
                registry.refresh_eligibility(id);
            }
            snapshot
        };
        let _read_lease = JobReadLease { service: self, id };
        let stream = |stream, offset| {
            contained_read(&control, stream, offset)
                .map_err(|error| self.read_failure(scope, id, error))
        };
        let read = || -> Result<_> {
            Ok((
                stream(JobStream::Stdout, stdout_offset)?,
                stream(JobStream::Stderr, stderr_offset)?,
            ))
        };
        let (mut stdout, mut stderr) = read()?;
        if !terminal {
            {
                let registry = lock(&self.registry);
                let record = &registry.jobs[id];
                if !record.status.is_terminal() {
                    return Ok(JobRead {
                        job: record.summary(id),
                        stdout,
                        stderr,
                    });
                }
            }
            // The first sample raced settlement and may precede the last write.
            (stdout, stderr) = read()?;
        }
        let ends = [stdout.next_offset, stderr.next_offset];
        let tail = if background && ends != [0; 2] {
            panel_tail(&control, ends, [&stdout, &stderr])
        } else {
            None
        };
        let job = {
            let mut registry = lock(&self.registry);
            let record = registry
                .jobs
                .get_mut(id)
                .expect("an admitted read retains its record");
            if !record.reported {
                if let Retention::Background(saved) = &mut record.retention {
                    *saved = tail;
                }
                record.stream_ends = ends;
                record.reported = true;
                // The local control snapshot outlives this guard.
                record.control = None;
                record.notify_roster();
            }
            record.summary(id)
        };
        Ok(JobRead {
            job,
            stdout,
            stderr,
        })
    }

    async fn wait(
        &self,
        scope: &JobScopeAuthority,
        id: &str,
        stdout_offset: u64,
        stderr_offset: u64,
    ) -> Result<JobRead> {
        self.wait_visible(scope, id, false, stdout_offset, stderr_offset)
            .await
    }

    async fn kill(&self, scope: &JobScopeAuthority, id: &str) -> Result<JobRead> {
        self.wait_visible(scope, id, true, 0, 0).await
    }

    async fn finalize_scope(&self, scope: &JobScopeAuthority) -> Result<JobFinalization> {
        let controls = {
            let mut registry = lock(&self.registry);
            self.validate_scope(&registry, scope)?;
            scope.revoke();
            // validate_scope established this exact generation under the same lock.
            registry.scopes.remove(scope.id());
            let generation = scope.generation();
            if !registry.retention_by_scope.contains_key(&generation) {
                return Ok(JobFinalization {
                    unreported: Vec::new(),
                    outcome_unknown: scope.has_unknown_outcome(),
                });
            }
            let Registry {
                retention_by_scope,
                jobs,
                ..
            } = &mut *registry;
            let mut controls = Vec::new();
            if let Some(retained) = retention_by_scope.get(&generation) {
                for id in retained.members.values() {
                    let record = jobs.get_mut(id).expect("scope member is retained");
                    if let Some(control) = record.request_stop() {
                        controls.push(control);
                    }
                }
            }
            controls
        };
        for control in controls {
            let _ = contained_cancel(&control);
        }
        let Some(service) = self.self_weak.upgrade() else {
            return Err(JobsError::ShuttingDown);
        };
        let authority = scope.clone();
        let mut reaper = tokio::spawn(async move { service.finalize_generation(authority).await });
        match tokio::time::timeout(
            Duration::from_millis(self.config.shutdown_timeout_ms),
            &mut reaper,
        )
        .await
        {
            Ok(Ok(result)) => result,
            Ok(Err(error)) => Err(JobsError::Execution(format!(
                "job finalization reaper failed: {error}"
            ))),
            Err(_) => Err(JobsError::CancellationTimeout),
        }
    }

    async fn cancel_all(&self) -> Result<()> {
        self.withdraw_all();
        self.wait_for_all(self.config.shutdown_timeout_ms).await
    }
}

impl Service {
    fn validate_scope(&self, registry: &Registry, scope: &JobScopeAuthority) -> Result<()> {
        if registry.closed {
            return Err(JobsError::ShuttingDown);
        }
        if scope_is_current(registry, self.provider_id, scope) {
            Ok(())
        } else {
            Err(JobsError::ScopeClosed)
        }
    }

    fn reserve(&self, registry: &mut Registry, reservation: Reservation) -> Result<()> {
        if registry.active_global >= self.config.maximum_active_jobs
            || reservation.scopes().any(|generation| {
                registry
                    .retention_by_scope
                    .get(&generation)
                    .is_some_and(|scope| scope.active >= self.config.maximum_active_jobs_per_scope)
            })
        {
            return Err(JobsError::Capacity);
        }
        compact_for_admission(registry, &self.config, reservation.scopes())?;
        for generation in reservation.scopes() {
            let scope = registry.retention_by_scope.entry(generation).or_default();
            scope.active += 1;
            scope.starting += 1;
        }
        registry.active_global += 1;
        *registry
            .active_by_producer
            .entry(reservation.producer)
            .or_default() += 1;
        registry.reservations_global += 1;
        Ok(())
    }

    fn failed_start(&self, reservation: Reservation) {
        let mut registry = lock(&self.registry);
        release_reservation_count(&mut registry, reservation);
        decrement_active(&mut registry, reservation);
        drop(registry);
        self.changed.notify_waiters();
    }

    fn settle(&self, id: &str, control: &Arc<dyn JobControl>, terminal: JobTerminal) -> bool {
        let stream_ends = capture_stream_ends(control);
        let mut registry = lock(&self.registry);
        let record = registry
            .jobs
            .get_mut(id)
            .expect("active jobs cannot be evicted");
        let foreground = match &record.retention {
            Retention::Attached(turn) => Some(turn),
            _ => None,
        };
        let reservation = Reservation {
            scope: record.scope.generation(),
            foreground: foreground.map(JobScopeAuthority::generation),
            producer: record.producer_generation,
        };
        if terminal.status == JobStatus::OutcomeUnknown {
            mark_uncertain(&record.scope, foreground);
        }
        let background = matches!(record.retention, Retention::Background(_));
        record.status = terminal.status;
        record.finished_ms = Some(now_ms().max(record.started_ms));
        record.terminal = Some(terminal);
        record.stream_ends = stream_ends;
        record.notify_roster();
        if matches!(record.retention, Retention::Automatic) {
            record.reported = true;
            record.control = None;
        }
        let settled = Arc::clone(&record.settled);
        if record.reported && record.readers == 0 {
            registry.refresh_eligibility(id);
        }
        decrement_active(&mut registry, reservation);
        drop(registry);
        settled.notify_waiters();
        self.changed.notify_waiters();
        background
    }

    async fn wait_visible(
        &self,
        scope: &JobScopeAuthority,
        id: &str,
        cancel: bool,
        stdout_offset: u64,
        stderr_offset: u64,
    ) -> Result<JobRead> {
        validate_job_identifier("job identity", id)?;
        let mut reader = None;
        loop {
            let (notified, control) = {
                let mut registry = lock(&self.registry);
                self.validate_scope(&registry, scope)?;
                let record = visible_record_mut(&mut registry, scope, id)?;
                if record.status.is_terminal() {
                    drop(registry);
                    return self.read(scope, id, stdout_offset, stderr_offset);
                }
                if reader.is_none() {
                    record.readers = record.readers.checked_add(1).ok_or(JobsError::Capacity)?;
                    reader = Some(JobReadLease { service: self, id });
                }
                let notified = Arc::clone(&record.settled).notified_owned();
                let control = if cancel { record.request_stop() } else { None };
                (notified, control)
            };
            if let Some(control) = control {
                contained_cancel(&control)?;
            }
            notified.await;
        }
    }

    async fn uncollected_completion(&self, id: &str) -> Option<(JobSummary, u64)> {
        loop {
            let released = {
                let registry = lock(&self.registry);
                let record = registry.jobs.get(id)?;
                if record.reported
                    || registry.closed
                    || !record.scope.is_active()
                    || registry.producers.get(&record.producer)?.generation
                        != record.producer_generation
                {
                    return None;
                }
                if record.readers == 0 {
                    return Some((
                        record.summary(id),
                        record.stream_ends[0].saturating_add(record.stream_ends[1]),
                    ));
                }
                Arc::clone(&record.settled).notified_owned()
            };
            released.await;
        }
    }

    fn read_failure(&self, scope: &JobScopeAuthority, id: &str, error: JobsError) -> JobsError {
        let registry = lock(&self.registry);
        if visible_record(&registry, scope, id)
            .is_ok_and(|record| record.status == JobStatus::OutcomeUnknown)
        {
            JobsError::OutcomeUnknown
        } else {
            error
        }
    }

    fn withdraw_producer(&self, name: &str, generation: u64) {
        let (retired, controls) = {
            let mut registry = lock(&self.registry);
            let retired = if registry
                .producers
                .get(name)
                .is_some_and(|entry| entry.generation == generation)
            {
                registry.producers.remove(name)
            } else {
                None
            };
            let controls = registry
                .jobs
                .values_mut()
                .filter(|record| record.producer_generation == generation)
                .filter_map(JobRecord::request_stop)
                .collect::<Vec<_>>();
            (retired, controls)
        };
        for control in controls {
            let _ = contained_cancel(&control);
        }
        drop(retired);
    }

    async fn wait_for_producer(&self, generation: u64, timeout_ms: u64) -> Result<()> {
        let wait = async {
            loop {
                let notified = self.changed.notified();
                if !lock(&self.registry)
                    .active_by_producer
                    .contains_key(&generation)
                {
                    return;
                }
                notified.await;
            }
        };
        tokio::time::timeout(Duration::from_millis(timeout_ms), wait)
            .await
            .map_err(|_| JobsError::CancellationTimeout)
    }

    async fn finalize_generation(&self, scope: JobScopeAuthority) -> Result<JobFinalization> {
        let generation = scope.generation();
        loop {
            let notified = self.changed.notified();
            if lock(&self.registry)
                .retention_by_scope
                .get(&generation)
                .is_none_or(|scope| scope.active == 0)
            {
                break;
            }
            notified.await;
        }
        let mut unreported = Vec::new();
        loop {
            let mut retired = Vec::new();
            let released = {
                let mut registry = lock(&self.registry);
                let start = unreported.len();
                let mut released = None;
                let Registry {
                    jobs,
                    retention_by_scope,
                    ..
                } = &mut *registry;
                if let Some(retained) = retention_by_scope.get(&generation) {
                    for id in retained.members.values() {
                        let record = jobs.get_mut(id).expect("scope member is retained");
                        if !matches!(
                            record.retention,
                            Retention::Required | Retention::Attached(_)
                        ) || record.reported
                        {
                            continue;
                        }
                        if record.readers != 0 {
                            released = Some(record.settled.clone().notified_owned());
                            break;
                        }
                        record.reported = true;
                        retired.push(record.control.take());
                        unreported.push(record.summary(id));
                    }
                }
                for job in &unreported[start..] {
                    if matches!(registry.jobs[&job.id].retention, Retention::Attached(_)) {
                        registry.remove_record(&job.id);
                    } else {
                        registry.refresh_eligibility(&job.id);
                    }
                }
                released
            };
            drop(retired);
            let Some(released) = released else {
                break;
            };
            released.await;
        }
        Ok(JobFinalization {
            unreported,
            outcome_unknown: scope.has_unknown_outcome(),
        })
    }

    fn withdraw_all(&self) {
        let (retired, controls) = {
            let mut registry = lock(&self.registry);
            registry.closed = true;
            let retired = std::mem::take(&mut registry.producers);
            for state in registry.scopes.values().filter_map(Weak::upgrade) {
                state.revoke();
            }
            registry.scopes.clear();
            let controls = registry
                .jobs
                .values_mut()
                .filter_map(JobRecord::request_stop)
                .collect::<Vec<_>>();
            (retired, controls)
        };
        for control in controls {
            let _ = contained_cancel(&control);
        }
        drop(retired);
    }

    async fn wait_for_all(&self, timeout_ms: u64) -> Result<()> {
        let wait = async {
            loop {
                let notified = self.changed.notified();
                if lock(&self.registry).active_global == 0 {
                    return;
                }
                notified.await;
            }
        };
        tokio::time::timeout(Duration::from_millis(timeout_ms), wait)
            .await
            .map_err(|_| JobsError::CancellationTimeout)
    }

    async fn shutdown(&self) -> std::result::Result<(), String> {
        self.withdraw_all();
        self.wait_for_all(self.config.shutdown_timeout_ms)
            .await
            .map_err(|error| error.to_string())
    }

    fn settle_unpublished(&self, reservation: Reservation) {
        let mut registry = lock(&self.registry);
        decrement_active(&mut registry, reservation);
        drop(registry);
        self.changed.notify_waiters();
    }
}

/// Ordinary factory for one local Jobs control-plane generation.
#[derive(Clone, Debug, Default)]
pub struct JobsLocalFactory;

#[async_trait]
impl PluginFactory for JobsLocalFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config = if desired.is_null() {
            JobsLocalConfig::default()
        } else {
            serde_json::from_value(desired.clone())
                .map_err(|error| MetaError::InvalidInput(error.to_string()))?
        };
        config
            .validate()
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        Ok(PreparedActivation::with_state(
            serde_json::to_value(&config)
                .map_err(|error| MetaError::InvalidInput(error.to_string()))?,
            config,
            std::mem::size_of::<JobsLocalConfig>(),
        ))
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config = plan.take_state::<JobsLocalConfig>()?;
        let service = Arc::new_cyclic(|self_weak| Service {
            config,
            provider_id: NEXT_PROVIDER_ID.fetch_add(1, Ordering::Relaxed) + 1,
            registry: Mutex::new(Registry::default()),
            changed: Notify::new(),
            self_weak: self_weak.clone(),
        });
        let jobs: Arc<dyn Jobs> = service.clone();
        plan.provide_local::<JobsContract>(jobs)?;
        plan.defer(
            "shutdown local Jobs",
            Box::new(move || Box::pin(async move { service.shutdown().await })),
        )
    }
}

fn scope_is_current(registry: &Registry, provider_id: u64, scope: &JobScopeAuthority) -> bool {
    scope.belongs_to(provider_id)
        && scope.is_active()
        && registry
            .scopes
            .get(scope.id())
            .and_then(Weak::upgrade)
            .is_some_and(|state| scope.owns_provider_state(&state))
}

fn prune_dead_scopes(scopes: &mut HashMap<JobScopeId, Weak<JobScopeAuthorityState>>) {
    scopes.retain(|_, state| state.upgrade().is_some_and(|state| state.is_active()));
}

fn visible_record<'a>(
    registry: &'a Registry,
    scope: &JobScopeAuthority,
    id: &str,
) -> Result<&'a JobRecord> {
    registry
        .jobs
        .get(id)
        .filter(|record| record.visible_in(scope.generation()))
        .ok_or_else(|| JobsError::UnknownJob(id.to_owned()))
}

fn originating_record<'a>(
    registry: &'a Registry,
    scope: &JobScopeAuthority,
    id: &str,
    origin: &str,
) -> Result<&'a JobRecord> {
    let record = visible_record(registry, scope, id)?;
    if record.origin.as_deref() != Some(origin) {
        return Err(JobsError::UnknownJob(id.into()));
    }
    Ok(record)
}

fn visible_record_mut<'a>(
    registry: &'a mut Registry,
    scope: &JobScopeAuthority,
    id: &str,
) -> Result<&'a mut JobRecord> {
    registry
        .jobs
        .get_mut(id)
        .filter(|record| record.visible_in(scope.generation()))
        .ok_or_else(|| JobsError::UnknownJob(id.to_owned()))
}

fn compact_for_admission(
    registry: &mut Registry,
    config: &JobsLocalConfig,
    generations: impl IntoIterator<Item = u64>,
) -> Result<()> {
    for generation in generations {
        while registry
            .retention_by_scope
            .get(&generation)
            .is_some_and(|scope| {
                scope.members.len() + scope.starting >= config.maximum_retained_jobs_per_scope
            })
        {
            let Some(id) = registry.oldest_evictable(Some(generation)) else {
                return Err(JobsError::Capacity);
            };
            registry.remove_record(&id);
        }
    }
    while registry.jobs.len() + registry.reservations_global >= config.maximum_retained_jobs {
        let Some(id) = registry.oldest_evictable(None) else {
            return Err(JobsError::Capacity);
        };
        registry.remove_record(&id);
    }
    Ok(())
}

fn release_reservation_count(registry: &mut Registry, reservation: Reservation) {
    registry.reservations_global = registry
        .reservations_global
        .checked_sub(1)
        .expect("every reservation release has an admission");
    for generation in reservation.scopes() {
        registry
            .retention_by_scope
            .get_mut(&generation)
            .expect("reserved scope")
            .starting -= 1;
    }
}

fn decrement_active(registry: &mut Registry, reservation: Reservation) {
    registry.active_global = registry
        .active_global
        .checked_sub(1)
        .expect("every active release has an admission");
    for generation in reservation.scopes() {
        registry.release_scope(generation);
    }
    decrement_map(&mut registry.active_by_producer, reservation.producer);
}

fn decrement_map(map: &mut HashMap<u64, usize>, key: u64) {
    let count = map
        .get_mut(&key)
        .expect("every generation count release has an admission");
    *count = count
        .checked_sub(1)
        .expect("generation count cannot underflow");
    if *count == 0 {
        map.remove(&key);
    }
}

fn panel_tail(
    control: &Arc<dyn JobControl>,
    ends: [u64; 2],
    sampled: [&JobOutputRead; 2],
) -> Option<Box<[Vec<u8>; 2]>> {
    let bytes = std::array::from_fn(|i| {
        let count = ends[i].min(8192) as usize;
        if count == 0 {
            return Vec::new();
        }
        let read = sampled[i];
        if read.bytes.len() >= count {
            return read.bytes[read.bytes.len() - count..].to_vec();
        }
        let stream = [JobStream::Stdout, JobStream::Stderr][i];
        std::panic::catch_unwind(AssertUnwindSafe(|| control.peek(stream, count)))
            .ok()
            .and_then(Result::ok)
            .flatten()
            .filter(|read| read.next_offset == ends[i] && read.bytes.len() <= count)
            .map_or_else(Vec::new, |read| read.bytes)
    });
    bytes
        .iter()
        .any(|stream| !stream.is_empty())
        .then(|| Box::new(bytes))
}

fn capture_stream_ends(control: &Arc<dyn JobControl>) -> [u64; 2] {
    [JobStream::Stdout, JobStream::Stderr].map(|stream| {
        std::panic::catch_unwind(AssertUnwindSafe(|| control.stream_end(stream)))
            .ok()
            .and_then(Result::ok)
            .unwrap_or(0)
    })
}

fn contained_read(
    control: &Arc<dyn JobControl>,
    stream: JobStream,
    offset: u64,
) -> Result<JobOutputRead> {
    let read = std::panic::catch_unwind(AssertUnwindSafe(|| control.read(stream, offset)))
        .map_err(|_| JobsError::Execution("job control read panicked".into()))??;
    Ok(read)
}

fn contained_cancel(control: &Arc<dyn JobControl>) -> Result<()> {
    std::panic::catch_unwind(AssertUnwindSafe(|| control.cancel()))
        .map_err(|_| JobsError::Execution("job control cancellation panicked".into()))
}

fn compacted_read(stream_end: u64, offset: u64) -> JobOutputRead {
    JobOutputRead {
        full_output: None,
        bytes: Vec::new(),
        oldest_offset: stream_end,
        next_offset: stream_end,
        lossy: offset < stream_end,
    }
}

fn next_generation(counter: &mut u64, exhausted: &str) -> Result<u64> {
    *counter = counter
        .checked_add(1)
        .ok_or_else(|| JobsError::Execution(exhausted.into()))?;
    Ok(*counter)
}

async fn contained_wait(control: &dyn JobControl) -> JobTerminal {
    match AssertUnwindSafe(async { control.wait().await })
        .catch_unwind()
        .await
    {
        Ok(Ok(terminal)) if terminal.validate().is_ok() => terminal,
        Ok(Ok(_)) => failed_terminal("job control returned an invalid terminal value"),
        Ok(Err(JobsError::OutcomeUnknown)) => JobTerminal {
            status: JobStatus::OutcomeUnknown,
            exit_code: None,
            signal: None,
            message: None,
        },
        Ok(Err(error)) => failed_terminal(&error.to_string()),
        Err(_) => failed_terminal("job control panicked"),
    }
}

fn failed_terminal(message: &str) -> JobTerminal {
    let mut message = message.to_owned();
    message.retain(|character| character != '\0');
    let maximum = rsi_jobs::MAXIMUM_JOB_IDENTIFIER_BYTES * 16;
    if message.len() > maximum {
        let mut boundary = maximum;
        while !message.is_char_boundary(boundary) {
            boundary -= 1;
        }
        message.truncate(boundary);
    }
    JobTerminal {
        status: JobStatus::Failed,
        exit_code: None,
        signal: None,
        message: Some(message),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Service {
    fn publish(
        &self,
        scope: &JobScopeAuthority,
        submission: Publication,
        control: &Arc<dyn JobControl>,
        reservation: Reservation,
    ) -> Result<(String, Option<Arc<dyn rsi_jobs::JobCompletion>>)> {
        use rsi_jobs::JobReporting;
        let mut registry = lock(&self.registry);
        release_reservation_count(&mut registry, reservation);
        self.validate_scope(&registry, scope)?;
        let producer_generation = reservation.producer;
        if registry
            .producers
            .get(&submission.producer)
            .is_none_or(|entry| entry.generation != producer_generation)
        {
            return Err(JobsError::UnknownProducer(submission.producer));
        }
        let (retention, description, completion) = match submission.reporting {
            JobReporting::Automatic => (Retention::Automatic, None, None),
            JobReporting::Required => (Retention::Required, None, None),
            JobReporting::Notify {
                description,
                foreground,
                completion,
            } => {
                let retention = if let Some(turn) = foreground {
                    self.validate_scope(&registry, &turn)?;
                    Retention::Attached(turn)
                } else {
                    Retention::Background(None)
                };
                (retention, description, Some(completion))
            }
        };
        let sequence = next_generation(&mut registry.next_id, "job identity exhausted")?;
        let id = format!("job-{sequence}");
        registry.insert_record(
            &id,
            JobRecord {
                sequence,
                scope: scope.clone(),
                name: submission.name,
                producer: submission.producer,
                origin: submission.origin,
                producer_generation,
                status: JobStatus::Running,
                control: Some(control.clone()),
                terminal: None,
                retention,
                description,
                reported: false,
                announced: false,
                started_ms: now_ms(),
                finished_ms: None,
                readers: 0,
                stream_ends: [0, 0],
                settled: Arc::new(Notify::new()),
            },
        );
        Ok((id, completion))
    }

    async fn run_submission(
        self: Arc<Self>,
        scope: JobScopeAuthority,
        submission: JobSubmission,
        producer: Arc<dyn JobProducer>,
        reservation: Reservation,
        reply: tokio::sync::oneshot::Sender<Result<String>>,
    ) {
        let foreground = match &submission.reporting {
            rsi_jobs::JobReporting::Notify { foreground, .. } => foreground.clone(),
            _ => None,
        };
        let started = AssertUnwindSafe(async { producer.start(submission.request).await })
            .catch_unwind()
            .await
            .unwrap_or_else(|_| Err(JobsError::Execution("job producer panicked".into())));
        let control = match started {
            Ok(control) => control,
            Err(error) => {
                if error == JobsError::OutcomeUnknown {
                    mark_uncertain(&scope, foreground.as_ref());
                }
                self.failed_start(reservation);
                let _ = reply.send(Err(error));
                return;
            }
        };
        let publication = self.publish(
            &scope,
            Publication {
                name: submission.name,
                producer: submission.producer,
                origin: submission.origin,
                reporting: submission.reporting,
            },
            &control,
            reservation,
        );
        drop(producer);
        let (id, reporting) = match publication {
            Ok(job) => job,
            Err(error) => {
                let _ = contained_cancel(&control);
                let _ = reply.send(Err(error));
                if contained_wait(control.as_ref()).await.status == JobStatus::OutcomeUnknown {
                    mark_uncertain(&scope, foreground.as_ref());
                }
                self.settle_unpublished(reservation);
                return;
            }
        };
        drop(foreground);
        let _ = reply.send(Ok(id.clone()));
        let owner = self.self_weak.clone();
        drop(self);
        let terminal = contained_wait(control.as_ref()).await;
        let Some(service) = owner.upgrade() else {
            return;
        };
        if service.settle(&id, &control, terminal)
            && let Some(completion) = reporting
            && let Some((job, bytes)) = service.uncollected_completion(&id).await
            && completion
                .settled(job, bytes, service.as_ref(), &scope)
                .await
        {
            let mut registry = lock(&service.registry);
            if let Some(record) = registry.jobs.get_mut(&id) {
                record.announced = true;
                registry.refresh_eligibility(&id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_retention_invariant(registry: &Registry) {
        let mut scopes = HashMap::<u64, ScopeRetention>::new();
        let mut evictable = BTreeMap::new();
        for (id, record) in &registry.jobs {
            let scope = scopes.entry(record.scope.generation()).or_default();
            scope.members.insert(record.sequence, id.clone());
            if record.status.is_terminal()
                && (record.reported || record.announced)
                && record.readers == 0
            {
                scope.evictable.insert(record.sequence);
                evictable.insert(record.sequence, id.clone());
            }
        }
        assert_eq!(registry.retention_by_scope, scopes);
        assert_eq!(registry.evictable, evictable);
    }

    fn retained_record(sequence: u64, generation: u64) -> JobRecord {
        let scope = JobScopeId::new("test", [generation.to_string()]).unwrap();
        JobRecord {
            sequence,
            scope: JobScopeAuthority::provider_owned(scope, 1, generation),
            name: "fixture".into(),
            description: None,
            producer: "fixture".into(),
            origin: None,
            producer_generation: 1,
            status: JobStatus::Running,
            control: None,
            terminal: None,
            retention: Retention::Required,
            reported: false,
            announced: false,
            started_ms: now_ms(),
            finished_ms: None,
            readers: 0,
            stream_ends: [0, 0],
            settled: Arc::new(Notify::new()),
        }
    }

    #[test]
    fn retention_indexes_follow_reporting_readers_and_revoked_scope() {
        let mut registry = Registry::default();
        registry.insert_record("job-1", retained_record(1, 1));
        assert_retention_invariant(&registry);
        assert!(registry.oldest_evictable(None).is_none());
        registry.jobs.get_mut("job-1").unwrap().status = JobStatus::Failed;
        registry.refresh_eligibility("job-1");
        assert_retention_invariant(&registry);
        assert!(registry.oldest_evictable(None).is_none());
        registry.jobs.get_mut("job-1").unwrap().reported = true;
        registry.refresh_eligibility("job-1");
        assert_retention_invariant(&registry);
        assert_eq!(registry.oldest_evictable(None).as_deref(), Some("job-1"));
        for readers in [1, 2, 1, 0] {
            registry.jobs.get_mut("job-1").unwrap().readers = readers;
            registry.refresh_eligibility("job-1");
            assert_retention_invariant(&registry);
            assert_eq!(registry.oldest_evictable(Some(1)).is_some(), readers == 0);
        }
        registry.jobs["job-1"].scope.revoke();
        assert_retention_invariant(&registry);
        assert_eq!(registry.retention_by_scope[&1].members.len(), 1);
        registry.remove_record("job-1");
        assert_retention_invariant(&registry);
        assert!(registry.retention_by_scope.is_empty());
    }

    #[test]
    fn admission_examines_only_required_candidates_among_4096_records() {
        let mut registry = Registry::default();
        for sequence in 1..=4096 {
            let mut record = retained_record(sequence, (sequence - 1) / 256 + 1);
            if sequence == 17 || sequence == 3000 {
                record.status = JobStatus::Failed;
                record.reported = true;
            }
            let id = format!("job-{sequence}");
            registry.insert_record(&id, record);
            registry.refresh_eligibility(&id);
        }
        assert_retention_invariant(&registry);
        let config = JobsLocalConfig {
            maximum_retained_jobs: 4095,
            ..JobsLocalConfig::default()
        };
        compact_for_admission(&mut registry, &config, [1]).unwrap();
        assert_retention_invariant(&registry);
        assert!(!registry.jobs.contains_key("job-17"));
        assert!(!registry.jobs.contains_key("job-3000"));
        assert_eq!(registry.eviction_candidates_examined, 2);
        assert_eq!(registry.jobs.len(), 4094);
        assert!(matches!(
            compact_for_admission(&mut registry, &config, [2]),
            Err(JobsError::Capacity)
        ));
        assert_eq!(registry.eviction_candidates_examined, 2);
    }

    #[test]
    fn scope_membership_work_ignores_unrelated_history() {
        for unrelated in [8, 4096, 65536] {
            let mut registry = Registry::default();
            for sequence in 1..=3 {
                registry.insert_record(
                    &format!("selected-{sequence}"),
                    retained_record(sequence, 1),
                );
            }
            for sequence in 4..unrelated + 4 {
                registry.insert_record(
                    &format!("other-{sequence}"),
                    retained_record(sequence, sequence / 256 + 2),
                );
            }
            let ids = registry
                .scope_records(1)
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>();
            assert_eq!(ids, ["selected-1", "selected-2", "selected-3"]);
            assert_eq!(registry.scope_records_examined.get(), 3);
            assert_retention_invariant(&registry);
        }
    }

    #[test]
    fn final_read_lease_release_restores_eviction_eligibility_during_unwind() {
        let mut registry = Registry::default();
        let mut record = retained_record(1, 1);
        record.status = JobStatus::Failed;
        record.reported = true;
        record.readers = 1;
        registry.insert_record("job-1", record);
        let service = Service {
            config: JobsLocalConfig::default(),
            provider_id: 1,
            registry: Mutex::new(registry),
            changed: Notify::new(),
            self_weak: Weak::new(),
        };
        let panic = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let _lease = JobReadLease {
                service: &service,
                id: "job-1",
            };
            panic!("reader exits early");
        }));
        assert!(panic.is_err());
        let mut registry = lock(&service.registry);
        assert_retention_invariant(&registry);
        assert_eq!(registry.oldest_evictable(None).as_deref(), Some("job-1"));
    }

    fn scope_service(maximum_scopes: usize) -> Service {
        Service {
            config: JobsLocalConfig {
                maximum_scopes,
                ..JobsLocalConfig::default()
            },
            provider_id: 1,
            registry: Mutex::new(Registry::default()),
            changed: Notify::new(),
            self_weak: Weak::new(),
        }
    }

    fn scope_id(index: usize) -> JobScopeId {
        JobScopeId::new("bounded", [index.to_string()]).unwrap()
    }

    #[test]
    fn empty_scopes_are_bounded_and_dead_or_revoked_generations_are_recycled() {
        let service = scope_service(2);
        let first = service.acquire_scope(scope_id(1)).unwrap();
        let second = service.acquire_scope(scope_id(2)).unwrap();
        assert!(matches!(
            service.acquire_scope(scope_id(3)),
            Err(JobsError::Capacity)
        ));
        assert!(first.same_generation(&service.acquire_scope(scope_id(1)).unwrap()));
        first.revoke();
        let replacement = service.acquire_scope(scope_id(1)).unwrap();
        assert!(!first.same_generation(&replacement));
        drop(second);
        let third = service.acquire_scope(scope_id(3)).unwrap();
        assert_eq!(lock(&service.registry).scopes.len(), 2);
        service.withdraw_all();
        assert!(matches!(
            service.acquire_scope(third.id().clone()),
            Err(JobsError::ShuttingDown)
        ));
    }

    #[test]
    fn capacity_sweep_reclaims_revoked_scopes_even_while_callers_retain_them() {
        let service = scope_service(2);
        let first = service.acquire_scope(scope_id(1)).unwrap();
        let second = service.acquire_scope(scope_id(2)).unwrap();
        first.revoke();
        second.revoke();
        let third = service.acquire_scope(scope_id(3)).unwrap();
        assert!(third.is_active());
        assert!(!first.is_active());
        assert!(!second.is_active());
        assert_eq!(lock(&service.registry).scopes.len(), 1);
    }

    #[test]
    fn scope_sweeps_only_at_capacity_and_existing_acquisitions_do_no_sweeps() {
        for count in [1024, 2048] {
            let service = scope_service(count + 1);
            let held: Vec<_> = (0..count)
                .map(|i| service.acquire_scope(scope_id(i)).unwrap())
                .collect();
            let before = lock(&service.registry).scope_sweep_capacity;
            assert_eq!(
                before, 0,
                "below-limit insertion must not scan the registry"
            );
            for _ in 0..count {
                assert!(held[0].same_generation(&service.acquire_scope(scope_id(0)).unwrap()));
            }
            assert_eq!(lock(&service.registry).scope_sweep_capacity, before);
            // Finalization removes entries without shrinking HashMap backing capacity.
            lock(&service.registry).scopes.clear();
            let capacity = lock(&service.registry).scopes.capacity();
            drop(held);
            let inserts = 2 * capacity;
            for i in 0..inserts {
                drop(service.acquire_scope(scope_id(i)).unwrap());
            }
            let work = lock(&service.registry).scope_sweep_capacity - before;
            // Starting empty, each sweep follows maximum_scopes insertions.
            let sweeps = (inserts - 1) / service.config.maximum_scopes;
            assert!(
                (sweeps * service.config.maximum_scopes..=sweeps * capacity).contains(&work),
                "capacity={capacity}, sweeps={sweeps}, work={work}"
            );
        }
    }

    #[test]
    fn scope_limit_defaults_and_bounds_are_validated() {
        assert_eq!(
            serde_json::from_str::<JobsLocalConfig>("{}")
                .unwrap()
                .maximum_scopes,
            1024
        );
        for maximum_scopes in [0, 65_537] {
            assert!(
                JobsLocalConfig {
                    maximum_scopes,
                    ..JobsLocalConfig::default()
                }
                .validate()
                .is_err()
            );
        }
        JobsLocalConfig {
            maximum_scopes: 65_536,
            ..JobsLocalConfig::default()
        }
        .validate()
        .unwrap();
    }

    #[test]
    fn dead_scope_lookup_entries_are_pruned() {
        let id = JobScopeId::new("test", ["dead"]).unwrap();
        let authority = JobScopeAuthority::provider_owned(id.clone(), 1, 1);
        let mut scopes = HashMap::from([(id, authority.provider_state())]);
        drop(authority);

        prune_dead_scopes(&mut scopes);

        assert!(scopes.is_empty());
    }

    #[test]
    fn per_scope_retention_cannot_exceed_the_list_contract() {
        let config = JobsLocalConfig {
            maximum_active_jobs_per_scope: 1,
            maximum_active_jobs: 1,
            maximum_retained_jobs_per_scope: MAXIMUM_JOBS_PER_LIST + 1,
            maximum_retained_jobs: MAXIMUM_JOBS_PER_LIST + 1,
            shutdown_timeout_ms: 1,
            maximum_scopes: default_maximum_scopes(),
        };

        assert!(matches!(
            config.validate(),
            Err(JobsError::InvalidInput(message)) if message.contains("list bound")
        ));
    }
}
