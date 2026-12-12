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
impl ProfileCatalog {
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
        if proposed.len() > MAXIMUM_PROFILE_DOCUMENT_BYTES {
            return Err(ProfileEditError::TooLarge);
        }
        let mut edit = match ProfileEdit::review(host, path.clone(), directory, original, proposed)
        {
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
        let plugin = leaf.plugin().ok_or(ProfileEditError::NotLeaf)?.clone();
        if plugin.as_str() == rsi_session_protocol::PROGRAM_RUNTIME_PLUGIN_ID
            && let HostLeafEdit::Configuration(value) = change
        {
            let source: rsi_agent_program::ProgramRuntimeSource =
                serde_json::from_value(value.clone())
                    .map_err(|_| ProfileEditError::ConfigurationBounds)?;
            source
                .validate()
                .map_err(|_| ProfileEditError::ConfigurationBounds)?;
        }
        if plugin.as_str() == rsi_session_protocol::NODE_RUNTIME_PLUGIN_ID
            && let HostLeafEdit::Configuration(value) = change
        {
            let configuration: rsi_agent_program::ProgramConfiguration =
                serde_json::from_value(value.clone())
                    .map_err(|_| ProfileEditError::ConfigurationBounds)?;
            configuration
                .validate()
                .map_err(|_| ProfileEditError::ConfigurationBounds)?;
        }
        if let (HostLeafEdit::Enabled(true), Some(parent)) = (change, blocked) {
            return Err(ProfileEditError::DisabledAncestor(parent.into()));
        }
        let prepared = host.prepare_file_edit(runtime, &path, edit.proposed_source())?;
        if prepared != edit.effective {
            return Err(ProfileEditError::Conflict);
        }
        if let HostLeafEdit::Configuration(value) = change
            && !prepared
                .leaves
                .iter()
                .any(|leaf| leaf.instance_id == instance)
        {
            host.prepare_configuration(runtime, &plugin, value.clone())?;
        }
        edit.prepared = true;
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
            let json =
                serde_json::to_string(value).map_err(|_| ProfileEditError::ConfigurationBounds)?;
            ("config_json", toml_edit::Value::from(json))
        }
    };
    let mut document = std::str::from_utf8(bytes)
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
