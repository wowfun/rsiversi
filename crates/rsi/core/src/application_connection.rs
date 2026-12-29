mod http;
#[cfg(target_os = "linux")]
mod operator;
#[cfg(any(target_os = "linux", windows))]
pub(crate) mod service;
use crate::{
    AgentPresetManager, HostProfileDocument, HostProfileId, ProfileCatalog, RsiError,
    StandardComposition,
};
use async_trait::async_trait;
use rsi_host::{Host, HostBuilder};
use rsi_meta::{
    ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation, UpdateMode,
};
use serde::Deserialize;
use std::sync::{Arc, Mutex};

const CONNECTION: &str = "rsi.application.connection";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Configuration {
    host_profile: HostProfileId,
}

#[derive(Debug)]
struct ConnectionFactory {
    composition: StandardComposition,
    diagnostic: Mutex<Option<RsiError>>,
}
impl ConnectionFactory {
    async fn embedded_service(
        &self,
        plan: &mut ActivationPlan,
    ) -> rsi_meta::Result<(HostProfileDocument, StandardComposition)> {
        let mut composition = self.composition.clone();
        let host = match composition.launch_service.take() {
            Some(selected) => selected,
            None => plan.take_state::<HostProfileDocument>()?,
        };
        composition
            .preflight_service(crate::service_program(&host), None)
            .map_err(|error| self.diagnosed(error))?;
        let presets = AgentPresetManager::open_standard_in(plan.context(), &composition)
            .await
            .map_err(|error| self.diagnosed(error))?;
        let composition = composition
            .with_agent_presets(&presets)
            .map_err(|error| self.diagnosed(error))?;
        plan.defer(
            "close application preset Profile",
            Box::new(move || {
                Box::pin(async move {
                    if presets.shutdown().await.is_clean() {
                        Ok(())
                    } else {
                        Err("application preset cleanup failed".into())
                    }
                })
            }),
        )?;
        Ok((host, composition))
    }

    fn diagnosed(&self, error: impl std::fmt::Display) -> MetaError {
        let mut message = error.to_string();
        if message.len() > 4096 {
            let mut end = 4096;
            while !message.is_char_boundary(end) {
                end -= 1;
            }
            message.truncate(end);
        }
        *(self.diagnostic.lock()).unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(RsiError::Boot(message.clone()));
        MetaError::Activation(message)
    }
}
#[async_trait]
impl PluginFactory for ConnectionFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        rsi_counters::observe!(Serialization);
        let config = Configuration::deserialize(config).map_err(|error| self.diagnosed(error))?;
        if self.composition.host_launcher.is_some() || self.composition.launch_service.is_some() {
            return Ok(PreparedActivation::unchanged());
        }
        let host = ProfileCatalog::new(
            self.composition.paths().clone(),
            self.composition.application_metadata().clone(),
        )
        .host(&config.host_profile)
        .map_err(|error| self.diagnosed(error))?;
        let bytes = std::mem::size_of_val(&host)
            + host.id.as_str().len()
            + host.path.as_ref().map_or(0, std::path::PathBuf::capacity);
        Ok(PreparedActivation::unchanged_with_state(host, bytes))
    }
    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let connection = if let Some(launcher) = &self.composition.host_launcher {
            crate::local_host::connect_resident_service_host(
                plan.context(),
                &self.composition,
                launcher.as_ref(),
            )
            .await
        } else {
            let (host, composition) = self.embedded_service(&mut plan).await?;
            crate::connect_or_embed_service_host(plan.context(), composition, &host).await
        }
        .map_err(|error| self.diagnosed(error))?;
        let exports = self
            .composition
            .addons()
            .publish_domains(&mut plan, crate::addon::DomainLookup::Local(&connection));
        let session = connection.session_service();
        let api = connection.api_client();
        let external = Arc::new(rsi_acp_api::Client::new(api.clone()));
        let workspace = connection.workspace_registry();
        let models = connection.language_models();
        let output = connection.spill_reader();
        let media = connection.media_service();
        let files = connection.session_files();
        let settings = connection.settings_access();
        let lifetime = match connection.mode() {
            crate::ServiceHostConnectionMode::Embedded => rsi_client::ConnectionLifetime::Embedded,
            crate::ServiceHostConnectionMode::Remote => rsi_client::ConnectionLifetime::Remote,
        };
        plan.defer(
            "close application service connection",
            Box::new(move || {
                Box::pin(async move {
                    connection
                        .shutdown()
                        .await
                        .map_err(|error| error.to_string())
                })
            }),
        )?;
        exports.map_err(|error| self.diagnosed(error))?;
        let context = plan.context();
        let supplies = vec![
            context.provide_local::<rsi_api_protocol::ApiClientContract>(api)?,
            context.provide_local::<rsi_acp_protocol::service::ExternalConversationsContract>(
                external,
            )?,
            context.provide_local::<rsi_session_protocol::SessionContract>(session)?,
            context.provide_local::<rsi_session_files::SessionFilesContract>(files)?,
            context.provide_local::<rsi_settings_protocol::SettingsAccessContract>(settings)?,
            context
                .provide_local::<rsi_workspace_protocol::WorkspaceRegistryContract>(workspace)?,
            context.provide_local::<rsi_ai_protocol::LanguageModelsContract>(models)?,
            context.provide_local::<rsi_spill::SpillReaderContract>(output)?,
            context.provide_local::<rsi_media_protocol::MediaContract>(media)?,
            context.provide_local::<rsi_client::ConnectionLifetimeContract>(Arc::new(lifetime))?,
        ];
        plan.defer(
            "withdraw application connection capabilities",
            Box::new(move || {
                Box::pin(async move {
                    drop(supplies);
                    Ok(())
                })
            }),
        )
    }
}

