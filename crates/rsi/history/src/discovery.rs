use super::{
    ApiError, CancellationToken, Coverage, HistoryAuthority, ProductHistorySearch, Reply, Request,
    Result, Scope, cache, check, invalid, source,
};
use rsi_agent_session_protocol::{ReferenceSource, SessionId};
use rsi_agent_store_protocol::{MAXIMUM_ACCESS_SESSIONS, StoreHistorySource};
use rsi_conversation::ConversationIdentity;
use rsi_history_api::{DiscoveryCursor, QueryProgress, QueryScope, SourceCoverage};
use rsi_workspace_protocol::WorkspaceKey;
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

#[derive(Clone, Debug)]
pub(super) struct Pass {
    token: String,
    cursor: DiscoveryCursor,
}
fn range_key(scope: &QueryScope) -> String {
    hex::encode(Sha256::digest(
        serde_json::to_vec(scope).expect("typed scope"),
    ))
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
    ) -> Result<(Vec<source::Source>, Vec<SourceCoverage>)> {
        self.visible_with_prefetch(authority, range, unavailable, None, stop)
            .await
    }

    #[expect(
        clippy::too_many_lines,
        reason = "Batched visibility projection loads SQLite coverage once, caches workspace lookups, reuses freshly discovered native rows, and reads missing native headers in 256-item snapshots."
    )]
    async fn visible_with_prefetch(
        &self,
        authority: &HistoryAuthority,
        range: &QueryScope,
        unavailable: &[String],
        prefetched_native: Option<&BTreeMap<SessionId, StoreHistorySource>>,
        stop: &CancellationToken,
    ) -> Result<(Vec<source::Source>, Vec<SourceCoverage>)> {
        enum NativeSlot<'a> {
            Prefetched(&'a StoreHistorySource),
            Fetched(usize),
        }
        authority.narrow(range)?;
        let known = self
            .cache
            .known_and_coverages(range.clone(), stop.clone())
            .await?;
        let unavailable: std::collections::BTreeSet<_> = unavailable.iter().collect();
        let mut owners = Vec::new();
        let mut keyed_coverage: Vec<(String, SourceCoverage)> = Vec::new();
        let mut admissions = source::Admissions::new();
        let mut workspace_cache = BTreeMap::new();

        // Partition known sources into native (batched 256-session Store reads) and external.
        let mut native_entries = Vec::new();
        let mut external_entries = Vec::new();
        for (source_key, scope, raw_cov) in known {
            check(stop)?;
            if let ConversationIdentity::Native(id) = &scope.conversation {
                let id = id.clone();
                native_entries.push((source_key, scope, raw_cov, id));
            } else {
                external_entries.push((source_key, scope, raw_cov));
            }
        }
        let has_external = !external_entries.is_empty();

        // Batched native resolution: deduplicate workspace lookup, reuse prefetched discovery rows,
        // and read only missing native headers+watermarks in 256-session Store snapshots.
        for chunk in native_entries.chunks(MAXIMUM_ACCESS_SESSIONS) {
            check(stop)?;
            let mut missing_ids = Vec::new();
            let mut slots = Vec::with_capacity(chunk.len());
            for (source_key, scope, raw_cov, id) in chunk {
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
                        raw_cov,
                        workspace,
                        NativeSlot::Prefetched(prefetched),
                    ));
                } else {
                    let fetch_idx = missing_ids.len();
                    missing_ids.push(id.clone());
                    slots.push((
                        source_key,
                        scope,
                        raw_cov,
                        workspace,
                        NativeSlot::Fetched(fetch_idx),
                    ));
                }
            }
            if slots.is_empty() {
                continue;
            }
            let fetched_rows = if missing_ids.is_empty() {
                Vec::new()
            } else {
                self.store
                    .history_sources_by_id(&missing_ids)
                    .await
                    .map_err(invalid)?
            };
            for (source_key, scope, raw_cov, workspace, slot) in slots {
                check(stop)?;
                let store_source = match slot {
                    NativeSlot::Prefetched(source) => source,
                    NativeSlot::Fetched(idx) => match &fetched_rows[idx] {
                        Ok(source) => source,
                        Err(_) => continue,
                    },
                };
                let Ok(source) = self.admit_native_header(
                    authority,
                    &workspace,
                    &store_source.header,
                    &mut admissions,
                ) else {
                    continue;
                };
                let mut progress = match raw_cov.as_deref() {
                    Some(bytes) => cache::decode_coverage(bytes, source.identity.clone())?,
                    None => cache::initial(source.identity.clone()),
                };
                let indexed_through = rsi_history_api::decimal(&progress.indexed_through)?;
                progress.observed_through = store_source.durable_fact_seq.to_string();
                progress.has_more = store_source.durable_fact_seq > indexed_through;
                let label = format!(
                    "{:?}:{}",
                    source.coordinates.location(),
                    source.coordinates.path()
                );
                let label = label[..label.floor_char_boundary(label.len().min(512))].to_owned();
                let is_unavailable = unavailable.contains(source_key);
                keyed_coverage.push((
                    source_key.clone(),
                    SourceCoverage {
                        label,
                        unavailable: is_unavailable,
                        scope: scope.clone(),
                        coverage: progress,
                        reference_allowed: !source.protected,
                    },
                ));
                owners.push(source);
            }
        }

        // External ACP sources: preserve existing exact view + epoch invalidation.
        for (source_key, scope, raw_cov) in external_entries {
            check(stop)?;
            match self
                .authorize_shared(authority, &scope, stop, &mut admissions)
                .await
            {
                Ok(source) => {
                    let mut progress = match raw_cov.as_deref() {
                        Some(bytes) => cache::decode_coverage(bytes, source.identity.clone())?,
                        None => cache::initial(source.identity.clone()),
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
                    let label = format!(
                        "{:?}:{}",
                        source.coordinates.location(),
                        source.coordinates.path()
                    );
                    let label = label[..label.floor_char_boundary(label.len().min(512))].to_owned();
                    let is_unavailable = source_unavailable || unavailable.contains(&source_key);
                    keyed_coverage.push((
                        source_key,
                        SourceCoverage {
                            label,
                            unavailable: is_unavailable,
                            scope,
                            coverage: progress,
                            reference_allowed: !source.protected,
                        },
                    ));
                    owners.push(source);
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
            keyed_coverage.sort_by(|a, b| a.0.cmp(&b.0));
        }
        let coverage = keyed_coverage.into_iter().map(|(_, cov)| cov).collect();
        Ok((owners, coverage))
    }
    fn progress(
        &self,
        authority: &HistoryAuthority,
        range: &QueryScope,
        sources: &[SourceCoverage],
    ) -> QueryProgress {
        let caller = authority.principal();
        let key = range_key(range);
        let guard = self.discovery.lock().expect("history discovery");
        let pass = guard
            .iter()
            .rev()
            .find(|p| p.cursor.caller == caller && p.cursor.scope_key == key);
        QueryProgress {
            discovery_complete: pass.is_some_and(|p| p.cursor.complete()),
            capacity_limited: pass.is_some_and(|p| p.cursor.capacity_limited),
            metadata_unavailable: pass.is_some_and(|p| p.cursor.metadata_unavailable),
            visible_sources: sources.len(),
            pending_sources: sources
                .iter()
                .filter(|s| s.coverage.has_more && !s.unavailable)
                .count(),
            continuation: pass
                .filter(|p| {
                    !p.cursor.capacity_limited
                        && ((!p.cursor.native_done || !p.cursor.external_done)
                            || sources
                                .iter()
                                .any(|s| s.coverage.has_more && !s.unavailable))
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
        let range = match &request {
            Request::Discover { scope, .. }
            | Request::Query { scope, .. }
            | Request::Progress { scope, .. }
            | Request::Reset { scope, .. } => scope.clone(),
            _ => unreachable!(),
        };
        authority.narrow(&range)?;
        let (owners, mut sources) = if let Request::Discover { after, .. } = &request {
            self.discover(&authority, &range, after.as_deref(), stop)
                .await?
        } else {
            let caller = authority.principal();
            let scope_key = range_key(&range);
            let unavailable = self
                .discovery
                .lock()
                .expect("history discovery")
                .iter()
                .rev()
                .find(|pass| pass.cursor.caller == caller && pass.cursor.scope_key == scope_key)
                .map(|pass| pass.cursor.unavailable.clone())
                .unwrap_or_default();
            self.visible(&authority, &range, &unavailable, stop).await?
        };
        if let Request::Reset { after, .. } = &request {
            let _writer = self.writer.try_acquire().map_err(|_| ApiError::Capacity)?;
            for status in sources
                .iter_mut()
                .filter(|s| after.as_ref().is_none_or(|a| cache::key(&s.scope) > *a))
                .take(64)
            {
                check(stop)?;
                let source = self.authorize(&authority, &status.scope, stop).await?;
                let Reply::Coverage { coverage } = self
                    .cache
                    .rebuild(cache::key(&status.scope), source.identity, stop.clone())
                    .await?
                else {
                    unreachable!("cache rebuild coverage")
                };
                status.coverage = coverage;
            }
        }
        let progress = self.progress(&authority, &range, &sources);
        let reply = match &request {
            Request::Query { query, after, .. } => {
                self.cache
                    .query(
                        range,
                        query.clone(),
                        after.clone(),
                        authority.principal(),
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
        authority.narrow(match &request {
            Request::Discover { scope, .. }
            | Request::Query { scope, .. }
            | Request::Progress { scope, .. }
            | Request::Reset { scope, .. } => scope,
            _ => unreachable!(),
        })?;
        for source in owners {
            if source.protection.is_cancelled() {
                return Err(ApiError::Unauthorized);
            }
            let _check = authority.admit(self.resolver.as_ref(), &source.coordinates)?;
        }
        rsi_history_api::validate_reply(&request, &reply)?;
        Ok(reply)
    }
    #[expect(
        clippy::too_many_lines,
        reason = "One bounded scan shares metadata quotas and fair indexing across three source families."
    )]
    async fn discover(
        &self,
        authority: &HistoryAuthority,
        range: &QueryScope,
        after: Option<&str>,
        stop: &CancellationToken,
    ) -> Result<(Vec<source::Source>, Vec<SourceCoverage>)> {
        let _writer = self.writer.try_acquire().map_err(|_| ApiError::Capacity)?;
        let caller = authority.principal();
        let scope_key = range_key(range);
        let mut cursor = if let Some(token) = after {
            self.discovery
                .lock()
                .expect("history discovery")
                .iter()
                .find(|p| {
                    p.token == token && p.cursor.caller == caller && p.cursor.scope_key == scope_key
                })
                .map(|p| p.cursor.clone())
                .ok_or_else(|| invalid("Stale discovery continuation; refresh"))?
        } else {
            let index_after = self
                .discovery
                .lock()
                .expect("history discovery")
                .iter()
                .rev()
                .find(|p| p.cursor.caller == caller && p.cursor.scope_key == scope_key)
                .and_then(|p| p.cursor.index_after.clone());
            DiscoveryCursor {
                index_after,
                caller: caller.clone(),
                scope_key: scope_key.clone(),
                native_done: matches!(range, QueryScope::Conversation { .. }),
                external_done: matches!(range, QueryScope::Conversation { .. }),
                ..Default::default()
            }
        };
        if cursor.capacity_limited {
            return self
                .visible(authority, range, &cursor.unavailable, stop)
                .await;
        }
        let started = Instant::now();
        let mut items = 0usize;
        let mut bytes = 0usize;
        let mut discovered_scopes = Vec::new();
        let mut prefetched_native: BTreeMap<SessionId, StoreHistorySource> = BTreeMap::new();
        let mut workspace_cache = BTreeMap::new();
        let mut discover_admissions = source::Admissions::new();
        while items < 512
            && bytes < 8 * 1024 * 1024
            && started.elapsed() < Duration::from_secs(2)
            && !cursor.capacity_limited
        {
            check(stop)?;
            if cursor.native_done && cursor.external_done {
                break;
            }
            if cursor.sources >= 4096 {
                cursor.capacity_limited = true;
                break;
            }
            if !cursor.external_done && (cursor.external_next || cursor.native_done) {
                let Ok(page) = self.external.list(cursor.external_after.clone()).await else {
                    cursor.metadata_unavailable = true;
                    cursor.external_done = true;
                    continue;
                };
                let length = page.len();
                let mut consumed = 0;
                for snapshot in page {
                    let charge = snapshot.id.as_str().len() + snapshot.cwd.len() + 256;
                    if items >= 512
                        || bytes + charge > 8 * 1024 * 1024
                        || cursor.sources >= 4096
                        || started.elapsed() >= Duration::from_secs(2)
                    {
                        break;
                    }
                    bytes += charge;
                    items += 1;
                    cursor.sources += 1;
                    consumed += 1;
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
                if consumed == length && length < 64 {
                    cursor.external_done = true;
                }
                cursor.external_next = false;
            } else if !cursor.native_done {
                let remaining_step = 512usize.saturating_sub(items);
                let remaining_pass = 4096usize.saturating_sub(cursor.sources);
                let page_limit = remaining_step.min(remaining_pass).min(MAXIMUM_ACCESS_SESSIONS);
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
                let mut stopped_early = false;
                let mut last_processed = None;
                for (session_id, entry_result) in page.entries {
                    check(stop)?;
                    let charge = 2048usize;
                    if items >= 512
                        || bytes + charge > 8 * 1024 * 1024
                        || cursor.sources >= 4096
                    {
                        stopped_early = true;
                        break;
                    }
                    bytes += charge;
                    items += 1;
                    cursor.sources += 1;
                    last_processed = Some(session_id.clone());
                    let Ok(store_source) = entry_result else {
                        cursor.metadata_unavailable = true;
                        continue;
                    };
                    let source = ReferenceSource::Native {
                        binding: rsi_agent_session_protocol::ReferenceBinding {
                            session_id: session_id.clone(),
                            header_sha256: store_source.header.fingerprint().map_err(invalid)?,
                        },
                    };
                    let scope = source_scope(&source, store_source.header.coordinates())?;
                    if !range.contains(&scope) {
                        continue;
                    }
                    if let Some(workspace) = self
                        .resolve_workspace(&scope.workspace, &mut workspace_cache)
                        .await?
                        .cloned()
                        && self
                            .admit_native_header(
                                authority,
                                &workspace,
                                &store_source.header,
                                &mut discover_admissions,
                            )
                            .is_ok()
                    {
                        discovered_scopes.push(scope);
                        prefetched_native.insert(session_id, store_source);
                    }
                }
                if stopped_early {
                    if let Some(last) = last_processed {
                        cursor.native_after = Some(last);
                    }
                    cursor.external_next = true;
                    break;
                }
                cursor.native_after = page.last_scanned.or(last_processed).or(cursor.native_after);
                cursor.native_done = !page.has_more;
                cursor.external_next = true;
            }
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
        let (mut owners, mut sources) = self
            .visible_with_prefetch(
                authority,
                range,
                &cursor.unavailable,
                Some(&prefetched_native),
                stop,
            )
            .await?;
        // Rotate by the previous source key and advance a bounded multi-source batch in one SQLite commit.
        if !sources.is_empty() {
            let max_index_sources = self.discover_index_limit.load(Ordering::Relaxed).max(1);
            let index_started = Instant::now();
            let mut indexed_count = 0usize;
            let mut indexed_bytes = 0usize;
            let mut pending_commits: Vec<(usize, String, Coverage, source::Batch)> = Vec::new();
            let mut owners_by_key: BTreeMap<String, usize> = BTreeMap::new();
            for (idx, owner_src) in owners.iter().enumerate() {
                if let Ok(scope) = source_scope(&owner_src.identity, &owner_src.coordinates) {
                    owners_by_key.insert(cache::key(&scope), idx);
                }
            }
            let start = cursor
                .index_after
                .as_ref()
                .and_then(|last| sources.iter().position(|s| cache::key(&s.scope) > *last))
                .unwrap_or(0);
            for i in 0..sources.len() {
                if indexed_count >= max_index_sources
                    || indexed_bytes >= 16 * 1024 * 1024
                    || index_started.elapsed() >= Duration::from_secs(2)
                {
                    break;
                }
                check(stop)?;
                let index = (start + i) % sources.len();
                let source_key = cache::key(&sources[index].scope);
                if sources[index].unavailable
                    || !sources[index].coverage.has_more
                    || cursor.unavailable.contains(&source_key)
                {
                    continue;
                }
                cursor.index_after = Some(source_key.clone());
                let previous = sources[index].coverage.clone();
                let source_owner = if let Some(&owner_idx) = owners_by_key.get(&source_key) {
                    &owners[owner_idx]
                } else {
                    match self.authorize(authority, &sources[index].scope, stop).await {
                        Ok(src) => {
                            let idx = owners.len();
                            owners.push(src);
                            owners_by_key.insert(source_key.clone(), idx);
                            &owners[idx]
                        }
                        Err(_) => continue,
                    }
                };
                match self
                    .batch(
                        source_owner,
                        rsi_history_api::decimal(&previous.indexed_through)?,
                        stop,
                    )
                    .await
                {
                    Ok(batch) => {
                        indexed_bytes = indexed_bytes.saturating_add(batch.retained.max(256));
                        indexed_count += 1;
                        sources[index].reference_allowed = !source_owner.protected;
                        pending_commits.push((index, source_key, previous, batch));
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
                        sources[index].unavailable = true;
                        if cursor.unavailable.len() == 64 {
                            cursor.capacity_limited = true;
                            break;
                        }
                        cursor.unavailable.push(source_key);
                    }
                    Err(error) => return Err(error),
                }
            }
            if !pending_commits.is_empty() {
                let indices: Vec<usize> = pending_commits.iter().map(|(idx, _, _, _)| *idx).collect();
                let payload: Vec<(String, Coverage, source::Batch)> = pending_commits
                    .into_iter()
                    .map(|(_, k, prev, b)| (k, prev, b))
                    .collect();
                match self.cache.advance_batch(payload, stop.clone()).await {
                    Ok(coverages) => {
                        for (idx, cov) in indices.into_iter().zip(coverages) {
                            sources[idx].coverage = cov;
                        }
                    }
                    Err(ApiError::Capacity) => cursor.capacity_limited = true,
                    Err(error) => return Err(error),
                }
            }
        }
        let mut token = [0u8; 16];
        getrandom::fill(&mut token).map_err(invalid)?;
        let mut passes = self.discovery.lock().expect("history discovery");
        passes.retain(|p| p.cursor.caller != caller || p.cursor.scope_key != scope_key);
        if passes.len() == 64 {
            passes.pop_front();
        }
        passes.push_back(Pass {
            token: hex::encode(token),
            cursor,
        });
        Ok((owners, sources))
    }
}

fn coverage_page(
    progress: QueryProgress,
    sources: Vec<SourceCoverage>,
    after: Option<&str>,
) -> Reply {
    let mut page = Vec::new();
    let mut retained = 32 * 1024;
    let mut more = false;
    for source in sources
        .into_iter()
        .filter(|s| after.is_none_or(|a| cache::key(&s.scope).as_str() > a))
    {
        let charge = source.label.len() * 2 + 512;
        if page.len() == 64 || retained + charge > 256 * 1024 {
            more = true;
            break;
        }
        retained += charge;
        page.push(source);
    }
    let next = more.then(|| cache::key(&page.last().expect("one finite source fits").scope));
    Reply::Progress {
        progress,
        sources: page,
        next,
    }
}

#[cfg(test)]
#[path = "discovery_tests.rs"]
mod tests;
