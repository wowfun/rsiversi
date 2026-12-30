use super::DEFAULT_AGENT_PRESET_ID;
use crate::composition::{
    manifest::{PresetVisibility, ShippedPresetSpec, shipped_presets},
    standard_agent_preset_root_candidate,
};
use rsi_agent_presets::{AgentPresetCatalogConfig, AgentPresetId, PresetError};
use rsi_host::HostPaths;
use rsi_meta_profile::{ProfileBundle, ProfileLimits};
use std::sync::{Arc, LazyLock};

static PRESETS: LazyLock<Vec<ShippedPresetSpec>> = LazyLock::new(shipped_presets);

static SOURCES: LazyLock<ProfileBundle> = LazyLock::new(|| {
    let documents = PRESETS
        .iter()
        .map(|preset| {
            (
                format!("{}/agent.profile.toml", preset.id),
                preset.profile.to_vec(),
            )
        })
        .collect();
    ProfileBundle::new(
        "standard/agent.profile.toml",
        documents,
        &ProfileLimits::default(),
    )
    .expect("shipped Agent profiles form a valid bundle")
});

pub(crate) fn standard_preset_config(paths: &HostPaths) -> AgentPresetCatalogConfig {
    let presets = PRESETS
        .iter()
        .filter(|preset| preset.visibility != PresetVisibility::Private);
    build_preset_config(paths, DEFAULT_AGENT_PRESET_ID, presets)
}

pub(crate) fn shipped_preset_config(
    paths: &HostPaths,
    default: &str,
    ids: &[&str],
) -> AgentPresetCatalogConfig {
    let presets = ids.iter().map(|&id| {
        PRESETS
            .iter()
            .find(|preset| preset.id == id)
            .expect("shipped Agent preset")
    });
    build_preset_config(paths, default, presets)
}

fn build_preset_config<'a>(
    paths: &HostPaths,
    default: &str,
    presets: impl IntoIterator<Item = &'a ShippedPresetSpec>,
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
    for preset in presets {
        let id = preset.id;
        let bundle = SOURCES
            .with_root(format!("{id}/agent.profile.toml"))
            .expect("shipped Agent profile");
        config = config.with_packaged_preset(
            AgentPresetId::new(id).expect("static preset ID"),
            root.join(id),
            bundle,
            rsi_counters::observe!(Encoding, std::str::from_utf8(preset.metadata))
                .expect("shipped Agent metadata is UTF-8"),
            publish.clone(),
        );
    }
    config
}
