use super::*;
use rsi_meta_profile::SnapshotNode;
use serde_json::Value;
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table};

/// A single literal change, borrowed so diagnostics never own secret configuration.
#[derive(Clone, Copy)]
pub enum HostLeafEdit<'a> {
    /// Replaces only the leaf's own enabled flag.
    Enabled(bool),
    /// Replaces only its complete JSON configuration, preserving exact numbers.
    Configuration(&'a Value),
}
impl std::fmt::Debug for HostLeafEdit<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Enabled(enabled) => f.debug_tuple("Enabled").field(enabled).finish(),
            Self::Configuration(_) => f.write_str("Configuration(<redacted>)"),
        }
    }
}
/// Outcome of dry-preparing a single leaf toggle over an already-admitted
/// `WritableHostSource`, carrying the inspected leaf's compiled config (when
/// enabled) and exact failing factory identity on preparation errors.
pub(crate) enum DryToggleResult {
    Ready {
        inspected_config: Option<rsi_meta::ConfigValue>,
    },
    DisabledAncestor,
    PreparationFailed {
        failed_plugin_id: Option<String>,
        inspected_config: Option<rsi_meta::ConfigValue>,
    },
    Conflict,
    SourceUnavailable,
}

/// Admitted writable user Host Profile snapshot + raw root bytes held in memory
/// so read-only catalog inspection can dry-prepare multiple candidate leaf
/// toggles over ONE source read and ONE preview Host without hashing commit
/// review digests.
pub(crate) struct WritableHostSource {
    pub path: PathBuf,
    pub original_bytes: Vec<u8>,
    pub snapshot: rsi_meta_profile::ProfileSnapshot,
    pub enabled_configs: std::collections::BTreeMap<String, rsi_meta::ConfigValue>,
}

impl WritableHostSource {
    /// Dry-prepares one literal enabled toggle against this already-admitted
    /// source snapshot without re-compiling the prior tree, computing commit
    /// review digests, or re-opening the Profile root directory.
    pub(crate) fn dry_prepare_toggle(
        &self,
        host: &Host,
        runtime: &rsi_meta::Runtime,
        instance: &str,
        enabled: bool,
    ) -> DryToggleResult {
        if rsi_configuration_api::leaf::validate_leaf(instance).is_err() {
            return DryToggleResult::SourceUnavailable;
        }
        let Some((leaf, blocked)) = find(self.snapshot.nodes(), instance, None) else {
            return DryToggleResult::SourceUnavailable;
        };
        if leaf.plugin().is_none() {
            return DryToggleResult::SourceUnavailable;
        }
        if enabled && blocked.is_some() {
            return DryToggleResult::DisabledAncestor;
        }
        let Ok(proposed) = patch(
            &self.original_bytes,
            instance,
            HostLeafEdit::Enabled(enabled),
        ) else {
            return DryToggleResult::SourceUnavailable;
        };
        rsi_counters::observe!(Budgets);
        if proposed.len() > MAXIMUM_PROFILE_DOCUMENT_BYTES {
            return DryToggleResult::SourceUnavailable;
        }
        match host.dry_prepare_file_edit(runtime, &self.path, &proposed, instance) {
            Ok(prep) => {
                if !prep.sources.iter().any(|source| {
                    source.requested == self.path
                        && same_compiled_root_path(&source.path, &self.path)
                }) {
                    return DryToggleResult::Conflict;
                }
                DryToggleResult::Ready {
                    inspected_config: prep.inspected_config,
                }
            }
            Err(failure) => DryToggleResult::PreparationFailed {
                failed_plugin_id: failure.plugin_id,
                inspected_config: failure.inspected_config,
            },
        }
    }

    /// Compiles a pure preview of enabling `instance` without invoking factory
    /// `prepare` so read-only diagnostics can inspect the compiled config of a
    /// disabled runtime leaf even when the caller lacks a write grant.
    pub(crate) fn inspect_disabled_leaf_config(
        &self,
        host: &Host,
        instance: &str,
    ) -> Option<rsi_meta::ConfigValue> {
        let proposed = patch(&self.original_bytes, instance, HostLeafEdit::Enabled(true)).ok()?;
        if proposed.len() > MAXIMUM_PROFILE_DOCUMENT_BYTES {
            return None;
        }
        host.inspect_file_edit_leaf_config(&self.path, &proposed, instance)
    }
}

