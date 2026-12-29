pub(crate) const HTTP_PLUGIN: &str = "rsi.connection.http";
#[cfg(any(target_os = "linux", windows))]
pub(crate) const LOCAL_PLUGIN: &str = "rsi.connection.local";

use crate::{Result, RsiError};
#[cfg(any(target_os = "linux", windows))]
use rsi_api_uds_client::{UdsClientConfig, UdsClientFactory};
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
            composition: composition.clone().into_catalog_base(),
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

/// A single publication and the endpoint verified during launcher readiness.
#[derive(Debug)]
pub struct ReadyServiceHost {
    owner: rsi_service_host::HostOwnerMetadata,
    #[cfg(any(target_os = "linux", windows))]
    connection: UdsClientFactory,
}

impl ReadyServiceHost {
    /// Returns the verified owner for an independently negotiated sibling protocol.
    pub fn into_owner(self) -> rsi_service_host::HostOwnerMetadata {
        self.owner
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(crate) async fn attach(
        self,
        parent: &rsi_meta::Context,
        composition: &crate::StandardComposition,
    ) -> Result<crate::ProfileOwner> {
        if !rsi_service_host::owner_process_is_current(&self.owner).map_err(error)? {
            return Err(RsiError::Boot(
                "resident Service Host exited before attachment".into(),
            ));
        }
        start_client(composition, parent, LOCAL_PLUGIN, Arc::new(self.connection)).await
    }
}

/// Negotiates the exact current local API for this attachment.
#[cfg(any(target_os = "linux", windows))]
pub async fn probe_service_host(owner: HostOwnerMetadata) -> Result<ReadyServiceHost> {
    let connection = UdsClientFactory::negotiate(
        rsi_meta::Execution::native(tokio::runtime::Handle::current()),
        configuration(&owner)?,
    )
    .await
    .map_err(error)?;
    Ok(ReadyServiceHost { owner, connection })
}

fn error(error: impl std::fmt::Display) -> RsiError {
    RsiError::Boot(error.to_string())
}

#[cfg(unix)]
pub(crate) fn linked_plugins() -> impl Iterator<Item = &'static str> {
    rsi_client_composition::domain_plugin_ids().chain([
        HTTP_PLUGIN,
        #[cfg(target_os = "linux")]
        LOCAL_PLUGIN,
    ])
}
