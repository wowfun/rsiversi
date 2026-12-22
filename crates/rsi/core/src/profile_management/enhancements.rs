//! Read-only official enhancements catalog (`enhancements/catalog/1`).
//!
//! Strictly aggregates live Host authority without re-deriving parallel
//! permission rules or retaining a secondary lifecycle cache:
//! - Host availability comes directly from `composition::manifest`.
//! - Package selection & running generation use `PackageMarket`'s exact
//!   managed-slot owner fence (`owns_managed_slot(LOCAL_WEB_SLOT, origin)`).
//! - Single-leaf readiness delegates directly to `Manager::scope` and
//!   `Source::with_edit` so `Ready` implies `profile-leaves/preview/4` succeeds.

use super::{Failure, Manager, Principal, source, wire};
use crate::composition::manifest::{BuildEdition, COMPILED_CAPABILITIES, ENHANCEMENTS};
use rsi_api_protocol::ApiError;
use rsi_configuration_api::enhancements::{
    ConfigurationReadiness, ConfigurationStatus, EditableLeafMode, EnhancementCatalog,
    EnhancementCategory, EnhancementItem, HostAvailability, HostEdition, NextAction, ObservedState,
    PackageAuthorityAccess, PackageProvenance, PackageState, RuntimeState,
};
use rsi_meta_profile::{ProfileControlContract, ProfileHealth, ProfileInstanceState};
use std::collections::BTreeMap;

struct LeafRecord {
    leaf_id: String,
    enabled: bool,
}

struct SnapshotIndex {
    root: Option<String>,
    root_error: bool,
    selected_profile: Option<String>,
    by_leaf: BTreeMap<String, LeafRecord>,
    by_plugin: BTreeMap<String, Vec<String>>,
    snapshot_error: bool,
}

impl SnapshotIndex {
    fn find_leaf(&self, preferred_leaf: &str, plugin_id: &str) -> Option<&LeafRecord> {
        if let Some(found) = self.by_leaf.get(preferred_leaf) {
            return Some(found);
        }
        let matching = self.by_plugin.get(plugin_id)?;
        if matching.len() == 1 {
            return self.by_leaf.get(&matching[0]);
        }
        None
    }
}

struct PackageOverview {
    resolution: Option<rsi_packages::Resolution>,
    active_leases: BTreeMap<String, Vec<String>>,
}

struct LiveHostStatus {
    desired_instances: BTreeMap<String, bool>,
    observed_states: BTreeMap<String, ProfileInstanceState>,
    host_restart_required: bool,
    node_runtime_active: bool,
}

impl LiveHostStatus {
    fn capture(context: &rsi_meta::Context) -> Self {
        let node_runtime_active = context
            .lookup_local::<rsi_node_runtime::NodeRuntimeContract>()
            .is_some();
        let Some(control) = context.lookup_local::<ProfileControlContract>() else {
            return Self {
                desired_instances: BTreeMap::new(),
                observed_states: BTreeMap::new(),
                host_restart_required: false,
                node_runtime_active,
            };
        };
        let status = control.status();
        let host_restart_required = matches!(status.health(), ProfileHealth::RestartRequired);
        let mut desired_instances = BTreeMap::new();
        for target in status.target() {
            desired_instances.insert(target.id().as_str().to_owned(), true);
        }
        let mut observed_states = BTreeMap::new();
        for observed in status.observed() {
            observed_states.insert(
                observed.id().as_str().to_owned(),
                observed.state().clone(),
            );
        }
        Self {
            desired_instances,
            observed_states,
            host_restart_required,
            node_runtime_active,
        }
    }

