//! A replacement head per changed Turn. Older summaries are the domain's own control history.
use crate::{
    git::record_omission,
    owner::{changed_files_reply, diff_page},
};
use rsi_agent_composition_protocol::{DomainDefinition, DomainForkPolicy, DomainValidation};
use rsi_agent_session_protocol::{
    AgentControlRecordBody, DomainIdentity, DomainMutationSource, DomainRequestId, DomainSnapshot,
    MAXIMUM_REVIEW_BYTES, SessionId, WORKSPACE_REVIEW_DOMAIN, WorkspaceReviewRef,
    write_bounded_compact_json,
};
use rsi_agent_store_protocol::{CasObjectRef, SessionStore};
use rsi_api_protocol::{ApiError, ByteBudget, Result};
use rsi_workspace_review_api::{
    FileChange, Omission, OmissionKind, Reply, Request, SUMMARY_PAGE_ROWS, Scope, Summary,
};
use serde::Deserialize;
use std::{collections::BTreeMap, sync::Arc};

pub(super) fn key(id: &str) -> DomainRequestId {
    DomainRequestId::new(format!("workspace-review-{id}")).expect("validated review id")
}

type Review = WorkspaceReviewRef<Summary>;

fn validate_summary(summary: &Summary) -> Result<()> {
    summary.validate()?;
    if summary.changed_files == 0 || summary.finished_ms.is_none() {
        return Err(ApiError::Unavailable);
    }
    Ok(())
}

pub(super) fn definition() -> DomainDefinition<Option<Review>> {
    DomainDefinition::new(
        DomainIdentity::WORKSPACE_REVIEW,
        &None,
        DomainValidation::WithReferences(|reference: &Option<Review>, output| {
            if let Some(reference) = reference {
                validate_summary(&reference.summary).map_err(|e| e.to_string())?;
                reference.check_references(output)?;
            }
            Ok(())
        }),
    )
    .expect("empty workspace review")
    .with_fork_policy(DomainForkPolicy::ResetToInitial)
}

#[derive(Debug, Default)]
pub(super) struct Changes {
    pub(super) files: Vec<FileChange>,
    patches: Vec<String>,
}
impl Changes {
    pub(super) fn pack(
        rows: BTreeMap<String, (FileChange, String)>,
        omissions: &mut Vec<Omission>,
    ) -> Option<(Self, Arc<[u8]>)> {
        let mut bytes = Vec::new();
        let mut changes = Self::default();
        for (file, patch) in rows.into_values() {
            let start = bytes.len();
            if changes.files.len() == 64
                || write_bounded_compact_json(
                    &mut bytes,
                    &(&file, &patch),
                    (MAXIMUM_REVIEW_BYTES - start).saturating_sub(1),
                )
                .is_err()
            {
                bytes.truncate(start);
                record_omission(omissions, OmissionKind::Limit, 1);
                continue;
            }
            bytes.push(b'\n');
            changes.files.push(file);
            changes.patches.push(patch);
        }
        (!changes.files.is_empty()).then(|| (changes, bytes.into()))
    }
    fn decode(bytes: &[u8], expected: u32, selected: Option<&str>) -> Result<Self> {
        let mut changes = Self::default();
        let rows = bytes.strip_suffix(b"\n").ok_or(ApiError::Unavailable)?;
        for row in rows.split(|b| *b == b'\n') {
            if changes.files.len() >= expected as usize {
                return Err(ApiError::Unavailable);
            }
            let (file, patch): (FileChange, &serde_json::value::RawValue) =
                serde_json::from_slice(row).map_err(|_| ApiError::Unavailable)?;
            file.validate()?;
            if changes
                .files
                .last()
                .is_some_and(|last| last.path >= file.path)
            {
                return Err(ApiError::Unavailable);
            }
            let patch = if Some(file.path.as_str()) == selected {
                serde_json::from_str(patch.get()).map_err(|_| ApiError::Unavailable)?
            } else {
                if !patch.get().starts_with('"') {
                    return Err(ApiError::Unavailable);
                }
                String::new()
            };
            changes.files.push(file);
            if selected.is_some() {
                changes.patches.push(patch);
            }
        }
        if changes.files.len() != expected as usize {
            return Err(ApiError::Unavailable);
        }
        Ok(changes)
    }

    pub(super) fn preview(
        changes: Option<&Self>,
        turn: rsi_agent_session_protocol::TurnId,
        path: String,
    ) -> Result<Reply> {
        let files = changes.map_or(&[][..], |changes| changes.files.as_slice());
        let selected = changes.and_then(|changes| {
            files
                .binary_search_by(|file| file.path.cmp(&path))
                .ok()
                .map(|i| &changes.patches[i])
        });
        Ok(Reply::Preview {
            turn,
            path,
            files: rsi_workspace_review_api::changed_file_page(files)?.to_vec(),
            text: selected.map(|s| s[..s.floor_char_boundary(65_536)].to_owned()),
        })
    }

    pub(super) fn reply(&self, request: Request) -> Result<Reply> {
        match request {
            Request::Preview { turn, path, .. } => Self::preview(Some(self), turn, path),
            Request::Files { id, offset, .. } => changed_files_reply(&self.files, id, offset),
            Request::Diff {
                id, path, offset, ..
            } => {
                let index = self
                    .files
                    .binary_search_by(|f| f.path.cmp(&path))
                    .map_err(|_| ApiError::Unavailable)?;
                diff_page(id, path, offset, &self.patches[index])
            }
            _ => unreachable!("summary reads do not open patches"),
        }
    }
}