/// Ordered, consuming application bootstrap diagnostics.
#[derive(Debug)]
pub struct ApplicationDiagnostics(Vec<Arc<dyn rsi_application::ApplicationDiagnostic>>);
impl ApplicationDiagnostics {
    /// Returns the first actionable owner diagnostic.
    pub fn take(&self) -> Option<RsiError> {
        self.0.iter().find_map(|owner| owner.take_diagnostic())
    }
}
impl rsi_application::ApplicationDiagnostic for ConnectionFactory {
    fn take_diagnostic(&self) -> Option<RsiError> {
        self.diagnostic
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

/// Freezes the explicitly supplied application catalog without activating a backend.
pub fn standard_application_host(
    composition: crate::ApplicationComposition,
    arguments: Vec<std::ffi::OsString>,
) -> crate::Result<(Host, ApplicationDiagnostics)> {
    let crate::ApplicationComposition {
        service,
        catalog,
        extras,
    } = composition;
    let application = catalog.build(&service, arguments)?;
    if !application
        .addons
        .matches_plugins(catalog.metadata().plugins())
    {
        return Err(boot(
            "application catalog factories differ from reserved metadata",
        ));
    }
    application
        .addons
        .validate_application_only()
        .map_err(boot)?;
    let addons = service
        .addons()
        .merged_set(&application.addons)
        .map_err(boot)?
        .merged_set(&extras)
        .map_err(boot)?;
    addons
        .validate_platform(&format!(
            "{}-{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ))
        .map_err(boot)?;
    let mut host = HostBuilder::new(service.paths().clone())
        .runtime_limits(crate::runtime_policy::runtime_limits());
    addons
        .register_into(&mut host, crate::AddonScope::Application)
        .map_err(boot)?;
    Ok((
        host.build().map_err(boot)?,
        ApplicationDiagnostics(application.diagnostics),
    ))
}

/// IDs of core-owned application connection adapters; no factory is instantiated.
pub const BASE_APPLICATION_PLUGINS: &[&str] = &[
    CONNECTION,
    "rsi.directory-picker.client",
    "rsi.workspace-default.client",
    "rsi.credentials.local",
    "rsi.application.http",
    #[cfg(any(target_os = "linux", windows))]
    "rsi.application.service",
    #[cfg(any(target_os = "linux", windows))]
    "rsi.application.acp-service",
    #[cfg(target_os = "linux")]
    "rsi.application.operator",
];

/// Encapsulated connection and Service adapters consumed by an application catalog.
pub fn base_application_catalog(
    composition: StandardComposition,
) -> crate::Result<crate::ApplicationCatalog> {
    let connection = Arc::new(ConnectionFactory {
        composition,
        diagnostic: Mutex::new(None),
    });
    let mut builder = crate::StandardAddonBuilder::new("rsi.application.services");
    register_contracts(&mut builder)?;
    for (id, factory) in [
        (CONNECTION, connection.clone() as Arc<dyn PluginFactory>),
        (
            "rsi.workspace-default.client",
            Arc::new(rsi_workspace_default_api::ClientFactory),
        ),
        (
            "rsi.directory-picker.client",
            Arc::new(rsi_directory_picker_api::ClientFactory),
        ),
        (
            "rsi.credentials.local",
            Arc::new(connection.composition.credentials_factory()),
        ),
        (
            "rsi.application.http",
            Arc::new(http::HttpFactory(connection.clone())),
        ),
        #[cfg(any(target_os = "linux", windows))]
        (
            "rsi.application.service",
            Arc::new(service::ServiceFactory(connection.clone(), false)),
        ),
        #[cfg(any(target_os = "linux", windows))]
        (
            "rsi.application.acp-service",
            Arc::new(service::ServiceFactory(connection.clone(), true)),
        ),
        #[cfg(target_os = "linux")]
        (
            "rsi.application.operator",
            Arc::new(operator::OperatorFactory(connection.clone())),
        ),
    ] {
        builder
            .register_factory(
                crate::AddonScope::Application,
                id,
                env!("CARGO_PKG_VERSION"),
                UpdateMode::RestartRequired,
                factory,
            )
            .map_err(boot)?;
    }
    Ok(crate::ApplicationCatalog {
        addons: crate::StandardAddonSet::new([builder.build().map_err(boot)?]).map_err(boot)?,
        diagnostics: vec![connection],
    })
}
fn boot(error: impl std::fmt::Display) -> RsiError {
    RsiError::Boot(error.to_string())
}

fn register_contracts(builder: &mut crate::StandardAddonBuilder) -> crate::Result<()> {
    let scope = crate::AddonScope::Application;
    builder
        .register_local_contract_at::<rsi_workspace_default_api::ClientContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_directory_picker_api::ClientContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_acp_agent::AgentBackendContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<crate::application_services::AcpAttachmentContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<crate::application_services::RemoteServiceContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_credentials_protocol::CredentialsResolveContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_credentials_protocol::CredentialsAdminContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_settings_protocol::SettingsAccessContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_media_protocol::MediaReadContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_api_protocol::ApiClientContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_application::ApplicationRunContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_client::ConnectionLifetimeContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_session_files::SessionFilesContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_acp_protocol::service::ExternalConversationsContract>(
            scope,
        )
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_session_protocol::SessionContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_workspace_protocol::WorkspaceRegistryContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_ai_protocol::LanguageModelsContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_spill::SpillReaderContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_media_protocol::MediaContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_api_protocol::DeviceAdministrationContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_api_device_api::BrowserPairingContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_api_http::HttpListenerContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_api_http::BrowserOwnerContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_api_protocol::ApiDispatchContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_api_protocol::DeviceAuthenticationContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<rsi_api_protocol::ConnectionDescriptionContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<crate::application_services::LocalBrowserAdministrationContract>(scope)
        .map_err(boot)?;
    builder
        .register_local_contract_at::<crate::application_services::ServingServiceContract>(scope)
        .map_err(boot)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_meta::{PayloadLimits, ResolvedFactory, Runtime, RuntimeLimits};

    #[derive(Debug)]
    struct Resident;

    #[async_trait]
    impl crate::LocalHostLauncher for Resident {
        async fn ensure_started(
            &self,
            _: &rsi_host::HostPaths,
        ) -> crate::Result<crate::ReadyServiceHost> {
            panic!("preparation must not start a Host");
        }
    }

    #[tokio::test]
    async fn resident_and_frozen_selections_need_no_opaque_activation_state() {
        let temporary = tempfile::tempdir().unwrap();
        let [config, data, state, cache, tmp] =
            ["config", "data", "state", "cache", "tmp"].map(|key| temporary.path().join(key));
        let paths = rsi_host::HostPaths::new(config, data, state, cache, tmp).unwrap();
        let composition = StandardComposition::new(
            paths.clone(),
            std::collections::BTreeMap::new(),
            None,
            crate::ApplicationCatalogMetadata::default(),
        );
        let selected = ProfileCatalog::new(paths, crate::ApplicationCatalogMetadata::default())
            .host(&HostProfileId::new("standard").unwrap())
            .unwrap();
        let runtime = Runtime::new(RuntimeLimits {
            payloads: PayloadLimits {
                maximum_prepared_state_bytes: 1,
                ..PayloadLimits::default()
            },
            ..RuntimeLimits::default()
        })
        .unwrap();
        for input in [
            composition.clone().with_host_launcher(Arc::new(Resident)),
            composition.with_launch_service(selected),
        ] {
            let factory = Arc::new(ConnectionFactory {
                composition: input,
                diagnostic: Mutex::new(None),
            });
            assert!(
                factory
                    .prepare(&serde_json::json!({"host_profile":"../escape"}))
                    .is_err()
            );
            let connection =
                ResolvedFactory::linked(CONNECTION, "1", UpdateMode::RestartRequired, factory);
            let prepared = runtime
                .prepare(
                    connection,
                    serde_json::json!({"host_profile":"not-installed"}),
                )
                .unwrap();
            drop(prepared);
        }
        assert!(runtime.shutdown().await.is_complete());
    }
}
