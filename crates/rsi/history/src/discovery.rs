use super::{
    ApiError, CancellationToken, HistoryAuthority, ProductHistorySearch, Reply, Request,
    Result, Scope, cache, check, invalid, source,
};
use crate::authority::Principal;
use rsi_agent_session_protocol::{
    MAXIMUM_REFERENCE_SCAN_BYTES, ReferenceBinding, ReferenceSource, SessionId,
};
use rsi_agent_store_protocol::{
    MAXIMUM_ACCESS_SESSIONS, MAXIMUM_STORE_WINDOW_FACTS, StoreHistoryWindow,
};
use rsi_conversation::ConversationIdentity;
use rsi_history_api::{QueryProgress, QueryScope, SourceCoverage};
use rsi_workspace_protocol::WorkspaceKey;
use std::collections::BTreeMap;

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
    /// Last consumed native metadata identity.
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
    token: String,
    cursor: DiscoveryCursor,
    store_write_epoch: Option<u64>,
}

impl Pass {
    fn matches(&self, caller: &Principal, scope: &QueryScope) -> bool {
        self.caller == *caller && self.scope == *scope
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

fn source_scope(
    source: &ReferenceSource,
    coordinates: &rsi_execution::ExecutionCoordinates,
) -> Result<Scope> {
    let conversation = match source {
        ReferenceSource::Native { binding } => {
            ConversationIdentity::Native(binding.session_id.clone())
        }
        ReferenceSource::Observed { owner, id, .. } if owner == "acp" => {
            ConversationIdentity::External(
                rsi_acp_protocol::observation::ConversationId::new(id).map_err(invalid)?,
            )
        }
        ReferenceSource::Observed { .. } => return Err(invalid("unsupported saved source")),
    };
    Ok(Scope {
        workspace: WorkspaceKey::from_coordinates(coordinates),
        conversation,
    })
}
impl ProductHistorySearch {
    async fn resolve_workspace<'a>(
        &self,
        key: &WorkspaceKey,
        cache_map: &'a mut BTreeMap<WorkspaceKey, Option<rsi_workspace_protocol::WorkspaceRecord>>,
    ) -> Result<Option<&'a rsi_workspace_protocol::WorkspaceRecord>> {
        if !cache_map.contains_key(key) {
            let found = self.workspaces.find(key).await.map_err(invalid)?;
            cache_map.insert(key.clone(), found);
        }
        Ok(cache_map.get(key).and_then(Option::as_ref))
    }

    async fn visible(
        &self,
        authority: &HistoryAuthority,
        range: &QueryScope,
        unavailable: &[String],
        stop: &CancellationToken,
    ) -> Result<(Vec<source::Source>, Vec<(String, SourceCoverage)>)> {
        self.visible_with_prefetch(authority, range, unavailable, None, None, stop)
            .await
    }

