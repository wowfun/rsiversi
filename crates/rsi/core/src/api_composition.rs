use crate::application_services::LocalBrowserAdministrationContract;
use rsi_host::{ProfileEntry, ProfileFragment};
use rsi_meta::{
    PluginFactory,
    UpdateMode::{self, Replayable, RestartRequired},
};
use serde_json::{Value, json};
use std::sync::Arc;

type Declaration = (&'static str, UpdateMode, Arc<dyn PluginFactory>, Value);

fn register<const N: usize>(
    builder: &mut crate::StandardAddonBuilder,
    fragment: &'static str,
    declarations: [Declaration; N],
) -> rsi_host::Result<()> {
    let mut entries = Vec::with_capacity(N);
    for (id, mode, factory, config) in declarations {
        builder.register_linked(id, env!("CARGO_PKG_VERSION"), mode, factory)?;
        entries.push(ProfileEntry::new(id, id, config));
    }
    builder.register_fragment(ProfileFragment::new(fragment, entries))?;
    Ok(())
}

pub(crate) fn register_access(builder: &mut crate::StandardAddonBuilder) -> rsi_host::Result<()> {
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
            RestartRequired,
            Arc::new(rsi_service_host::LocalApiFactory),
        )?;
        builder.register_local_contract::<rsi_service_host::LifecycleControlContract>()?;
        builder.register_linked(
            "rsi.service.lifecycle",
            env!("CARGO_PKG_VERSION"),
            RestartRequired,
            Arc::new(rsi_service_host::LifecycleFactory),
        )?;
    }
    #[cfg(any(target_os = "linux", windows))]
    builder.register_linked(
        "rsi.service.acp",
        env!("CARGO_PKG_VERSION"),
        RestartRequired,
        Arc::new(crate::local_acp::ListenerFactory),
    )?;
    register(
        builder,
        "rsi.standard.access",
        [
            (
                "rsi.api",
                RestartRequired,
                Arc::new(rsi_api::ApiFactory),
                Value::Null,
            ),
            (
                "rsi.service.identity",
                RestartRequired,
                Arc::new(rsi_service_host::ServiceIdentityFactory),
                json!({"backend":"base"}),
            ),
            (
                "rsi.api.connection",
                RestartRequired,
                Arc::new(rsi_api::ConnectionApiFactory),
                Value::Null,
            ),
            (
                "rsi.api.devices",
                RestartRequired,
                Arc::new(rsi_api_auth::DeviceAuthFactory),
                json!({"backend":"base"}),
            ),
            (
                "rsi.configuration.access",
                RestartRequired,
                Arc::new(rsi_configuration_access::ConfigurationAccessFactory {
                    browser_slot: crate::application_services::LOCAL_WEB_SLOT,
                }),
                json!({"backend":"base"}),
            ),
        ],
    )
}

