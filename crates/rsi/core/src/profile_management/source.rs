use super::{Failure, Manager, Principal, Reply, wire};
use crate::{HostLeafEdit, HostProfileId, ProfileCatalog, ProfileEditError, StandardComposition};
use rsi_api_protocol::ApiError;
use rsi_meta_profile::{ProfileControlContract, ProfileHealth, ProfileInstanceState, SnapshotNode};
use sha2::{Digest as _, Sha256};
#[cfg(unix)]
use std::os::unix::{ffi::OsStrExt as _, fs::MetadataExt as _};

#[derive(Debug)]
pub(super) struct Source {
    pub composition: StandardComposition,
    pub catalog: ProfileCatalog,
    pub local_api: Option<String>,
}
impl Source {
    pub(super) fn root(&self) -> Result<Option<String>, Failure> {
        let path = self
            .catalog
            .paths()
            .config()
            .join(crate::HOST_PROFILE_DIRECTORY);
        let directory = match rsi_files_native_fs::open_absolute_directory_no_follow(&path) {
            Ok(directory) => directory,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(Failure::Source),
        };
        rsi_counters::observe!(Hashing);
        let mut digest = Sha256::new();
        digest.update(b"rsi.profile-leaves.root.v1\0");
        #[cfg(unix)]
        {
            let metadata = directory
                .into_std_file()
                .metadata()
                .map_err(|_| Failure::Source)?;
            digest.update(metadata.dev().to_le_bytes());
            digest.update(metadata.ino().to_le_bytes());
            digest.update(path.as_os_str().as_bytes());
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt as _;
            digest.update(directory.version().map_err(|_| Failure::Source)?.identity);
            for unit in path.as_os_str().encode_wide() {
                digest.update(unit.to_le_bytes());
            }
        }
        Ok(Some(hex::encode(digest.finalize())))
    }
    fn require_root(&self, root: &str) -> Result<(), Failure> {
        if self.root()?.as_deref() != Some(root) {
            return Err(Failure::Conflict);
        }
        Ok(())
    }
    pub(super) fn composition(&self) -> Result<std::borrow::Cow<'_, StandardComposition>, Failure> {
        #[cfg(unix)]
        if let Some(staging) = self.composition.native_staging() {
            return self
                .composition
                .clone()
                .with_native_staging(staging)
                .map(std::borrow::Cow::Owned)
                .map_err(|_| Failure::Source);
        }
        Ok(std::borrow::Cow::Borrowed(&self.composition))
    }
    fn catalog(
        &self,
        principal: Principal,
        epoch: rsi_api_protocol::HostEpoch,
        request: &wire::CatalogRequest,
    ) -> Result<wire::Catalog, Failure> {
        let root = self.root()?;
        let mut result = wire::Catalog {
            host_epoch: epoch,
            principal,
            selected: root
                .as_ref()
                .and(self.composition.selected_profile.as_ref())
                .map(|id| id.as_str().to_owned()),
            root,
            profiles: vec![],
            leaves: vec![],
            next: None,
        };
        let Some(root) = &result.root else {
            return Ok(result);
        };
        if let Some(profile) = &request.profile {
            let id = HostProfileId::new(profile.clone()).map_err(|_| Failure::Source)?;
            let host = self
                .composition()?
                .preview_service(self.local_api.as_deref())
                .map_err(|_| Failure::Source)?;
            let snapshot = self.catalog.host_snapshot(&host, &id).map_err(failure)?;
            let after = request.after.as_deref().unwrap_or_default();
            let mut rows = vec![];
            leaves(snapshot.nodes(), true, after, &mut rows);
            rsi_counters::observe!(Budgets);
            let more = rows.len() > wire::Catalog::LIMIT;
            if more {
                rows.select_nth_unstable_by_key(wire::Catalog::LIMIT, |(node, _)| node.id());
                rows.truncate(wire::Catalog::LIMIT);
            }
            rows.sort_unstable_by_key(|(node, _)| node.id());
            if more {
                result.next = rows.last().map(|(node, _)| node.id().into());
            }
            result.leaves = rows
                .into_iter()
                .map(|(node, effective_enabled)| wire::Leaf {
                    target: wire::Target {
                        root: root.clone(),
                        profile: profile.clone(),
                        leaf: node.id().into(),
                    },
                    plugin: node.plugin().expect("selected leaf").as_str().into(),
                    enabled: node.enabled(),
                    effective_enabled,
                    allowed: vec![],
                })
                .collect();
        } else {
            let after = request.after.as_deref().unwrap_or_default();
            result.profiles = self
                .catalog
                .list_hosts()
                .map_err(|_| Failure::Source)?
                .into_iter()
                .filter(|row| matches!(row.source, crate::ProfileSource::User))
                .filter(|row| row.id.as_str() > after)
                .take(wire::Catalog::LIMIT + 1)
                .map(|row| row.id.as_str().to_owned())
                .collect();
            rsi_counters::observe!(Budgets);
            if result.profiles.len() > wire::Catalog::LIMIT {
                result.profiles.truncate(wire::Catalog::LIMIT);
                result.next = result.profiles.last().cloned();
            }
        }
        self.require_root(root)?;
        Ok(result)
    }
    pub(super) fn with_edit<T>(
        &self,
        epoch: rsi_api_protocol::HostEpoch,
        runtime: &rsi_meta::Runtime,
        request: wire::PreviewRequest,
        review: impl FnOnce(
            wire::Preview,
            crate::ProfileEdit<'_>,
            &StandardComposition,
        ) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        self.require_root(&request.target.root)?;
        let composition = self.composition()?;
        let host = composition
            .preview_service(self.local_api.as_deref())
            .map_err(|_| Failure::Source)?;
        let id = HostProfileId::new(request.target.profile.clone()).map_err(|_| Failure::Source)?;
        let change = match &request.change {
            wire::Change::Enabled { enabled } => HostLeafEdit::Enabled(*enabled),
            wire::Change::Configuration { value } => HostLeafEdit::Configuration(value),
        };
        let edit = self
            .catalog
            .preview_host_leaf_edit(&host, runtime, &id, &request.target.leaf, change)
            .map_err(failure)?;
        let previous = edit
            .effective()
            .previous
            .as_ref()
            .ok_or(Failure::Conflict)?;
        let (before, after, effective_enabled) = edit
            .leaf_states(&request.target.leaf)
            .ok_or(Failure::NotLeaf)?;
        let preview = wire::Preview {
            host_epoch: epoch,
            target: request.target,
            operation: request.change.kind(),
            digest: edit.review_digest().into(),
            previous_version: edit.previous_version(previous.source_digest()),
            source_digest: edit.effective().proposed.source_digest().into(),
            plugin: after.plugin().ok_or(Failure::NotLeaf)?.as_str().into(),
            previous_enabled: before.enabled(),
            enabled: after.enabled(),
            effective_enabled,
        };
        self.require_root(&preview.target.root)?;
        review(preview, edit, &composition)
    }
}
pub(super) fn leaves<'a>(
    nodes: &'a [SnapshotNode],
    parent: bool,
    after: &str,
    output: &mut Vec<(&'a SnapshotNode, bool)>,
) {
    for node in nodes {
        let effective = parent && node.enabled();
        if node.plugin().is_some() && node.id() > after {
            output.push((node, effective));
        }
        leaves(node.children(), effective, after, output);
    }
}
fn failure(error: ProfileEditError) -> Failure {
    match error {
        ProfileEditError::Conflict => Failure::Conflict,
        ProfileEditError::Busy => Failure::Busy,
        ProfileEditError::NotLeaf => Failure::NotLeaf,
        ProfileEditError::DisabledAncestor(parent) => Failure::DisabledAncestor(parent),
        ProfileEditError::Preview(_) => Failure::Preparation,
        _ => Failure::Source,
    }
}

