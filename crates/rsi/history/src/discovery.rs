use super::{
    ApiError, CancellationToken, HistoryAuthority, ProductHistorySearch, Reply, Request, Result,
    Scope, cache, check, invalid, source,
};
use crate::{authority::Principal, stream::Publication};
use rsi_acp_protocol::observation::{ConversationId, MAX_OBSERVATION_HEADS, ObservationHead};
use rsi_agent_session_protocol::{
    MAXIMUM_REFERENCE_SCAN_BYTES, ReferenceBinding, ReferenceSource, SessionId,
};
use rsi_agent_store_protocol::{
    MAXIMUM_ACCESS_SESSIONS, MAXIMUM_STORE_WINDOW_FACTS, Result as StoreResult, StoreError,
    StoreHistorySource, StoreHistorySourcePage, StoreHistoryWindow,
};
use rsi_conversation::ConversationIdentity;
use rsi_history_api::{QueryProgress, QueryScope, SourceCoverage};
use rsi_workspace_protocol::{ExecutionCoordinates, WorkspaceKey, WorkspaceRecord};
use std::{collections::BTreeMap, sync::Arc};

const PASS_SOURCES: usize = 4096;
const METADATA_BYTES: usize = 8 * 1024 * 1024;
const NATIVE_METADATA_BYTES: usize = 2048;

#[derive(Clone, Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "Independent scan completion, fairness and failure observations can coexist."
)]
struct DiscoveryCursor {
    /// Exclusive round-robin index position.
    index_after: Option<String>,
    /// Bounded failures skipped until an explicit fresh pass.
    unavailable: Vec<String>,
    /// Last examined native identity, including a skipped blank.
    native_after: Option<SessionId>,
    /// Last consumed external metadata identity.
    external_after: Option<rsi_acp_protocol::observation::ConversationId>,
    /// Source items consumed by this pass.
    sources: usize,
    /// Native scan reached its end.
    native_done: bool,
    /// External scan reached its end.
    external_done: bool,
    /// Alternate source family on the next step.
    external_next: bool,
    /// A hard count, byte or cache limit ended this pass.
    capacity_limited: bool,
    /// A metadata family or source Header failed; a fresh pass retries it.
    metadata_unavailable: bool,
}
impl DiscoveryCursor {
    fn consume_native(
        &mut self,
        page: StoreResult<StoreHistorySourcePage>,
        limit: usize,
    ) -> Vec<(SessionId, StoreResult<StoreHistorySource>)> {
        let Some(page) = page
            .ok()
            .filter(|page| page.validate(self.native_after.as_ref(), limit).is_ok())
        else {
            self.metadata_unavailable = true;
            self.native_done = true;
            return Vec::new();
        };
        self.sources += page.entries.len();
        self.native_after = page.last_scanned;
        self.native_done = !page.has_more;
        self.external_next = true;
        page.entries
    }

    /// End-of-pass is a live scan observation, not a Host snapshot.
    fn complete(&self) -> bool {
        self.native_done
            && self.external_done
            && !self.capacity_limited
            && !self.metadata_unavailable
    }
}

#[derive(Debug)]
pub(super) struct Pass {
    caller: Principal,
    scope: QueryScope,
    token: Option<String>,
    cursor: DiscoveryCursor,
    store_write_epoch: Option<u64>,
}

impl Pass {
    fn matches(&self, caller: &Principal, scope: &QueryScope) -> bool {
        self.caller == *caller && self.scope == *scope
    }

    fn report(&mut self, progress: &mut QueryProgress) -> Result<()> {
        let cursor = &self.cursor;
        progress.discovery_complete = !progress.metadata_unavailable && cursor.complete();
        progress.metadata_unavailable |= cursor.metadata_unavailable;
        progress.capacity_limited = cursor.capacity_limited;
        if !cursor.capacity_limited
            && (!cursor.native_done || !cursor.external_done || progress.pending_sources != 0)
        {
            if self.token.is_none() {
                let mut token = [0u8; 16];
                getrandom::fill(&mut token).map_err(invalid)?;
                self.token = Some(hex::encode(token));
            }
            progress.continuation.clone_from(&self.token);
        }
        Ok(())
    }