    fn runtime_for(&self, instance_ids: &[&str], session_pinned_note: bool) -> RuntimeState {
        if instance_ids.is_empty() {
            return RuntimeState {
                desired_enabled: None,
                observed_state: ObservedState::Absent,
                restart_required: self.host_restart_required,
                session_pinned_note,
            };
        }
        let any_desired = instance_ids
            .iter()
            .any(|id| self.desired_instances.contains_key(*id));
        let desired_ids: Vec<&str> = instance_ids
            .iter()
            .copied()
            .filter(|id| self.desired_instances.contains_key(*id))
            .collect();
        let mut any_failed = false;
        let mut any_loading = false;
        let mut any_active = false;
        let mut all_desired_active = !desired_ids.is_empty();
        for id in instance_ids {
            match self.observed_states.get(*id) {
                Some(ProfileInstanceState::Failed) => {
                    any_failed = true;
                    all_desired_active = false;
                }
                Some(ProfileInstanceState::Loading | ProfileInstanceState::Unloading) => {
                    any_loading = true;
                    all_desired_active = false;
                }
                Some(ProfileInstanceState::Active) => {
                    any_active = true;
                }
                Some(ProfileInstanceState::Pending(_) | ProfileInstanceState::Disposed) | None => {
                    if self.desired_instances.contains_key(*id) {
                        all_desired_active = false;
                    }
                }
            }
        }
        let observed_state = if any_failed {
            ObservedState::Failed
        } else if any_loading {
            ObservedState::Loading
        } else if all_desired_active || (!any_desired && any_active) {
            ObservedState::Active
        } else if any_desired {
            ObservedState::Pending
        } else {
            ObservedState::Disabled
        };
        RuntimeState {
            desired_enabled: Some(any_desired),
            observed_state,
            restart_required: self.host_restart_required,
            session_pinned_note,
        }
    }
}

fn read_snapshot_and_packages(
    source: &source::Source,
    is_market_owner: bool,
) -> (SnapshotIndex, PackageOverview) {
    let (root, root_error) = match source.root() {
        Ok(root) => (root, false),
        Err(_) => (None, true),
    };
    let selected_profile = source
        .composition
        .selected_profile
        .as_ref()
        .map(|id| id.as_str().to_owned());

    let mut by_leaf = BTreeMap::new();
    let mut by_plugin: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut snapshot_error = false;
    if root.is_some()
        && let Some(profile_id) = source.composition.selected_profile.as_ref()
    {
        match source
            .composition()
            .and_then(|comp| {
                comp.preview_service(source.local_api.as_deref())
                    .map_err(|_| Failure::Source)
            })
            .and_then(|host| {
                source
                    .catalog
                    .host_snapshot(&host, profile_id)
                    .map_err(|_| Failure::Source)
            }) {
            Ok(snapshot) => {
                let mut rows = Vec::new();
                source::leaves(snapshot.nodes(), true, "", &mut rows);
                for (node, _effective) in rows {
                    let leaf_id = node.id().to_owned();
                    let plugin_id = node
                        .plugin()
                        .expect("selected leaf")
                        .as_str()
                        .to_owned();
                    by_plugin
                        .entry(plugin_id)
                        .or_default()
                        .push(leaf_id.clone());
                    by_leaf.insert(
                        leaf_id.clone(),
                        LeafRecord {
                            leaf_id,
                            enabled: node.enabled(),
                        },
                    );
                }
            }
            Err(_) => {
                snapshot_error = true;
            }
        }
    }

    let packages = if is_market_owner {
        let packages_dir = source.catalog.paths().data().join("packages");
        match rsi_files_native_fs::open_absolute_directory_no_follow(&packages_dir) {
            Ok(_) => match rsi_packages::PackageStore::open(&packages_dir) {
                Ok(store) => PackageOverview {
                    resolution: store.resolution().ok(),
                    active_leases: store.active_leases_by_package().unwrap_or_default(),
                },
                Err(_) => PackageOverview {
                    resolution: None,
                    active_leases: BTreeMap::new(),
                },
            },
            Err(_) => PackageOverview {
                resolution: None,
                active_leases: BTreeMap::new(),
            },
        }
    } else {
        PackageOverview {
            resolution: None,
            active_leases: BTreeMap::new(),
        }
    };

    (
        SnapshotIndex {
            root,
            root_error,
            selected_profile,
            by_leaf,
            by_plugin,
            snapshot_error,
        },
        packages,
    )
}

