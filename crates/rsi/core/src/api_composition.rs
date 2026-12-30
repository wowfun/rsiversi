use crate::application_services::LocalBrowserAdministrationContract;
use rsi_host::{ProfileEntry, ProfileFragment};
use rsi_meta::UpdateMode;
use serde_json::{Value, json};
use std::sync::Arc;

#[expect(
    clippy::too_many_lines,
    reason = "explicit ordered API catalog registrations"
)]
pub(crate) fn register(
    builder: &mut crate::StandardAddonBuilder,
    home: Option<std::path::PathBuf>,
    documents: Option<std::path::PathBuf>,
) -> rsi_host::Result<()> {
    use rsi_api_protocol::{
        ApiDispatchContract, ApiRegistrarContract, ConnectionDescriptionContract,
        DeviceAdministrationContract, DeviceAuthenticationContract, EndpointIdentityContract,
    };
    builder.register_local_contract::<rsi_configuration_access::ConfigurationAccessContract>()?;
    builder.register_local_contract::<rsi_navigation::NavigationContract>()?;
    builder.register_local_contract::<rsi_agent_turn_protocol::ModelSupportContract>()?;
    builder.register_local_contract::<rsi_managed_providers::ManagedProvidersContract>()?;
    builder.register_local_contract::<rsi_settings_api::SettingsMutationPolicyContract>()?;
    builder.register_local_contract::<ApiDispatchContract>()?;
    builder.register_local_contract::<ApiRegistrarContract>()?;
    builder.register_local_contract::<ConnectionDescriptionContract>()?;
    builder.register_local_contract::<EndpointIdentityContract>()?;
    builder.register_local_contract::<DeviceAdministrationContract>()?;
    builder.register_local_contract::<DeviceAuthenticationContract>()?;
    builder.register_local_contract::<rsi_api_device_api::BrowserPairingContract>()?;
    builder.register_local_contract::<LocalBrowserAdministrationContract>()?;
    builder.register_local_contract::<rsi_api_http::BrowserOwnerContract>()?;
    builder.register_local_contract::<rsi_api_protocol::StreamingUploadContract>()?;
    builder.register_local_contract::<rsi_api_protocol::StreamingDownloadContract>()?;
    builder.register_local_contract::<rsi_ui::UiContract>()?;
    builder.register_local_contract::<rsi_ui_api::UiTargetBinderContract>()?;
    builder.register_linked(
        "rsi.service.ui.portable",
        env!("CARGO_PKG_VERSION"),
        UpdateMode::Replayable,
        Arc::new(rsi_ui_portable::PortableUiFactory),
    )?;
    #[cfg(any(unix, windows))]
    {
        builder.register_local_contract::<rsi_service_host::LocalApiListenerContract>()?;
        builder.register_linked(
            "rsi.api.local",
            env!("CARGO_PKG_VERSION"),
            UpdateMode::RestartRequired,
            Arc::new(rsi_service_host::LocalApiFactory),
        )?;
        builder.register_local_contract::<rsi_service_host::LifecycleControlContract>()?;
        builder.register_linked(
            "rsi.service.lifecycle",
            env!("CARGO_PKG_VERSION"),
            UpdateMode::RestartRequired,
            Arc::new(rsi_service_host::LifecycleFactory),
        )?;
    }
    let factories = factories();
    #[cfg(any(target_os = "linux", windows))]
    builder.register_linked(
        "rsi.service.acp",
        env!("CARGO_PKG_VERSION"),
        UpdateMode::RestartRequired,
        Arc::new(crate::local_acp::ListenerFactory),
    )?;
    let mut entries = Vec::with_capacity(factories.len());
    for (id, factory) in factories {
        builder.register_linked(
            id,
            env!("CARGO_PKG_VERSION"),
            route_update_mode(id),
            factory,
        )?;
        let config = if matches!(
            id,
            "rsi.service.identity"
                | "rsi.api.devices"
                | "rsi.configuration.access"
                | "rsi.managed-providers"
                | "rsi.navigation"
        ) {
            json!({"backend": "base"})
        } else {
            Value::Null
        };
        entries.push(ProfileEntry::new(id, id, config));
    }
    #[cfg(unix)]
    {
        builder.register_linked(
            "rsi.native-addons.api",
            env!("CARGO_PKG_VERSION"),
            UpdateMode::RestartRequired,
            Arc::new(crate::native_addons::NativeAddonApiFactory),
        )?;
        entries.push(ProfileEntry::new(
            "rsi.native-addons.api",
            "rsi.native-addons.api",
            Value::Null,
        ));
    }
    let directory_config = json!({"home":home});
    builder.register_linked(
        "rsi.directory-picker",
        env!("CARGO_PKG_VERSION"),
        UpdateMode::RestartRequired,
        Arc::new(rsi_directory_picker::DirectoryPickerFactory::new(
            home,
            crate::application_services::LOCAL_WEB_SLOT,
        )),
    )?;
    entries.push(ProfileEntry::new(
        "rsi.directory-picker",
        "rsi.directory-picker",
        directory_config,
    ));
    let defaults_config = json!({"documents":documents});
    builder.register_linked(
        "rsi.workspace-default",
        env!("CARGO_PKG_VERSION"),
        UpdateMode::RestartRequired,
        Arc::new(crate::default_workspace::Factory { documents }),
    )?;
    entries.push(ProfileEntry::new(
        "rsi.workspace-default",
        "rsi.workspace-default",
        defaults_config,
    ));
    builder.register_fragment(ProfileFragment::new("rsi.standard.api", entries))?;
    Ok(())
}

