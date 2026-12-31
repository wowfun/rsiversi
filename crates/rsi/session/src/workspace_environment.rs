//! Resolve the saved registration once per Turn, on the exact admitted machine.

use crate::LocalSessionService;
use async_trait::async_trait;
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
        let record = match self.services.workspace.get(workspace).await {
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
    let creation = Path::new(header.creation_cwd());
    let mut candidates = record.extra_paths;
    if record.coordinates != *header.creation_coordinates() {
        candidates.insert(0, record.coordinates.path().to_owned());
    }
    candidates.retain(|folder| {
        let path = Path::new(folder);
        !path.starts_with(creation) && path.parent().is_some() && path != Path::new("/tmp")
    });
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let Ok(checked) = execution.canonicalize_directories(candidates.clone()).await else {
        return Ok(Vec::new());
    };
    let mut admitted: Vec<PathBuf> = Vec::new();
    for (folder, current) in candidates.into_iter().zip(checked) {
        if current.is_none_or(|directory| directory.path() != folder) {
            continue;
        }
        let root = PathBuf::from(folder);
        if admitted.iter().any(|parent| root.starts_with(parent)) {
            continue;
        }
        admitted.retain(|path| !path.starts_with(&root));
        admitted.push(root);
    }
    Ok(admitted)
}
