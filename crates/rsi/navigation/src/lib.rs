//! Host-owned Session navigation metadata and bounded durable queries.
#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]
use async_trait::async_trait;
use futures_util::{StreamExt, future::BoxFuture, stream};
use rsi_agent_session_protocol::{ExecutionCoordinates, SessionId};
use rsi_agent_store_protocol::{SessionStore, SessionStoreContract, StoreActivityRow};
use rsi_api_protocol::{
    ApiError, ApiRegistrarContract, CallOrigin, ConnectionDescriptionContract, HostEpoch, Result,
};
use rsi_counters::Mutex;
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, LocalService, MetaError, PluginFactory,
    PreparedActivation,
};
use rsi_navigation_api::{
    ArchiveAction, MetadataReceipt, NavigationCursor, NavigationEntry, NavigationFilter,
    NavigationPage, PinnedEntry, SessionMetadata, WorkspaceFilter, matches_query, revision,
};
use rsi_session_protocol::SessionError;
use rsi_storage_domain::storage_error;
use rsi_storage_domain::{Domain, DomainFacilityContract, DomainSpec, Schema};
use rsi_workspace_protocol::{
    WorkspaceError, WorkspaceId, WorkspaceRegistry, WorkspaceRegistryContract,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::Semaphore;
mod admission;
mod archive;
mod attention;
mod delete;
use admission::Admission;
mod endpoint;
mod order;
mod persistence;
mod title;
mod workspace_account;
pub use attention::AttentionFactory;
use persistence::{DocumentChange, Revision, domain_schema, domain_spec, load_document};
pub use rsi_navigation_api::PinOutcome;
use title::TitleAttempt;
pub use workspace_account::WorkspaceMoveOutcome;

/// Durable navigation payload version; retained corpora gate encoding changes.
pub const NAVIGATION_STORAGE_VERSION: u32 = 4;

#[derive(Clone, Debug, Default)]
#[cfg_attr(test, derive(Serialize, Deserialize), serde(deny_unknown_fields))]
struct Document {
    revision: u64,
    records: BTreeMap<SessionId, Arc<StoredMetadata>>,
    #[cfg_attr(test, serde(default, skip_serializing_if = "BTreeMap::is_empty"))]
    workspace_orders: BTreeMap<WorkspaceId, Arc<WorkspaceAccount>>,
    #[cfg_attr(test, serde(skip))]
    counts: Counts,
    #[cfg_attr(test, serde(skip))]
    members: std::sync::OnceLock<Arc<workspace_account::Membership>>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct WorkspaceAccount {
    updated_at_ms: u64,
    members: Vec<SessionId>,
}
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct StoredMetadata {
    #[serde(flatten)]
    metadata: SessionMetadata,
    #[serde(default, rename = "rank", skip_serializing_if = "Option::is_none")]
    partition_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title_attempt: Option<TitleAttempt>,
}
impl std::ops::Deref for StoredMetadata {
    type Target = SessionMetadata;

    fn deref(&self) -> &SessionMetadata {
        &self.metadata
    }
}
struct Candidate<'a> {
    id: &'a SessionId,
    metadata: &'a StoredMetadata,
    activity: Option<&'a StoreActivityRow>,
    // Only ordinary rows advance the activity cursor.
    index: Option<usize>,
}
#[derive(Clone, Copy, Debug, Default)]
struct Counts {
    order_members: usize,
    pins: usize,
}
impl Document {
    fn pins<'a>(&'a self, current: &'a [StoreActivityRow]) -> Vec<Candidate<'a>> {
        let mut pins = Vec::with_capacity(self.counts.pins);
        pins.extend(
            self.records
                .iter()
                .filter(|(_, metadata)| metadata.pinned)
                .map(|(id, metadata)| Candidate {
                    id,
                    metadata,
                    activity: None,
                    index: None,
                }),
        );
        for row in current {
            if let Ok(index) = pins.binary_search_by_key(&&row.session_id, |pin| pin.id) {
                pins[index].activity = Some(row);
            }
        }
        pins
    }
    fn validate(&mut self) -> Result<()> {
        if self.records.len() > 8192 {
            return Err(ApiError::Invalid("at most 8192 navigation records".into()));
        }
        let mut pins = 0;
        for record in self.records.values() {
            record.validate()?;
            if record
                .partition_revision
                .is_some_and(|r| !(record.pinned || record.archived) || r == 0 || r > self.revision)
            {
                return Err(ApiError::Invalid(
                    "invalid stored partition revision".into(),
                ));
            }
            pins += usize::from(record.pinned);
        }
        if pins > 64 {
            return Err(ApiError::Invalid(
                "at most 64 sessions may be pinned".into(),
            ));
        }
        self.counts = Counts {
            pins,
            order_members: self.validate_orders()?,
        };
        Ok(())
    }
    fn project_metadata(
        &self,
        session: &SessionId,
        metadata: &SessionMetadata,
    ) -> Result<DocumentChange> {
        let previous = self.records.get(session);
        let attempt = previous
            .and_then(|row| row.title_attempt.as_ref())
            .map(|attempt| {
                if metadata.title.is_some() {
                    TitleAttempt::Settled
                } else {
                    attempt.clone()
                }
            });
        self.project_record(session, metadata, attempt)
    }

    fn project_record(
        &self,
        session: &SessionId,
        metadata: &SessionMetadata,
        title_attempt: Option<TitleAttempt>,
    ) -> Result<DocumentChange> {
        let mut counts = self.counts;
        let previous = self.records.get(session);
        let revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| ApiError::Invalid("navigation revision exhausted".into()))?;
        let remove = title_attempt.is_none() && *metadata == SessionMetadata::default();
        if !remove && previous.is_none() && self.records.len() == 8192 {
            return Err(ApiError::Invalid("at most 8192 navigation records".into()));
        }
        counts.pins = counts.pins + usize::from(metadata.pinned)
            - usize::from(previous.is_some_and(|row| row.pinned));
        if counts.pins > 64 {
            return Err(ApiError::Invalid(
                "at most 64 sessions may be pinned".into(),
            ));
        }
        let stored = (!remove).then(|| StoredMetadata {
            title_attempt,
            partition_revision: if metadata.pinned || metadata.archived {
                previous
                    .filter(|row| {
                        row.pinned == metadata.pinned && row.archived == metadata.archived
                    })
                    .map_or(Some(revision), |row| row.partition_revision)
            } else {
                None
            },
            metadata: metadata.clone(),
        });
        Ok(DocumentChange {
            revision,
            counts,
            records: vec![(session.clone(), stored.map(Arc::new))],
            ..DocumentChange::default()
        })
    }
    pub(crate) fn project_archive_batch(
        &self,
        sessions: &[SessionId],
    ) -> Result<Option<DocumentChange>> {
        if sessions.is_empty() {
            return Ok(None);
        }
        let revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| ApiError::Invalid("navigation revision exhausted".into()))?;
        let mut counts = self.counts;
        let mut new_records = 0usize;
        let mut records = Vec::with_capacity(sessions.len());
        for session in sessions {
            let previous = self.records.get(session);
            if previous.is_some_and(|row| row.archived) {
                continue;
            }
            if previous.is_none() {
                new_records += 1;
            }
            if previous.is_some_and(|row| row.pinned) {
                counts.pins -= 1;
            }
            let mut metadata = previous.map(|row| row.metadata.clone()).unwrap_or_default();
            metadata.archived = true;
            metadata.pinned = false;
            records.push((
                session.clone(),
                Some(Arc::new(StoredMetadata {
                    partition_revision: Some(revision),
                    title_attempt: previous.and_then(|row| row.title_attempt.clone()),
                    metadata,
                })),
            ));
        }
        if records.is_empty() {
            return Ok(None);
        }
        if self.records.len() + new_records > 8192 {
            return Err(ApiError::Invalid("at most 8192 navigation records".into()));
        }
        Ok(Some(DocumentChange {
            revision,
            counts,
            records,
            ..DocumentChange::default()
        }))
    }
}
#[derive(Debug)]
struct State {
    document: Arc<Document>,
}
/// A point-in-time view of archive membership in the committed navigation document.
#[derive(Debug)]
pub struct ArchivedSessions(Arc<Document>);
impl ArchivedSessions {
    /// Whether this Session was archived at the captured revision.
    pub fn contains(&self, session: &SessionId) -> bool {
        self.0.records.get(session).is_some_and(|row| row.archived)
    }
}
/// Workspace archive operations on one Session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArchiveIntent {
    /// Admit activity providers only for a known, currently unarchived Session.
    Inspect,
    /// Archive and clear any pin atomically.
    Archive,
    /// Archive before stopping active work.
    StopAndArchive,
    /// Clear only the archive flag.
    Restore,
}
/// Result at the Navigation owner's serialized revision.
#[derive(Debug, Eq, PartialEq)]
pub enum ArchiveOutcome {
    /// No published Session is available to archive.
    Unknown,
    /// The caller may proceed to check activity before archiving.
    Ready(Vec<rsi_navigation_api::ArchiveActivity>),
    /// The visible archive set, in entry order, with the mutation outcome.
    Applied {
        /// True only when this intent changed the durable metadata.
        changed: bool,
        /// Caller-visible Sessions in archive entry order at this revision.
        ids: Vec<SessionId>,
    },
}
#[async_trait]
impl rsi_agent_turn_protocol::SessionArchive for Navigation {
    async fn is_archived(
        &self,
        header: &rsi_agent_session_protocol::SessionHeader,
    ) -> rsi_agent_turn_protocol::Result<bool> {
        let archived = self.archived_sessions();
        if archived.contains(header.session_id()) {
            return Ok(true);
        }
        let Some(origin) = header.fork_origin() else {
            return Ok(false);
        };
        if archived.contains(&origin.root_session_id) {
            return Ok(true);
        }
        let mut parent = origin.parent.session_id();
        if archived.contains(parent) {
            return Ok(true);
        }
        if origin.path.depth() <= 2 || !archived.0.records.values().any(|row| row.archived) {
            return Ok(false);
        }
        let mut ancestor;
        for _ in 2..origin.path.depth() {
            ancestor = match self.store.header(parent).await {
                Ok(header) => header,
                Err(rsi_agent_store_protocol::StoreError::NotFound(_)) => break,
                Err(error) => {
                    return Err(rsi_agent_turn_protocol::TurnError::Store(error.to_string()));
                }
            };
            let Some(lineage) = ancestor.fork_origin() else {
                break;
            };
            parent = lineage.parent.session_id();
            if archived.contains(parent) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DirectoryChange {
    Metadata,
    Enrollment,
    FirstTurn,
}

/// One Host's navigation owner; it never owns Session execution.
#[derive(Debug)]
pub struct Navigation {
    archive_host: Option<(rsi_meta::Context, &'static str)>,
    domain: Domain,
    resolver: Arc<dyn rsi_execution::ExecutionResolver>,
    store: Arc<dyn SessionStore>,
    protection: Option<Arc<dyn rsi_session_protocol::SessionProtection>>,
    cursors: Mutex<CursorBook>,
    deletions: Mutex<delete::Deletions>,
    workspace: Arc<dyn WorkspaceRegistry>,
    epoch: HostEpoch,
    state: Mutex<State>,
    directory_changes: tokio::sync::watch::Sender<DirectoryChange>,
    archive_changes: tokio::sync::watch::Sender<()>,
    writer: Arc<Semaphore>,
    pending_attaches: Mutex<Vec<workspace_account::PendingAttach>>,
    admission: Arc<Admission>,
}
impl rsi_meta::ContainedEmitEventHandler<rsi_agent_turn_protocol::SessionActivityEvent>
    for Navigation
{
    fn handle(&self, event: &rsi_agent_turn_protocol::SessionActivityEvent) {
        if matches!(
            event,
            rsi_agent_turn_protocol::SessionActivityEvent::TurnStarted { first_fact: true }
                | rsi_agent_turn_protocol::SessionActivityEvent::Retired(_)
        ) {
            let _ = self.directory_changes.send(DirectoryChange::FirstTurn);
        }
    }
}

const DEFAULT_PAGE_SIZE: u16 = 64;

impl Navigation {
    /// Subscribes to directory metadata and the first durable Turn of a Session.
    fn directory_changes(&self) -> tokio::sync::watch::Receiver<DirectoryChange> {
        self.directory_changes.subscribe()
    }

    /// Subscribes to committed archive membership changes, including purges.
    pub fn archive_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.archive_changes.subscribe()
    }

    /// Reads archive membership from the current committed metadata.
    ///
    /// # Panics
    /// Panics if an earlier Navigation writer poisoned the metadata lock.
    pub fn archived_sessions(&self) -> ArchivedSessions {
        ArchivedSessions(self.document())
    }
    async fn write_permit(&self) -> Result<tokio::sync::SemaphorePermit<'_>> {
        rsi_counters::observe!(Budgets);
        self.writer
            .acquire()
            .await
            .map_err(|_| ApiError::ShuttingDown)
    }

    fn run_mutation<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(Arc<Self>) -> BoxFuture<'static, Result<T>>,
    ) -> Result<BoxFuture<'static, Result<T>>> {
        self.domain.ensure_available().map_err(storage_error)?;
        self.admission.run_mutation(|| work(self.clone()))
    }
    fn run_read<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(Arc<Self>) -> BoxFuture<'static, Result<T>> + Send + 'static,
    ) -> Result<BoxFuture<'static, Result<T>>> {
        self.domain.ensure_available().map_err(storage_error)?;
        let owner = self.clone();
        self.admission.run_read(move || work(owner))
    }
    /// Admits a bounded filtered scan; empty results may still have a continuation.
    pub fn query(
        self: &Arc<Self>,
        origin: &CallOrigin,
        filter: NavigationFilter,
        after: Option<NavigationCursor>,
    ) -> Result<BoxFuture<'static, Result<NavigationPage>>> {
        self.query_for_with_limit(origin, self.can_archive(origin)?, filter, after, None)
    }
    fn query_for_with_limit(
        self: &Arc<Self>,
        origin: &CallOrigin,
        can_archive: bool,
        filter: NavigationFilter,
        after: Option<NavigationCursor>,
        limit: Option<u16>,
    ) -> Result<BoxFuture<'static, Result<NavigationPage>>> {
        let max_entries = usize::from(limit.unwrap_or(DEFAULT_PAGE_SIZE));
        if max_entries == 0 || max_entries > 256 {
            return Err(ApiError::Invalid(
                "navigation page limit must be 1..=256".into(),
            ));
        }
        filter.validate()?;
        let visibility = self.resolver.visibility(origin)?;
        let origin = origin.clone();
        self.run_read(move |owner| {
            Box::pin(async move {
                owner
                    .scan(visibility, origin, can_archive, filter, after, max_entries)
                    .await
            })
        })
    }
    #[expect(
        clippy::too_many_lines,
        reason = "one bounded scan keeps visibility, cursor and per-page workspace lookup together"
    )]
    async fn scan(
        &self,
        visibility: rsi_execution::ExecutionVisibility,
        origin: CallOrigin,
        can_archive: bool,
        filter: NavigationFilter,
        after: Option<NavigationCursor>,
        max_entries: usize,
    ) -> Result<NavigationPage> {
        self.domain.ensure_available().map_err(storage_error)?;
        let document = self.document();
        if let Some(after) = &after
            && (after.filter != filter
                || after.host_epoch != self.epoch
                || revision(&after.metadata_revision)? != document.revision
                || after
                    .after
                    .as_ref()
                    .is_some_and(|key| key.last_activity_ms == 0))
        {
            return Err(ApiError::Invalid(
                "navigation changed; refresh this search".into(),
            ));
        }
        let coordinates = match &filter.workspace {
            WorkspaceFilter::Registered { id } => {
                let record = match self.workspace.get(id).await {
                    Ok(record) => record,
                    Err(WorkspaceError::Unknown(_)) => {
                        return Ok(NavigationPage {
                            can_archive,
                            metadata_revision: document.revision.to_string(),
                            newest: None,
                            pins: Vec::new(),
                            entries: Vec::new(),
                            scanned: 0,
                            next: None,
                        });
                    }
                    Err(_) => return Err(ApiError::Unavailable),
                };
                if !visibility
                    .locations()
                    .contains(record.coordinates.location())
                {
                    return Err(ApiError::Unauthorized);
                }
                (record.environment_revision == 1).then_some(record.coordinates)
            }
            _ => None,
        };
        let cut = after
            .as_ref()
            .map(|after| {
                self.cursors
                    .lock()
                    .map_err(|_| ApiError::Unavailable)?
                    .read(&origin, after)
            })
            .transpose()?;
        let scan_limit = if filter.query.is_empty()
            && filter.matches_archive(false)
            && filter.workspace == WorkspaceFilter::All
        {
            (max_entries + document.counts.pins).min(256)
        } else {
            256
        };
        let page = self
            .store
            .list_session_activity(
                visibility.locations(),
                coordinates.as_ref().map_or(
                    rsi_agent_store_protocol::ActivityScope::All,
                    rsi_agent_store_protocol::ActivityScope::Workspace,
                ),
                cut.as_ref(),
                scan_limit,
            )
            .await
            .map_err(|_| ApiError::Unavailable)?;
        let mut entries = Vec::new();
        let mut leases = Vec::new();
        let mut scanned = 0;
        let mut last_visible = None;
        let mut newest_visible = None;
        let query = filter.query.to_lowercase();
        let mut pins =
            if after.is_none() && document.counts.pins != 0 && filter.matches_archive(false) {
                document.pins(&page.sessions)
            } else {
                Vec::new()
            };
        let ids: Vec<_> = pins
            .iter()
            .filter(|pin| pin.activity.is_none())
            .map(|pin| pin.id.clone())
            .collect();
        let extra;
        if !ids.is_empty() {
            extra = self
                .store
                .session_activity_summaries(&ids)
                .await
                .map_err(|_| ApiError::Unavailable)?;
            for (pin, row) in pins
                .iter_mut()
                .filter(|pin| pin.activity.is_none())
                .zip(&extra)
            {
                pin.activity = row.as_ref();
            }
        }
        let default_metadata = StoredMetadata::default();
        let recent = page.sessions.iter().enumerate().filter_map(|(index, row)| {
            let metadata = document
                .records
                .get(&row.session_id)
                .map_or(&default_metadata, Arc::as_ref);
            (!metadata.pinned && filter.matches_archive(metadata.archived)).then_some(Candidate {
                id: &row.session_id,
                metadata,
                activity: Some(row),
                index: Some(index),
            })
        });
        let include_missing =
            matches!(origin, CallOrigin::Local) && filter.workspace == WorkspaceFilter::All;
        let candidates = pins.into_iter().chain(recent).filter_map(|candidate| {
            let coordinates = match candidate.activity {
                Some(row)
                    if candidate.index.is_some()
                        || visibility.locations().contains(row.coordinates.location()) =>
                {
                    Some(&row.coordinates)
                }
                None if include_missing => None,
                _ => return None,
            };
            matches_query(
                &query,
                candidate.id,
                candidate
                    .metadata
                    .title
                    .as_deref()
                    .or_else(|| candidate.activity?.prompt_title.as_deref()),
                coordinates.map(ExecutionCoordinates::path),
            )
            .then(|| {
                let workspace = coordinates.and_then(|_| document.membership(candidate.id));
                (candidate, workspace)
            })
        });
        let mut rows = self.workspace_lookups(&document, candidates);
        let mut missing = Vec::new();
        let mut available = Vec::new();
        let mut batch = Vec::new();
        while entries.len() < max_entries {
            let mut slots = max_entries - entries.len();
            while slots != 0 && batch.len() < rsi_agent_store_protocol::MAXIMUM_ACCESS_SESSIONS {
                let Some((candidate, registered)) = rows.next().await else {
                    scanned = page.sessions.len();
                    break;
                };
                if let Some(index) = candidate.index {
                    scanned = index + 1;
                }
                let workspace = registered?.and_then(|record| {
                    (record.coordinates.location() == candidate.activity?.coordinates.location())
                        .then(|| record.id.clone())
                });
                if filter.workspace.matches(workspace.as_ref()) {
                    slots -= usize::from(candidate.index.is_some());
                    batch.push((candidate, workspace));
                }
            }
            let ids: Vec<_> = batch
                .iter()
                .map(|(candidate, _)| candidate.id.clone())
                .collect();
            let grants = self.visible_batch(&ids, &origin, &mut leases).await?;
            for ((candidate, workspace), grant) in batch.drain(..).zip(grants) {
                if page
                    .newest
                    .as_ref()
                    .is_some_and(|key| key.session_id == *candidate.id)
                {
                    newest_visible = Some(grant.is_some());
                }
                let Some((_, blank)) = grant else {
                    continue;
                };
                if blank && !query.is_empty() {
                    continue;
                }
                let Some(row) = candidate.activity else {
                    missing.push(PinnedEntry::Missing {
                        session: candidate.id.clone(),
                        metadata: candidate.metadata.metadata.clone(),
                    });
                    continue;
                };
                let entry = navigation_entry(row, blank, workspace, candidate.metadata);
                if candidate.metadata.pinned {
                    available.push((
                        (
                            candidate.metadata.partition_revision,
                            row.last_activity_ms,
                            candidate.id,
                        ),
                        PinnedEntry::Available { entry },
                    ));
                } else {
                    last_visible = Some(row);
                    entries.push(entry);
                }
            }
            if scanned == page.sessions.len() {
                break;
            }
        }
        drop(rows);
        available.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        let mut pins: Vec<_> = available
            .into_iter()
            .map(|(_, row)| row)
            .chain(missing.into_iter().rev())
            .collect();
        if can_archive {
            self.mark_schedules(entries.iter_mut().chain(pins.iter_mut().filter_map(
                |pin| match pin {
                    PinnedEntry::Available { entry } => Some(entry),
                    PinnedEntry::Missing { .. } => None,
                },
            )));
        }
        let more = scanned < page.sessions.len() || page.has_more;
        let newest = match (page.newest, newest_visible) {
            (Some(key), None) => self
                .visible_batch(std::slice::from_ref(&key.session_id), &origin, &mut leases)
                .await?
                .pop()
                .flatten()
                .map(|_| key),
            (key, Some(true)) => key,
            _ => None,
        };
        finish_scope(&origin, &leases)?;
        Ok(NavigationPage {
            can_archive,
            newest,
            metadata_revision: document.revision.to_string(),
            entries,
            pins,
            scanned: u16::try_from(scanned).map_err(|_| ApiError::Unavailable)?,
            next: if more {
                page.sessions[..scanned]
                    .last()
                    .map(|row| {
                        self.cursors
                            .lock()
                            .map_err(|_| ApiError::Unavailable)?
                            .issue(
                                &origin,
                                filter,
                                self.epoch.clone(),
                                document.revision.to_string(),
                                row.cursor(),
                                last_visible
                                    .map(rsi_agent_store_protocol::StoreActivityRow::cursor)
                                    .or_else(|| after.as_ref().and_then(|c| c.after.clone())),
                                after.as_ref(),
                            )
                    })
                    .transpose()?
            } else {
                if let Some(after) = &after {
                    self.cursors
                        .lock()
                        .map_err(|_| ApiError::Unavailable)?
                        .release(&origin, after)?;
                }
                None
            },
        })
    }
    async fn workspace_for(
        &self,
        id: &WorkspaceId,
    ) -> Result<Option<Arc<rsi_workspace_protocol::WorkspaceRecord>>> {
        match self.workspace.get(id).await {
            Ok(record) => Ok(Some(Arc::new(record))),
            Err(WorkspaceError::Unknown(_)) => Ok(None),
            Err(_) => Err(ApiError::Unavailable),
        }
    }

    // One registration read per account, shared across page entries and pins.
    fn workspace_lookups<'a, T: Send + 'a>(
        &'a self,
        document: &Document,
        rows: impl Iterator<Item = (T, Option<&'a WorkspaceId>)> + Send + 'a,
    ) -> stream::BoxStream<
        'a,
        (
            T,
            Result<Option<Arc<rsi_workspace_protocol::WorkspaceRecord>>>,
        ),
    > {
        const LOOKAHEAD: usize = 4;
        if document.counts.order_members == 0 {
            return stream::iter(rows.map(|(row, _)| (row, Ok(None)))).boxed();
        }
        let mut rows = rows.fuse();
        async_stream::stream! {
            let mut buffered = std::collections::VecDeque::with_capacity(LOOKAHEAD);
            let mut reads = stream::FuturesOrdered::new();
            let mut records = BTreeMap::new();
            loop {
                for (row, id) in rows.by_ref().take(LOOKAHEAD - buffered.len()) {
                    if let Some(id) = id {
                        records.entry(id).or_insert_with(|| {
                            reads.push_back(self.workspace_for(id));
                            None
                        });
                    }
                    buffered.push_back((row, id));
                }
                let Some((row, id)) = buffered.pop_front() else { break };
                let Some(id) = id else {
                    yield (row, Ok(None));
                    continue;
                };
                // The first occurrence of each ID consumes its read in insertion order.
                let cached = records.get_mut(id).expect("registration queued with row");
                if cached.is_none() {
                    *cached = reads.next().await;
                }
                yield (row, cached.as_ref().expect("one lookup per registration").clone());
            }
        }
        .boxed()
    }
    fn edit(
        self: &Arc<Self>,
        origin: CallOrigin,
        credential: CallOrigin,
        session: SessionId,
        expected: &str,
        mut metadata: SessionMetadata,
        stop_activity: bool,
    ) -> Result<BoxFuture<'static, Result<rsi_navigation_api::MetadataEditResult>>> {
        if stop_activity && !metadata.archived {
            return Err(ApiError::Invalid("Only archiving can stop work".into()));
        }
        if metadata.archived {
            metadata.pinned = false;
        }
        metadata.validate()?;
        let expected = revision(expected)?;
        self.run_mutation(move |owner| {
            Box::pin(async move {
                let _writer = owner.write_permit().await?;
                let document = owner.document();
                if document.revision != expected {
                    return Err(ApiError::Invalid(
                        "navigation revision conflict; refresh before editing".into(),
                    ));
                }
                let was_archived = document
                    .records
                    .get(&session)
                    .is_some_and(|row| row.archived);
                if was_archived != metadata.archived || stop_activity {
                    owner.require_archive_owner(&credential)?;
                }
                let header = owner.metadata_header(&session).await?;
                let _admission = match &header {
                    Some(header) => Some(owner.admit_metadata(header, &origin)?),
                    None if matches!(origin, CallOrigin::Local)
                        && document.records.get(&session).is_some_and(|old| {
                            metadata == SessionMetadata::default() || old.pinned && !metadata.pinned
                        }) =>
                    {
                        None
                    }
                    None => return Err(ApiError::Invalid("Session is not available".into())),
                };
                drop(document);
                let updated = match owner
                    .commit_edit(
                        &credential,
                        &session,
                        header.as_ref(),
                        was_archived,
                        &metadata,
                        stop_activity,
                    )
                    .await?
                {
                    Ok(document) => document,
                    Err(activity) => return Ok(Err(activity)),
                };
                Ok(Ok(MetadataReceipt {
                    revision: updated.revision.to_string(),
                    session,
                    metadata,
                }))
            })
        })
    }
    fn rename(
        self: &Arc<Self>,
        origin: CallOrigin,
        request: rsi_navigation_api::RenameRequest,
    ) -> Result<BoxFuture<'static, Result<rsi_navigation_api::RenameOutcome>>> {
        use rsi_navigation_api::RenameOutcome;
        rsi_navigation_api::validate_title(&request.title)?;
        self.run_mutation(move |owner| {
            Box::pin(async move {
                let _writer = owner.write_permit().await?;
                let summary = visible_summary(owner.store.session_summary(&request.session).await)?
                    .ok_or_else(|| ApiError::Invalid("Session is not available".into()))?;
                let _admission = owner.admit_metadata(&summary.header, &origin)?;
                if summary
                    .header
                    .is_before_first_turn(summary.durable_fact_seq)
                {
                    return Err(ApiError::Invalid(
                        "Session has no conversation title yet".into(),
                    ));
                }
                let metadata = {
                    let doc = owner.document();
                    let previous = doc.records.get(&request.session);
                    let current = previous
                        .and_then(|m| m.title.as_deref())
                        .or(summary.prompt_title.as_deref());
                    if current == Some(request.title.as_str())
                        && !previous.is_some_and(|row| {
                            matches!(row.title_attempt, Some(TitleAttempt::Claimed { .. }))
                        })
                    {
                        return Ok(RenameOutcome::Applied);
                    }
                    if current != request.expected_title.as_deref() {
                        return Ok(RenameOutcome::Conflict);
                    }
                    SessionMetadata {
                        title: Some(request.title),
                        pinned: previous.is_some_and(|m| m.pinned),
                        archived: previous.is_some_and(|m| m.archived),
                    }
                };
                owner.write_metadata(&request.session, &metadata).await?;
                Ok(RenameOutcome::Applied)
            })
        })
    }

    /// Applies one pin intent under the same writer as metadata replacement.
    pub fn set_pin(
        self: &Arc<Self>,
        origin: CallOrigin,
        session: SessionId,
        pinned: bool,
    ) -> Result<BoxFuture<'static, Result<PinOutcome>>> {
        self.run_mutation(move |owner| {
            Box::pin(async move {
                let _permit = owner.write_permit().await?;
                let document = owner.document();
                let previous = document.records.get(&session);
                let Some(header) = owner.metadata_header(&session).await? else {
                    return Ok(
                        if matches!(origin, CallOrigin::Local)
                            && !pinned
                            && !previous.is_some_and(|row| row.pinned)
                        {
                            PinOutcome::Applied
                        } else {
                            PinOutcome::Unknown
                        },
                    );
                };
                let _admission = owner.admit_metadata(&header, &origin)?;
                if pinned && previous.is_some_and(|row| row.archived) {
                    return Ok(PinOutcome::Archived);
                }
                if previous.is_some_and(|row| row.pinned) != pinned {
                    let mut metadata = previous.map(|row| row.metadata.clone()).unwrap_or_default();
                    metadata.pinned = pinned;
                    drop(document);
                    owner.write_metadata(&session, &metadata).await?;
                }
                Ok(PinOutcome::Applied)
            })
        })
    }

    /// Inspects or updates a single Session's archive membership.
    pub fn archive_intent(
        self: &Arc<Self>,
        origin: CallOrigin,
        session: SessionId,
        intent: ArchiveIntent,
    ) -> Result<BoxFuture<'static, Result<ArchiveOutcome>>> {
        self.require_archive_owner(&origin)?;
        let action = match intent {
            ArchiveIntent::Archive => ArchiveAction::Archive,
            ArchiveIntent::Restore => ArchiveAction::Restore,
            ArchiveIntent::StopAndArchive => ArchiveAction::StopAndArchive,
            ArchiveIntent::Inspect => {
                return self.run_read(move |owner| {
                    Box::pin(async move {
                        let Some(header) = owner.metadata_header(&session).await? else {
                            return Ok(ArchiveOutcome::Unknown);
                        };
                        let _admission = owner.admit_metadata(&header, &origin)?;
                        let current = owner.document();
                        if !current
                            .records
                            .get(&session)
                            .is_some_and(|row| row.archived)
                        {
                            return Ok(ArchiveOutcome::Ready(
                                owner.archive_activity(&header).await?,
                            ));
                        }
                        let visibility = owner.resolver.visibility(&origin)?;
                        let ids = owner
                            .visible_archives(&current, &origin, visibility)
                            .await?;
                        Ok(ArchiveOutcome::Applied {
                            changed: false,
                            ids,
                        })
                    })
                });
            }
        };
        self.run_mutation(move |owner| {
            Box::pin(async move {
                let visibility = owner.resolver.visibility(&origin)?;
                let (document, changed) = match owner
                    .apply_archive(&origin, &session, action)
                    .await?
                {
                    archive::ArchiveUpdate::Unknown(current)
                        if action == ArchiveAction::Restore =>
                    {
                        (current, false)
                    }
                    archive::ArchiveUpdate::Unknown(_) => return Ok(ArchiveOutcome::Unknown),
                    archive::ArchiveUpdate::Active(work) => return Ok(ArchiveOutcome::Ready(work)),
                    archive::ArchiveUpdate::Applied(document, changed) => (document, changed),
                };
                let ids = owner
                    .visible_archives(&document, &origin, visibility)
                    .await?;
                Ok(ArchiveOutcome::Applied { changed, ids })
            })
        })
    }

    async fn visible_archives(
        &self,
        document: &Document,
        origin: &CallOrigin,
        visibility: rsi_execution::ExecutionVisibility,
    ) -> Result<Vec<SessionId>> {
        let mut visible = Vec::new();
        let mut leases = Vec::new();
        for (id, record) in document.records.iter().filter(|(_, row)| row.archived) {
            let Some(header) = self.metadata_header(id).await? else {
                continue;
            };
            if visibility
                .locations()
                .contains(header.coordinates().location())
                && self.retain_scope_view(header.protection(), origin, &mut leases)?
            {
                visible.push((record.partition_revision, id.clone()));
            }
        }
        finish_scope(origin, &leases)?;
        visible.sort_unstable();
        Ok(visible.into_iter().map(|(_, id)| id).collect())
    }

    async fn write_metadata(
        &self,
        session: &SessionId,
        metadata: &SessionMetadata,
    ) -> Result<Arc<Document>> {
        let change = self
            .state
            .lock()
            .expect("navigation state poisoned")
            .document
            .project_metadata(session, metadata)?;
        self.publish(change).await
    }
    async fn publish(&self, change: DocumentChange) -> Result<Arc<Document>> {
        let metadata = self
            .domain
            .table::<StoredMetadata>("metadata")
            .map_err(storage_error)?;
        let orders = self
            .domain
            .table::<WorkspaceAccount>("orders")
            .map_err(storage_error)?;
        let mut batch = Vec::with_capacity(change.records.len() + change.orders.len() + 1);
        batch.push(
            self.domain
                .global::<Revision>()
                .map_err(storage_error)?
                .change(Revision {
                    revision: change.revision,
                })
                .map_err(storage_error)?,
        );
        for (id, value) in &change.records {
            batch.push(
                match value {
                    Some(value) => metadata.put_change(id.as_str(), value.clone()),
                    None => metadata.delete_change(id.as_str()),
                }
                .map_err(storage_error)?,
            );
        }
        for (id, account) in &change.orders {
            batch.push(
                match account {
                    Some(account) => orders.put_change(id.as_str(), account.clone()),
                    None => orders.delete_change(id.as_str()),
                }
                .map_err(storage_error)?,
            );
        }
        self.domain.batch(batch).await.map_err(storage_error)?;
        let mut state = self.state.lock().expect("navigation state poisoned");
        let archive_changed = change.records.iter().any(|(id, next)| {
            state
                .document
                .records
                .get(id)
                .is_some_and(|row| row.archived)
                != next.as_ref().is_some_and(|row| row.archived)
        });
        let signal = if change.prepends_only {
            DirectoryChange::Enrollment
        } else {
            DirectoryChange::Metadata
        };
        change.apply(Arc::make_mut(&mut state.document));
        let _ = self.directory_changes.send(signal);
        if archive_changed {
            let _ = self.archive_changes.send(());
        }
        Ok(state.document.clone())
    }
    async fn close(&self) {
        self.writer.close();
        self.admission.close().await;
        self.domain.close().await;
    }
}
fn session_error(error: SessionError) -> ApiError {
    match error {
        SessionError::Api(error) => error,
        SessionError::NotFound(_) => ApiError::Invalid("Session is not available".into()),
        SessionError::Capacity => ApiError::Capacity,
        SessionError::ShuttingDown => ApiError::ShuttingDown,
        _ => ApiError::Unavailable,
    }
}
#[derive(Debug)]
struct PurgeCleanup(std::sync::Weak<Navigation>);
#[async_trait]
impl rsi_workspace_protocol::WorkspaceRegistrationCleanup for PurgeCleanup {
    async fn forget(&self, id: &WorkspaceId) -> Result<()> {
        self.0
            .upgrade()
            .ok_or(ApiError::ShuttingDown)?
            .discard_accounts(vec![id.clone()])
            .await
    }
}
#[async_trait]
impl rsi_session_protocol::SessionPurgeCleanup for PurgeCleanup {
    async fn status(
        &self,
        operation: &str,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::CleanupStatus> {
        let owner = self.0.upgrade().ok_or(SessionError::ShuttingDown)?;
        let store = owner
            .store
            .maintenance()
            .ok_or(SessionError::Api(ApiError::Unavailable))?;
        let (request, _) = store
            .purge_binding(operation)
            .await
            .map_err(|e| SessionError::Backend(e.to_string()))?
            .ok_or_else(|| SessionError::NotFound(operation.into()))?;
        let state = owner.state.lock().expect("navigation state poisoned");
        let absent = request.targets.iter().all(|target| {
            !state.document.records.contains_key(&target.session_id)
                && !state
                    .document
                    .workspace_orders
                    .values()
                    .any(|account| account.members.contains(&target.session_id))
        });
        Ok(if absent {
            rsi_session_protocol::CleanupStatus::Complete
        } else {
            rsi_session_protocol::CleanupStatus::Pending
        })
    }

    async fn cleanup(&self, operation: &str) -> rsi_session_protocol::Result<()> {
        let owner = self.0.upgrade().ok_or(SessionError::ShuttingDown)?;
        let store = owner
            .store
            .maintenance()
            .ok_or(SessionError::Api(ApiError::Unavailable))?;
        let receipt = store
            .purge_status(operation)
            .await
            .map_err(|e| SessionError::Backend(e.to_string()))?
            .ok_or_else(|| SessionError::NotFound(operation.into()))?;
        if !receipt.complete {
            return Err(SessionError::Invalid("purge is not complete".into()));
        }
        let (request, _) = store
            .purge_binding(operation)
            .await
            .map_err(|e| SessionError::Backend(e.to_string()))?
            .ok_or_else(|| SessionError::NotFound(operation.into()))?;
        rsi_counters::observe!(Budgets);
        let permit = owner
            .writer
            .clone()
            .try_acquire_owned()
            .map_err(|_| SessionError::Capacity)?;
        owner
            .run_mutation(move |owner| {
                Box::pin(async move {
                    let _permit = permit;
                    let change = {
                        let state = owner.state.lock().expect("navigation state poisoned");
                        DocumentChange::purge(&state.document, &request.targets)?
                    };
                    if let Some(change) = change {
                        owner.publish(change).await?;
                    }
                    Ok(())
                })
            })
            .map_err(SessionError::Api)?
            .await
            .map_err(SessionError::Api)
    }
}

/// Nominal Host navigation capability.
#[derive(Debug)]
pub struct NavigationContract;
impl LocalContract for NavigationContract {
    const KEY: &'static str = "rsi.navigation";
    type Service = Navigation;
}
/// Ordinary Host plugin with an explicit Storage route.
#[derive(Clone, Debug)]
pub struct NavigationFactory {
    /// Slot assigned to the managed Host browser by the application.
    pub browser_slot: &'static str,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    backend: String,
}
#[async_trait]
impl PluginFactory for NavigationFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let input: Config = Config::deserialize(config)
            .map_err(|_| MetaError::InvalidInput("invalid navigation configuration".into()))?;
        if input.backend.is_empty() || input.backend.len() > 256 {
            return Err(MetaError::InvalidInput("invalid navigation backend".into()));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<DomainFacilityContract>()
            .requiring_local::<rsi_execution::ExecutionResolverContract>()
            .requiring_local::<SessionStoreContract>()
            .requiring_local::<WorkspaceRegistryContract>()
            .requiring_local::<ConnectionDescriptionContract>()
            .requiring_local::<ApiRegistrarContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let input: Config =
            serde::Deserialize::deserialize(plan.config().as_ref()).map_err(activation)?;
        let domain = plan
            .local::<DomainFacilityContract>()?
            .open(
                domain_spec(input.backend),
                domain_schema().map_err(activation)?,
            )
            .await
            .map_err(activation)?;
        let document = load_document(&domain).map_err(activation)?;
        let owner = Arc::new(Navigation {
            archive_host: Some((plan.context().clone(), self.browser_slot)),
            domain,
            resolver: plan.local::<rsi_execution::ExecutionResolverContract>()?,
            store: plan.local::<SessionStoreContract>()?,
            cursors: Mutex::new(CursorBook::default()),
            deletions: Mutex::default(),
            protection: Some(Arc::new({
                let context = plan.context().clone();
                rsi_session_protocol::SessionProtectionLookup::new(move || {
                    context.lookup_local::<rsi_session_protocol::SessionProtectionContract>()
                })
            })),
            workspace: plan.local::<WorkspaceRegistryContract>()?,
            epoch: plan
                .local::<ConnectionDescriptionContract>()?
                .host_epoch
                .clone(),
            state: Mutex::new(State {
                document: Arc::new(document),
            }),
            directory_changes: tokio::sync::watch::channel(DirectoryChange::Metadata).0,
            archive_changes: tokio::sync::watch::channel(()).0,
            writer: Arc::new(Semaphore::new(1)),
            pending_attaches: Mutex::new(Vec::new()),
            admission: Admission::new(8, plan.context().runtime().execution().clone()),
        });
        plan.context()
            .on_contained_emit::<rsi_agent_turn_protocol::SessionActivityEvent, _>(
                owner.clone(),
                rsi_meta::LocalEventOptions::default(),
            )?;
        let registrations = endpoint::register(
            plan.local::<ApiRegistrarContract>()?.as_ref(),
            owner.clone(),
        )
        .map_err(activation)?;
        let cleanup_owner = Arc::new(PurgeCleanup(Arc::downgrade(&owner)));
        plan.provide_locals([
            LocalService::new::<NavigationContract>(owner.clone()),
            LocalService::new::<rsi_agent_turn_protocol::SessionArchiveContract>(owner.clone()),
            LocalService::new::<rsi_workspace_protocol::WorkspaceRegistrationCleanupContract>(
                cleanup_owner.clone(),
            ),
        ])?;
        owner.reconcile_accounts().await.map_err(activation)?;
        plan.provide_local::<rsi_session_protocol::SessionPurgeCleanupContract>(cleanup_owner)?;
        plan.defer(
            "drain navigation",
            Box::new(move || {
                Box::pin(async move {
                    futures_util::join!(
                        owner.close(),
                        futures_util::future::join_all(
                            registrations
                                .into_iter()
                                .map(rsi_api_protocol::ApiRegistration::close)
                        )
                    );
                    Ok(())
                })
            }),
        )
    }
}
fn activation(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}

