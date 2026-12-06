//! Product-owned projection of actual Profile observations into the narrow grant API.
use super::{ApiError, InspectorSource, Result, Source};
use rsi_agent_turn_protocol::ResidentComposition;
use rsi_configuration_api::{
    PluginAvailability, PluginDiagnostic, PluginHealth, PluginLifecycle, PluginObservation,
    PluginOrigin, PluginPresetSource, PluginStatusContext, PluginStatusPage, PluginStatusRequest,
    PluginStatusRow, PluginStatusSource, PluginStatusTarget, PluginWatcher,
};
use rsi_meta::FactoryIdentity;
use rsi_meta_profile::{
    ProfileHealth, ProfileInstanceState, ProfileInstanceStatus, SnapshotNode, WatcherHealth,
};
use std::collections::BTreeMap;

#[derive(Default)]
struct HostInstance<'a> {
    desired_plugin: Option<&'a str>,
    enabled: bool,
    observed: Option<&'a ProfileInstanceStatus>,
}

impl HostInstance<'_> {
    fn into_row(self, id: &str) -> PluginStatusRow {
        let mut row = PluginStatusRow {
            instance: id.to_owned(),
            desired_plugin: self.desired_plugin.map(str::to_owned),
            enabled: self.enabled,
            observed: None,
            origin: PluginOrigin::Unresolved,
            diagnostics: Vec::new(),
        };
        if let Some(instance) = self.observed {
            let (plugin, origin) = match instance.factory() {
                FactoryIdentity::Linked { plugin, .. } => (plugin, PluginOrigin::Linked),
                FactoryIdentity::Native { plugin, .. } => (plugin, PluginOrigin::Native),
            };
            let state = match instance.state() {
                ProfileInstanceState::Pending(report) => {
                    row.diagnostics
                        .extend(report.reasons.iter().map(|reason| match reason {
                            rsi_meta::PendingReason::MissingService { .. } => {
                                PluginDiagnostic::MissingService
                            }
                            rsi_meta::PendingReason::MissingLocal { .. } => {
                                PluginDiagnostic::MissingLocal
                            }
                            rsi_meta::PendingReason::ContractMismatch { .. } => {
                                PluginDiagnostic::ContractMismatch
                            }
                        }));
                    row.diagnostics.sort_unstable();
                    row.diagnostics.dedup();
                    PluginLifecycle::Pending
                }
                ProfileInstanceState::Loading => PluginLifecycle::Loading,
                ProfileInstanceState::Active => PluginLifecycle::Active,
                ProfileInstanceState::Failed => {
                    row.diagnostics.push(PluginDiagnostic::LifecycleFailed);
                    PluginLifecycle::Failed
                }
                ProfileInstanceState::Unloading => PluginLifecycle::Unloading,
                ProfileInstanceState::Disposed => PluginLifecycle::Disposed,
            };
            row.observed = Some(PluginObservation {
                plugin: plugin.to_string(),
                state,
            });
            row.origin = origin;
        }
        row
    }
}

fn desired<'a>(
    nodes: &'a [SnapshotNode],
    parent_enabled: bool,
    rows: &mut BTreeMap<&'a str, HostInstance<'a>>,
) -> Result<()> {
    for node in nodes {
        let enabled = parent_enabled && node.enabled();
        if let Some(plugin) = node.plugin() {
            if rows.len() >= 8192 {
                return Err(ApiError::Capacity);
            }
            rows.insert(
                node.id(),
                HostInstance {
                    desired_plugin: Some(plugin.as_str()),
                    enabled,
                    observed: None,
                },
            );
        }
        desired(node.children(), enabled, rows)?;
    }
    Ok(())
}

