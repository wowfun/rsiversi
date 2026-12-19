//! Managed owner access to the native installer.
use super::{
    Catalog, DownloadError, LaunchRepository, PackageStore, Resolution, configured, now, root,
    validate,
};
use async_trait::async_trait;
use rsi_api_protocol::{
    ApiError, ApiHandler, ApiRegistrarContract, DeviceAdministration, DeviceAdministrationContract,
    json_handler,
};
use rsi_configuration_api::market::{
    Failure, Install, Listing, Offer, Operation, Package, Selection, Status,
};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_packages::Error;
use std::sync::{Arc, Mutex};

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

struct Owner {
    paths: rsi_host::HostPaths,
    interfaces: Vec<rsi_packages::Interface>,
    target: String,
    devices: Arc<dyn DeviceAdministration>,
    active: Mutex<Option<Arc<Active>>>,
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
        self.active.lock().expect("package listing").clone()
    }

    fn store(&self) -> Result<PackageStore, Failure> {
        PackageStore::open(&self.paths.data().join("packages")).map_err(admission)
    }

    fn selection(&self, resolution: Resolution, after: Option<&str>) -> Reply {
        let mut listing = None;
        let mut default_source = None;
        if after.is_none() {
            if let Some(active) = self.current() {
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
                listing = Some(Listing {
                    id: active.id.clone(),
                    source: catalog.source.clone(),
                    packages,
                });
            } else {
                let launch = crate::LaunchConfiguration::load(self.paths.config(), false)
                    .map_err(|_| Failure::Failed)?;
                default_source = configured(launch.repository)
                    .ok()
                    .filter(|source| root(&source.url).is_ok());
            }
        }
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
        })
    }

    async fn discover(self: Arc<Self>, source: LaunchRepository) -> Reply {
        validate(&source).map_err(|_| Failure::Invalid)?;
        let store = self.store()?;
        let (catalog, resolution) = Catalog::open(&store, source).await.map_err(download)?;
        let mut id = [0; 16];
        getrandom::fill(&mut id).map_err(|_| Failure::Failed)?;
        let active = Arc::new(Active {
            id: hex::encode(id),
            catalog,
        });
        *rsi_counters::observe!(Locking, self.active.lock()).expect("package listing") =
            Some(active);
        self.selection(resolution, None)
    }

    async fn install(self: Arc<Self>, request: Install) -> Reply {
        let active = self
            .current()
            .filter(|active| active.id == request.listing)
            .ok_or(Failure::SourceChanged)?;
        let catalog = &active.catalog;
        if catalog.verified.repository().expires <= now().map_err(download)? {
            return Err(Failure::SourceChanged);
        }
        let store = self.store()?;
        let files = catalog
            .download(
                self.paths.tmp(),
                vec![request.name],
                &self.interfaces,
                &self.target,
            )
            .await
            .map_err(download)?;
        tokio::task::spawn_blocking(move || {
            let files = files;
            let resolution = store
                .install_checked(
                    &files.sources,
                    std::slice::from_ref(&active.catalog.verified),
                    &self.interfaces,
                    &self.target,
                    || {
                        if self
                            .current()
                            .is_some_and(|value| Arc::ptr_eq(&value, &active))
                            && now().is_ok_and(|time| {
                                time < active.catalog.verified.repository().expires
                            })
                        {
                            Ok(())
                        } else {
                            Err(Error::SelectionChanged)
                        }
                    },
                )
                .map_err(|error| match error {
                    Error::SelectionChanged => Failure::SourceChanged,
                    other => admission(other),
                })?;
            self.selection(resolution, None)
        })
        .await
        .map_err(|_| Failure::Failed)?
    }

    fn handler<I, F, Fut>(self: &Arc<Self>, action: F) -> Arc<dyn ApiHandler>
    where
        I: serde::de::DeserializeOwned + Send + 'static,
        F: Fn(Arc<Self>, I) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Reply> + Send + 'static,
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
            .requiring_local::<DeviceAdministrationContract>()
            .requiring_local::<ApiRegistrarContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let registrar = plan.local::<ApiRegistrarContract>()?;
        let owner = Arc::new(Owner {
            paths: self.paths.clone(),
            interfaces: self.interfaces.clone(),
            devices: plan.local::<DeviceAdministrationContract>()?,
            target: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            active: Mutex::new(None),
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
            (Operation::Install, owner.handler(Owner::install)),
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
                    Ok(())
                })
            }),
        )
    }
}
