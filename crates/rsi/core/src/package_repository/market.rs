//! Managed owner access to the native installer.
mod installation;
mod sources;

use super::{
    Catalog, DownloadError, LaunchRepository, PackageStore, Resolution, configured, now, root,
    validate,
};
use async_trait::async_trait;
use installation::{Progress, Reviewed};
use rsi_api_protocol::{
    ApiError, ApiHandler, ApiRegistrarContract, DeviceAdministration, DeviceAdministrationContract,
    json_handler,
};
use rsi_configuration_api::market::{
    Cancel, Discover, Failure, ForgetSource, Install, Listing, Offer, Operation, Package,
    Selection, Status,
};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_packages::Error;
use rsi_settings_protocol::{SettingsContract, SettingsScope};
use std::sync::{Arc, Mutex, OnceLock};

/// Linked by the resident product with the same protocol offers as the CLI.
#[derive(Debug)]
pub struct PackageMarketFactory {
    /// Native storage and launch document roots.
    pub paths: rsi_host::HostPaths,
    /// Interfaces supported by the complete installer.
    pub interfaces: Vec<rsi_packages::Interface>,
}

struct Active {
    id: String,
    catalog: Catalog,
}

#[derive(Default)]
struct CatalogState {
    active: Option<Arc<Active>>,
    reviewed: Option<Reviewed>,
}

fn identity() -> Result<String, Failure> {
    let mut id = [0; 16];
    getrandom::fill(&mut id).map_err(|_| Failure::Failed)?;
    Ok(hex::encode(id))
}

struct Owner {
    paths: rsi_host::HostPaths,
    interfaces: Vec<rsi_packages::Interface>,
    target: String,
    devices: Arc<dyn DeviceAdministration>,
    selection: Mutex<CatalogState>,
    settings: Arc<dyn SettingsScope>,
    launch: OnceLock<Option<LaunchRepository>>,
    progress: Progress,
}

fn admission(error: Error) -> Failure {
    match error {
        Error::Busy => Failure::Busy,
        Error::InUse => Failure::InUse,
        Error::SelectionChanged => Failure::SelectionChanged,
        Error::Required {
            consumer,
            dependency,
        } => Failure::Required {
            consumer,
            dependency,
        },
        Error::Trust(_) | Error::Digest => Failure::Untrusted,
        Error::Invalid(_) => Failure::Invalid,
        Error::MaintenanceIncomplete { .. } | Error::Io(_) => Failure::Failed,
    }
}

fn download(error: DownloadError) -> Failure {
    match error {
        DownloadError::Admission(error) => admission(error),
        DownloadError::Storage(_) => Failure::Failed,
        DownloadError::Http(_) | DownloadError::Network(_) => Failure::Unavailable,
        DownloadError::Invalid(_) => Failure::Invalid,
    }
}

type Reply = Result<Selection, Failure>;

impl Owner {
    fn current(&self) -> Option<Arc<Active>> {
        rsi_counters::observe!(Locking);
        self.selection
            .lock()
            .expect("package listing")
            .active
            .clone()
    }

    fn store(&self) -> Result<PackageStore, Failure> {
        PackageStore::open(&self.paths.data().join("packages")).map_err(admission)
    }

    fn listing(&self, resolution: &Resolution) -> Option<Listing> {
        let active = self.current()?;
        let catalog = &active.catalog;
        let packages = catalog
            .verified
            .repository()
            .packages
            .keys()
            .filter_map(|name| {
                let entry = catalog.selection(name, &self.target)?;
                Some(Offer {
                    selected: resolution
                        .packages
                        .get(name)
                        .map(|entry| entry.digest.clone()),
                    package: Package {
                        name: name.clone(),
                        digest: entry.digest.clone(),
                    },
                })
            })
            .collect();
        Some(Listing {
            id: active.id.clone(),
            source: catalog.source.clone(),
            packages,
        })
    }

    fn selection(&self, resolution: Resolution, after: Option<&str>) -> Reply {
        let (listing, default_source, sources_version, sources, operation) = if after.is_none() {
            let (version, saved) = sources::read(self.settings.as_ref())?;
            let default_source = self.launch.get_or_init(|| {
                let launch = crate::LaunchConfiguration::load(self.paths.config(), false).ok()?;
                configured(launch.repository)
                    .ok()
                    .filter(|source| root(&source.url).is_ok())
            });
            (
                self.listing(&resolution),
                default_source.clone(),
                Some(version),
                saved,
                self.progress.current(),
            )
        } else {
            (None, None, None, Vec::new(), None)
        };
        let mut selected = resolution
            .packages
            .into_iter()
            .skip_while(|(name, _)| after.is_some_and(|previous| name.as_str() <= previous));
        let installed = selected
            .by_ref()
            .take(50)
            .map(|(name, entry)| Package {
                name,
                digest: entry.digest,
            })
            .collect();
        let more = selected.next().is_some();
        Ok(Selection {
            installed,
            more,
            listing,
            default_source,
            sources,
            sources_version,
            operation,
        })
    }