    fn reusable_epoch(&self, current: Option<u64>) -> Option<u64> {
        current.filter(|epoch| {
            self.store_write_epoch == Some(*epoch)
                && self.cursor.native_done
                && !self.cursor.capacity_limited
                && !self.cursor.metadata_unavailable
        })
    }
}

struct Workspace {
    record: WorkspaceRecord,
    label: Arc<str>,
    admitted: bool,
}

struct Metadata {
    warm: Vec<Option<Arc<source::CachedNativeMeta>>>,
    workspaces: BTreeMap<WorkspaceKey, Option<Workspace>>,
    heads: BTreeMap<ConversationId, ObservationHead>,
    unavailable: bool,
}

fn selected_native_sources(
    selection: &[&SessionId],
    batch: StoreResult<Vec<StoreResult<StoreHistorySource>>>,
    unavailable: &mut bool,
) -> impl Iterator<Item = StoreHistorySource> {
    let rows = match batch {
        Ok(rows) if rows.len() == selection.len() => rows,
        _ => {
            *unavailable = true;
            Vec::new()
        }
    };
    rows.into_iter()
        .zip(selection)
        .filter_map(move |(row, &id)| match row {
            Ok(entry) if entry.header.session_id() == id => Some(entry),
            Err(StoreError::NotFound(_)) => None,
            _ => {
                *unavailable = true;
                None
            }
        })
}

/// Authority and availability belong to this request. The immutable catalog
/// data can be shared until a response row needs its own values.
#[derive(Clone)]
pub(super) struct AdmittedSource {
    pub label: Arc<str>,
    pub scope: Arc<Scope>,
    pub coverage: Arc<super::Coverage>,
    pub reference_allowed: bool,
    pub unavailable: bool,
}

struct Visibility {
    publication: Publication,
    sources: Vec<(Arc<str>, AdmittedSource)>,
    metadata_unavailable: bool,
}

impl Visibility {
    fn progress(&self) -> QueryProgress {
        QueryProgress {
            metadata_unavailable: self.metadata_unavailable,
            visible_sources: self.sources.len(),
            pending_sources: rsi_counters::observe!(
                Counting,
                self.sources
                    .iter()
                    .filter(|(_, s)| s.coverage.has_more && !s.unavailable)
                    .count()
            ),
            ..Default::default()
        }
    }
}

fn visible_source<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Err(
            ApiError::Unauthorized
            | ApiError::Unavailable
            | ApiError::Invalid(_)
            | ApiError::Backend(_),
        ) => Ok(None),
        result => result.map(Some),
    }
}

impl ProductHistorySearch {
    async fn visible(
        &self,
        access: &mut source::Admissions<'_>,
        range: &QueryScope,
        unavailable: &[String],
        warm_epoch: Option<u64>,
        stop: &CancellationToken,
    ) -> Result<Visibility> {
        let known = self
            .cache
            .known_and_coverages(range.clone(), stop.clone())
            .await?;
        self.admit_catalog(
            access,
            known,
            unavailable,
            BTreeMap::new(),
            warm_epoch,
            stop,
        )
        .await
    }