impl ProfileCatalog {
    pub(crate) fn open_writable_host_source(
        &self,
        host: &Host,
        id: &HostProfileId,
        inspect_plugins: &[&str],
    ) -> Result<WritableHostSource, ProfileEditError> {
        reject_builtin_target(
            "Host Profile",
            id.as_str(),
            id.as_str() == STANDARD_HOST_PROFILE,
        )?;
        let path = self.host_path(id);
        let parent = path.parent().ok_or(ProfileEditError::InvalidSource)?;
        let directory = open_edit_directory(parent)?;
        let original = read_root(&directory, &path)?;
        let (snapshot, enabled_configs) =
            host.snapshot_file_with_configs(&path, inspect_plugins)?;
        Ok(WritableHostSource {
            path,
            original_bytes: original.bytes,
            snapshot,
            enabled_configs,
        })
    }

    pub(crate) fn host_snapshot(
        &self,
        host: &Host,
        id: &HostProfileId,
    ) -> Result<rsi_meta_profile::ProfileSnapshot, ProfileEditError> {
        reject_builtin_target(
            "Host Profile",
            id.as_str(),
            id.as_str() == STANDARD_HOST_PROFILE,
        )?;
        let path = self.host_path(id);
        let parent = path.parent().ok_or(ProfileEditError::InvalidSource)?;
        let opened = open_absolute_directory_no_follow(parent)?;
        let snapshot = host.snapshot_file(&path)?;
        rsi_counters::observe!(Verification);
        if opened.stamp()?.file_id != open_absolute_directory_no_follow(parent)?.stamp()?.file_id {
            return Err(ProfileEditError::Conflict);
        }
        Ok(snapshot)
    }
    /// Reviews one strict leaf override in the selected writable root.
    /// The caller owns preparation admission; no source changes until commit.
    pub fn preview_host_leaf_edit<'host>(
        &self,
        host: &'host Host,
        runtime: &rsi_meta::Runtime,
        id: &HostProfileId,
        instance: &str,
        change: HostLeafEdit<'_>,
    ) -> Result<ProfileEdit<'host>, ProfileEditError> {
        reject_builtin_target(
            "Host Profile",
            id.as_str(),
            id.as_str() == STANDARD_HOST_PROFILE,
        )?;
        if rsi_configuration_api::leaf::validate_leaf(instance).is_err() {
            return Err(ProfileEditError::NotLeaf);
        }
        let path = self.host_path(id);
        let directory = open_edit_directory(path.parent().ok_or(ProfileEditError::InvalidSource)?)?;
        let original = read_root(&directory, &path)?;
        let proposed = patch(&original.bytes, instance, change)?;
        rsi_counters::observe!(Budgets);
        if proposed.len() > MAXIMUM_PROFILE_DOCUMENT_BYTES {
            return Err(ProfileEditError::TooLarge);
        }
        let edit = match ProfileEdit::review(
            host,
            path.clone(),
            directory,
            original,
            proposed,
            Some(runtime),
        ) {
            Ok(edit) => edit,
            Err(error @ ProfileEditError::Preview(_)) => {
                // The compiler may reject a missing patch target before it has a proposed tree.
                let snapshot = host.snapshot_file(&path)?;
                if find(snapshot.nodes(), instance, None)
                    .is_none_or(|(node, _)| node.plugin().is_none())
                {
                    return Err(ProfileEditError::NotLeaf);
                }
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        let previous = edit
            .effective
            .previous
            .as_ref()
            .ok_or(ProfileEditError::InvalidSource)?;
        let (leaf, blocked) =
            find(previous.nodes(), instance, None).ok_or(ProfileEditError::NotLeaf)?;
        let plugin = leaf.plugin().ok_or(ProfileEditError::NotLeaf)?;
        if let (HostLeafEdit::Enabled(true), Some(parent)) = (change, blocked) {
            return Err(ProfileEditError::DisabledAncestor(parent.into()));
        }
        if let HostLeafEdit::Configuration(value) = change
            && !edit
                .effective
                .leaves
                .iter()
                .any(|leaf| leaf.instance_id == instance)
        {
            match host.prepare_configuration(runtime, plugin, value.clone()) {
                Err(rsi_host::HostError::Meta(rsi_meta::MetaError::InvalidInput(_)))
                    if matches!(
                        plugin.as_str(),
                        rsi_session_protocol::PROGRAM_RUNTIME_PLUGIN_ID
                            | rsi_session_protocol::NODE_RUNTIME_PLUGIN_ID
                    ) =>
                {
                    return Err(ProfileEditError::ConfigurationBounds);
                }
                result => result?,
            }
        }
        Ok(edit)
    }
}
fn find<'a>(
    nodes: &'a [SnapshotNode],
    target: &str,
    blocked: Option<&'a str>,
) -> Option<(&'a SnapshotNode, Option<&'a str>)> {
    for node in nodes {
        if node.id() == target {
            return Some((node, blocked));
        }
        if let Some(found) = find(
            node.children(),
            target,
            blocked.or_else(|| (!node.enabled()).then(|| node.id())),
        ) {
            return Some(found);
        }
    }
    None
}