    async fn discover(self: Arc<Self>, request: Discover) -> Reply {
        validate(&request.source).map_err(|_| Failure::Invalid)?;
        let store = self.store()?;
        let (catalog, resolution) = Catalog::open(&store, request.source)
            .await
            .map_err(download)?;
        if let Some(version) = request.save_version {
            sources::update(
                self.settings.as_ref(),
                version,
                &catalog.source.name,
                Some(&catalog.source),
            )
            .await?;
        }
        let active = Arc::new(Active {
            id: identity()?,
            catalog,
        });
        rsi_counters::observe!(Locking);
        self.selection.lock().expect("package listing").active = Some(active);
        self.selection(resolution, None)
    }

    async fn forget(self: Arc<Self>, request: ForgetSource) -> Reply {
        sources::update(
            self.settings.as_ref(),
            request.version,
            &request.source_id,
            None,
        )
        .await?;
        self.selection(self.store()?.resolution().map_err(admission)?, None)
    }

    fn handler<I, O, F, Fut>(self: &Arc<Self>, action: F) -> Arc<dyn ApiHandler>
    where
        I: serde::de::DeserializeOwned + Send + 'static,
        F: Fn(Arc<Self>, I) -> Fut + Send + Sync + 'static,
        O: serde::Serialize + Send + 'static,
        Fut: Future<Output = Result<O, Failure>> + Send + 'static,
    {
        let owner = self.clone();
        json_handler(move |context, request| {
            let work = owner
                .devices
                .owns_managed_slot(crate::application_services::LOCAL_WEB_SLOT, &context.origin)
                .map(|allowed| allowed.then(|| action(owner.clone(), request)));
            async move { Ok(work?.ok_or(ApiError::Unauthorized)?.await) }
        })
    }
}

#[async_trait]
impl PluginFactory for PackageMarketFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(MetaError::Activation(
                "package market takes no configuration".into(),
            ));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<SettingsContract>()
            .requiring_local::<DeviceAdministrationContract>()
            .requiring_local::<ApiRegistrarContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let registrar = plan.local::<ApiRegistrarContract>()?;
        let settings = plan
            .local::<SettingsContract>()?
            .register(sources::spec())
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        let owner = Arc::new(Owner {
            paths: self.paths.clone(),
            interfaces: self.interfaces.clone(),
            devices: plan.local::<DeviceAdministrationContract>()?,
            target: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            settings: settings.scope,
            selection: Mutex::default(),
            launch: OnceLock::new(),
            progress: Progress::new(),
        });
        let handlers = [
            (
                Operation::Status,
                owner.handler(|owner, request: Status| async move {
                    owner.selection(
                        owner.store()?.resolution().map_err(admission)?,
                        request.after.as_deref(),
                    )
                }),
            ),
            (Operation::Discover, owner.handler(Owner::discover)),
            (Operation::ForgetSource, owner.handler(Owner::forget)),
            (Operation::Review, owner.handler(Owner::review)),
            (Operation::Install, owner.handler(Owner::install)),
            (
                Operation::OperationStatus,
                owner.handler(|owner, query| async move { Ok(owner.progress.status(query).await) }),
            ),
            (
                Operation::Cancel,
                owner.handler(|owner, request: Cancel| async move {
                    Ok(owner.cancel(&request.operation_id))
                }),
            ),
            (
                Operation::Remove,
                owner.handler(|owner, request: Package| async move {
                    let resolution = owner
                        .store()?
                        .uninstall_exact(&request.name, &request.digest)
                        .map_err(admission)?;
                    owner.selection(resolution, None)
                }),
            ),
        ];
        let mut registrations = Vec::new();
        for (operation, handler) in handlers {
            registrations.push(
                registrar
                    .register(operation.spec(), handler)
                    .map_err(|error| MetaError::Activation(error.to_string()))?,
            );
        }
        plan.defer(
            "drain package market",
            Box::new(move || {
                Box::pin(async move {
                    for registration in registrations {
                        registration.close().await;
                    }
                    drop(settings.lease);
                    Ok(())
                })
            }),
        )
    }
}