fn selected(snapshot: &DomainSnapshot, scope: &Scope) -> Result<Option<Review>> {
    if snapshot.identity() != &DomainIdentity::WORKSPACE_REVIEW {
        return Err(ApiError::Unavailable);
    }
    let Some(reference) = Option::<Review>::deserialize(snapshot.state().value())
        .map_err(|_| ApiError::Unavailable)?
    else {
        return Ok(None);
    };
    validate_summary(&reference.summary)?;
    if &reference.summary.scope != scope || reference.byte_len > MAXIMUM_REVIEW_BYTES as u64 {
        return Err(ApiError::Unavailable);
    }
    Ok(Some(reference))
}

async fn exact(
    store: &dyn SessionStore,
    session: &SessionId,
    scope: &Scope,
    id: &str,
) -> Result<Option<(u64, Review)>> {
    let Some(record) = store
        .read_domain_request(session, &key(id))
        .await
        .map_err(|_| ApiError::Unavailable)?
    else {
        return Ok(None);
    };
    let AgentControlRecordBody::DomainStateCommitted { commit } = record.body() else {
        return Err(ApiError::Unavailable);
    };
    let DomainMutationSource::WorkspaceChangesRecorded { turn_id } = commit.source() else {
        return Err(ApiError::Unavailable);
    };
    let [update] = commit.updates() else {
        return Err(ApiError::Unavailable);
    };
    let reference = selected(update.snapshot(), scope)?.ok_or(ApiError::Unavailable)?;
    if reference.summary.id != id || reference.summary.turn.as_ref() != Some(turn_id) {
        return Err(ApiError::Unavailable);
    }
    Ok(Some((record.seq(), reference)))
}

async fn read_changes(
    store: &dyn SessionStore,
    budget: &ByteBudget,
    request: Request,
    reference: Review,
) -> Result<Reply> {
    let object = CasObjectRef {
        sha256: reference.sha256,
        byte_len: reference.byte_len,
    };
    let bytes = store
        .read_cas(&object, budget.clone().into())
        .await
        .map_err(|_| ApiError::Unavailable)?;
    let selected = match &request {
        Request::Preview { path, .. } | Request::Diff { path, .. } => Some(path.as_str()),
        _ => None,
    };
    Changes::decode(bytes.as_ref(), reference.summary.changed_files, selected)?.reply(request)
}

async fn list(
    store: &dyn SessionStore,
    session: &SessionId,
    scope: &Scope,
    after: Option<&str>,
) -> Result<Reply> {
    let horizon = if let Some(id) = after {
        let Some((seq, _)) = exact(store, session, scope, id).await? else {
            return Err(ApiError::Invalid("stale review cursor".into()));
        };
        Some(seq - 1)
    } else {
        None
    };
    let rows = store
        .read_domain_versions(
            session,
            WORKSPACE_REVIEW_DOMAIN,
            horizon,
            SUMMARY_PAGE_ROWS + 1,
        )
        .await
        .map_err(|_| ApiError::Unavailable)?;
    let mut items = Vec::with_capacity(rows.len().min(SUMMARY_PAGE_ROWS));
    let mut next = None;
    for row in rows {
        let Some(reference) = selected(&row.snapshot, scope)? else {
            break;
        };
        if items.len() == SUMMARY_PAGE_ROWS {
            next = items.last().map(|item: &Summary| item.id.clone());
            break;
        }
        items.push(reference.summary);
    }
    Ok(Reply::Summaries { items, next })
}

pub(super) async fn stored(
    owner: &crate::WorkspaceReview,
    store: &dyn SessionStore,
    budget: &ByteBudget,
    session: &SessionId,
    request: Request,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<Reply> {
    if let Request::List { scope, after } = &request {
        return list(store, session, scope, after.as_deref()).await;
    }
    let current = owner.current(&request, cancellation)?;
    let scope = request.scope();
    let turn = match (&request, &current) {
        (Request::Files { id, .. } | Request::Diff { id, .. }, Reply::Expired { .. }) => {
            let Some((_, reference)) = exact(store, session, scope, id).await? else {
                return Ok(current);
            };
            return read_changes(store, budget, request, reference).await;
        }
        (Request::Preview { turn, .. }, Reply::Preview { files, .. }) if files.is_empty() => {
            Some(turn)
        }
        (Request::Latest { turn, .. }, Reply::Summaries { items, .. }) if items.is_empty() => {
            turn.as_ref()
        }
        _ => return Ok(current),
    };
    // Most cold lookups select the current head, also shared by Session reads.
    let mut rows = store
        .read_domain_states(session, None, Some(WORKSPACE_REVIEW_DOMAIN))
        .await
        .map_err(|_| ApiError::Unavailable)?
        .states;
    while let Some(oldest) = rows.last() {
        let before = oldest.head.control_seq - 1;
        for row in rows {
            let Some(reference) = selected(&row.snapshot, scope)? else {
                return Ok(current);
            };
            if turn.is_some() && reference.summary.turn.as_ref() != turn {
                continue;
            }
            return if matches!(request, Request::Preview { .. }) {
                read_changes(store, budget, request, reference).await
            } else {
                Ok(Reply::Summaries {
                    items: vec![reference.summary],
                    next: None,
                })
            };
        }
        rows = store
            .read_domain_versions(
                session,
                WORKSPACE_REVIEW_DOMAIN,
                Some(before),
                SUMMARY_PAGE_ROWS,
            )
            .await
            .map_err(|_| ApiError::Unavailable)?;
    }
    Ok(current)
}
