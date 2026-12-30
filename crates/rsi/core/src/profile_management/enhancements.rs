//! Read-only official enhancements catalog (`enhancements/catalog/1`).
//!
//! Strictly aggregates live Host authority without mutating disk state or
//! re-deriving parallel permission rules:
//! - Host availability and edit modes derive exhaustively from `composition::manifest`.
//! - Package selection & held generation leases use `PackageStore::observe_readonly`
//!   under `PackageMarket`'s exact managed-slot owner fence, surfacing contention or
//!   corruption coherently as `PackageAuthorityAccess::Unavailable`.
//! - Single-leaf readiness shares ONE admitted `WritableHostSource` and ONE preview
//!   `Host` per request, checking cancellation before each dry preparation and
//!   delegating authorization directly to `Manager::scope`.

use super::{Failure, Manager, Principal, source, wire};
use crate::composition::manifest::{
    BuildEdition, COMPILED_CAPABILITIES, ENHANCEMENTS, EnhancementEditMode, EnhancementSpec,
    MultiStepGuidance, PACKAGED_CAPABILITIES, PackageCapabilitySpec,
};
use crate::profiles::{DryToggleResult, WritableHostSource};
use rsi_agent_program::PROGRAM_RUNTIME_PLUGIN_ID;
use rsi_api_protocol::ApiError;
use rsi_configuration_api::enhancements::{
    ConfigurationReadiness, ConfigurationStatus, EditableLeafMode, EnhancementCatalog,
    EnhancementCategory, EnhancementItem, HostAvailability, HostEdition, MAXIMUM_LEASED_DIGESTS,
    NextAction, ObservedState, PackageAuthorityAccess, PackageProvenance, PackageState,
    RuntimeState,
};
use rsi_meta::FactoryIdentity;
use rsi_meta_profile::{ProfileControlContract, ProfileHealth, ProfileInstanceState, SnapshotNode};
use rsi_node_runtime::NODE_RUNTIME_PLUGIN_ID;
use serde::Deserialize as _;
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;