    #[expect(
        clippy::too_many_lines,
        reason = "Batched visibility projection reuses cached catalog coverages, deduplicates workspace lookups, reuses prefetched or epoch-fresh native metadata, and reads only missing headers in 256-item snapshots."
    )]
    async fn visible_with_prefetch(
        &self,
        authority: &HistoryAuthority,
        range: &QueryScope,
        unavailable: &[String],
        prefetched_native: Option<&BTreeMap<SessionId, source::CachedNativeMeta>>,
        warm_native_epoch: Option<u64>,
        stop: &CancellationToken,
    ) -> Result<(Vec<source::Source>, Vec<(String, SourceCoverage)>)> {
        enum NativeSlot {
            Ready(source::CachedNativeMeta),
            Fetched(usize),
        }
        let known = self
            .cache
            .known_and_coverages(range.clone(), stop.clone())
            .await?;
        let unavailable: std::collections::BTreeSet<_> = unavailable.iter().collect();
        let mut paired: Vec<(String, source::Source, SourceCoverage)> = Vec::new();
        let mut admissions = source::Admissions::new();
        let mut workspace_cache = BTreeMap::new();

        // Partition known sources into native (batched 256-session Store reads) and external.
        let mut native_entries = Vec::new();
        let mut external_entries = Vec::new();
        for (source_key, scope, cached_cov) in known {
            check(stop)?;
            if let ConversationIdentity::Native(id) = &scope.conversation {
                let id = id.clone();
                native_entries.push((source_key, scope, cached_cov, id));
            } else {
                external_entries.push((source_key, scope, cached_cov));
            }
        }
        let has_external = !external_entries.is_empty();

        // Batched native resolution: deduplicate workspace lookup, reuse prefetched or epoch-fresh
        // native metadata, and read only missing native headers+watermarks in 256-session snapshots.
        for chunk in native_entries.chunks(MAXIMUM_ACCESS_SESSIONS) {
            check(stop)?;
            let mut missing_ids = Vec::new();
            let mut slots = Vec::with_capacity(chunk.len());
            let warm_hits: Vec<Option<source::CachedNativeMeta>> =
                if let Some(target_epoch) = warm_native_epoch {
                    let cache = self
                        .native_meta
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    chunk
                        .iter()
                        .map(|(_, _, _, id)| {
                            cache
                                .get(id)
                                .filter(|meta| meta.observed_epoch == Some(target_epoch))
                                .cloned()
                        })
                        .collect()
                } else {
                    vec![None; chunk.len()]
                };
            for ((source_key, scope, cached_cov, id), warm_hit) in chunk.iter().zip(warm_hits) {
                let Some(workspace) = self
                    .resolve_workspace(&scope.workspace, &mut workspace_cache)
                    .await?
                    .cloned()
                else {
                    continue;
                };
                if let Some(prefetched) = prefetched_native.and_then(|map| map.get(id)) {
                    slots.push((
                        source_key,
                        scope,
                        cached_cov,
                        id,
                        workspace,
                        NativeSlot::Ready(prefetched.clone()),
                    ));
                } else if let Some(cached) = warm_hit {
                    slots.push((
                        source_key,
                        scope,
                        cached_cov,
                        id,
                        workspace,
                        NativeSlot::Ready(cached),
                    ));
                } else {
                    let fetch_idx = missing_ids.len();
                    missing_ids.push(id.clone());
                    slots.push((
                        source_key,
                        scope,
                        cached_cov,
                        id,
                        workspace,
                        NativeSlot::Fetched(fetch_idx),
                    ));
                }
            }
            if slots.is_empty() {
                continue;
            }
            let fetched_metas: Vec<Option<source::CachedNativeMeta>> = if missing_ids.is_empty() {
                Vec::new()
            } else {
                let fetched_rows = self
                    .store
                    .history_sources_by_id(missing_ids)
                    .await
                    .map_err(invalid)?;
                let mut valid_indices = Vec::new();
                let mut valid_refs = Vec::new();
                for (idx, row) in fetched_rows.iter().enumerate() {
                    if let Ok(src) = row {
                        valid_indices.push(idx);
                        valid_refs.push(src);
                    }
                }
                let cached_batch = self.cache_native_sources(&valid_refs, None)?;
                let mut mapped = vec![None; fetched_rows.len()];
                for (idx, meta) in valid_indices.into_iter().zip(cached_batch) {
                    mapped[idx] = Some(meta);
                }
                mapped
            };
            for (source_key, scope, cached_cov, id, workspace, slot) in slots {
                check(stop)?;
                let meta = match slot {
                    NativeSlot::Ready(meta) => meta,
                    NativeSlot::Fetched(idx) => match &fetched_metas[idx] {
                        Some(meta) => meta.clone(),
                        None => continue,
                    },
                };
                let Ok(source) = self.admit_cached_native_meta(
                    authority,
                    &workspace,
                    id,
                    &meta,
                    &mut admissions,
                ) else {
                    continue;
                };
                let mut progress = match cached_cov {
                    Some(cov) if cov.source == source.identity => cov.clone(),
                    _ => cache::initial(source.identity.clone()),
                };
                let indexed_through = rsi_history_api::decimal(&progress.indexed_through)?;
                progress.observed_through = meta.durable_fact_seq.to_string();
                progress.has_more = meta.durable_fact_seq > indexed_through;
                let is_unavailable = unavailable.contains(source_key);
                let cov = SourceCoverage {
                    label: meta.label,
                    unavailable: is_unavailable,
                    scope: scope.clone(),
                    coverage: progress,
                    reference_allowed: !source.protected,
                };
                paired.push((source_key.clone(), source, cov));
            }
        }

        // External ACP sources: preserve existing exact view + epoch invalidation.
        for (source_key, scope, cached_cov) in external_entries {
            check(stop)?;
            match self
                .authorize_shared(authority, &scope, stop, &mut admissions)
                .await
            {
                Ok(source) => {
                    let mut progress = match cached_cov {
                        Some(cov) if cov.source == source.identity => cov,
                        _ => cache::initial(source.identity.clone()),
                    };
                    let source_unavailable = match self
                        .horizon(
                            &source,
                            rsi_history_api::decimal(&progress.indexed_through)?,
                            stop,
                        )
                        .await
                    {
                        Ok((horizon, has_more)) => {
                            progress.observed_through = horizon.to_string();
                            progress.has_more = has_more;
                            false
                        }
                        Err(
                            ApiError::Unauthorized
                            | ApiError::Unavailable
                            | ApiError::Invalid(_)
                            | ApiError::Backend(_),
                        ) => true,
                        Err(error) => return Err(error),
                    };
                    let label = source::format_coordinates_label(&source.coordinates);
                    let is_unavailable = source_unavailable || unavailable.contains(&source_key);
                    let cov = SourceCoverage {
                        label,
                        unavailable: is_unavailable,
                        scope,
                        coverage: progress,
                        reference_allowed: !source.protected,
                    };
                    paired.push((source_key, source, cov));
                }
                Err(
                    ApiError::Unauthorized
                    | ApiError::Unavailable
                    | ApiError::Invalid(_)
                    | ApiError::Backend(_),
                ) => {}
                Err(error) => return Err(error),
            }
        }
        if has_external {
            paired.sort_by(|a, b| a.0.cmp(&b.0));
        }
        let mut owners = Vec::with_capacity(paired.len());
        let mut keyed_coverage = Vec::with_capacity(paired.len());
        for (source_key, source, cov) in paired {
            owners.push(source);
            keyed_coverage.push((source_key, cov));
        }
        Ok((owners, keyed_coverage))
    }
    fn progress(
        &self,
        caller: &Principal,
        range: &QueryScope,
        sources: &[(String, SourceCoverage)],
    ) -> QueryProgress {
        let pending_sources = sources
            .iter()
            .filter(|(_, s)| s.coverage.has_more && !s.unavailable)
            .count();
        let guard = self.discovery.lock().expect("history discovery");
        let pass = guard.iter().rfind(|p| p.matches(caller, range));
        QueryProgress {
            discovery_complete: pass.is_some_and(|p| p.cursor.complete()),
            capacity_limited: pass.is_some_and(|p| p.cursor.capacity_limited),
            metadata_unavailable: pass.is_some_and(|p| p.cursor.metadata_unavailable),
            visible_sources: sources.len(),
            pending_sources,
            continuation: pass
                .filter(|p| {
                    !p.cursor.capacity_limited
                        && (!p.cursor.native_done
                            || !p.cursor.external_done
                            || pending_sources != 0)
                })
                .map(|p| p.token.clone()),
        }
    }
    pub(super) async fn execute_query(
        &self,
        authority: HistoryAuthority,
        request: Request,
        stop: &CancellationToken,
    ) -> Result<Reply> {
        let (Request::Discover { scope: range, .. }
        | Request::DiscoverQuery { scope: range, .. }
        | Request::Query { scope: range, .. }
        | Request::Progress { scope: range, .. }
        | Request::Reset { scope: range, .. }) = &request
        else {
            unreachable!("only range queries reach discovery")
        };
        authority.narrow(range)?;
        let caller = authority.principal();
        let (owners, mut sources) = if let Request::Discover { after, .. } = &request {
            self.discover(&authority, &caller, range, after.as_deref(), false, stop)
                .await?
        } else if let Request::DiscoverQuery { after, .. } = &request {
            self.discover(&authority, &caller, range, after.as_deref(), true, stop)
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
            self.visible_with_prefetch(&authority, range, &unavailable, None, warm_epoch, stop)
                .await?
        };
        if let Request::Reset { after, .. } = &request {
            let _writer = self.writer.try_acquire().map_err(|_| ApiError::Capacity)?;
            let mut keys = Vec::new();
            for ((key, status), owner) in sources
                .iter_mut()
                .zip(&owners)
                .filter(|((key, _), _)| after.as_ref().is_none_or(|a| key > a))
                .take(64)
            {
                if owner.protection.is_cancelled() {
                    return Err(ApiError::Unauthorized);
                }
                let _check = authority.admit(self.resolver.as_ref(), &owner.coordinates)?;
                keys.push(key.clone());
                status.coverage = cache::initial(owner.identity.clone());
            }
            self.cache.rebuild_sources(keys, stop.clone()).await?;
        }
        let progress = self.progress(&caller, range, &sources);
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
        authority.check_revocation()?;
        for source in owners {
            if source.protection.is_cancelled() {
                return Err(ApiError::Unauthorized);
            }
            let _check = authority.admit(self.resolver.as_ref(), &source.coordinates)?;
        }
        rsi_history_api::validate_reply(&request, &reply)?;
        Ok(reply)
    }

    async fn native_index_batch(
        &self,
        owner: &source::Source,
        session: &SessionId,
        mut window: StoreHistoryWindow,
        spare: &mut usize,
        remaining: usize,
        stop: &CancellationToken,
    ) -> Result<source::Batch> {
        let target = window.durable_seq;
        let mut batch = source::Batch::default();
        loop {
            batch.append_native(&owner.identity, &window)?;
            if batch.through >= target
                || *spare == 0
                || batch.retained >= remaining
                || batch.through < window.through_seq
            {
                return Ok(batch);
            }
            check(stop)?;
            if owner.protection.is_cancelled() {
                return Err(ApiError::Unauthorized);
            }
            *spare -= 1;
            window = self
                .store
                .read_history_fact_windows(
                    vec![(session.clone(), batch.through)],
                    MAXIMUM_STORE_WINDOW_FACTS,
                    MAXIMUM_REFERENCE_SCAN_BYTES,
                )
                .await
                .map_err(invalid)?
                .pop()
                .expect("nonempty history selection")
                .map_err(invalid)?;
            check(stop)?;
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "One bounded scan shares metadata quotas and fair indexing across three source families."
    )]
    async fn discover(
        &self,
        authority: &HistoryAuthority,
        caller: &Principal,
        range: &QueryScope,
        after: Option<&str>,
        full_slice: bool,
        stop: &CancellationToken,
    ) -> Result<(Vec<source::Source>, Vec<(String, SourceCoverage)>)> {
        let _writer = self.writer.try_acquire().map_err(|_| ApiError::Capacity)?;
        let write_epoch_before = self.store.history_write_epoch();
        let mut warm_native_epoch: Option<u64> = None;
        let (mut cursor, pass_start_epoch) = if let Some(token) = after {
            let (cur, prev_epoch) = self
                .discovery
                .lock()
                .expect("history discovery")
                .iter()
                .find(|p| p.token == token && p.matches(caller, range))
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
        if cursor.capacity_limited {
            return self
                .visible(authority, range, &cursor.unavailable, stop)
                .await;
        }
        let end = if full_slice {
            PASS_SOURCES
        } else {
            (cursor.sources + 512).min(PASS_SOURCES)
        };
        let mut remaining_bytes = METADATA_BYTES;
        let mut discovered_scopes = Vec::new();
        let mut prefetched_native: BTreeMap<SessionId, source::CachedNativeMeta> = BTreeMap::new();
        let mut workspace_cache = BTreeMap::new();
        let mut discover_admissions = source::Admissions::new();
        while cursor.sources < end
            && !cursor.capacity_limited
            && !(cursor.native_done && cursor.external_done)
        {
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
                    let coordinates = rsi_execution::ExecutionCoordinates::new(
                        rsi_execution::ExecutionLocation::Local,
                        snapshot.cwd,
                    )
                    .map_err(invalid)?;
                    let source = ReferenceSource::Observed {
                        owner: "acp".into(),
                        id: snapshot.id.as_str().into(),
                        epoch: snapshot.epoch,
                    };
                    let scope = source_scope(&source, &coordinates)?;
                    if range.contains(&scope)
                        && self
                            .authorize_shared(authority, &scope, stop, &mut discover_admissions)
                            .await
                            .is_ok()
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
                let Ok(page) = self
                    .store
                    .list_history_sources(cursor.native_after.as_ref(), page_limit)
                    .await
                else {
                    cursor.metadata_unavailable = true;
                    cursor.native_done = true;
                    continue;
                };
                if page.last_scanned.is_none() && page.entries.is_empty() {
                    cursor.native_done = true;
                    continue;
                }
                let mut last_processed = None;
                cursor.sources += page.entries.len();
                remaining_bytes -= page.entries.len() * NATIVE_METADATA_BYTES;
                let mut page_valid = Vec::with_capacity(page.entries.len());
                for (session_id, entry_result) in page.entries {
                    check(stop)?;
                    last_processed = Some(session_id.clone());
                    match entry_result {
                        Ok(store_source) => page_valid.push((session_id, store_source)),
                        Err(_) => cursor.metadata_unavailable = true,
                    }
                }
                if !page_valid.is_empty() {
                    let refs: Vec<&_> = page_valid.iter().map(|(_, s)| s).collect();
                    let metas = self.cache_native_sources(&refs, write_epoch_before)?;
                    for ((session_id, _), meta) in page_valid.into_iter().zip(metas) {
                        let source = ReferenceSource::Native {
                            binding: ReferenceBinding {
                                session_id: session_id.clone(),
                                header_sha256: meta.header_sha256.clone(),
                            },
                        };
                        let scope = source_scope(&source, &meta.coordinates)?;
                        if !range.contains(&scope) {
                            continue;
                        }
                        if let Some(workspace) = self
                            .resolve_workspace(&scope.workspace, &mut workspace_cache)
                            .await?
                            .cloned()
                            && self
                                .admit_cached_native_meta(
                                    authority,
                                    &workspace,
                                    &session_id,
                                    &meta,
                                    &mut discover_admissions,
                                )
                                .is_ok()
                        {
                            discovered_scopes.push(scope);
                            prefetched_native.insert(session_id, meta);
                        }
                    }
                }
                cursor.native_after = page.last_scanned.or(last_processed).or(cursor.native_after);
                cursor.native_done = !page.has_more;
                cursor.external_next = true;
            }
        }
        if cursor.sources == PASS_SOURCES && !(cursor.native_done && cursor.external_done) {
            cursor.capacity_limited = true;
        }
        if !discovered_scopes.is_empty() {
            match self
                .cache
                .remember_batch(discovered_scopes, stop.clone())
                .await
            {
                Ok(()) => {}
                Err(ApiError::Capacity) => cursor.capacity_limited = true,
                Err(error) => return Err(error),
            }
        }
        let (owners, mut sources) = self
            .visible_with_prefetch(
                authority,
                range,
                &cursor.unavailable,
                Some(&prefetched_native),
                warm_native_epoch,
                stop,
            )
            .await?;
        // Rotate by the previous source key and advance a bounded multi-source batch in one SQLite commit.
        if !sources.is_empty() {
            let max_index_sources = if full_slice { PASS_SOURCES } else { 256 };
            let mut indexed_bytes = 0usize;
            let mut indexed_sources = Vec::new();
            let mut pending_commits = Vec::new();
            let start = cursor
                .index_after
                .as_ref()
                .map_or(0, |last| sources.partition_point(|(key, _)| key <= last));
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
                let source_owner = &owners[idx];
                let previous = &sources[idx].1.coverage;
                let batch = match &source_owner.identity {
                    ReferenceSource::Native { binding } => {
                        if windows.len() == 0 {
                            let mut requests = Vec::new();
                            for &next in pending_indices[position..]
                                .iter()
                                .take(MAXIMUM_ACCESS_SESSIONS)
                            {
                                let ReferenceSource::Native { binding } = &owners[next].identity
                                else {
                                    break;
                                };
                                requests.push((
                                    binding.session_id.clone(),
                                    rsi_history_api::decimal(&sources[next].1.coverage.indexed_through)?,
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
                                    source_owner,
                                    &binding.session_id,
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
                        self.batch(
                            source_owner,
                            rsi_history_api::decimal(&previous.indexed_through)?,
                            stop,
                        )
                        .await
                    }
                };
                let source_key = &sources[idx].0;
                last_index = Some(idx);
                match batch {
                    Ok(batch) => {
                        indexed_bytes += batch.retained;
                        indexed_sources.push(idx);
                        pending_commits.push((source_key.clone(), previous.clone(), batch));
                        sources[idx].1.reference_allowed = !source_owner.protected;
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
                        cursor.unavailable.push(source_key.clone());
                    }
                    Err(error) => return Err(error),
                }
            }
            if let Some(index) = last_index {
                cursor.index_after = Some(sources[index].0.clone());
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
        let mut token = [0u8; 16];
        getrandom::fill(&mut token).map_err(invalid)?;
        let mut passes = self.discovery.lock().expect("history discovery");
        passes.retain(|p| !p.matches(caller, range));
        if passes.len() == 64 {
            passes.pop_front();
        }
        passes.push_back(Pass {
            caller: caller.clone(),
            scope: range.clone(),
            token: hex::encode(token),
            cursor,
            store_write_epoch,
        });
        Ok((owners, sources))
    }
}

fn coverage_page(
    progress: QueryProgress,
    sources: Vec<(String, SourceCoverage)>,
    after: Option<&str>,
) -> Reply {
    let mut page = Vec::new();
    let mut last_key = None;
    let mut retained = 32 * 1024;
    let mut more = false;
    for (source_key, source) in sources
        .into_iter()
        .filter(|(k, _)| after.is_none_or(|a| k.as_str() > a))
    {
        let charge = source.label.len() * 2 + 512;
        if page.len() == 64 || retained + charge > 256 * 1024 {
            more = true;
            break;
        }
        retained += charge;
        last_key = Some(source_key);
        page.push(source);
    }
    let next = more.then(|| last_key.expect("one finite source fits"));
    Reply::Progress {
        progress,
        sources: page,
        next,
    }
}

#[cfg(test)]
#[path = "discovery_tests.rs"]
mod tests;