fn package_state(overview: &PackageOverview, name: &str) -> PackageState {
    let selection = overview
        .resolution
        .as_ref()
        .and_then(|res| res.packages.get(name));
    let selected_digest = selection.map(|sel| sel.digest.clone());
    let provenance = selection.map(|sel| match &sel.provenance {
        rsi_packages::Provenance::Local => PackageProvenance::Local,
        rsi_packages::Provenance::Signed {
            repository,
            sequence,
            ..
        } => PackageProvenance::Signed {
            repository: repository.clone(),
            sequence: *sequence,
        },
    });
    let mut running_digests = overview
        .active_leases
        .get(name)
        .cloned()
        .unwrap_or_default();
    running_digests.truncate(rsi_configuration_api::enhancements::MAXIMUM_RUNNING_DIGESTS);
    let pending_restart = running_digests
        .iter()
        .any(|running| selected_digest.as_deref() != Some(running.as_str()));
    PackageState {
        name: name.to_owned(),
        selected_digest,
        provenance,
        running_digests,
        pending_restart,
    }
}

impl Manager {
    pub(super) async fn enhancements_catalog(
        &self,
        principal: Principal,
        is_market_owner: bool,
    ) -> rsi_api_protocol::Result<EnhancementCatalog> {
        let live = LiveHostStatus::capture(&self.context);
        let source = self.source.clone();
        let (index, packages) = self
            .context
            .runtime()
            .execution()
            .prepare(move || read_snapshot_and_packages(&source, is_market_owner))
            .await
            .map_err(|_| ApiError::Unavailable)?;

        let profile_writable = index.root.is_some() && index.selected_profile.is_some();
        let selected_profile = if profile_writable {
            index.selected_profile.clone()
        } else {
            None
        };

        let mut items = Vec::with_capacity(1 + ENHANCEMENTS.len() + 3);

        // 1. Optional shared Node.js runtime prerequisite (`rsi.node.runtime`).
        let node_config = self
            .evaluate_single_leaf(
                &principal,
                &index,
                "node-runtime",
                rsi_session_protocol::NODE_RUNTIME_PLUGIN_ID,
                true,
                !live.node_runtime_active,
                vec![
                    "copy_writable_profile".into(),
                    "configure_node_runtime_path".into(),
                ],
            )
            .await?;
        items.push(EnhancementItem {
            id: "node-runtime".into(),
            category: EnhancementCategory::Runtime,
            availability: HostAvailability {
                compiled: true,
                platform_supported: true,
                requires_node_runtime: true,
                missing_runtime_config: !live.node_runtime_active,
            },
            package: None,
            configuration: node_config,
            runtime: live.runtime_for(&["node-runtime"], false),
        });

        // 2. Official built-in enhancements from the single composition manifest.
        for spec in ENHANCEMENTS {
            let missing_runtime_config = spec.requires_node_runtime && !live.node_runtime_active;
            let session_pinned_note = spec.preset_id.is_some() || spec.id == "extension-agent";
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
                match spec.id {
                    "deploy-check" => {
                        self.evaluate_single_leaf(
                            &principal,
                            &index,
                            "deploy-check",
                            "rsi.deploy-check",
                            false,
                            false,
                            vec![
                                "enable_leaf:deploy-check".into(),
                                "select_preset:deploy-check".into(),
                                "restart_host_if_required".into(),
                            ],
                        )
                        .await?
                    }
                    "program" => {
                        self.evaluate_single_leaf(
                            &principal,
                            &index,
                            "program-runtime",
                            rsi_session_protocol::PROGRAM_RUNTIME_PLUGIN_ID,
                            true,
                            missing_runtime_config,
                            vec![
                                "configure_node_runtime_path".into(),
                                "enable_leaf:program-runtime".into(),
                                "select_preset:workflow".into(),
                                "restart_host_if_required".into(),
                            ],
                        )
                        .await?
                    }
                    "ssh" => {
                        self.evaluate_single_leaf(
                            &principal,
                            &index,
                            "rsi.ssh-targets",
                            "rsi.ssh-targets",
                            false,
                            false,
                            vec![
                                "enable_leaf:rsi.ssh-targets".into(),
                                "install_package_cli:ssh-helper".into(),
                                "restart_host_if_required".into(),
                            ],
                        )
                        .await?
                    }
                    "browser" => {
                        let mut reasons = Vec::new();
                        if !profile_writable {
                            reasons.push(profile_not_writable_reason(&index).into());
                        }
                        ConfigurationReadiness {
                            status: ConfigurationStatus::Guided,
                            editable_leaf_mode: EditableLeafMode::MultiStep,
                            target: None,
                            proposed_enabled: None,
                            blocking_reasons: reasons,
                            next_action: if !profile_writable {
                                NextAction::CopyProfile
                            } else {
                                NextAction::FollowGuidedSteps
                            },
                            guidance_steps: vec![
                                "copy_writable_profile".into(),
                                "enable_leaf:session-browser".into(),
                                "enable_leaf:session-browser-ui".into(),
                                "restart_host_if_required".into(),
                            ],
                        }
                    }
                    "lsp" => {
                        let mut reasons = Vec::new();
                        if !profile_writable {
                            reasons.push(profile_not_writable_reason(&index).into());
                        }
                        ConfigurationReadiness {
                            status: ConfigurationStatus::Guided,
                            editable_leaf_mode: EditableLeafMode::MultiStep,
                            target: None,
                            proposed_enabled: None,
                            blocking_reasons: reasons,
                            next_action: if !profile_writable {
                                NextAction::CopyProfile
                            } else {
                                NextAction::FollowGuidedSteps
                            },
                            guidance_steps: vec![
                                "copy_writable_profile".into(),
                                "configure_lsp_leaves".into(),
                                "restart_host_if_required".into(),
                            ],
                        }
                    }
                    "extension-agent" => ConfigurationReadiness {
                        status: ConfigurationStatus::Guided,
                        editable_leaf_mode: EditableLeafMode::AgentPreset,
                        target: None,
                        proposed_enabled: None,
                        blocking_reasons: vec![],
                        next_action: NextAction::FollowGuidedSteps,
                        guidance_steps: vec!["configure_extension_agent_preset".into()],
                    },
                    _ => ConfigurationReadiness {
                        status: ConfigurationStatus::Guided,
                        editable_leaf_mode: EditableLeafMode::MultiStep,
                        target: None,
                        proposed_enabled: None,
                        blocking_reasons: vec![],
                        next_action: NextAction::FollowGuidedSteps,
                        guidance_steps: vec![],
                    },
                }
            };

            items.push(EnhancementItem {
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
                runtime: live.runtime_for(spec.instance_ids, session_pinned_note),
            });
        }