fn patch(
    bytes: &[u8],
    instance: &str,
    change: HostLeafEdit<'_>,
) -> Result<Vec<u8>, ProfileEditError> {
    let (field, mut literal) = match change {
        HostLeafEdit::Enabled(value) => ("enabled", toml_edit::Value::from(value)),
        HostLeafEdit::Configuration(value) => {
            rsi_configuration_api::leaf::validate_configuration(value)
                .map_err(|_| ProfileEditError::ConfigurationBounds)?;
            rsi_counters::observe!(Serialization);
            let json =
                serde_json::to_string(value).map_err(|_| ProfileEditError::ConfigurationBounds)?;
            ("config_json", toml_edit::Value::from(json))
        }
    };
    let mut document = rsi_counters::observe!(Encoding, std::str::from_utf8(bytes))
        .map_err(|_| ProfileEditError::InvalidSource)?
        .parse::<DocumentMut>()
        .map_err(|_| ProfileEditError::InvalidSource)?;
    let steps = document
        .entry("steps")
        .or_insert(Item::ArrayOfTables(ArrayOfTables::new()));
    let count = if let Some(steps) = steps.as_array_of_tables() {
        steps.len()
    } else {
        steps
            .as_array()
            .ok_or(ProfileEditError::InvalidSource)?
            .len()
    };
    if let Some(i) = count.checked_sub(1)
        && let Some(step) = steps.get_mut(i).and_then(Item::as_table_like_mut)
        && step.len() == 3
        && step.get("kind").and_then(Item::as_str) == Some("patch")
        && step.get("target").and_then(Item::as_str) == Some(instance)
        && let Some(previous) = step.get_mut(field).and_then(Item::as_value_mut)
    {
        *literal.decor_mut() = std::mem::take(previous.decor_mut());
        *previous = literal;
    } else {
        let mut step = Table::new();
        step.insert("kind", toml_edit::value("patch"));
        step.insert("target", toml_edit::value(instance));
        step.insert(field, Item::Value(literal));
        if let Some(array) = steps.as_array_of_tables_mut() {
            array.push(step);
        } else {
            steps
                .as_array_mut()
                .ok_or(ProfileEditError::InvalidSource)?
                .push(step.into_inline_table());
        }
    }
    Ok(document.to_string().into_bytes())
}

impl ProfileEdit<'_> {
    pub(crate) fn leaf_states(
        &self,
        instance: &str,
    ) -> Option<(&SnapshotNode, &SnapshotNode, bool)> {
        let (previous, _) = find(self.effective.previous.as_ref()?.nodes(), instance, None)?;
        let (proposed, blocked) = find(self.effective.proposed.nodes(), instance, None)?;
        Some((previous, proposed, blocked.is_none() && proposed.enabled()))
    }
}