fn is_operator_only_executable_change(
    principal: &Principal,
    plugin: &str,
    operation: wire::ChangeKind,
) -> bool {
    matches!(principal, Principal::Agent(_))
        && operation == wire::ChangeKind::Configuration
        && matches!(
            plugin,
            rsi_session_protocol::NODE_RUNTIME_PLUGIN_ID
                | rsi_session_protocol::PROGRAM_RUNTIME_PLUGIN_ID
        )
}

impl Manager {
    pub(super) async fn catalog(
        &self,
        principal: Principal,
        request: wire::CatalogRequest,
    ) -> Reply<wire::Catalog> {
        request.validate()?;
        let source = self.source.clone();
        let epoch = self.epoch.clone();
        let (result, request) = self
            .context
            .runtime()
            .execution()
            .prepare(move || (source.catalog(principal, epoch, &request), request))
            .await
            .map_err(|_| ApiError::Unavailable)?;
        let mut result = match result {
            Ok(value) => value,
            Err(error) => return Ok(Err(error)),
        };
        if !result.leaves.is_empty() {
            self.domain
                .ensure_available()
                .map_err(rsi_storage_domain::storage_error)?;
            rsi_counters::observe!(Locking);
            self.state
                .lock()
                .expect("Profile grant observation")
                .fill_allowed(&mut result);
        }
        result.validate(&request, &self.epoch)?;
        Ok(Ok(result))
    }
    pub(super) async fn preview(
        &self,
        principal: Principal,
        request: wire::PreviewRequest,
    ) -> Reply<wire::Preview> {
        request.target.validate()?;
        request.change.validate()?;
        let _scope = match self.scope(&principal, &request.target, request.change.kind())? {
            Ok(token) => token,
            Err(error) => return Ok(Err(error)),
        };
        let source = self.source.clone();
        let epoch = self.epoch.clone();
        let runtime = self.context.runtime().clone();
        self.context
            .runtime()
            .execution()
            .prepare(move || {
                source.with_edit(epoch, &runtime, request, |preview, _, _| {
                    if is_operator_only_executable_change(
                        &principal,
                        &preview.plugin,
                        preview.operation,
                    ) {
                        return Err(Failure::Unauthorized);
                    }
                    Ok(preview)
                })
            })
            .await
            .map_err(|_| ApiError::Unavailable)
    }
    pub(super) async fn commit(
        &self,
        principal: Principal,
        request: wire::Commit,
    ) -> Reply<wire::ChangeResult> {
        request.validate(&self.epoch)?;
        let _writer = self
            .writer
            .acquire()
            .await
            .map_err(|_| ApiError::ShuttingDown)?;
        let _scope = match self.scope(&principal, &request.target, request.change.kind())? {
            Ok(token) => token,
            Err(error) => return Ok(Err(error)),
        };
        let source = self.source.clone();
        let epoch = self.epoch.clone();
        let runtime = self.context.runtime().clone();
        let (preview, previous, result) = match self
            .context
            .runtime()
            .execution()
            .prepare(move || {
                let query = wire::PreviewRequest {
                    target: request.target,
                    change: request.change,
                };
                source.with_edit(epoch, &runtime, query, |preview, edit, composition| {
                    if is_operator_only_executable_change(
                        &principal,
                        &preview.plugin,
                        preview.operation,
                    ) {
                        return Err(Failure::Unauthorized);
                    }
                    #[cfg(windows)]
                    let _ = composition;
                    rsi_counters::observe!(Verification);
                    if preview.digest != request.digest {
                        return Err(Failure::Conflict);
                    }
                    #[cfg(unix)]
                    if !composition
                        .native_catalog_is_current()
                        .map_err(|_| Failure::Source)?
                    {
                        return Err(Failure::Conflict);
                    }
                    let previous = edit
                        .effective()
                        .previous
                        .as_ref()
                        .ok_or(Failure::Conflict)?
                        .source_digest()
                        .to_owned();
                    Ok((preview, previous, edit.commit_once().map_err(failure)))
                })
            })
            .await
            .map_err(|_| ApiError::OutcomeUnknown)?
        {
            Ok(value) => value,
            Err(error) => return Ok(Err(error)),
        };
        let outcome = match result {
            Ok(result) => wire::Outcome::Saved {
                version: result.version,
                directory_synced: result.directory_synced,
                application: self.application(&preview.source_digest, &previous),
            },
            Err(failure) => wire::Outcome::Failed { failure },
        };
        Ok(Ok(wire::ChangeResult { preview, outcome }))
    }
    fn application(&self, proposed: &str, previous: &str) -> wire::Application {
        use wire::Application as A;
        let Some(control) = self.context.lookup_local::<ProfileControlContract>() else {
            return A::Unknown;
        };
        let status = control.status();
        if rsi_counters::observe!(Verification, status.source_digest() != proposed)
            && rsi_counters::observe!(Verification, status.source_digest() != previous)
        {
            return A::NotSelected;
        }
        match status.health() {
            ProfileHealth::RestartRequired => A::RestartRequired,
            ProfileHealth::Degraded => A::Failed,
            ProfileHealth::Stopped => A::Unknown,
            ProfileHealth::Converged if status.diagnostic().is_some() => A::Failed,
            ProfileHealth::Converged
                if rsi_counters::observe!(Verification, status.source_digest() == proposed)
                    && status.target().iter().all(|target| {
                        status.observed().iter().any(|observed| {
                            observed.id() == target.id()
                                && observed.factory() == target.factory()
                                && matches!(observed.state(), ProfileInstanceState::Active)
                        })
                    }) =>
            {
                A::Applied
            }
            ProfileHealth::Converging | ProfileHealth::Converged => A::Pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_cannot_configure_executable_runtime_plugins_but_local_and_toggle_remain_allowed() {
        let agent =
            Principal::Agent(rsi_agent_session_protocol::SessionId::new("session-1").unwrap());
        for plugin in [
            rsi_session_protocol::NODE_RUNTIME_PLUGIN_ID,
            rsi_session_protocol::PROGRAM_RUNTIME_PLUGIN_ID,
        ] {
            assert!(is_operator_only_executable_change(
                &agent,
                plugin,
                wire::ChangeKind::Configuration
            ));
            assert!(!is_operator_only_executable_change(
                &agent,
                plugin,
                wire::ChangeKind::Enable
            ));
            assert!(!is_operator_only_executable_change(
                &agent,
                plugin,
                wire::ChangeKind::Disable
            ));
            assert!(!is_operator_only_executable_change(
                &Principal::Local,
                plugin,
                wire::ChangeKind::Configuration
            ));
        }
        assert!(!is_operator_only_executable_change(
            &agent,
            "rsi.deploy-check",
            wire::ChangeKind::Configuration
        ));
    }
}