#[cfg(test)]
mod tests;

impl Navigation {
    async fn metadata_header(
        &self,
        id: &SessionId,
    ) -> Result<Option<rsi_agent_session_protocol::SessionHeader>> {
        Ok(visible_summary(self.store.session_summary(id).await)?.map(|summary| summary.header))
    }

    fn retain_scope_view(
        &self,
        scope: Option<&rsi_agent_session_protocol::SessionProtectionScope>,
        origin: &CallOrigin,
        leases: &mut Vec<tokio_util::sync::CancellationToken>,
    ) -> Result<bool> {
        let Some(scope) = scope else {
            return Ok(true);
        };
        let Some(lease) = self.protection_view(scope, origin)? else {
            return Ok(false);
        };
        leases.push(lease);
        Ok(true)
    }

    fn admit_metadata(
        &self,
        header: &rsi_agent_session_protocol::SessionHeader,
        origin: &CallOrigin,
    ) -> Result<(
        rsi_execution::ExecutionOperation,
        Option<tokio_util::sync::CancellationToken>,
    )> {
        let lease = match header.protection() {
            Some(scope) => Some(
                self.protection_view(scope, origin)?
                    .ok_or(ApiError::Unauthorized)?,
            ),
            None => None,
        };
        let operation = self
            .resolver
            .admit(origin, header.coordinates().location())?;
        Ok((operation, lease))
    }