#[async_trait::async_trait]
impl PluginStatusSource for Source {
    async fn plugins(
        &self,
        origin: rsi_api_protocol::CallOrigin,
        request: &PluginStatusRequest,
    ) -> Result<PluginStatusPage> {
        match &request.target {
            PluginStatusTarget::Host => self.host_plugins(request),
            PluginStatusTarget::Preset { id } => self.preset_plugins(request, id).await,
            PluginStatusTarget::Session { target } => {
                self.session_plugins(origin, request, target).await
            }
        }
    }
}
impl Source {
    fn host_plugins(&self, request: &PluginStatusRequest) -> Result<PluginStatusPage> {
        let (status, snapshot) = self.profile()?;
        let mut rows = BTreeMap::new();
        desired(snapshot.nodes(), true, &mut rows)?;
        for instance in status.observed() {
            rows.entry(instance.id().as_str()).or_default().observed = Some(instance);
            if rows.len() > 8192 {
                return Err(ApiError::Capacity);
            }
        }
        let total = rows.len();
        let plugins: Vec<_> = rows
            .into_iter()
            .skip(request.offset)
            .take(request.limit)
            .map(|(id, instance)| instance.into_row(id))
            .collect();
        let next = request.offset + plugins.len();
        Ok(PluginStatusPage {
            context: PluginStatusContext::default(),
            desired_revision: snapshot.revision().to_string(),
            observed_revision: status.revision().to_string(),
            health: Some(match status.health() {
                ProfileHealth::Converging => PluginHealth::Converging,
                ProfileHealth::Converged => PluginHealth::Converged,
                ProfileHealth::Degraded => PluginHealth::Degraded,
                ProfileHealth::RestartRequired => PluginHealth::RestartRequired,
                ProfileHealth::Stopped => PluginHealth::Stopped,
            }),
            watcher: Some(match status.watcher() {
                WatcherHealth::Inactive => PluginWatcher::Inactive,
                WatcherHealth::Healthy => PluginWatcher::Healthy,
                WatcherHealth::Faulted => PluginWatcher::Faulted,
            }),
            last_attempt: status.last_attempt().map(update_attempt),
            offset: request.offset,
            total,
            next_offset: (next < total).then_some(next),
            plugins,
        })
    }
}

impl Source {
    async fn preset_plugins(
        &self,
        request: &PluginStatusRequest,
        id: &rsi_agent_presets::AgentPresetId,
    ) -> Result<PluginStatusPage> {
        let source = self
            .context
            .lookup_local::<rsi_agent_composition::AgentCompositionSourceContract>()
            .ok_or(ApiError::Unavailable)?
            .snapshot()
            .map_err(|_| ApiError::Unavailable)?;
        let id = id.clone();
        let (root, compiled) = tokio::task::spawn_blocking(move || {
            let preview = source.presets().preview(&id).ok()??;
            let compiled = preview.candidate.and_then(|candidate| {
                let manifest = source.manifest(&candidate.snapshot()).ok()?;
                Some((candidate.source_digest().to_owned(), manifest))
            });
            Some((preview.source, compiled))
        })
        .await
        .map_err(|_| ApiError::Unavailable)?
        .ok_or(ApiError::Unavailable)?;
        let mut page = empty_page(request);
        page.context.preset_source = Some(match root {
            rsi_agent_presets::AgentPresetSource::System => PluginPresetSource::System,
            rsi_agent_presets::AgentPresetSource::Configured => PluginPresetSource::Configured,
            rsi_agent_presets::AgentPresetSource::User => PluginPresetSource::User,
        });
        if let Some((digest, manifest)) = compiled {
            page.context.source_digest = Some(digest);
            populate(&mut page, request, &manifest, false);
        } else {
            page.context.availability = PluginAvailability::Unavailable;
        }
        Ok(page)
    }

