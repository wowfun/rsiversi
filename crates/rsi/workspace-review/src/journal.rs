//! A replacement head per changed Turn. Older summaries are the domain's own control history.
use crate::{
    git::record_omission,
    owner::{changed_files_reply, diff_page},
};
use rsi_agent_composition_protocol::{DomainDefinition, DomainForkPolicy, DomainValidation};
use rsi_agent_session_protocol::{
    AgentControlRecordBody, DomainIdentity, DomainMutationSource, DomainRequestId, DomainSnapshot,
    MAXIMUM_REVIEW_BYTES, ReferenceCollector, SessionId, WORKSPACE_REVIEW_DOMAIN,
    WorkspaceReviewRef, write_bounded_compact_json,
};
use rsi_agent_store_protocol::{CasObjectRef, SessionStore};
use rsi_api_protocol::{ApiError, ByteBudget, Result};
use rsi_workspace_review_api::{
    ConversationIdentity, FileChange, Omission, OmissionKind, Reply, Request, Scope, Summary,
};
use serde::Deserialize;
use std::{collections::BTreeMap, sync::Arc};

pub(super) fn key(id: &str) -> DomainRequestId {
    DomainRequestId::new(format!("workspace-review-{id}")).expect("validated review id")
}

fn summary(reference: &WorkspaceReviewRef) -> Result<Summary> {
    let summary =
        Summary::deserialize(reference.summary.value()).map_err(|_| ApiError::Unavailable)?;
    summary.validate()?;
    if summary.changed_files == 0 || summary.finished_ms.is_none() {
        return Err(ApiError::Unavailable);
    }
    Ok(summary)
}

fn validate(
    reference: Option<&WorkspaceReviewRef>,
    output: Option<&mut ReferenceCollector>,
) -> std::result::Result<(), String> {
    if let Some(reference) = reference {
        summary(reference).map_err(|e| e.to_string())?;
        reference.references(output.unwrap_or(&mut ReferenceCollector::default()))?;
    }
    Ok(())
}
pub(super) fn definition() -> DomainDefinition<Option<WorkspaceReviewRef>> {
    DomainDefinition::new(
        DomainIdentity::WORKSPACE_REVIEW,
        &None,
        DomainValidation::WithReferences(|reference: &Option<WorkspaceReviewRef>, output| {
            validate(reference.as_ref(), output)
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

fn selected(
    snapshot: &DomainSnapshot,
    scope: &Scope,
) -> Result<Option<(Summary, WorkspaceReviewRef)>> {
    if snapshot.identity() != &DomainIdentity::WORKSPACE_REVIEW {
        return Err(ApiError::Unavailable);
    }
    let Some(reference) = Option::<WorkspaceReviewRef>::deserialize(snapshot.state().value())
        .map_err(|_| ApiError::Unavailable)?
    else {
        return Ok(None);
    };
    let summary = summary(&reference)?;
    if &summary.scope != scope || reference.byte_len > MAXIMUM_REVIEW_BYTES as u64 {
        return Err(ApiError::Unavailable);
    }
    Ok(Some((summary, reference)))
}

async fn exact(
    store: &dyn SessionStore,
    session: &SessionId,
    scope: &Scope,
    id: &str,
) -> Result<Option<(u64, Summary, WorkspaceReviewRef)>> {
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
    let (summary, reference) = selected(update.snapshot(), scope)?.ok_or(ApiError::Unavailable)?;
    if summary.id != id || summary.turn.as_ref() != Some(turn_id) {
        return Err(ApiError::Unavailable);
    }
    Ok(Some((record.seq(), summary, reference)))
}

async fn read_changes(
    store: &dyn SessionStore,
    budget: ByteBudget,
    request: Request,
    summary: &Summary,
    reference: WorkspaceReviewRef,
) -> Result<Reply> {
    let object = CasObjectRef {
        sha256: reference.sha256,
        byte_len: reference.byte_len,
    };
    let bytes = store
        .read_cas(&object, budget.into())
        .await
        .map_err(|_| ApiError::Unavailable)?;
    let selected = match &request {
        Request::Preview { path, .. } | Request::Diff { path, .. } => Some(path.as_str()),
        _ => None,
    };
    Changes::decode(bytes.as_ref(), summary.changed_files, selected)?.reply(request)
}

pub(super) async fn stored(
    store: &dyn SessionStore,
    budget: ByteBudget,
    request: Request,
    current: Reply,
) -> Result<Reply> {
    let scope = request.scope();
    let ConversationIdentity::Native(session) = &scope.conversation else {
        return Ok(current);
    };
    let (turn, after, limit) = match (&request, &current) {
        (Request::Files { id, .. } | Request::Diff { id, .. }, Reply::Expired { .. }) => {
            let Some((_, summary, reference)) = exact(store, session, scope, id).await? else {
                return Ok(current);
            };
            return read_changes(store, budget, request, &summary, reference).await;
        }
        (Request::Preview { turn, .. }, Reply::Preview { files, .. }) if files.is_empty() => {
            (Some(turn), None, 1)
        }
        (Request::Latest { turn, .. }, Reply::Summaries { items, .. }) if items.is_empty() => {
            (turn.as_ref(), None, 1)
        }
        (Request::List { after, .. }, _) => (None, after.as_deref(), 32),
        _ => return Ok(current),
    };
    let mut at = if let Some(id) = after {
        let Some((seq, _, _)) = exact(store, session, scope, id).await? else {
            return Err(ApiError::Invalid("stale review cursor".into()));
        };
        Some(seq - 1)
    } else {
        None
    };
    let mut items = Vec::new();
    let mut next = None;
    loop {
        let page = store
            .read_domain_states(session, at, Some(WORKSPACE_REVIEW_DOMAIN))
            .await
            .map_err(|_| ApiError::Unavailable)?;
        let Some(row) = page.states.first() else {
            break;
        };
        let Some((summary, reference)) = selected(&row.snapshot, scope)? else {
            break;
        };
        if items.len() == limit {
            next = items.last().map(|s: &Summary| s.id.clone());
            break;
        }
        if turn.is_none() || summary.turn.as_ref() == turn {
            if matches!(request, Request::Preview { .. }) {
                return read_changes(store, budget, request, &summary, reference).await;
            }
            items.push(summary);
            if limit == 1 {
                break;
            }
        }
        at = Some(row.head.control_seq - 1);
    }
    if matches!(request, Request::Preview { .. }) {
        return Ok(current);
    }
    Ok(Reply::Summaries { items, next })
}