    fn protection_view(
        &self,
        scope: &rsi_agent_session_protocol::SessionProtectionScope,
        origin: &CallOrigin,
    ) -> Result<Option<tokio_util::sync::CancellationToken>> {
        match self.protection.as_ref().map(|p| p.view(scope, origin)) {
            None | Some(Err(rsi_session_protocol::SessionError::Api(ApiError::Unauthorized))) => {
                Ok(None)
            }
            Some(Ok(lease)) => Ok(Some(lease)),
            Some(Err(_)) => Err(ApiError::Unavailable),
        }
    }
}
impl Navigation {
    fn mark_schedules<'a>(&self, rows: impl Iterator<Item = &'a mut NavigationEntry>) {
        if let Some(owner) = self.service::<rsi_agent_schedule::ScheduleControllerContract>() {
            owner.mark_tasks(
                &mut rows
                    .filter(|entry| !entry.metadata.archived)
                    .map(|entry| (&entry.session, &mut entry.schedule)),
            );
        }
    }
}

fn navigation_entry(
    row: &rsi_agent_store_protocol::StoreActivityRow,
    blank: bool,
    workspace: Option<WorkspaceId>,
    metadata: &SessionMetadata,
) -> NavigationEntry {
    NavigationEntry {
        blank,
        session: row.session_id.clone(),
        created_at_ms: row.created_at_ms.to_string(),
        last_activity_ms: row.last_activity_ms.to_string(),
        location: row.coordinates.location().clone(),
        path: row.coordinates.path().into(),
        working_directory: row
            .working_directory
            .as_ref()
            .map(|change| change.coordinates.path().into()),
        workspace,
        schedule: None,
        metadata: SessionMetadata {
            title: metadata
                .title
                .as_ref()
                .or(row.prompt_title.as_ref())
                .cloned(),
            ..*metadata
        },
    }
}

