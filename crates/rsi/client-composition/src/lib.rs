//! Stateless standard-product domain client composition shared by native and Web.
#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]
use rsi_host::{HostBuilder, ProfileEntry};
use rsi_meta::{PluginFactory, UpdateMode};
use std::sync::Arc;

type ClientFactory = fn() -> Arc<dyn PluginFactory>;

const CLIENTS: &[(&str, ClientFactory)] = &[
    ("rsi.workspace-default.client", || {
        Arc::new(rsi_workspace_default_api::ClientFactory)
    }),
    ("rsi.directory-picker.client", || {
        Arc::new(rsi_directory_picker_api::ClientFactory)
    }),
    ("rsi.acp.client", || Arc::new(rsi_acp_api::ClientFactory)),
    ("rsi.session.files.client", || {
        Arc::new(rsi_session_files::SessionFilesClientFactory)
    }),
    ("rsi.session.client", || {
        Arc::new(rsi_session_api::SessionClientFactory)
    }),
    ("rsi.workspace.client", || {
        Arc::new(rsi_workspace_api::WorkspaceClientFactory)
    }),
    ("rsi.models.client", || {
        Arc::new(rsi_ai_models_api::ModelsClientFactory)
    }),
    ("rsi.output.client", || {
        Arc::new(rsi_spill_api::OutputClientFactory)
    }),
    ("rsi.settings.client", || {
        Arc::new(rsi_settings_api::SettingsClientFactory)
    }),
    ("rsi.media.client", || {
        Arc::new(rsi_media_api::MediaClientFactory)
    }),
];

/// Ordered plugin names reserved by the standard domain clients.
pub fn domain_plugin_ids() -> impl Iterator<Item = &'static str> {
    CLIENTS.iter().map(|&(id, _)| id)
}

/// Returns a fresh mutable factory/marker catalog and its ordered domain-only entries.
pub fn domain_clients(platform: &str) -> rsi_host::Result<(HostBuilder, Vec<ProfileEntry>)> {
    let mut builder = HostBuilder::without_paths(platform);
    builder.register_local_contract::<rsi_api_protocol::ApiClientContract>()?;
    builder.register_local_contract::<rsi_session_protocol::SessionContract>()?;
    builder
        .register_local_contract::<rsi_acp_protocol::service::ExternalConversationsContract>()?;
    builder.register_local_contract::<rsi_session_files::SessionFilesContract>()?;
    builder.register_local_contract::<rsi_workspace_protocol::WorkspaceRegistryContract>()?;
    builder.register_local_contract::<rsi_ai_protocol::LanguageModelsContract>()?;
    builder.register_local_contract::<rsi_spill::SpillReaderContract>()?;
    builder.register_local_contract::<rsi_settings_protocol::SettingsAccessContract>()?;
    builder.register_local_contract::<rsi_media_protocol::MediaContract>()?;
    builder.register_local_contract::<rsi_media_protocol::MediaReadContract>()?;
    builder.register_local_contract::<rsi_media_protocol::FilePublishContract>()?;
    builder.register_local_contract::<rsi_directory_picker_api::ClientContract>()?;
    builder.register_local_contract::<rsi_workspace_default_api::ClientContract>()?;
    let mut entries = Vec::with_capacity(CLIENTS.len());
    for &(id, factory) in CLIENTS {
        builder.register_linked(
            id,
            env!("CARGO_PKG_VERSION"),
            UpdateMode::RestartRequired,
            factory(),
        )?;
        entries.push(ProfileEntry::new(id, id, serde_json::Value::Null));
    }
    Ok((builder, entries))
}

#[cfg(test)]
mod tests {
    #[test]
    fn name_reservations_match_the_domain_profile_used_by_each_transport() {
        let (builder, entries) = super::domain_clients("native").unwrap();
        assert!(super::domain_plugin_ids().eq(entries.iter().map(|entry| entry.plugin().as_str())));
        let profile = rsi_host::Profile::new(entries);
        let preview = builder.build().unwrap().preview(profile).unwrap();
        assert_eq!(preview.leaves.len(), super::domain_plugin_ids().count());
    }
}
