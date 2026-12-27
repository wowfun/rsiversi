//! Resolve the saved registration once per Turn, on the exact admitted machine.

use crate::LocalSessionService;
use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use rsi_agent_session_protocol::{SessionHeader, WorkspaceId};
use rsi_agent_turn_protocol::{Result, TurnError, WorkspaceEnvironment};
use rsi_execution::ExecutionLease;
use rsi_workspace_protocol::{WorkspaceError, WorkspaceRecord};
use std::path::{Path, PathBuf};

#[async_trait]
impl WorkspaceEnvironment for LocalSessionService {
    async fn readmit(
        &self,
        workspace: &WorkspaceId,
        header: &SessionHeader,
        execution: &ExecutionLease,
    ) -> Result<Vec<PathBuf>> {
        let record = match self.workspace.get(workspace).await {
            Ok(record) => record,
            Err(WorkspaceError::Unknown(_)) => return Ok(Vec::new()),
            Err(_) => return Err(TurnError::ExecutionUnavailable),
        };
        directories(record, header, execution).await
    }
}

async fn directories(
    record: WorkspaceRecord,
    header: &SessionHeader,
    execution: &ExecutionLease,
) -> Result<Vec<PathBuf>> {
    if record.coordinates.location() != execution.binding().location()
        || header.coordinates().location() != execution.binding().location()
    {
        return Err(TurnError::ExecutionUnavailable);
    }
    if record.extra_paths.is_empty() && record.coordinates == *header.creation_coordinates() {
        return Ok(Vec::new());
    }
    let creation = Path::new(header.creation_cwd());
    let main = (record.coordinates != *header.creation_coordinates())
        .then(|| record.coordinates.path().to_owned());
    let candidates = main.into_iter().chain(record.extra_paths).filter(|folder| {
        let path = Path::new(folder);
        !path.starts_with(creation) && path.parent().is_some() && path != Path::new("/tmp")
    });
    let mut checked = stream::iter(candidates)
        .map(|folder| async move {
            let canonical = execution.canonicalize(&folder).await.ok()?;
            (canonical.path() == folder).then(|| PathBuf::from(folder))
        })
        .buffered(4);
    let mut admitted: Vec<PathBuf> = Vec::new();
    while let Some(candidate) = checked.next().await {
        if let Some(root) = candidate
            && !admitted.iter().any(|parent| root.starts_with(parent))
        {
            admitted.retain(|path| !path.starts_with(&root));
            admitted.push(root);
        }
    }
    Ok(admitted)
}