    async fn discovered_scope(
        &self,
        workspaces: &mut BTreeMap<ExecutionCoordinates, Option<WorkspaceKey>>,
        range: &QueryScope,
        coordinates: &ExecutionCoordinates,
        conversation: ConversationIdentity,
    ) -> Result<Option<Scope>> {
        if let Some(workspace) = workspaces.get(coordinates) {
            return Ok(workspace.clone().map(|workspace| Scope {
                workspace,
                conversation,
            }));
        }
        let scope = Scope {
            workspace: WorkspaceKey::from_coordinates(coordinates),
            conversation,
        };
        // Exact conversation queries bypass enumeration. Here the range only filters directories.
        if range.contains(&scope) {
            match self.workspaces.find(&scope.workspace).await {
                Ok(Some(record)) if record.coordinates == *coordinates => {
                    workspaces.insert(coordinates.clone(), Some(scope.workspace.clone()));
                    return Ok(Some(scope));
                }
                Ok(_) => {}
                Err(_) if matches!(scope.conversation, ConversationIdentity::External(_)) => {
                    return Ok(None);
                }
                Err(error) => return Err(invalid(error)),
            }
        }
        workspaces.insert(coordinates.clone(), None);
        Ok(None)
    }

    async fn load_metadata(
        &self,
        known: &[cache::CatalogEntry],
        native: &mut source::NativeMetadata,
        warm_native_epoch: Option<u64>,
        stop: &CancellationToken,
    ) -> Result<Metadata> {
        let mut workspaces: BTreeMap<_, Option<Workspace>> = BTreeMap::new();
        let mut unavailable = false;
        let mut observed = Vec::new();
        let warm = if let Some(epoch) = warm_native_epoch {
            let cache = self.native_meta.lock().expect("native history metadata");
            known
                .iter()
                .map(|(_, scope, _)| match &scope.conversation {
                    ConversationIdentity::Native(id) => cache
                        .get(id)
                        .filter(|metadata| metadata.observed_epoch == Some(epoch))
                        .cloned(),
                    ConversationIdentity::External(_) => None,
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let mut missing = Vec::new();
        for (i, (_, scope, _)) in known.iter().enumerate() {
            let cached = workspaces.get(&scope.workspace);
            if cached.is_none() || i.is_multiple_of(MAXIMUM_ACCESS_SESSIONS) {
                check(stop)?;
            }
            let registered = if let Some(workspace) = cached {
                workspace.is_some()
            } else {
                let record = match self.workspaces.find(&scope.workspace).await {
                    Ok(record) => record,
                    Err(_) if matches!(scope.conversation, ConversationIdentity::External(_)) => {
                        unavailable = true;
                        continue;
                    }
                    Err(error) => return Err(invalid(error)),
                };
                let found = record.is_some();
                workspaces.insert(
                    scope.workspace.clone(),
                    record.map(|record| Workspace {
                        label: source::format_coordinates_label(&record.coordinates).into(),
                        record,
                        admitted: false,
                    }),
                );
                found
            };
            if registered {
                match &scope.conversation {
                    ConversationIdentity::Native(id)
                        if warm.get(i).is_none_or(Option::is_none) && !native.contains_key(id) =>
                    {
                        missing.push(id);
                    }
                    ConversationIdentity::External(id) => observed.push(id),
                    ConversationIdentity::Native(_) => {}
                }
            }
        }
        for ids in missing.chunks(MAXIMUM_ACCESS_SESSIONS) {
            check(stop)?;
            let rows = self
                .store
                .history_sources_by_id(ids.iter().copied().cloned().collect())
                .await;
            self.cache_native_sources(
                selected_native_sources(ids, rows, &mut unavailable),
                warm_native_epoch,
                native,
            );
        }

        let mut heads = BTreeMap::new();
        for ids in observed.chunks(MAX_OBSERVATION_HEADS) {
            check(stop)?;
            if let Ok(current) = self
                .external
                .heads(ids.iter().copied().cloned().collect())
                .await
            {
                heads.extend(current);
            } else {
                unavailable = true;
            }
        }
        Ok(Metadata {
            warm,
            workspaces,
            heads,
            unavailable,
        })
    }

    async fn admit_catalog(
        &self,
        access: &mut source::Admissions<'_>,
        known: Vec<cache::CatalogEntry>,
        unavailable: &[String],
        mut native: source::NativeMetadata,
        warm_native_epoch: Option<u64>,
        stop: &CancellationToken,
    ) -> Result<Visibility> {
        let mut metadata = self
            .load_metadata(&known, &mut native, warm_native_epoch, stop)
            .await?;
        // The catalog already yields key order. Keep owners and coverage in the same pass.
        let unavailable: std::collections::BTreeSet<_> =
            unavailable.iter().map(String::as_str).collect();
        let mut publication = Publication::default();
        let mut keyed_coverage = Vec::with_capacity(known.len());
        for (i, (key, scope, cached)) in known.into_iter().enumerate() {
            if i.is_multiple_of(MAXIMUM_ACCESS_SESSIONS) {
                check(stop)?;
            }
            let Some(workspace) = metadata
                .workspaces
                .get_mut(&scope.workspace)
                .and_then(Option::as_mut)
            else {
                continue;
            };
            let (mut coverage, through, protection) = match &scope.conversation {
                ConversationIdentity::Native(id) => {
                    let Some(meta) = metadata
                        .warm
                        .get(i)
                        .and_then(Option::as_ref)
                        .or_else(|| native.get(id))
                    else {
                        continue;
                    };
                    if workspace.record.coordinates != meta.coordinates {
                        continue;
                    }
                    let Some(protection) = visible_source(
                        self.admit_protection(access.authority, meta.protection.as_ref()),
                    )?
                    else {
                        continue;
                    };
                    let coverage = cached
                        .filter(|cov| matches!(&cov.source, ReferenceSource::Native { binding }
                            if binding.session_id == *id && binding.header_sha256 == meta.header_sha256))
                        .unwrap_or_else(|| Arc::new(cache::initial(ReferenceSource::Native {
                            binding: ReferenceBinding {
                                session_id: id.clone(),
                                header_sha256: meta.header_sha256.clone(),
                            },
                        })));
                    (coverage, meta.durable_fact_seq, protection)
                }
                ConversationIdentity::External(id) => {
                    let Some(head) = metadata.heads.get(id) else {
                        continue;
                    };
                    let Some(source) =
                        visible_source(source::Source::observed(&workspace.record, id, head))?
                    else {
                        continue;
                    };
                    let coverage = cached
                        .filter(|cov| cov.source == source.identity)
                        .unwrap_or_else(|| Arc::new(cache::initial(source.identity)));
                    (coverage, source.through, source.protection)
                }
            };
            // Admit an exact Workspace after its first visible Header,
            // then check again at every publication boundary.
            if !workspace.admitted {
                if visible_source(self.admit_location(access, &workspace.record.coordinates))?
                    .is_none()
                {
                    metadata.workspaces.remove(&scope.workspace);
                    continue;
                }
                publication.include_location(&workspace.record.coordinates);
                workspace.admitted = true;
            }
            let more = through > coverage.indexed_through;
            if coverage.observed_through != through || coverage.has_more != more {
                let refreshed = Arc::make_mut(&mut coverage);
                refreshed.observed_through = through;
                refreshed.has_more = more;
            }
            let status = AdmittedSource {
                label: Arc::clone(&workspace.label),
                unavailable: unavailable.contains(key.as_ref()),
                scope,
                coverage,
                reference_allowed: protection.is_none(),
            };
            if let Some(token) = protection {
                publication.protect(keyed_coverage.len(), token);
            }
            keyed_coverage.push((key, status));
        }
        check(stop)?;
        Ok(Visibility {
            publication,
            sources: keyed_coverage,
            metadata_unavailable: metadata.unavailable,
        })
    }

    pub(super) async fn execute_query(
        &self,
        authority: HistoryAuthority,
        request: Request,
        stop: &CancellationToken,
    ) -> Result<Reply> {
        let (reply, publication) = self.authorized_query(&authority, request, stop).await?;
        publication.check(&authority, self.resolver.as_ref())?;
        Ok(reply)
    }

    pub(super) async fn authorized_query(
        &self,
        authority: &HistoryAuthority,
        request: Request,
        stop: &CancellationToken,
    ) -> Result<(Reply, Publication)> {
        let (range, discovery) = match &request {
            Request::Discover { scope, after } => (scope, Some((after, false))),
            Request::DiscoverQuery { scope, after, .. } => (scope, Some((after, true))),
            Request::Query { scope, .. }
            | Request::Progress { scope, .. }
            | Request::Reset { scope, .. } => (scope, None),
            _ => unreachable!("only range queries reach discovery"),
        };
        authority.narrow(range)?;
        let caller = authority.principal();
        let mut access = source::Admissions::new(authority);
        let (view, progress) = if let Some((after, full)) = discovery {
            self.discover(&mut access, &caller, range, after.as_deref(), full, stop)
                .await?
        } else {
            let epoch = if matches!(request, Request::Reset { .. }) {
                None
            } else {
                self.store.history_write_epoch()
            };
            let (unavailable, warm_epoch) = {
                let guard = self.discovery.lock().expect("history discovery");
                guard
                    .iter()
                    .rfind(|p| p.matches(&caller, range))
                    .map(|p| (p.cursor.unavailable.clone(), p.reusable_epoch(epoch)))
                    .unwrap_or_default()
            };
            let mut view = self
                .visible(&mut access, range, &unavailable, warm_epoch, stop)
                .await?;
            if let Request::Reset { after, .. } = &request {
                let _writer = self.write_permit()?;
                let mut keys = Vec::new();
                for (key, status) in view
                    .sources
                    .iter_mut()
                    .filter(|(key, _)| after.as_ref().is_none_or(|a| key.as_ref() > a.as_str()))
                    .take(64)
                {
                    keys.push(key.to_string());
                    status.coverage = Arc::new(cache::initial(status.coverage.source.clone()));
                }
                view.publication.check(authority, self.resolver.as_ref())?;
                self.cache.rebuild_sources(keys, stop.clone()).await?;
            }
            let mut progress = view.progress();
            let mut passes = self.discovery.lock().expect("history discovery");
            if let Some(pass) = passes.iter_mut().rfind(|p| p.matches(&caller, range)) {
                pass.report(&mut progress)?;
            }
            (view, progress)
        };
        let Visibility {
            publication,
            sources,
            ..
        } = view;
        let reply = match &request {
            Request::Query { query, .. } | Request::DiscoverQuery { query, .. } => {
                let after = match &request {
                    Request::Query { after, .. } => after.clone(),
                    _ => None,
                };
                self.cache
                    .query(
                        range.clone(),
                        query.clone(),
                        after,
                        caller,
                        sources,
                        progress,
                        stop.clone(),
                    )
                    .await?
            }
            Request::Progress { after, .. } | Request::Reset { after, .. } => {
                coverage_page(progress, sources, after.as_deref())
            }
            Request::Discover { .. } => coverage_page(progress, sources, None),
            _ => unreachable!(),
        };
        Ok((reply, publication))
    }

    async fn native_index_batch(
        &self,
        (identity, session): (&ReferenceSource, &SessionId),
        protection: Option<&CancellationToken>,
        mut window: StoreHistoryWindow,
        spare: &mut usize,
        remaining: usize,
        stop: &CancellationToken,
    ) -> Result<source::Batch> {
        let target = window.durable_seq;
        let mut batch = source::Batch::default();
        loop {
            let through = window.through_seq;
            batch.append_native(identity, window)?;
            if batch.through >= target
                || *spare == 0
                || batch.retained >= remaining
                || batch.through < through
            {
                return Ok(batch);
            }
            check(stop)?;
            source::check_protection(protection)?;
            *spare -= 1;
            window = self.native_window(session, batch.through).await?;
            check(stop)?;
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "One bounded scan shares metadata quotas and fair indexing across three source families."
    )]
    async fn discover(
        &self,
        access: &mut source::Admissions<'_>,
        caller: &Principal,
        range: &QueryScope,
        after: Option<&str>,
        full_slice: bool,
        stop: &CancellationToken,
    ) -> Result<(Visibility, QueryProgress)> {
        let _writer = self.write_permit()?;
        let write_epoch_before = self.store.history_write_epoch();
        let mut warm_native_epoch: Option<u64> = None;
        let (mut cursor, pass_start_epoch) = if let Some(token) = after {
            let (cur, prev_epoch) = self
                .discovery
                .lock()
                .expect("history discovery")
                .iter()
                .find(|p| p.token.as_deref() == Some(token) && p.matches(caller, range))
                .map(|p| (p.cursor.clone(), p.store_write_epoch))
                .ok_or_else(|| invalid("Stale discovery continuation; refresh"))?;
            let kept_epoch = prev_epoch.filter(|&ep| write_epoch_before == Some(ep));
            (cur, kept_epoch)
        } else {
            let (index_after, reuse_native_epoch) = {
                let guard = self.discovery.lock().expect("history discovery");
                let prev = guard.iter().rev().find(|p| p.matches(caller, range));
                let idx_after = prev.and_then(|p| p.cursor.index_after.clone());
                let reuse = if full_slice && !matches!(range, QueryScope::Conversation { .. }) {
                    prev.and_then(|p| p.reusable_epoch(write_epoch_before))
                } else {
                    None
                };
                (idx_after, reuse)
            };
            warm_native_epoch = reuse_native_epoch;
            (
                DiscoveryCursor {
                    index_after,
                    native_done: matches!(range, QueryScope::Conversation { .. })
                        || warm_native_epoch.is_some(),
                    external_done: matches!(range, QueryScope::Conversation { .. }),
                    ..Default::default()
                },
                write_epoch_before,
            )
        };
        let end = if full_slice {
            PASS_SOURCES
        } else {
            (cursor.sources + 512).min(PASS_SOURCES)
        };
        let mut remaining_bytes = METADATA_BYTES;
        let mut discovered_scopes = Vec::new();
        let mut prefetched_native = source::NativeMetadata::new();
        let mut workspace_cache = BTreeMap::new();
        while cursor.sources < end && !(cursor.native_done && cursor.external_done) {
            check(stop)?;
            if !cursor.external_done && (cursor.external_next || cursor.native_done) {
                let Ok(page) = self.external.list(cursor.external_after.clone()).await else {
                    cursor.metadata_unavailable = true;
                    cursor.external_done = true;
                    continue;
                };
                let length = page.len();
                let before = cursor.sources;
                for snapshot in page {
                    check(stop)?;
                    let charge = snapshot.id.as_str().len() + snapshot.cwd.len() + 256;
                    if cursor.sources == end || charge > remaining_bytes {
                        break;
                    }
                    remaining_bytes -= charge;
                    cursor.sources += 1;
                    cursor.external_after = Some(snapshot.id.clone());
                    let coordinates = ExecutionCoordinates::new(
                        rsi_execution::ExecutionLocation::Local,
                        snapshot.cwd,
                    )
                    .map_err(invalid)?;
                    if let Some(scope) = self
                        .discovered_scope(
                            &mut workspace_cache,
                            range,
                            &coordinates,
                            ConversationIdentity::External(snapshot.id),
                        )
                        .await?
                        && visible_source(self.admit_location(access, &coordinates))?.is_some()
                    {
                        discovered_scopes.push(scope);
                    }
                }
                cursor.external_next = false;
                if cursor.sources - before < length {
                    break;
                }
                cursor.external_done = length < 64;
            } else {
                let page_limit = (end - cursor.sources)
                    .min(remaining_bytes / NATIVE_METADATA_BYTES)
                    .min(MAXIMUM_ACCESS_SESSIONS);
                if page_limit == 0 {
                    break;
                }
                let page = self
                    .store
                    .list_history_sources(cursor.native_after.as_ref(), page_limit)
                    .await;
                let entries = cursor.consume_native(page, page_limit);
                remaining_bytes -= entries.len() * NATIVE_METADATA_BYTES;
                let mut selected = Vec::new();
                for (id, entry) in entries {
                    check(stop)?;
                    let Ok(entry) = entry else {
                        cursor.metadata_unavailable = true;
                        continue;
                    };
                    let coordinates = entry.header.coordinates();
                    let Some(scope) = self
                        .discovered_scope(
                            &mut workspace_cache,
                            range,
                            coordinates,
                            ConversationIdentity::Native(id),
                        )
                        .await?
                    else {
                        continue;
                    };
                    if self
                        .admit_protection(access.authority, entry.header.protection())
                        .is_err()
                        || visible_source(self.admit_location(access, coordinates))?.is_none()
                    {
                        continue;
                    }
                    discovered_scopes.push(scope);
                    selected.push(entry);
                }
                if !selected.is_empty() {
                    self.cache_native_sources(selected, write_epoch_before, &mut prefetched_native);
                }
            }
        }
        if cursor.sources == PASS_SOURCES && !(cursor.native_done && cursor.external_done) {
            cursor.capacity_limited = true;
        }
        let (known, limited) = self
            .cache
            .catalog(range.clone(), discovered_scopes, stop.clone())
            .await?;
        cursor.capacity_limited |= limited;
        let mut result = self
            .admit_catalog(
                access,
                known,
                &cursor.unavailable,
                prefetched_native,
                warm_native_epoch,
                stop,
            )
            .await?;
        let sources = &mut result.sources;
        // Rotate by the previous source key and advance a bounded multi-source batch in one SQLite commit.
        if !sources.is_empty() {
            let max_index_sources = if full_slice { PASS_SOURCES } else { 256 };
            let mut indexed_bytes = 0usize;
            let mut indexed_sources = Vec::new();
            let mut pending_commits = Vec::new();
            let start = cursor.index_after.as_ref().map_or(0, |last| {
                sources.partition_point(|(key, _)| key.as_ref() <= last.as_str())
            });
            let pending_indices: Vec<_> = (start..sources.len())
                .chain(0..start)
                .filter(|&index| {
                    let status = &sources[index].1;
                    !status.unavailable && status.coverage.has_more
                })
                .take(max_index_sources)
                .collect();
            // Keep a window for each source before spending spare work on longer histories.
            let mut spare = if full_slice {
                PASS_SOURCES - pending_indices.len()
            } else {
                0
            };
            let mut last_index = None;
            let mut windows = Vec::new().into_iter();
            for (position, &idx) in pending_indices.iter().enumerate() {
                if indexed_bytes >= MAXIMUM_REFERENCE_SCAN_BYTES {
                    break;
                }
                check(stop)?;
                let previous = &sources[idx].1.coverage;
                let batch = match &previous.source {
                    ReferenceSource::Native { binding } => {
                        if windows.len() == 0 {
                            let mut requests = Vec::new();
                            for &next in pending_indices[position..]
                                .iter()
                                .take(MAXIMUM_ACCESS_SESSIONS)
                            {
                                let ReferenceSource::Native { binding } =
                                    &sources[next].1.coverage.source
                                else {
                                    break;
                                };
                                requests.push((
                                    binding.session_id.clone(),
                                    sources[next].1.coverage.indexed_through,
                                ));
                            }
                            windows = self
                                .store
                                .read_history_fact_windows(
                                    requests,
                                    MAXIMUM_STORE_WINDOW_FACTS,
                                    MAXIMUM_REFERENCE_SCAN_BYTES,
                                )
                                .await
                                .map_err(invalid)?
                                .into_iter();
                            check(stop)?;
                        }
                        match windows.next().expect("nonempty history selection") {
                            Ok(window) => {
                                self.native_index_batch(
                                    (&previous.source, &binding.session_id),
                                    result.publication.protection(idx),
                                    window,
                                    &mut spare,
                                    MAXIMUM_REFERENCE_SCAN_BYTES - indexed_bytes,
                                    stop,
                                )
                                .await
                            }
                            Err(error) => Err(invalid(error)),
                        }
                    }
                    ReferenceSource::Observed { .. } => {
                        self.batch(&previous.source, previous.indexed_through, stop)
                            .await
                    }
                };
                let source_key = &sources[idx].0;
                last_index = Some(idx);
                match batch {
                    Ok(batch) => {
                        indexed_bytes += batch.retained;
                        indexed_sources.push(idx);
                        pending_commits.push((Arc::clone(source_key), Arc::clone(previous), batch));
                    }
                    Err(ApiError::Capacity) => {
                        cursor.capacity_limited = true;
                        break;
                    }
                    Err(
                        ApiError::Unauthorized
                        | ApiError::Unavailable
                        | ApiError::Invalid(_)
                        | ApiError::Backend(_),
                    ) => {
                        let (source_key, status) = &mut sources[idx];
                        status.unavailable = true;
                        if cursor.unavailable.len() == 64 {
                            cursor.capacity_limited = true;
                            break;
                        }
                        cursor.unavailable.push(source_key.to_string());
                    }
                    Err(error) => return Err(error),
                }
            }
            if let Some(index) = last_index {
                cursor.index_after = Some(sources[index].0.to_string());
            }
            if !pending_commits.is_empty() {
                match self
                    .cache
                    .advance_batch(pending_commits, stop.clone())
                    .await
                {
                    Ok(coverages) => {
                        for (idx, cov) in indexed_sources.into_iter().zip(coverages) {
                            sources[idx].1.coverage = cov;
                        }
                    }
                    Err(ApiError::Capacity) => cursor.capacity_limited = true,
                    Err(error) => return Err(error),
                }
            }
        }
        let store_write_epoch = if !cursor.capacity_limited
            && !cursor.metadata_unavailable
            && pass_start_epoch.is_some()
            && self.store.history_write_epoch() == pass_start_epoch
        {
            pass_start_epoch
        } else {
            None
        };
        let mut pass = Pass {
            caller: caller.clone(),
            scope: range.clone(),
            token: None,
            cursor,
            store_write_epoch,
        };
        let mut progress = result.progress();
        pass.report(&mut progress)?;
        let mut passes = self.discovery.lock().expect("history discovery");
        passes.retain(|p| !p.matches(caller, range));
        if passes.len() == 64 {
            passes.pop_front();
        }
        passes.push_back(pass);
        Ok((result, progress))
    }
}

fn coverage_page(
    progress: QueryProgress,
    sources: Vec<(Arc<str>, AdmittedSource)>,
    after: Option<&str>,
) -> Reply {
    let mut page = Vec::new();
    let mut last_key = None;
    let mut retained = 32 * 1024;
    let mut more = false;
    for (source_key, source) in sources
        .into_iter()
        .filter(|(k, _)| after.is_none_or(|a| k.as_ref() > a))
    {
        let charge = source.label.len() * 2 + 512;
        if page.len() == 64 || retained + charge > 256 * 1024 {
            more = true;
            break;
        }
        retained += charge;
        last_key = Some(source_key);
        page.push(SourceCoverage {
            label: source.label.to_string(),
            scope: Arc::unwrap_or_clone(source.scope),
            coverage: Arc::unwrap_or_clone(source.coverage),
            reference_allowed: source.reference_allowed,
            unavailable: source.unavailable,
        });
    }
    let next = more.then(|| last_key.expect("one finite source fits").to_string());
    Reply::Progress {
        progress,
        sources: page,
        next,
    }
}

#[cfg(test)]
#[path = "discovery_tests.rs"]
mod tests;