fn visible_summary<T>(result: rsi_agent_store_protocol::Result<T>) -> Result<Option<T>> {
    use rsi_agent_store_protocol::StoreError;
    match result {
        Ok(summary) => Ok(Some(summary)),
        Err(StoreError::NotFound(_)) => Ok(None),
        Err(error) => Err(store_read_error(&error)),
    }
}
fn store_read_error(error: &rsi_agent_store_protocol::StoreError) -> ApiError {
    use rsi_agent_store_protocol::StoreError;
    match error {
        StoreError::ReadCapacity | StoreError::ValidationBusy => ApiError::Capacity,
        _ => ApiError::Unavailable,
    }
}
fn finish_scope(origin: &CallOrigin, leases: &[tokio_util::sync::CancellationToken]) -> Result<()> {
    if leases
        .iter()
        .any(tokio_util::sync::CancellationToken::is_cancelled)
        || origin.is_revoked()
    {
        Err(ApiError::Unauthorized)
    } else {
        Ok(())
    }
}

#[derive(Debug, Default)]
struct CursorBook {
    cuts: std::collections::VecDeque<ScanCut>,
}
#[derive(Debug)]
struct ScanCut {
    principal: String,
    issued: NavigationCursor,
    cut: rsi_agent_store_protocol::StoreActivityCursor,
    expires: tokio::time::Instant,
}
impl CursorBook {
    fn principal(origin: &CallOrigin) -> String {
        match origin {
            CallOrigin::Local => "local".into(),
            CallOrigin::Device(d) => d.id.as_str().into(),
            CallOrigin::Ingress(ingress) => ingress.provenance_label(),
        }
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "Keep one complete ownership operation or acceptance scenario together"
    )]
    fn issue(
        &mut self,
        origin: &CallOrigin,
        filter: NavigationFilter,
        host_epoch: HostEpoch,
        metadata_revision: String,
        cut: rsi_agent_store_protocol::StoreActivityCursor,
        visible_cut: Option<rsi_agent_store_protocol::StoreActivityCursor>,
        predecessor: Option<&NavigationCursor>,
    ) -> Result<NavigationCursor> {
        let now = tokio::time::Instant::now();
        self.cuts.retain(|entry| entry.expires > now);
        let principal = Self::principal(origin);
        if let Some(cursor) = predecessor {
            self.read(origin, cursor)?;
        }
        rsi_counters::observe!(Counting);
        let own = self
            .cuts
            .iter()
            .filter(|entry| entry.principal == principal)
            .count();
        if self.cuts.len() == 128 && own == 0 {
            return Err(ApiError::Capacity);
        }
        let mut entropy = [0u8; 16];
        getrandom::fill(&mut entropy).map_err(|_| ApiError::Unavailable)?;
        let token = hex::encode(entropy);
        let cursor = NavigationCursor {
            filter,
            host_epoch,
            metadata_revision,
            token: token.clone(),
            after: visible_cut,
        };
        if let Some(cursor) = predecessor {
            self.release(origin, cursor)?;
        } else if own >= 8 || self.cuts.len() == 128 {
            let first = self
                .cuts
                .iter()
                .position(|entry| entry.principal == principal)
                .expect("principal owns cuts");
            self.cuts.remove(first);
        }
        self.cuts.push_back(ScanCut {
            principal,
            issued: cursor.clone(),
            cut,
            expires: now + std::time::Duration::from_mins(5),
        });
        Ok(cursor)
    }
    fn read(
        &self,
        origin: &CallOrigin,
        cursor: &NavigationCursor,
    ) -> Result<rsi_agent_store_protocol::StoreActivityCursor> {
        self.cuts
            .iter()
            .find(|entry| {
                entry.principal == Self::principal(origin)
                    && &entry.issued == cursor
                    && entry.expires > tokio::time::Instant::now()
            })
            .map(|entry| entry.cut.clone())
            .ok_or(ApiError::Invalid(
                "Navigation cursor expired or belongs to a different caller; refresh explicitly"
                    .into(),
            ))
    }
    fn release(&mut self, origin: &CallOrigin, cursor: &NavigationCursor) -> Result<()> {
        self.read(origin, cursor)?;
        self.cuts.retain(|entry| &entry.issued != cursor);
        Ok(())
    }
}
