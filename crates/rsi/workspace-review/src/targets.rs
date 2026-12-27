//! Direct tool targets complement Git inventory for ignored and non-Git files.
use crate::git::{Capture, Git, record_omission};
use rsi_agent_session_protocol::{MAXIMUM_REVIEW_BYTES, SessionFact, SessionFactBody};
use rsi_execution::ExecutionLease;
use rsi_files_protocol::{Files, FilesBinding, FilesError, RelativePath};
use rsi_workspace_review_api::{FileChange, Omission, OmissionKind};
use std::{collections::BTreeMap, path::Path, sync::Arc};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Default)]
pub(super) struct Targets {
    originals: BTreeMap<String, Option<Vec<u8>>>,
    bytes: usize,
    omissions: Vec<Omission>,
    needs_inventory: bool,
}

async fn read(
    files: &dyn Files,
    binding: &FilesBinding,
    path: &str,
    maximum: usize,
    stop: &CancellationToken,
) -> crate::git::Result<Option<Vec<u8>>> {
    let relative = RelativePath::new(path.as_bytes()).map_err(|_| OmissionKind::Unreadable)?;
    match files
        .read_workspace_file(binding.clone(), relative, maximum, stop.clone())
        .await
    {
        Ok(file) => Ok(Some(file.bytes)),
        Err(FilesError::Missing) => Ok(None),
        Err(FilesError::Capacity) => Err(OmissionKind::Limit),
        Err(_) => Err(OmissionKind::Unreadable),
    }
}
impl Targets {
    pub(super) fn complete_baseline(&self) -> bool {
        !self.needs_inventory && !self.originals.is_empty() && self.omissions.is_empty()
    }

    pub(super) async fn capture(
        &mut self,
        git: &Git,
        execution: Option<&ExecutionLease>,
        workspace: &Path,
        before: Option<&Capture>,
        facts: &[Arc<SessionFact>],
        stop: &CancellationToken,
    ) {
        // Cancellation drops this future. Keep the inventory requirement
        // until every admitted mutating Tool has a baseline.
        let mut needs_inventory = std::mem::replace(&mut self.needs_inventory, true);
        let mut reader = None;
        for fact in facts {
            let SessionFactBody::ToolIntent {
                name, arguments, ..
            } = fact.body()
            else {
                continue;
            };
            let paths = match name.as_str() {
                "write" | "edit" => arguments["file_path"]
                    .as_str()
                    .map(str::to_owned)
                    .into_iter()
                    .collect::<Vec<_>>(),
                #[cfg(target_os = "linux")]
                "apply_patch" => arguments["patch"]
                    .as_str()
                    .map(rsi_apply_patch::review_paths)
                    .unwrap_or_default(),
                "read" | "glob" | "grep" => continue,
                _ => {
                    needs_inventory = true;
                    continue;
                }
            };
            needs_inventory |= paths.is_empty();
            for path in paths {
                let path = Path::new(&path);
                let Some(path) = path.strip_prefix(workspace).unwrap_or(path).to_str() else {
                    continue;
                };
                if rsi_workspace_review_api::path(path).is_err() {
                    needs_inventory = true;
                    continue;
                }
                if before.is_some_and(|capture| capture.tracks(path))
                    || self.originals.contains_key(path)
                {
                    continue;
                }
                if self.originals.len() == 64 || self.bytes >= MAXIMUM_REVIEW_BYTES {
                    record_omission(&mut self.omissions, OmissionKind::Limit, 1);
                    return;
                }
                if reader.is_none() {
                    let Some(files) = git.reader(workspace, execution).await else {
                        record_omission(&mut self.omissions, OmissionKind::Unreadable, 1);
                        return;
                    };
                    reader = Some((files, Git::binding(workspace)));
                }
                let (files, binding) = reader.as_ref().expect("admitted reader");
                match read(
                    files.as_ref(),
                    binding,
                    path,
                    MAXIMUM_REVIEW_BYTES - self.bytes,
                    stop,
                )
                .await
                {
                    Ok(bytes) => {
                        self.bytes += bytes.as_ref().map_or(0, Vec::len);
                        self.originals.insert(path.into(), bytes);
                    }
                    Err(reason) => record_omission(&mut self.omissions, reason, 1),
                }
            }
        }
        self.needs_inventory = needs_inventory;
    }

    pub(super) async fn finish(
        self,
        git: &Git,
        execution: Option<&ExecutionLease>,
        workspace: &Path,
        rows: &mut BTreeMap<String, (FileChange, String)>,
        omissions: &mut Vec<Omission>,
        stop: &CancellationToken,
    ) {
        for row in self.omissions {
            record_omission(omissions, row.kind, row.count);
        }
        if self.originals.is_empty() {
            return;
        }
        let Some(files) = git.reader(workspace, execution).await else {
            record_omission(omissions, OmissionKind::Unreadable, 1);
            return;
        };
        let binding = Git::binding(workspace);
        let mut remaining = MAXIMUM_REVIEW_BYTES;
        for (path, before) in self.originals {
            if rows.contains_key(&path) {
                continue;
            }
            if remaining == 0 {
                record_omission(omissions, OmissionKind::Limit, 1);
                continue;
            }
            let after = match read(files.as_ref(), &binding, &path, remaining, stop).await {
                Ok(bytes) => bytes,
                Err(reason) => {
                    record_omission(omissions, reason, 1);
                    continue;
                }
            };
            if before == after {
                continue;
            }
            let Some(patch) = rsi_apply_patch::unified_diff(
                &path,
                before.as_deref(),
                after.as_deref(),
                remaining,
            ) else {
                record_omission(omissions, OmissionKind::Limit, 1);
                continue;
            };
            remaining -= patch.len();
            let mut file = FileChange {
                path: path.clone(),
                previous_path: None,
                added: 0,
                removed: 0,
            };
            for line in patch.lines().skip(3) {
                match line.as_bytes().first() {
                    Some(b'+') => file.added += 1,
                    Some(b'-') => file.removed += 1,
                    _ => {}
                }
            }
            rows.insert(path, (file, patch));
        }
    }
}