const NODE_RUNTIME_LEAF: &str = "node-runtime";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NodeConfigMode {
    Unknown,
    MissingOrInvalid,
    Valid,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProgramConfigMode {
    Unknown,
    MissingOrInvalid,
    Standalone,
    Shared,
}

#[derive(Clone, Debug)]
struct MatchedLeaf {
    leaf_id: String,
    enabled: bool,
}

/// Compact leaf index extracted in a single traversal of the writable Host
/// Profile snapshot, storing only the handful of official single-leaf candidates.
struct LeafCandidates {
    matches: BTreeMap<&'static str, MatchedLeaf>,
}

impl LeafCandidates {
    fn extract(nodes: &[SnapshotNode]) -> Self {
        let mut preferred: BTreeMap<&'static str, MatchedLeaf> = BTreeMap::new();
        let mut fallback: BTreeMap<&'static str, Option<MatchedLeaf>> = BTreeMap::new();
        collect_single_leaves(nodes, &mut preferred, &mut fallback);

        let mut matches = BTreeMap::new();
        for (preferred_id, plugin_id) in single_leaf_targets() {
            if let Some(found) = preferred.remove(preferred_id) {
                matches.insert(plugin_id, found);
            } else if let Some(Some(unique)) = fallback.remove(plugin_id) {
                matches.insert(plugin_id, unique);
            }
        }
        Self { matches }
    }

    fn get(&self, plugin_id: &'static str) -> Option<&MatchedLeaf> {
        self.matches.get(plugin_id)
    }
}

fn single_leaf_targets() -> impl Iterator<Item = (&'static str, &'static str)> {
    std::iter::once((NODE_RUNTIME_LEAF, NODE_RUNTIME_PLUGIN_ID)).chain(
        ENHANCEMENTS.iter().filter_map(|spec| match spec.edit_mode {
            EnhancementEditMode::SingleLeaf {
                preferred_leaf,
                plugin_id,
            } if spec.compiled && spec.platform_supported => Some((preferred_leaf, plugin_id)),
            _ => None,
        }),
    )
}

fn collect_single_leaves(
    nodes: &[SnapshotNode],
    preferred: &mut BTreeMap<&'static str, MatchedLeaf>,
    fallback: &mut BTreeMap<&'static str, Option<MatchedLeaf>>,
) {
    for node in nodes {
        if let Some(plugin) = node.plugin() {
            let plugin_str = plugin.as_str();
            for (pref_id, target_plugin) in single_leaf_targets() {
                if plugin_str != target_plugin {
                    continue;
                }
                let record = MatchedLeaf {
                    leaf_id: node.id().to_owned(),
                    enabled: node.enabled(),
                };
                if node.id() == pref_id {
                    preferred.insert(pref_id, record);
                } else {
                    match fallback.get_mut(target_plugin) {
                        None => {
                            fallback.insert(target_plugin, Some(record));
                        }
                        Some(slot) => {
                            // Ambiguous multiple non-preferred leaves for one plugin.
                            *slot = None;
                        }
                    }
                }
            }
        }
        collect_single_leaves(node.children(), preferred, fallback);
    }
}

enum PackageObservationOutcome {
    OwnerOnly,
    Unavailable(&'static str),
    Observed(Option<rsi_packages::PackageObservation>),
}

struct WritableProfileContext {
    root: String,
    profile_id: String,
    host: rsi_host::Host,
    source: WritableHostSource,
    leaves: LeafCandidates,
}

enum ProfileSourceState {
    BuiltInReadOnly,
    NoUserRoot,
    Unreadable,
    Writable(Box<WritableProfileContext>),
}

impl ProfileSourceState {
    const fn is_writable(&self) -> bool {
        matches!(self, Self::Writable(_))
    }

    fn selected_profile(&self) -> Option<String> {
        match self {
            Self::Writable(ctx) => Some(ctx.profile_id.clone()),
            Self::BuiltInReadOnly | Self::NoUserRoot | Self::Unreadable => None,
        }
    }

    const fn blocking_reason(&self) -> &'static str {
        match self {
            Self::BuiltInReadOnly => "profile.read_only",
            Self::NoUserRoot => "profile.no_user_root",
            Self::Unreadable => "leaf.source_unavailable",
            Self::Writable(_) => "",
        }
    }

    const fn blocked_next_action(&self) -> NextAction {
        match self {
            Self::BuiltInReadOnly | Self::NoUserRoot => NextAction::CopyProfile,
            Self::Unreadable | Self::Writable(_) => NextAction::FollowGuidedSteps,
        }
    }
}

#[derive(Default)]
struct PluginLiveStats {
    in_snapshot: bool,
    effective_enabled: bool,
    desired_count: usize,
    active_count: usize,
    failed_count: usize,
    loading_count: usize,
}

struct LiveHostStatus {
    profile_control_available: bool,
    host_restart_required: bool,
    node_runtime_active: bool,
    by_plugin: BTreeMap<String, PluginLiveStats>,
}

impl LiveHostStatus {
    fn capture(context: &rsi_meta::Context) -> Self {
        let node_runtime_active = context
            .lookup_local::<rsi_node_runtime::NodeRuntimeContract>()
            .is_some();
        let Some(control) = context.lookup_local::<ProfileControlContract>() else {
            return Self {
                profile_control_available: false,
                host_restart_required: false,
                node_runtime_active,
                by_plugin: BTreeMap::new(),
            };
        };
        let status = control.status();
        let snapshot = control.snapshot();
        let host_restart_required = matches!(status.health(), ProfileHealth::RestartRequired);
        let mut by_plugin: BTreeMap<String, PluginLiveStats> = BTreeMap::new();

        collect_snapshot_plugins(snapshot.nodes(), true, &mut by_plugin);
        for target in status.target() {
            by_plugin
                .entry(factory_plugin_id(target.factory()).to_owned())
                .or_default()
                .desired_count += 1;
        }
        for observed in status.observed() {
            let entry = by_plugin
                .entry(factory_plugin_id(observed.factory()).to_owned())
                .or_default();
            match observed.state() {
                ProfileInstanceState::Active => entry.active_count += 1,
                ProfileInstanceState::Failed => entry.failed_count += 1,
                ProfileInstanceState::Loading | ProfileInstanceState::Unloading => {
                    entry.loading_count += 1;
                }
                ProfileInstanceState::Pending(_) | ProfileInstanceState::Disposed => {}
            }
        }

        Self {
            profile_control_available: true,
            host_restart_required,
            node_runtime_active,
            by_plugin,
        }
    }

    fn is_plugin_active(&self, plugin_id: &str) -> bool {
        self.by_plugin
            .get(plugin_id)
            .is_some_and(|stats| stats.active_count > 0)
    }

    fn runtime_for(&self, feature_plugin_ids: &[&str], session_pinned_note: bool) -> RuntimeState {
        if !self.profile_control_available {
            return RuntimeState {
                desired_enabled: None,
                observed_state: ObservedState::Unknown,
                restart_required: false,
                session_pinned_note,
            };
        }
        if feature_plugin_ids.is_empty() {
            return RuntimeState {
                desired_enabled: None,
                observed_state: ObservedState::Absent,
                restart_required: false,
                session_pinned_note,
            };
        }

        let mut any_in_snapshot = false;
        let mut total_desired = 0usize;
        let mut total_active = 0usize;
        let mut active_distinct_plugins = 0usize;
        let mut any_failed = false;
        let mut any_loading = false;
        let mut item_restart_delta = false;

        for &plugin_id in feature_plugin_ids {
            let Some(stats) = self.by_plugin.get(plugin_id) else {
                continue;
            };
            any_in_snapshot |= stats.in_snapshot;
            total_desired += stats.desired_count;
            total_active += stats.active_count;
            if stats.active_count > 0 {
                active_distinct_plugins += 1;
            }
            any_failed |= stats.failed_count > 0;
            any_loading |= stats.loading_count > 0;
            if self.host_restart_required && (stats.effective_enabled != (stats.active_count > 0)) {
                item_restart_delta = true;
            }
        }

        let observed_state = if any_failed {
            ObservedState::Failed
        } else if any_loading {
            ObservedState::Loading
        } else if total_desired == 0 {
            if total_active > 0 {
                if active_distinct_plugins >= feature_plugin_ids.len() {
                    ObservedState::Active
                } else {
                    ObservedState::Partial
                }
            } else if any_in_snapshot {
                ObservedState::Disabled
            } else {
                ObservedState::Absent
            }
        } else if total_active >= total_desired {
            if feature_plugin_ids.len() > 1 && active_distinct_plugins < feature_plugin_ids.len() {
                ObservedState::Partial
            } else {
                ObservedState::Active
            }
        } else if total_active > 0 {
            ObservedState::Partial
        } else {
            ObservedState::Pending
        };

        RuntimeState {
            desired_enabled: Some(total_desired > 0),
            observed_state,
            restart_required: item_restart_delta,
            session_pinned_note,
        }
    }
}

fn factory_plugin_id(factory: &FactoryIdentity) -> &str {
    match factory {
        FactoryIdentity::Linked { plugin, .. } | FactoryIdentity::Native { plugin, .. } => {
            plugin.as_str()
        }
    }
}

fn collect_snapshot_plugins(
    nodes: &[SnapshotNode],
    parent_enabled: bool,
    by_plugin: &mut BTreeMap<String, PluginLiveStats>,
) {
    for node in nodes {
        let effective = parent_enabled && node.enabled();
        if let Some(plugin) = node.plugin() {
            let stats = by_plugin.entry(plugin.as_str().to_owned()).or_default();
            stats.in_snapshot = true;
            stats.effective_enabled |= effective;
        }
        collect_snapshot_plugins(node.children(), effective, by_plugin);
    }
}

fn read_source_and_packages(
    source: &source::Source,
    is_market_owner: bool,
    cancel: &CancellationToken,
) -> Result<(ProfileSourceState, PackageObservationOutcome), ApiError> {
    if cancel.is_cancelled() {
        return Err(ApiError::Unavailable);
    }
    let packages = observe_packages(source, is_market_owner);
    if cancel.is_cancelled() {
        return Err(ApiError::Unavailable);
    }
    let profile_state = open_profile_source(source);
    Ok((profile_state, packages))
}

fn observe_packages(source: &source::Source, is_market_owner: bool) -> PackageObservationOutcome {
    if !is_market_owner {
        return PackageObservationOutcome::OwnerOnly;
    }
    let pkg_names: Vec<&str> = PACKAGED_CAPABILITIES.iter().map(|spec| spec.id).collect();
    let packages_dir = source.catalog.paths().data().join("packages");
    match rsi_packages::PackageStore::observe_readonly(
        &packages_dir,
        &pkg_names,
        MAXIMUM_LEASED_DIGESTS,
    ) {
        Ok(observation) => PackageObservationOutcome::Observed(observation),
        Err(rsi_packages::Error::Busy) => {
            PackageObservationOutcome::Unavailable("package_store.busy")
        }
        Err(_) => PackageObservationOutcome::Unavailable("package_store.unreadable"),
    }
}

fn open_profile_source(source: &source::Source) -> ProfileSourceState {
    let Some(profile_id) = source.composition.selected_profile.as_ref() else {
        return ProfileSourceState::BuiltInReadOnly;
    };
    let root = match source.root() {
        Ok(Some(root)) => root,
        Ok(None) => return ProfileSourceState::NoUserRoot,
        Err(_) => return ProfileSourceState::Unreadable,
    };
    let Ok(comp) = source.composition() else {
        return ProfileSourceState::Unreadable;
    };
    let Ok(host) = comp.preview_service(source.local_api.as_deref()) else {
        return ProfileSourceState::Unreadable;
    };
    let inspect_plugins = [NODE_RUNTIME_PLUGIN_ID, PROGRAM_RUNTIME_PLUGIN_ID];
    let Ok(writable) =
        source
            .catalog
            .open_writable_host_source(&host, profile_id, &inspect_plugins)
    else {
        return ProfileSourceState::Unreadable;
    };
    let leaves = LeafCandidates::extract(writable.snapshot.nodes());
    ProfileSourceState::Writable(Box::new(WritableProfileContext {
        root,
        profile_id: profile_id.as_str().to_owned(),
        host,
        source: writable,
        leaves,
    }))
}

struct AuthorizedPrepTask {
    plugin_id: &'static str,
    target: wire::Target,
    proposed_enabled: bool,
}

enum LeafPrepOutcome {
    Unauthorized(wire::Target, bool),
    ScopeUnavailable(wire::Target, bool),
    Prepared {
        target: wire::Target,
        proposed_enabled: bool,
        result: DryToggleResult,
    },
}

struct RuntimeConfigDiagnosis {
    node_mode: NodeConfigMode,
    program_mode: ProgramConfigMode,
}

fn classify_node_config(config: Option<&rsi_meta::ConfigValue>) -> NodeConfigMode {
    let Some(value) = config else {
        return NodeConfigMode::Unknown;
    };
    match rsi_node_runtime::NodeRuntimeConfiguration::deserialize(value) {
        Ok(cfg) if cfg.validate().is_ok() => NodeConfigMode::Valid,
        _ => NodeConfigMode::MissingOrInvalid,
    }
}

fn classify_program_config(config: Option<&rsi_meta::ConfigValue>) -> ProgramConfigMode {
    let Some(value) = config else {
        return ProgramConfigMode::Unknown;
    };
    match rsi_agent_program::ProgramRuntimeSource::deserialize(value) {
        Ok(rsi_agent_program::ProgramRuntimeSource::Auto) => ProgramConfigMode::Standalone,
        Ok(rsi_agent_program::ProgramRuntimeSource::Direct(cfg)) if cfg.validate().is_ok() => {
            ProgramConfigMode::Standalone
        }
        Ok(rsi_agent_program::ProgramRuntimeSource::Shared {
            shared_node_runtime: true,
        }) => ProgramConfigMode::Shared,
        _ => ProgramConfigMode::MissingOrInvalid,
    }
}

fn inspect_config_for(
    ctx: &WritableProfileContext,
    plugin_id: &'static str,
    prep: Option<&LeafPrepOutcome>,
) -> Option<rsi_meta::ConfigValue> {
    let leaf = ctx.leaves.get(plugin_id)?;
    if let Some(cfg) = ctx.source.enabled_configs.get(&leaf.leaf_id) {
        return Some(cfg.clone());
    }
    if let Some(LeafPrepOutcome::Prepared { result, .. }) = prep {
        match result {
            DryToggleResult::Ready { inspected_config }
            | DryToggleResult::PreparationFailed {
                inspected_config, ..
            } => {
                if inspected_config.is_some() {
                    return inspected_config.clone();
                }
            }
            DryToggleResult::DisabledAncestor
            | DryToggleResult::Conflict
            | DryToggleResult::SourceUnavailable => {}
        }
    }
    if !leaf.enabled {
        return ctx
            .source
            .inspect_disabled_leaf_config(&ctx.host, &leaf.leaf_id);
    }
    None
}

fn build_package_state(
    observation: Option<&rsi_packages::PackageObservation>,
    name: &str,
) -> PackageState {
    let selection = observation.and_then(|obs| obs.selected.get(name));
    let selected_digest = selection.map(|sel| sel.digest.clone());
    let provenance = selection.map(|sel| match &sel.provenance {
        rsi_packages::Provenance::Local => PackageProvenance::Local,
        rsi_packages::Provenance::Signed {
            repository,
            sequence,
            ..
        } => PackageProvenance::Signed {
            repository: repository.clone(),
            sequence: sequence.to_string(),
        },
    });
    let leased_digests = observation
        .and_then(|obs| obs.leased.get(name))
        .cloned()
        .unwrap_or_default();
    let leased_digests_truncated =
        observation.is_some_and(|obs| obs.leased_truncated.contains(name));
    let stale_lease_present = leased_digests
        .iter()
        .any(|leased| selected_digest.as_deref() != Some(leased.as_str()));
    PackageState {
        name: name.to_owned(),
        selected_digest,
        provenance,
        leased_digests,
        leased_digests_truncated,
        stale_lease_present,
    }
}

fn packaged_unavailable_parts(
    status: ConfigurationStatus,
    editable_leaf_mode: EditableLeafMode,
    reason: &str,
    next_action: NextAction,
    guidance_steps: Vec<String>,
    observed_state: ObservedState,
) -> (Option<PackageState>, ConfigurationReadiness, RuntimeState) {
    (
        None,
        ConfigurationReadiness {
            status,
            editable_leaf_mode,
            target: None,
            proposed_enabled: None,
            blocking_reasons: vec![reason.to_owned()],
            next_action,
            guidance_steps,
        },
        RuntimeState {
            desired_enabled: None,
            observed_state,
            restart_required: false,
            session_pinned_note: false,
        },
    )
}

fn packaged_observed_parts(
    spec: &PackageCapabilitySpec,
    observation: Option<&rsi_packages::PackageObservation>,
) -> (Option<PackageState>, ConfigurationReadiness, RuntimeState) {
    let pkg = build_package_state(observation, spec.id);
    let mut steps = Vec::new();
    if pkg.selected_digest.is_none() {
        steps.push(format!("install_package_cli:{}", spec.id));
    }
    if pkg.stale_lease_present {
        steps.push(format!("stale_package_lease:{}", spec.id));
    }
    let observed_state = if pkg.selected_digest.is_none() && pkg.leased_digests.is_empty() {
        ObservedState::Absent
    } else {
        ObservedState::Unknown
    };
    let runtime = RuntimeState {
        desired_enabled: Some(pkg.selected_digest.is_some()),
        observed_state,
        restart_required: false,
        session_pinned_note: false,
    };
    let config = ConfigurationReadiness {
        status: ConfigurationStatus::Guided,
        editable_leaf_mode: EditableLeafMode::PackageOnly,
        target: None,
        proposed_enabled: None,
        blocking_reasons: vec![],
        next_action: NextAction::ManagePackage,
        guidance_steps: steps,
    };
    (Some(pkg), config, runtime)
}

fn build_packaged_item(
    spec: &PackageCapabilitySpec,
    packages: &PackageObservationOutcome,
) -> EnhancementItem {
    let (pkg_state, configuration, runtime) = if !spec.platform_supported {
        packaged_unavailable_parts(
            ConfigurationStatus::Unsupported,
            EditableLeafMode::None,
            "platform.unsupported",
            NextAction::None,
            vec![],
            ObservedState::Absent,
        )
    } else if !spec.compiled {
        packaged_unavailable_parts(
            ConfigurationStatus::Blocked,
            EditableLeafMode::None,
            "edition.not_compiled",
            NextAction::UpgradeToFull,
            vec![
                "rebuild_full_edition".into(),
                format!("install_package_cli:{}", spec.id),
            ],
            ObservedState::Absent,
        )
    } else {
        match packages {
            PackageObservationOutcome::OwnerOnly => packaged_unavailable_parts(
                ConfigurationStatus::Blocked,
                EditableLeafMode::PackageOnly,
                "package_market.owner_only",
                NextAction::None,
                vec![format!("install_package_cli:{}", spec.id)],
                ObservedState::Unknown,
            ),
            PackageObservationOutcome::Unavailable(reason) => packaged_unavailable_parts(
                ConfigurationStatus::Blocked,
                EditableLeafMode::PackageOnly,
                reason,
                NextAction::None,
                vec![],
                ObservedState::Unknown,
            ),
            PackageObservationOutcome::Observed(observation) => {
                packaged_observed_parts(spec, observation.as_ref())
            }
        }
    };

    EnhancementItem {
        id: spec.id.into(),
        category: EnhancementCategory::Package,
        availability: HostAvailability {
            compiled: spec.compiled,
            platform_supported: spec.platform_supported,
            requires_node_runtime: false,
            missing_runtime_config: false,
        },
        package: pkg_state,
        configuration,
        runtime,
    }
}

fn single_leaf_box(
    status: ConfigurationStatus,
    target: Option<wire::Target>,
    proposed_enabled: Option<bool>,
    blocking_reasons: Vec<String>,
    next_action: NextAction,
    guidance_steps: Vec<String>,
) -> ConfigurationReadiness {
    ConfigurationReadiness {
        status,
        editable_leaf_mode: EditableLeafMode::SingleLeaf,
        target,
        proposed_enabled,
        blocking_reasons,
        next_action,
        guidance_steps,
    }
}

fn single_leaf_prepared_readiness(
    target: &wire::Target,
    proposed_enabled: bool,
    result: &DryToggleResult,
    plugin_id: &'static str,
    requires_node_config: bool,
    guidance_steps: Vec<String>,
) -> ConfigurationReadiness {
    let t = Some(target.clone());
    let p = Some(proposed_enabled);
    match result {
        DryToggleResult::Ready { .. } => single_leaf_box(
            ConfigurationStatus::Ready,
            t,
            p,
            vec![],
            NextAction::PreviewLeafEdit,
            guidance_steps,
        ),
        DryToggleResult::DisabledAncestor => single_leaf_box(
            ConfigurationStatus::Blocked,
            t,
            p,
            vec!["leaf.disabled_ancestor".into()],
            NextAction::FollowGuidedSteps,
            guidance_steps,
        ),
        DryToggleResult::PreparationFailed {
            failed_plugin_id, ..
        } => {
            let is_own_node_failure = requires_node_config
                && proposed_enabled
                && failed_plugin_id.as_deref() == Some(plugin_id);
            let mut reasons = Vec::new();
            let next_action = if is_own_node_failure {
                reasons.push("runtime.missing_node_config".into());
                NextAction::ConfigureNodeRuntime
            } else {
                NextAction::FollowGuidedSteps
            };
            reasons.push("leaf.preparation_failed".into());
            single_leaf_box(
                ConfigurationStatus::Blocked,
                t,
                p,
                reasons,
                next_action,
                guidance_steps,
            )
        }
        DryToggleResult::Conflict => single_leaf_box(
            ConfigurationStatus::Blocked,
            t,
            p,
            vec!["profile.conflict".into()],
            NextAction::FollowGuidedSteps,
            guidance_steps,
        ),
        DryToggleResult::SourceUnavailable => single_leaf_box(
            ConfigurationStatus::Blocked,
            t,
            p,
            vec!["leaf.source_unavailable".into()],
            NextAction::FollowGuidedSteps,
            guidance_steps,
        ),
    }
}

fn single_leaf_readiness(
    profile_state: &ProfileSourceState,
    prep: Option<&LeafPrepOutcome>,
    plugin_id: &'static str,
    requires_node_config: bool,
    missing_runtime_config: bool,
    guidance_steps: Vec<String>,
) -> ConfigurationReadiness {
    if !profile_state.is_writable() {
        return single_leaf_box(
            ConfigurationStatus::Blocked,
            None,
            None,
            vec![profile_state.blocking_reason().into()],
            profile_state.blocked_next_action(),
            guidance_steps,
        );
    }
    let Some(outcome) = prep else {
        return single_leaf_box(
            ConfigurationStatus::Guided,
            None,
            None,
            vec!["leaf.not_in_profile".into()],
            NextAction::FollowGuidedSteps,
            guidance_steps,
        );
    };

    match outcome {
        LeafPrepOutcome::Unauthorized(target, proposed_enabled) => {
            let mut reasons = vec!["auth.missing_grant".into()];
            if requires_node_config && *proposed_enabled && missing_runtime_config {
                reasons.push("runtime.missing_node_config".into());
            }
            single_leaf_box(
                ConfigurationStatus::Blocked,
                Some(target.clone()),
                Some(*proposed_enabled),
                reasons,
                NextAction::RequestGrant,
                guidance_steps,
            )
        }
        LeafPrepOutcome::ScopeUnavailable(target, proposed_enabled) => single_leaf_box(
            ConfigurationStatus::Blocked,
            Some(target.clone()),
            Some(*proposed_enabled),
            vec!["leaf.source_unavailable".into()],
            NextAction::FollowGuidedSteps,
            guidance_steps,
        ),
        LeafPrepOutcome::Prepared {
            target,
            proposed_enabled,
            result,
        } => single_leaf_prepared_readiness(
            target,
            *proposed_enabled,
            result,
            plugin_id,
            requires_node_config,
            guidance_steps,
        ),
    }
}

fn multi_step_readiness(
    profile_state: &ProfileSourceState,
    guidance: MultiStepGuidance,
) -> ConfigurationReadiness {
    let mut steps = Vec::new();
    let (status, reasons, next_action) = match profile_state {
        ProfileSourceState::BuiltInReadOnly | ProfileSourceState::NoUserRoot => {
            steps.push("copy_writable_profile".into());
            (
                ConfigurationStatus::Guided,
                vec![profile_state.blocking_reason().into()],
                NextAction::CopyProfile,
            )
        }
        ProfileSourceState::Unreadable => (
            ConfigurationStatus::Blocked,
            vec!["leaf.source_unavailable".into()],
            NextAction::FollowGuidedSteps,
        ),
        ProfileSourceState::Writable(_) => (
            ConfigurationStatus::Guided,
            vec![],
            NextAction::FollowGuidedSteps,
        ),
    };
    match guidance {
        MultiStepGuidance::BrowserSessionLeaves => {
            steps.push("enable_leaf:session-browser".into());
            steps.push("enable_leaf:session-browser-ui".into());
            steps.push("restart_host_if_required".into());
        }
        MultiStepGuidance::LspLeaves => {
            steps.push("configure_lsp_leaves".into());
            steps.push("restart_host_if_required".into());
        }
    }
    ConfigurationReadiness {
        status,
        editable_leaf_mode: EditableLeafMode::MultiStep,
        target: None,
        proposed_enabled: None,
        blocking_reasons: reasons,
        next_action,
        guidance_steps: steps,
    }
}

fn node_guidance_steps(
    profile_state: &ProfileSourceState,
    proposed_enabled: Option<bool>,
    node_mode: NodeConfigMode,
) -> Vec<String> {
    let mut steps = Vec::new();
    if matches!(
        profile_state,
        ProfileSourceState::BuiltInReadOnly | ProfileSourceState::NoUserRoot
    ) {
        steps.push("copy_writable_profile".into());
    }
    if proposed_enabled != Some(false) && node_mode != NodeConfigMode::Valid {
        steps.push("configure_node_runtime_path".into());
    }
    steps
}

fn program_guidance_steps(
    profile_state: &ProfileSourceState,
    proposed_enabled: Option<bool>,
    diagnosis: &RuntimeConfigDiagnosis,
    node_runtime: &RuntimeState,
    live: &LiveHostStatus,
) -> Vec<String> {
    if proposed_enabled == Some(false) {
        return vec!["restart_host_if_required".into()];
    }
    let mut steps = Vec::new();
    if matches!(
        profile_state,
        ProfileSourceState::BuiltInReadOnly | ProfileSourceState::NoUserRoot
    ) {
        steps.push("copy_writable_profile".into());
    }
    match diagnosis.program_mode {
        ProgramConfigMode::Standalone => {}
        ProgramConfigMode::Shared => {
            if !live.node_runtime_active {
                if node_runtime.observed_state == ObservedState::Failed {
                    steps.push("inspect_node_runtime_failure".into());
                } else if node_runtime.restart_required
                    || matches!(
                        node_runtime.observed_state,
                        ObservedState::Pending | ObservedState::Loading
                    )
                {
                    steps.push("restart_host_if_required".into());
                } else if diagnosis.node_mode == NodeConfigMode::Valid {
                    steps.push("enable_leaf:node-runtime".into());
                } else {
                    steps.push("configure_node_runtime_path".into());
                    steps.push("enable_leaf:node-runtime".into());
                }
            }
        }
        ProgramConfigMode::MissingOrInvalid | ProgramConfigMode::Unknown => {
            steps.push("configure_program_node_mode".into());
        }
    }
    steps.push("select_preset:ptc".into());
    steps.push("restart_host_if_required".into());
    steps
}

fn builtin_single_leaf_steps(
    spec: &EnhancementSpec,
    profile_state: &ProfileSourceState,
    proposed_enabled: Option<bool>,
    diagnosis: &RuntimeConfigDiagnosis,
    node_runtime: &RuntimeState,
    live: &LiveHostStatus,
) -> Vec<String> {
    if spec.requires_node_runtime {
        return program_guidance_steps(
            profile_state,
            proposed_enabled,
            diagnosis,
            node_runtime,
            live,
        );
    }
    let mut steps = Vec::new();
    if matches!(
        profile_state,
        ProfileSourceState::BuiltInReadOnly | ProfileSourceState::NoUserRoot
    ) {
        steps.push("copy_writable_profile".into());
    }
    if proposed_enabled != Some(false) {
        if let Some(preset) = spec.preset_id {
            steps.push(format!("select_preset:{preset}"));
        }
        if let Some(pkg) = spec.companion_package {
            steps.push(format!("install_package_cli:{pkg}"));
        }
    }
    steps.push("restart_host_if_required".into());
    steps
}

fn program_missing_runtime_config(
    diagnosis: &RuntimeConfigDiagnosis,
    node_runtime: &RuntimeState,
    live: &LiveHostStatus,
) -> bool {
    if live.is_plugin_active(PROGRAM_RUNTIME_PLUGIN_ID) {
        return false;
    }
    match diagnosis.program_mode {
        ProgramConfigMode::Standalone => false,
        ProgramConfigMode::Shared => {
            !(live.node_runtime_active
                || node_runtime.observed_state == ObservedState::Failed
                || node_runtime.restart_required
                || matches!(
                    node_runtime.observed_state,
                    ObservedState::Pending | ObservedState::Loading
                )
                || diagnosis.node_mode == NodeConfigMode::Valid)
        }
        ProgramConfigMode::MissingOrInvalid | ProgramConfigMode::Unknown => true,
    }
}

fn proposed_enabled_for(prep: Option<&LeafPrepOutcome>) -> Option<bool> {
    match prep {
        Some(
            LeafPrepOutcome::Unauthorized(_, enabled)
            | LeafPrepOutcome::ScopeUnavailable(_, enabled)
            | LeafPrepOutcome::Prepared {
                proposed_enabled: enabled,
                ..
            },
        ) => Some(*enabled),
        None => None,
    }
}

fn build_builtin_item(
    spec: &EnhancementSpec,
    profile_state: &ProfileSourceState,
    preps: &BTreeMap<&'static str, LeafPrepOutcome>,
    diagnosis: &RuntimeConfigDiagnosis,
    node_runtime: &RuntimeState,
    live: &LiveHostStatus,
    switches: (Option<&dyn rsi_settings_protocol::Settings>, bool),
) -> EnhancementItem {
    let mut runtime = None;
    let missing_runtime_config = spec.requires_node_runtime
        && spec.compiled
        && program_missing_runtime_config(diagnosis, node_runtime, live);
    let session_pinned_note =
        spec.preset_id.is_some() || matches!(spec.edit_mode, EnhancementEditMode::AgentPreset);
    let configuration = if !spec.platform_supported {
        ConfigurationReadiness {
            status: ConfigurationStatus::Unsupported,
            editable_leaf_mode: EditableLeafMode::None,
            target: None,
            proposed_enabled: None,
            blocking_reasons: vec!["platform.unsupported".into()],
            next_action: NextAction::None,
            guidance_steps: vec![],
        }
    } else if !spec.compiled {
        ConfigurationReadiness {
            status: ConfigurationStatus::Blocked,
            editable_leaf_mode: EditableLeafMode::None,
            target: None,
            proposed_enabled: None,
            blocking_reasons: vec!["edition.not_compiled".into()],
            next_action: NextAction::UpgradeToFull,
            guidance_steps: vec!["rebuild_full_edition".into()],
        }
    } else {
        match spec.edit_mode {
            EnhancementEditMode::SingleLeaf { plugin_id, .. } => {
                let prep = preps.get(plugin_id);
                let steps = builtin_single_leaf_steps(
                    spec,
                    profile_state,
                    proposed_enabled_for(prep),
                    diagnosis,
                    node_runtime,
                    live,
                );
                single_leaf_readiness(
                    profile_state,
                    prep,
                    plugin_id,
                    spec.requires_node_runtime,
                    missing_runtime_config,
                    steps,
                )
            }
            EnhancementEditMode::MultiStep(guidance) => {
                multi_step_readiness(profile_state, guidance)
            }
            EnhancementEditMode::LiveSetting { namespace, field } => {
                let (settings, owner) = switches;
                let enabled = settings
                    .and_then(|service| service.scope(namespace).ok())
                    .and_then(|scope| scope.get().ok())
                    .and_then(|snapshot| snapshot.value[field].as_bool());
                let editable = enabled.is_some() && owner;
                runtime = Some(RuntimeState {
                    desired_enabled: enabled,
                    observed_state: match enabled {
                        Some(true) => ObservedState::Active,
                        Some(false) => ObservedState::Disabled,
                        None => ObservedState::Absent,
                    },
                    restart_required: false,
                    session_pinned_note: false,
                });
                ConfigurationReadiness {
                    status: if editable {
                        ConfigurationStatus::Guided
                    } else {
                        ConfigurationStatus::Blocked
                    },
                    editable_leaf_mode: EditableLeafMode::LiveSetting,
                    target: None,
                    proposed_enabled: None,
                    blocking_reasons: if !owner {
                        vec!["auth.owner_only".into()]
                    } else if enabled.is_none() {
                        vec!["settings.unavailable".into()]
                    } else {
                        vec![]
                    },
                    next_action: if editable {
                        NextAction::OpenSettings
                    } else {
                        NextAction::None
                    },
                    guidance_steps: vec![],
                }
            }
            EnhancementEditMode::AgentPreset => ConfigurationReadiness {
                status: ConfigurationStatus::Guided,
                editable_leaf_mode: EditableLeafMode::AgentPreset,
                target: None,
                proposed_enabled: None,
                blocking_reasons: vec![],
                next_action: NextAction::FollowGuidedSteps,
                guidance_steps: vec!["configure_extension_agent_preset".into()],
            },
        }
    };

    EnhancementItem {
        id: spec.id.into(),
        category: EnhancementCategory::Builtin,
        availability: HostAvailability {
            compiled: spec.compiled,
            platform_supported: spec.platform_supported,
            requires_node_runtime: spec.requires_node_runtime,
            missing_runtime_config,
        },
        package: None,
        configuration,
        runtime: runtime
            .unwrap_or_else(|| live.runtime_for(spec.feature_plugin_ids, session_pinned_note)),
    }
}

impl Manager {
    pub(super) async fn enhancements_catalog(
        &self,
        principal: Principal,
        is_market_owner: bool,
        cancel: CancellationToken,
    ) -> rsi_api_protocol::Result<EnhancementCatalog> {
        let live = LiveHostStatus::capture(&self.context);
        let source = self.source.clone();
        let phase1_cancel = cancel.clone();
        let (profile_state, packages) = self
            .context
            .runtime()
            .execution()
            .prepare(move || read_source_and_packages(&source, is_market_owner, &phase1_cancel))
            .await
            .map_err(|_| ApiError::Unavailable)??;

        let (profile_state, preps, diagnosis) = self
            .prepare_single_leaves(&principal, profile_state, cancel)
            .await?;

        let node_runtime = live.runtime_for(&[NODE_RUNTIME_PLUGIN_ID], false);
        let node_missing_config =
            !live.node_runtime_active && diagnosis.node_mode != NodeConfigMode::Valid;

        let mut items = Vec::with_capacity(1 + ENHANCEMENTS.len() + PACKAGED_CAPABILITIES.len());

        // 1. Shared Node.js runtime prerequisite (`rsi.node.runtime`).
        let node_prep = preps.get(NODE_RUNTIME_PLUGIN_ID);
        let node_steps = node_guidance_steps(
            &profile_state,
            proposed_enabled_for(node_prep),
            diagnosis.node_mode,
        );
        let node_config = single_leaf_readiness(
            &profile_state,
            node_prep,
            NODE_RUNTIME_PLUGIN_ID,
            true,
            node_missing_config,
            node_steps,
        );
        items.push(EnhancementItem {
            id: NODE_RUNTIME_LEAF.into(),
            category: EnhancementCategory::Runtime,
            availability: HostAvailability {
                compiled: true,
                platform_supported: true,
                requires_node_runtime: true,
                missing_runtime_config: node_missing_config,
            },
            package: None,
            configuration: node_config,
            runtime: node_runtime.clone(),
        });

        // 2. Official built-in enhancements from `composition::manifest::ENHANCEMENTS`.
        let settings = self
            .context
            .lookup_local::<rsi_settings_protocol::SettingsContract>();
        for spec in ENHANCEMENTS {
            items.push(build_builtin_item(
                spec,
                &profile_state,
                &preps,
                &diagnosis,
                &node_runtime,
                &live,
                (settings.as_deref(), is_market_owner),
            ));
        }

        // 3. Independently packaged capabilities from `composition::manifest::PACKAGED_CAPABILITIES`.
        for spec in PACKAGED_CAPABILITIES {
            items.push(build_packaged_item(spec, &packages));
        }

        let (package_authority, package_unavailable_reason) = match packages {
            PackageObservationOutcome::OwnerOnly => (PackageAuthorityAccess::OwnerOnly, None),
            PackageObservationOutcome::Unavailable(reason) => {
                (PackageAuthorityAccess::Unavailable, Some(reason.to_owned()))
            }
            PackageObservationOutcome::Observed(_) => (PackageAuthorityAccess::Owner, None),
        };

        let catalog = EnhancementCatalog {
            host_epoch: self.epoch.clone(),
            edition: match BuildEdition::CURRENT {
                BuildEdition::Core => HostEdition::Core,
                BuildEdition::Full => HostEdition::Full,
            },
            compiled_capabilities: COMPILED_CAPABILITIES
                .iter()
                .map(|cap| (*cap).to_owned())
                .collect(),
            selected_profile: profile_state.selected_profile(),
            profile_writable: profile_state.is_writable(),
            package_authority,
            package_unavailable_reason,
            restart_required: live.host_restart_required,
            items,
        };
        debug_assert_eq!(catalog.validate(&self.epoch), Ok(()));
        Ok(catalog)
    }

    async fn prepare_single_leaves(
        &self,
        principal: &Principal,
        profile_state: ProfileSourceState,
        cancel: CancellationToken,
    ) -> rsi_api_protocol::Result<(
        ProfileSourceState,
        BTreeMap<&'static str, LeafPrepOutcome>,
        RuntimeConfigDiagnosis,
    )> {
        let ProfileSourceState::Writable(ctx) = profile_state else {
            return Ok((
                profile_state,
                BTreeMap::new(),
                RuntimeConfigDiagnosis {
                    node_mode: NodeConfigMode::Unknown,
                    program_mode: ProgramConfigMode::Unknown,
                },
            ));
        };

        let mut preps = BTreeMap::new();
        let mut authorized = Vec::new();
        let mut scope_tokens = Vec::new();

        for (_, plugin_id) in single_leaf_targets() {
            if cancel.is_cancelled() {
                return Err(ApiError::Unavailable);
            }
            let Some(leaf) = ctx.leaves.get(plugin_id) else {
                continue;
            };
            let target = wire::Target {
                root: ctx.root.clone(),
                profile: ctx.profile_id.clone(),
                leaf: leaf.leaf_id.clone(),
            };
            let proposed_enabled = !leaf.enabled;
            let operation = if proposed_enabled {
                wire::ChangeKind::Enable
            } else {
                wire::ChangeKind::Disable
            };
            match self.scope(principal, &target, operation)? {
                Ok(token) => {
                    scope_tokens.push(token);
                    authorized.push(AuthorizedPrepTask {
                        plugin_id,
                        target,
                        proposed_enabled,
                    });
                }
                Err(Failure::Unauthorized) => {
                    preps.insert(
                        plugin_id,
                        LeafPrepOutcome::Unauthorized(target, proposed_enabled),
                    );
                }
                Err(_) => {
                    preps.insert(
                        plugin_id,
                        LeafPrepOutcome::ScopeUnavailable(target, proposed_enabled),
                    );
                }
            }
        }

        let runtime = self.context.runtime().clone();
        let (ctx, preps, diagnosis) = self
            .context
            .runtime()
            .execution()
            .prepare(move || run_dry_prep_batch(ctx, &runtime, authorized, preps, &cancel))
            .await
            .map_err(|_| ApiError::Unavailable)??;
        drop(scope_tokens);

        Ok((ProfileSourceState::Writable(ctx), preps, diagnosis))
    }
}

fn run_dry_prep_batch(
    ctx: Box<WritableProfileContext>,
    runtime: &rsi_meta::Runtime,
    authorized: Vec<AuthorizedPrepTask>,
    mut preps: BTreeMap<&'static str, LeafPrepOutcome>,
    cancel: &CancellationToken,
) -> rsi_api_protocol::Result<(
    Box<WritableProfileContext>,
    BTreeMap<&'static str, LeafPrepOutcome>,
    RuntimeConfigDiagnosis,
)> {
    for task in authorized {
        if cancel.is_cancelled() {
            return Err(ApiError::Unavailable);
        }
        let result = ctx.source.dry_prepare_toggle(
            &ctx.host,
            runtime,
            &task.target.leaf,
            task.proposed_enabled,
        );
        preps.insert(
            task.plugin_id,
            LeafPrepOutcome::Prepared {
                target: task.target,
                proposed_enabled: task.proposed_enabled,
                result,
            },
        );
    }
    if cancel.is_cancelled() {
        return Err(ApiError::Unavailable);
    }
    let node_cfg = inspect_config_for(
        &ctx,
        NODE_RUNTIME_PLUGIN_ID,
        preps.get(NODE_RUNTIME_PLUGIN_ID),
    );
    let program_cfg = inspect_config_for(
        &ctx,
        PROGRAM_RUNTIME_PLUGIN_ID,
        preps.get(PROGRAM_RUNTIME_PLUGIN_ID),
    );
    let diagnosis = RuntimeConfigDiagnosis {
        node_mode: classify_node_config(node_cfg.as_ref()),
        program_mode: classify_program_config(program_cfg.as_ref()),
    };
    Ok((ctx, preps, diagnosis))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_host_status_handles_missing_control_partial_browser_and_scoped_restart() {
        let missing = LiveHostStatus {
            profile_control_available: false,
            host_restart_required: false,
            node_runtime_active: false,
            by_plugin: BTreeMap::new(),
        };
        let rt = missing.runtime_for(&["rsi.browser.session", "rsi.browser.ui"], false);
        assert_eq!(rt.observed_state, ObservedState::Unknown);
        assert_eq!(rt.desired_enabled, None);

        // Pool-only active while session + ui disabled -> Disabled (NOT Active).
        let mut by_plugin = BTreeMap::new();
        by_plugin.insert(
            "rsi.browser.runtime-pool".into(),
            PluginLiveStats {
                in_snapshot: true,
                effective_enabled: true,
                desired_count: 1,
                active_count: 1,
                failed_count: 0,
                loading_count: 0,
            },
        );
        by_plugin.insert(
            "rsi.browser.session".into(),
            PluginLiveStats {
                in_snapshot: true,
                effective_enabled: false,
                desired_count: 0,
                active_count: 0,
                failed_count: 0,
                loading_count: 0,
            },
        );
        by_plugin.insert(
            "rsi.browser.ui".into(),
            PluginLiveStats {
                in_snapshot: true,
                effective_enabled: false,
                desired_count: 0,
                active_count: 0,
                failed_count: 0,
                loading_count: 0,
            },
        );
        // Unrelated restart delta on `rsi.deploy-check` only.
        by_plugin.insert(
            "rsi.deploy-check".into(),
            PluginLiveStats {
                in_snapshot: true,
                effective_enabled: true,
                desired_count: 1,
                active_count: 0,
                failed_count: 0,
                loading_count: 0,
            },
        );
        let mut live = LiveHostStatus {
            profile_control_available: true,
            host_restart_required: true,
            node_runtime_active: false,
            by_plugin,
        };
        let pool_only = live.runtime_for(&["rsi.browser.session", "rsi.browser.ui"], false);
        assert_eq!(pool_only.observed_state, ObservedState::Disabled);
        assert!(!pool_only.restart_required);
        let dc = live.runtime_for(&["rsi.deploy-check"], false);
        assert!(dc.restart_required);

        // Enable ONE browser leaf (`rsi.browser.session` active, `rsi.browser.ui` disabled) -> Partial.
        let session = live.by_plugin.get_mut("rsi.browser.session").unwrap();
        session.effective_enabled = true;
        session.desired_count = 1;
        session.active_count = 1;
        let partial = live.runtime_for(&["rsi.browser.session", "rsi.browser.ui"], false);
        assert_eq!(partial.observed_state, ObservedState::Partial);
        assert!(!partial.restart_required);

        // Enable BOTH browser leaves -> Active.
        let ui = live.by_plugin.get_mut("rsi.browser.ui").unwrap();
        ui.effective_enabled = true;
        ui.desired_count = 1;
        ui.active_count = 1;
        let active = live.runtime_for(&["rsi.browser.session", "rsi.browser.ui"], false);
        assert_eq!(active.observed_state, ObservedState::Active);
        assert!(!active.restart_required);
    }
}
