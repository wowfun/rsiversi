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
    let creation = header.creation_cwd();
    let mut candidates = record.extra_paths;
    if record.coordinates != *header.creation_coordinates() {
        candidates.insert(0, record.coordinates.path().to_owned());
    }
    candidates.retain(|folder| {
        let allowed = if folder.starts_with('/') {
            !matches!(folder.as_str(), "/" | "/tmp")
        } else {
            Path::new(folder).parent().is_some()
        };
        allowed && !covers(creation, folder)
    });
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let Ok(checked) = execution.canonicalize_directories(candidates.clone()).await else {
        return Ok(Vec::new());
    };
    let mut admitted: Vec<String> = Vec::new();
    for (folder, current) in candidates.into_iter().zip(checked) {
        if current.is_none_or(|directory| directory.path() != folder) {
            continue;
        }
        if admitted.iter().any(|parent| covers(parent, &folder)) {
            continue;
        }
        admitted.retain(|path| !covers(&folder, path));
        admitted.push(folder);
    }
    Ok(admitted.into_iter().map(PathBuf::from).collect())
}

fn covers(root: &str, folder: &str) -> bool {
    // A POSIX directory component can contain a literal backslash on any Host.
    if root.starts_with('/') {
        folder
            .strip_prefix(root)
            .is_some_and(|rest| root == "/" || rest.is_empty() || rest.starts_with('/'))
    } else {
        Path::new(folder).starts_with(root)
    }
}

#[cfg(test)]
mod tests {
    use super::covers;
    #[test]
    fn containment_follows_the_target_path_spelling() {
        assert!(covers("/", "/work"));
        assert!(covers("/work", "/work"));
        assert!(covers("/work", "/work/root"));
        assert!(!covers("/work", "/workspace"));
        assert!(!covers("/work", r"/work\sibling"));
        assert!(covers(r"/work\sibling", r"/work\sibling/src"));
    }
}