    async fn session_plugins(
        &self,
        origin: rsi_api_protocol::CallOrigin,
        request: &PluginStatusRequest,
        target: &rsi_session_protocol::SessionId,
    ) -> Result<PluginStatusPage> {
        let reads = self
            .context
            .lookup_local::<rsi_session_protocol::SessionReadContract>()
            .ok_or(ApiError::Unavailable)?;
        let lease = reads
            .acquire(origin, target)
            .await
            .map_err(|error| match error {
                rsi_session_protocol::SessionError::Api(error) => error,
                _ => ApiError::Unavailable,
            })?;
        let source = self
            .context
            .lookup_local::<rsi_agent_turn_protocol::SessionProjectionsContract>()
            .ok_or(ApiError::Unavailable)?;
        let mut page = empty_page(request);
        match source
            .resident_composition(target)
            .map_err(|_| ApiError::Unavailable)?
        {
            ResidentComposition::NotResident => {
                page.context.availability = PluginAvailability::NotResident;
            }
            ResidentComposition::Loading => page.context.availability = PluginAvailability::Loading,
            ResidentComposition::Resident {
                header,
                source_digest,
                manifest,
            } => {
                if header.as_ref() != lease.header() {
                    return Err(ApiError::Unavailable);
                }
                page.context.source_digest = Some(source_digest);
                if let Some(manifest) = manifest {
                    populate(&mut page, request, &manifest, true);
                } else {
                    page.context.availability = PluginAvailability::Unavailable;
                }
            }
        }
        if lease.is_retiring() {
            return Err(ApiError::Unavailable);
        }
        Ok(page)
    }
}
fn empty_page(request: &PluginStatusRequest) -> PluginStatusPage {
    PluginStatusPage {
        context: PluginStatusContext {
            target: request.target.clone(),
            ..Default::default()
        },
        desired_revision: "0".into(),
        observed_revision: "0".into(),
        health: None,
        watcher: None,
        last_attempt: None,
        offset: request.offset,
        total: 0,
        next_offset: None,
        plugins: vec![],
    }
}
fn populate(
    page: &mut PluginStatusPage,
    request: &PluginStatusRequest,
    manifest: &rsi_agent_composition_protocol::CompositionManifest,
    resident: bool,
) {
    use rsi_agent_composition_protocol::CompositionOrigin;
    page.total = manifest.instances().len();
    page.plugins = manifest
        .instances()
        .iter()
        .skip(request.offset)
        .take(request.limit)
        .map(|row| PluginStatusRow {
            instance: row.instance.clone(),
            desired_plugin: Some(row.plugin.clone()),
            enabled: row.enabled,
            origin: match row.origin {
                CompositionOrigin::Linked => PluginOrigin::Linked,
                CompositionOrigin::Native => PluginOrigin::Native,
                CompositionOrigin::Unresolved => PluginOrigin::Unresolved,
            },
            diagnostics: vec![],
            observed: (resident && row.enabled).then(|| PluginObservation {
                plugin: row.plugin.clone(),
                state: PluginLifecycle::Active,
            }),
        })
        .collect();
    let next = request.offset + page.plugins.len();
    page.next_offset = (next < page.total).then_some(next);
}

fn update_attempt(
    value: &rsi_meta_profile::ProfileAttempt,
) -> rsi_configuration_api::PluginUpdateAttempt {
    use rsi_configuration_api::{
        PluginUpdateAttempt, PluginUpdateFailure, PluginUpdateOrigin, PluginUpdateOutcome,
    };
    use rsi_meta_profile::{ProfileAttemptOrigin, ProfileAttemptOutcome, ProfileFailureKind};
    let failure = |kind| match kind {
        ProfileFailureKind::Source => PluginUpdateFailure::Source,
        ProfileFailureKind::Compile => PluginUpdateFailure::Compile,
        ProfileFailureKind::Resolve => PluginUpdateFailure::Resolve,
        ProfileFailureKind::Bind => PluginUpdateFailure::Bind,
        ProfileFailureKind::Prepare => PluginUpdateFailure::Prepare,
        ProfileFailureKind::Apply => PluginUpdateFailure::Apply,
        ProfileFailureKind::Retire => PluginUpdateFailure::Retire,
        ProfileFailureKind::InputConflict => PluginUpdateFailure::InputConflict,
        ProfileFailureKind::IncompatibleInput => PluginUpdateFailure::IncompatibleInput,
        ProfileFailureKind::Capacity => PluginUpdateFailure::Capacity,
        ProfileFailureKind::Stopped => PluginUpdateFailure::Stopped,
    };
    PluginUpdateAttempt {
        sequence: value.sequence.to_string(),
        origin: match value.origin {
            ProfileAttemptOrigin::Manual => PluginUpdateOrigin::Manual,
            ProfileAttemptOrigin::Watcher => PluginUpdateOrigin::Watcher,
            ProfileAttemptOrigin::InputReplacement => PluginUpdateOrigin::InputReplacement,
        },
        outcome: match value.outcome {
            ProfileAttemptOutcome::Applied => PluginUpdateOutcome::Applied,
            ProfileAttemptOutcome::Partial => PluginUpdateOutcome::Partial,
            ProfileAttemptOutcome::Unchanged => PluginUpdateOutcome::Unchanged,
            ProfileAttemptOutcome::RestartRequired => PluginUpdateOutcome::RestartRequired,
            ProfileAttemptOutcome::RolledBack => PluginUpdateOutcome::RolledBack,
            ProfileAttemptOutcome::Degraded => PluginUpdateOutcome::Degraded,
            ProfileAttemptOutcome::Rejected => PluginUpdateOutcome::Rejected,
            ProfileAttemptOutcome::Failed => PluginUpdateOutcome::Failed,
        },
        failure: value.failure.map(failure),
        rollback_failure: value.rollback_failure.map(failure),
    }
}