#[expect(
    clippy::too_many_lines,
    reason = "One ordered declaration per Service endpoint"
)]
pub(crate) fn register_endpoints(
    builder: &mut crate::StandardAddonBuilder,
    home: Option<std::path::PathBuf>,
    documents: Option<std::path::PathBuf>,
) -> rsi_host::Result<()> {
    let directory_config = json!({"home":home});
    let defaults_config = json!({"documents":documents});
    register(
        builder,
        "rsi.standard.api",
        [
            (
                "rsi.workspace-review.api",
                Replayable,
                Arc::new(rsi_workspace_review::WorkspaceReviewApiFactory),
                Value::Null,
            ),
            (
                "rsi.history.api",
                Replayable,
                Arc::new(rsi_history::HistoryApiFactory),
                Value::Null,
            ),
            (
                "rsi.schedule.api",
                Replayable,
                Arc::new(rsi_schedule::ScheduleApiFactory),
                Value::Null,
            ),
            (
                "rsi.attention",
                RestartRequired,
                Arc::new(rsi_navigation::AttentionFactory),
                Value::Null,
            ),
            (
                "rsi.auxiliary-models",
                RestartRequired,
                Arc::new(rsi_auxiliary_models::AuxiliaryModelsFactory),
                Value::Null,
            ),
            (
                "rsi.acp.api",
                Replayable,
                Arc::new(rsi_acp_api::EndpointFactory),
                Value::Null,
            ),
            (
                "rsi.service.ui",
                RestartRequired,
                Arc::new(rsi_ui::UiFactory),
                Value::Null,
            ),
            (
                "rsi.service.session.ui",
                RestartRequired,
                Arc::new(rsi_session_ui::SessionUiFactory),
                Value::Null,
            ),
            (
                "rsi.session.ui.bindings",
                RestartRequired,
                Arc::new(rsi_session_ui::SessionUiBinderFactory),
                Value::Null,
            ),
            (
                "rsi.ui.api",
                RestartRequired,
                Arc::new(rsi_ui_api::UiApiFactory),
                Value::Null,
            ),
            (
                "rsi.api.devices.operations",
                Replayable,
                Arc::new(rsi_api_device_api::DeviceApiFactory {
                    browser_slot: crate::application_services::LOCAL_WEB_SLOT,
                }),
                Value::Null,
            ),
            (
                "rsi.workspace.api",
                Replayable,
                Arc::new(rsi_workspace_api::WorkspaceApiFactory),
                Value::Null,
            ),
            (
                "rsi.models.api",
                Replayable,
                Arc::new(rsi_ai_models_api::ModelsApiFactory),
                Value::Null,
            ),
            (
                "rsi.settings.api",
                Replayable,
                Arc::new(rsi_settings_api::SettingsApiFactory),
                Value::Null,
            ),
            (
                "rsi.managed-providers",
                RestartRequired,
                Arc::new(rsi_managed_providers::ManagedProvidersFactory::default()),
                json!({"backend":"base"}),
            ),
            (
                "rsi.navigation",
                RestartRequired,
                Arc::new(rsi_navigation::NavigationFactory {
                    browser_slot: crate::application_services::LOCAL_WEB_SLOT,
                }),
                json!({"backend":"base"}),
            ),
            (
                "rsi.media.api",
                Replayable,
                Arc::new(rsi_media_api::MediaApiFactory),
                Value::Null,
            ),
            (
                "rsi.output.api",
                Replayable,
                Arc::new(rsi_spill_api::OutputApiFactory),
                Value::Null,
            ),
            (
                "rsi.session.api",
                Replayable,
                Arc::new(rsi_session_api::SessionApiFactory),
                Value::Null,
            ),
            (
                "rsi.session.files.api",
                RestartRequired,
                Arc::new(rsi_session_files::SessionFilesApiFactory),
                Value::Null,
            ),
            (
                "rsi.session.surfaces.api",
                Replayable,
                Arc::new(rsi_session_surfaces::SessionSurfacesApiFactory),
                Value::Null,
            ),
            (
                "rsi.workspace.plugins.api",
                Replayable,
                Arc::new(rsi_workspace_plugins::WorkspacePluginsFactory),
                Value::Null,
            ),
            (
                "rsi.plugin.host.api",
                RestartRequired,
                Arc::new(rsi_plugin_host_api::PluginHostApiFactory {
                    browser_slot: crate::application_services::LOCAL_WEB_SLOT,
                }),
                Value::Null,
            ),
            #[cfg(any(target_os = "linux", windows))]
            (
                "rsi.browser.authority",
                RestartRequired,
                Arc::new(crate::application_connection::service::BrowserAuthorityFactory),
                Value::Null,
            ),
            #[cfg(unix)]
            (
                "rsi.native-addons.api",
                RestartRequired,
                Arc::new(crate::native_addons::NativeAddonApiFactory),
                Value::Null,
            ),
            (
                "rsi.directory-picker",
                RestartRequired,
                Arc::new(rsi_directory_picker::DirectoryPickerFactory::new(
                    home,
                    crate::application_services::LOCAL_WEB_SLOT,
                )),
                directory_config,
            ),
            (
                "rsi.workspace-default",
                RestartRequired,
                Arc::new(crate::default_workspace::Factory { documents }),
                defaults_config,
            ),
        ],
    )
}