fn route_update_mode(id: &str) -> UpdateMode {
    match id {
        "rsi.workspace-review.api"
        | "rsi.history.api"
        | "rsi.schedule.api"
        | "rsi.acp.api"
        | "rsi.api.devices.operations"
        | "rsi.workspace.api"
        | "rsi.models.api"
        | "rsi.settings.api"
        | "rsi.media.api"
        | "rsi.output.api"
        | "rsi.session.api"
        | "rsi.session.surfaces.api"
        | "rsi.workspace.plugins.api" => UpdateMode::Replayable,
        _ => UpdateMode::RestartRequired,
    }
}

fn factories() -> Vec<(&'static str, Arc<dyn rsi_meta::PluginFactory>)> {
    vec![
        (
            "rsi.workspace-review.api",
            Arc::new(rsi_workspace_review::WorkspaceReviewApiFactory),
        ),
        ("rsi.history.api", Arc::new(rsi_history::HistoryApiFactory)),
        (
            "rsi.schedule.api",
            Arc::new(rsi_schedule::ScheduleApiFactory),
        ),
        ("rsi.attention", Arc::new(rsi_navigation::AttentionFactory)),
        (
            "rsi.auxiliary-models",
            Arc::new(rsi_auxiliary_models::AuxiliaryModelsFactory),
        ),
        ("rsi.api", Arc::new(rsi_api::ApiFactory)),
        ("rsi.acp.api", Arc::new(rsi_acp_api::EndpointFactory)),
        ("rsi.service.ui", Arc::new(rsi_ui::UiFactory)),
        (
            "rsi.service.session.ui",
            Arc::new(rsi_session_ui::SessionUiFactory),
        ),
        (
            "rsi.session.ui.bindings",
            Arc::new(rsi_session_ui::SessionUiBinderFactory),
        ),
        ("rsi.ui.api", Arc::new(rsi_ui_api::UiApiFactory)),
        (
            "rsi.service.identity",
            Arc::new(rsi_service_host::ServiceIdentityFactory),
        ),
        (
            "rsi.api.connection",
            Arc::new(rsi_api::ConnectionApiFactory),
        ),
        ("rsi.api.devices", Arc::new(rsi_api_auth::DeviceAuthFactory)),
        (
            "rsi.api.devices.operations",
            Arc::new(rsi_api_device_api::DeviceApiFactory {
                browser_slot: crate::application_services::LOCAL_WEB_SLOT,
            }),
        ),
        (
            "rsi.workspace.api",
            Arc::new(rsi_workspace_api::WorkspaceApiFactory),
        ),
        (
            "rsi.models.api",
            Arc::new(rsi_ai_models_api::ModelsApiFactory),
        ),
        (
            "rsi.configuration.access",
            Arc::new(rsi_configuration_access::ConfigurationAccessFactory {
                browser_slot: crate::application_services::LOCAL_WEB_SLOT,
            }),
        ),
        (
            "rsi.settings.api",
            Arc::new(rsi_settings_api::SettingsApiFactory),
        ),
        (
            "rsi.managed-providers",
            Arc::new(rsi_managed_providers::ManagedProvidersFactory::default()),
        ),
        (
            "rsi.navigation",
            Arc::new(rsi_navigation::NavigationFactory {
                browser_slot: crate::application_services::LOCAL_WEB_SLOT,
            }),
        ),
        ("rsi.media.api", Arc::new(rsi_media_api::MediaApiFactory)),
        ("rsi.output.api", Arc::new(rsi_spill_api::OutputApiFactory)),
        (
            "rsi.session.api",
            Arc::new(rsi_session_api::SessionApiFactory),
        ),
        (
            "rsi.session.files.api",
            Arc::new(rsi_session_files::SessionFilesApiFactory),
        ),
        (
            "rsi.session.surfaces.api",
            Arc::new(rsi_session_surfaces::SessionSurfacesApiFactory),
        ),
        (
            "rsi.workspace.plugins.api",
            Arc::new(rsi_workspace_plugins::WorkspacePluginsFactory),
        ),
        (
            "rsi.plugin.host.api",
            Arc::new(rsi_plugin_host_api::PluginHostApiFactory {
                browser_slot: crate::application_services::LOCAL_WEB_SLOT,
            }),
        ),
        #[cfg(any(target_os = "linux", windows))]
        (
            "rsi.browser.authority",
            Arc::new(crate::application_connection::service::BrowserAuthorityFactory),
        ),
    ]
}
