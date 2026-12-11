use super::{
    ActivityCursor, ApiError, HostEpoch, NavigationCursor, NavigationEntry, NavigationFilter,
    NavigationPage, PinnedEntry, PinnedPage, Result, WorkspaceFilter, matches_query, revision,
};
use rsi_agent_session_protocol::ExecutionCoordinates;
use std::collections::BTreeSet;

pub(super) fn entry(
    value: &NavigationEntry,
    filter: &NavigationFilter,
    query: &str,
) -> Result<u64> {
    value.metadata.validate()?;
    let created = revision(&value.created_at_ms)?;
    let activity = revision(&value.last_activity_ms)?;
    ExecutionCoordinates::new(value.location.clone(), &value.path)
        .map_err(|_| ApiError::Invalid("invalid navigation coordinates".into()))?;
    if let Some(cwd) = &value.working_directory {
        if value.location != rsi_agent_session_protocol::ExecutionLocation::Local {
            return Err(ApiError::Invalid(
                "working directory requires a local Session".into(),
            ));
        }
        ExecutionCoordinates::new(value.location.clone(), cwd)
            .map_err(|_| ApiError::Invalid("invalid navigation working directory".into()))?;
    }
    if created == 0
        || activity < created
        || !filter.matches_archive(value.metadata.archived)
        || !filter.workspace.matches(value.workspace.as_ref())
        || !matches_query(
            query,
            &value.session,
            value.metadata.title.as_deref(),
            Some(&value.path),
        )
    {
        return Err(ApiError::Invalid("invalid navigation match".into()));
    }
    Ok(activity)
}

#[cfg(test)]
pub(super) fn page(
    page: &NavigationPage,
    filter: &NavigationFilter,
    after: Option<&NavigationCursor>,
    epoch: &HostEpoch,
) -> Result<()> {
    page_with_limit(page, filter, after, epoch, 64)
}

pub(super) fn page_with_limit(
    page: &NavigationPage,
    filter: &NavigationFilter,
    after: Option<&NavigationCursor>,
    epoch: &HostEpoch,
    max_entries: usize,
) -> Result<()> {
    revision(&page.metadata_revision)?;
    if max_entries == 0
        || max_entries > 256
        || page.entries.len() > max_entries
        || page.scanned > 256
        || usize::from(page.scanned) < page.entries.len()
        || page
            .newest
            .as_ref()
            .is_some_and(|key| key.last_activity_ms == 0)
        || after.is_some_and(|cursor| {
            cursor.filter != *filter
                || cursor.host_epoch != *epoch
                || cursor.metadata_revision != page.metadata_revision
                || !token(&cursor.token)
                || cursor
                    .after
                    .as_ref()
                    .is_some_and(|key| key.last_activity_ms == 0)
        })
    {
        return Err(ApiError::Invalid(
            "invalid navigation page bounds or identity".into(),
        ));
    }
    let mut seen = BTreeSet::new();
    let query = filter.query.to_lowercase();
    let mut previous = after.and_then(|cursor| cursor.after.clone());
    for value in &page.entries {
        let key = ActivityCursor {
            last_activity_ms: entry(value, filter, &query)?,
            session_id: value.session.clone(),
        };
        if !seen.insert(&value.session)
            || value.metadata.pinned
            || previous.as_ref().is_some_and(|previous| &key >= previous)
            || page.newest.as_ref().is_some_and(|newest| &key > newest)
        {
            return Err(ApiError::Invalid("invalid navigation ordering".into()));
        }
        previous = Some(key);
    }
    if let Some(next) = &page.next
        && (next.filter != *filter
            || next.host_epoch != *epoch
            || next.metadata_revision != page.metadata_revision
            || page.scanned == 0
            || !token(&next.token)
            || after.is_some_and(|cursor| cursor.token == next.token)
            || next.after != previous)
    {
        return Err(ApiError::Invalid("invalid navigation continuation".into()));
    }
    Ok(())
}

pub(super) fn pins(page: &PinnedPage, filter: &NavigationFilter) -> Result<()> {
    revision(&page.metadata_revision)?;
    if page.entries.len() > 64 {
        return Err(ApiError::Invalid("too many pinned sessions".into()));
    }
    let mut seen = BTreeSet::new();
    let mut missing = None;
    let query = filter.query.to_lowercase();
    for row in &page.entries {
        let (id, metadata) = match row {
            PinnedEntry::Available { entry: value } => {
                entry(value, filter, &query)?;
                if missing.is_some() {
                    return Err(ApiError::Invalid("invalid pinned ordering".into()));
                }
                (&value.session, &value.metadata)
            }
            PinnedEntry::Missing { session, metadata } => {
                metadata.validate()?;
                if !filter.matches_archive(metadata.archived)
                    || filter.workspace != WorkspaceFilter::All
                    || missing.is_some_and(|previous| session >= previous)
                    || !matches_query(&query, session, metadata.title.as_deref(), None)
                {
                    return Err(ApiError::Invalid("invalid missing pinned match".into()));
                }
                missing = Some(session);
                (session, metadata)
            }
        };
        if !metadata.pinned || !seen.insert(id) {
            return Err(ApiError::Invalid("invalid pinned metadata".into()));
        }
    }
    Ok(())
}

fn token(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
