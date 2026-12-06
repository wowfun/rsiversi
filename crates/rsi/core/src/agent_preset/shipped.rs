use super::DEFAULT_AGENT_PRESET_ID;
use crate::composition::{SHIPPED_PRESETS, standard_agent_preset_root_candidate};
use rsi_agent_presets::{
    AgentPresetCatalogConfig, AgentPresetId, PackagedAgentPreset, PresetError,
};
use rsi_host::HostPaths;
use rsi_meta_profile::{ProfileBundle, ProfileLimits};
use std::sync::{Arc, LazyLock};

static SOURCES: LazyLock<ProfileBundle> = LazyLock::new(|| {
    let documents = SHIPPED_PRESETS
        .iter()
        .map(|(id, profile, _)| (format!("{id}/agent.profile.toml"), profile.to_vec()))
        .collect();
    ProfileBundle::new(
        "standard/agent.profile.toml",
        documents,
        &ProfileLimits::default(),
    )
    .expect("shipped Agent profiles form a valid bundle")
});

pub(crate) fn standard_preset_config(paths: &HostPaths) -> AgentPresetCatalogConfig {
    shipped_preset_config(
        paths,
        DEFAULT_AGENT_PRESET_ID,
        &[
            DEFAULT_AGENT_PRESET_ID,
            rsi_session_protocol::WORKFLOW_PRESET_ID,
            "automation",
        ],
    )
}

pub(crate) fn shipped_preset_config(
    paths: &HostPaths,
    default: &str,
    ids: &[&str],
) -> AgentPresetCatalogConfig {
    let root = standard_agent_preset_root_candidate(paths);
    let paths = paths.clone();
    let publish: Arc<dyn Fn() -> rsi_agent_presets::Result<()> + Send + Sync> =
        Arc::new(move || {
            crate::standard_agent_preset_root(&paths)
                .map(|_| ())
                .map_err(|error| PresetError::InvalidRoot(error.to_string()))
        });
    let mut config =
        AgentPresetCatalogConfig::new(AgentPresetId::new(default).expect("static preset ID"));
    for &id in ids {
        let (_, _, metadata) = SHIPPED_PRESETS
            .iter()
            .find(|(name, _, _)| *name == id)
            .expect("shipped Agent preset");
        let bundle = SOURCES
            .with_root(format!("{id}/agent.profile.toml"))
            .expect("shipped Agent profile");
        config = config.with_packaged_preset(
            AgentPresetId::new(id).expect("static preset ID"),
            root.join(id),
            Arc::new(PackagedAgentPreset {
                bundle,
                metadata: std::str::from_utf8(metadata).expect("shipped Agent metadata is UTF-8"),
                publish: publish.clone(),
            }),
        );
    }
    config
}
