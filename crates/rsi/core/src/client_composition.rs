pub(crate) const HTTP_PLUGIN: &str = "rsi.connection.http";
#[cfg(any(target_os = "linux", windows))]
pub(crate) const LOCAL_PLUGIN: &str = "rsi.connection.local";

use crate::{Result, RsiError};
#[cfg(any(target_os = "linux", windows))]
use rsi_api_uds_client::{UdsClient, UdsClientConfig, UdsClientFactory};
use rsi_host::{Profile, ProfileEntry, ProfileProgram};
use rsi_meta::{ConfigValue, PluginFactory, UpdateMode};
#[cfg(any(target_os = "linux", windows))]
use rsi_service_host::{HostOwnerMetadata, HostOwnerMode, local_compatibility_key};
use std::sync::Arc;

#[cfg(any(target_os = "linux", windows))]
pub(crate) fn configuration(owner: &HostOwnerMetadata) -> Result<UdsClientConfig> {
    if !owner.is_compatible_with_current().map_err(error)? || owner.mode != HostOwnerMode::Daemon {
        return Err(RsiError::Boot(
            "owner does not describe a compatible daemon API".into(),
        ));
    }
    let socket = owner
        .socket_path
        .as_deref()
        .ok_or_else(|| RsiError::Boot("daemon has no endpoint".into()))?;
    Ok(UdsClientConfig {
        #[cfg(unix)]
        socket: socket.to_owned(),
        #[cfg(windows)]
        socket: rsi_api_uds_client::PipeName::new(socket).map_err(error)?,
        endpoint_id: owner
            .endpoint_id
            .clone()
            .ok_or_else(|| RsiError::Boot("daemon has no deployment identity".into()))?,
        host_epoch: owner.host_epoch.clone(),
        compatibility: local_compatibility_key(&owner.launch_key).map_err(error)?,
        #[cfg(windows)]
        process_id: owner.pid,
        #[cfg(windows)]
        process_start_token: owner.process_start_token.clone(),
    })
}

#[cfg(any(target_os = "linux", windows))]
pub(crate) async fn connect(
    owner: &HostOwnerMetadata,
    parent: &rsi_meta::Context,
    composition: &crate::StandardComposition,
) -> Result<crate::ProfileOwner> {
    let factory = UdsClientFactory::try_from(configuration(owner)?).map_err(error)?;
    start_client(composition, parent, LOCAL_PLUGIN, Arc::new(factory)).await
}

pub(crate) async fn start_client(
    composition: &crate::StandardComposition,
    parent: &rsi_meta::Context,
    plugin: &'static str,
    factory: Arc<dyn PluginFactory>,
) -> Result<crate::ProfileOwner> {
    let program = ProfileProgram::from_profile(Profile::default());
    #[cfg(unix)]
    let catalog = composition.native_subscription().map(|(staging, changes)| {
        let source = Arc::new(ClientCatalog {
            composition: composition.catalog_base(),
            staging,
            plugin,
            factory: factory.clone(),
        });
        (source, changes)
    });
    let host = client_host(composition, plugin, factory).map_err(error)?;
    let paths = composition.paths().clone();
    #[cfg(unix)]
    if let Some((source, changes)) = catalog {
        let profile = rsi_application::ScopedProfile::start_subscribed(
            &host, parent, program, source, changes,
        )
        .await
        .map_err(error)?;
        return Ok(crate::ProfileOwner::scoped(paths, profile));
    }
    crate::ProfileOwner::start_scoped(host, paths, parent, program).await
}

fn client_host(
    composition: &crate::StandardComposition,
    plugin: &'static str,
    factory: Arc<dyn PluginFactory>,
) -> rsi_host::Result<rsi_host::Host> {
    let (mut builder, mut entries) = rsi_client_composition::domain_clients("native")?;
    builder.register_linked(
        plugin,
        env!("CARGO_PKG_VERSION"),
        UpdateMode::RestartRequired,
        factory,
    )?;
    entries.insert(
        0,
        ProfileEntry::new("connection", plugin, ConfigValue::Null),
    );
    builder.register_fragment(rsi_host::ProfileFragment::new(
        "rsi.standard.clients",
        entries,
    ))?;
    composition
        .addons()
        .register_into(&mut builder, crate::AddonScope::Client)?;
    builder.build()
}

#[cfg(unix)]
#[derive(Debug)]
struct ClientCatalog {
    composition: crate::StandardComposition,
    staging: crate::native_addons::NativeStaging,
    plugin: &'static str,
    factory: Arc<dyn PluginFactory>,
}
#[cfg(unix)]
impl rsi_application::ProfileCatalogSource for ClientCatalog {
    fn snapshot(&self) -> rsi_host::Result<Arc<rsi_host::Host>> {
        let composition = self
            .composition
            .clone()
            .with_native_staging(self.staging.clone())
            .map_err(|error| rsi_host::HostError::Bootstrap(error.to_string()))?;
        client_host(&composition, self.plugin, self.factory.clone()).map(Arc::new)
    }
    fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.staging.manager.changes()
    }
}

/// Reads Local bounded restart impact without granting shutdown or configuration authority.
#[cfg(any(target_os = "linux", windows))]
pub async fn workflow_restart_impact(
    owner: &HostOwnerMetadata,
) -> Result<rsi_inspector::WorkflowImpact> {
    let client = Arc::new(
        UdsClient::connect(
            rsi_meta::Execution::native(tokio::runtime::Handle::current()),
            configuration(owner)?,
        )
        .await
        .map_err(error)?,
    );
    let result = rsi_inspector::InspectorClient::new(client.clone())
        .workflows()
        .await
        .map_err(error);
    client.close().await;
    result
}

/// Negotiates the exact current local API and retires the short-lived readiness client.
#[cfg(any(target_os = "linux", windows))]
pub async fn probe_service_host(owner: &HostOwnerMetadata) -> Result<()> {
    let client = UdsClient::connect(
        rsi_meta::Execution::native(tokio::runtime::Handle::current()),
        configuration(owner)?,
    )
    .await
    .map_err(error)?;
    client.close().await;
    Ok(())
}

fn error(error: impl std::fmt::Display) -> RsiError {
    RsiError::Boot(error.to_string())
}

#[cfg(unix)]
pub(crate) fn linked_plugins() -> rsi_host::Result<Vec<String>> {
    let (_, entries) = rsi_client_composition::domain_clients("native")?;
    let mut plugins: Vec<_> = entries
        .iter()
        .map(|entry| entry.plugin().as_str().to_owned())
        .collect();
    plugins.push(HTTP_PLUGIN.into());
    #[cfg(any(target_os = "linux", windows))]
    plugins.push(LOCAL_PLUGIN.into());
    Ok(plugins)
}