        // 3. Independently packaged official capabilities (`web`, `desktop`, `ssh-helper`).
        for (pkg_name, compiled, platform_supported) in [
            ("web", true, true),
            ("desktop", true, true),
            (
                "ssh-helper",
                cfg!(all(feature = "full", target_os = "linux")),
                cfg!(target_os = "linux"),
            ),
        ] {
            let pkg_state = is_market_owner.then(|| package_state(&packages, pkg_name));
            let configuration = if !platform_supported {
                ConfigurationReadiness {
                    status: ConfigurationStatus::Unsupported,
                    editable_leaf_mode: EditableLeafMode::None,
                    target: None,
                    proposed_enabled: None,
                    blocking_reasons: vec!["platform.unsupported".into()],
                    next_action: NextAction::None,
                    guidance_steps: vec![],
                }
            } else if !compiled {
                ConfigurationReadiness {
                    status: ConfigurationStatus::Blocked,
                    editable_leaf_mode: EditableLeafMode::None,
                    target: None,
                    proposed_enabled: None,
                    blocking_reasons: vec!["edition.not_compiled".into()],
                    next_action: NextAction::UpgradeToFull,
                    guidance_steps: vec![
                        "rebuild_full_edition".into(),
                        format!("install_package_cli:{pkg_name}"),
                    ],
                }
            } else if !is_market_owner {
                ConfigurationReadiness {
                    status: ConfigurationStatus::Blocked,
                    editable_leaf_mode: EditableLeafMode::PackageOnly,
                    target: None,
                    proposed_enabled: None,
                    blocking_reasons: vec!["package_market.owner_only".into()],
                    next_action: NextAction::None,
                    guidance_steps: vec![format!("install_package_cli:{pkg_name}")],
                }
            } else {
                let mut steps = vec![format!("install_package_cli:{pkg_name}")];
                if pkg_state.as_ref().is_some_and(|p| p.pending_restart) {
                    steps.push("restart_host_if_required".into());
                }
                ConfigurationReadiness {
                    status: ConfigurationStatus::Guided,
                    editable_leaf_mode: EditableLeafMode::PackageOnly,
                    target: None,
                    proposed_enabled: None,
                    blocking_reasons: vec![],
                    next_action: NextAction::ManagePackage,
                    guidance_steps: steps,
                }
            };
            let runtime = match &pkg_state {
                Some(pkg) => RuntimeState {
                    desired_enabled: Some(pkg.selected_digest.is_some()),
                    observed_state: if !pkg.running_digests.is_empty() {
                        ObservedState::Active
                    } else if pkg.selected_digest.is_some() {
                        ObservedState::Disabled
                    } else {
                        ObservedState::Absent
                    },
                    restart_required: pkg.pending_restart,
                    session_pinned_note: false,
                },
                None => RuntimeState {
                    desired_enabled: None,
                    observed_state: ObservedState::Absent,
                    restart_required: false,
                    session_pinned_note: false,
                },
            };
            items.push(EnhancementItem {
                id: pkg_name.into(),
                category: EnhancementCategory::Package,
                availability: HostAvailability {
                    compiled,
                    platform_supported,
                    requires_node_runtime: false,
                    missing_runtime_config: false,
                },
                package: pkg_state,
                configuration,
                runtime,
            });
        }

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
            selected_profile,
            profile_writable,
            package_authority: if is_market_owner {
                PackageAuthorityAccess::Owner
            } else {
                PackageAuthorityAccess::OwnerOnly
            },
            restart_required: live.host_restart_required,
            items,
        };
        catalog.validate(&self.epoch)?;
        Ok(catalog)
    }

    #[allow(clippy::too_many_arguments)]
    async fn evaluate_single_leaf(
        &self,
        principal: &Principal,
        index: &SnapshotIndex,
        preferred_leaf: &str,
        plugin_id: &str,
        needs_node_config: bool,
        missing_runtime_config: bool,
        guidance_steps: Vec<String>,
    ) -> rsi_api_protocol::Result<ConfigurationReadiness> {
        let Some(profile) = &index.selected_profile else {
            return Ok(ConfigurationReadiness {
                status: ConfigurationStatus::Blocked,
                editable_leaf_mode: EditableLeafMode::SingleLeaf,
                target: None,
                proposed_enabled: None,
                blocking_reasons: vec!["profile.read_only".into()],
                next_action: NextAction::CopyProfile,
                guidance_steps,
            });
        };
        let Some(root) = &index.root else {
            let reason = if index.root_error {
                "leaf.source_unavailable"
            } else {
                "profile.no_user_root"
            };
            return Ok(ConfigurationReadiness {
                status: ConfigurationStatus::Blocked,
                editable_leaf_mode: EditableLeafMode::SingleLeaf,
                target: None,
                proposed_enabled: None,
                blocking_reasons: vec![reason.into()],
                next_action: NextAction::CopyProfile,
                guidance_steps,
            });
        };
        if index.snapshot_error {
            return Ok(ConfigurationReadiness {
                status: ConfigurationStatus::Blocked,
                editable_leaf_mode: EditableLeafMode::SingleLeaf,
                target: None,
                proposed_enabled: None,
                blocking_reasons: vec!["leaf.source_unavailable".into()],
                next_action: NextAction::FollowGuidedSteps,
                guidance_steps,
            });
        }
        let Some(leaf) = index.find_leaf(preferred_leaf, plugin_id) else {
            return Ok(ConfigurationReadiness {
                status: ConfigurationStatus::Guided,
                editable_leaf_mode: EditableLeafMode::SingleLeaf,
                target: None,
                proposed_enabled: None,
                blocking_reasons: vec!["leaf.not_in_profile".into()],
                next_action: NextAction::FollowGuidedSteps,
                guidance_steps,
            });
        };
        let target = wire::Target {
            root: root.clone(),
            profile: profile.clone(),
            leaf: leaf.leaf_id.clone(),
        };
        let proposed_enabled = !leaf.enabled;
        let operation = if proposed_enabled {
            wire::ChangeKind::Enable
        } else {
            wire::ChangeKind::Disable
        };

        // Call the write path's exact authorization check directly.
        let scope_token = match self.scope(principal, &target, operation)? {
            Ok(token) => token,
            Err(Failure::Unauthorized) => {
                let mut reasons = vec!["auth.missing_grant".into()];
                if needs_node_config && proposed_enabled && missing_runtime_config {
                    reasons.push("runtime.missing_node_config".into());
                }
                return Ok(ConfigurationReadiness {
                    status: ConfigurationStatus::Blocked,
                    editable_leaf_mode: EditableLeafMode::SingleLeaf,
                    target: Some(target),
                    proposed_enabled: Some(proposed_enabled),
                    blocking_reasons: reasons,
                    next_action: NextAction::RequestGrant,
                    guidance_steps,
                });
            }
            Err(_) => {
                return Ok(ConfigurationReadiness {
                    status: ConfigurationStatus::Blocked,
                    editable_leaf_mode: EditableLeafMode::SingleLeaf,
                    target: Some(target),
                    proposed_enabled: Some(proposed_enabled),
                    blocking_reasons: vec!["leaf.source_unavailable".into()],
                    next_action: NextAction::FollowGuidedSteps,
                    guidance_steps,
                });
            }
        };

        // Call the write path's exact stateless preview preparation directly so
        // `Ready` guarantees `profile-leaves/preview/4` succeeds.
        let source = self.source.clone();
        let epoch = self.epoch.clone();
        let runtime = self.context.runtime().clone();
        let request = wire::PreviewRequest {
            target: target.clone(),
            change: wire::Change::Enabled {
                enabled: proposed_enabled,
            },
        };
        let prepared = self
            .context
            .runtime()
            .execution()
            .prepare(move || source.with_edit(epoch, &runtime, request, |_, _, _| Ok(())))
            .await
            .map_err(|_| ApiError::Unavailable)?;
        drop(scope_token);

        match prepared {
            Ok(()) => Ok(ConfigurationReadiness {
                status: ConfigurationStatus::Ready,
                editable_leaf_mode: EditableLeafMode::SingleLeaf,
                target: Some(target),
                proposed_enabled: Some(proposed_enabled),
                blocking_reasons: vec![],
                next_action: NextAction::PreviewLeafEdit,
                guidance_steps,
            }),
            Err(Failure::DisabledAncestor(_)) => Ok(ConfigurationReadiness {
                status: ConfigurationStatus::Blocked,
                editable_leaf_mode: EditableLeafMode::SingleLeaf,
                target: Some(target),
                proposed_enabled: Some(proposed_enabled),
                blocking_reasons: vec!["leaf.disabled_ancestor".into()],
                next_action: NextAction::FollowGuidedSteps,
                guidance_steps,
            }),
            Err(Failure::Preparation) => {
                let mut reasons = Vec::new();
                let next_action = if needs_node_config && proposed_enabled {
                    reasons.push("runtime.missing_node_config".into());
                    NextAction::ConfigureNodeRuntime
                } else {
                    NextAction::FollowGuidedSteps
                };
                reasons.push("leaf.preparation_failed".into());
                Ok(ConfigurationReadiness {
                    status: ConfigurationStatus::Blocked,
                    editable_leaf_mode: EditableLeafMode::SingleLeaf,
                    target: Some(target),
                    proposed_enabled: Some(proposed_enabled),
                    blocking_reasons: reasons,
                    next_action,
                    guidance_steps,
                })
            }
            Err(Failure::Conflict) => Ok(ConfigurationReadiness {
                status: ConfigurationStatus::Blocked,
                editable_leaf_mode: EditableLeafMode::SingleLeaf,
                target: Some(target),
                proposed_enabled: Some(proposed_enabled),
                blocking_reasons: vec!["profile.conflict".into()],
                next_action: NextAction::FollowGuidedSteps,
                guidance_steps,
            }),
            Err(_) => Ok(ConfigurationReadiness {
                status: ConfigurationStatus::Blocked,
                editable_leaf_mode: EditableLeafMode::SingleLeaf,
                target: Some(target),
                proposed_enabled: Some(proposed_enabled),
                blocking_reasons: vec!["leaf.source_unavailable".into()],
                next_action: NextAction::FollowGuidedSteps,
                guidance_steps,
            }),
        }
    }
}

fn profile_not_writable_reason(index: &SnapshotIndex) -> &'static str {
    if index.selected_profile.is_none() {
        "profile.read_only"
    } else if index.root_error {
        "leaf.source_unavailable"
    } else {
        "profile.no_user_root"
    }
}
