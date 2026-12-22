//! Ordinary Host plugin supervising independently leased HTTP listener children.
use async_trait::async_trait;
use rsi::application_services::{LocalBrowserAdministration, LocalBrowserAdministrationContract};
use rsi_api_http::{HttpAssetsContract, HttpListener, HttpListenerContract};
use rsi_api_protocol::{
    ApiDispatchContract, ConnectionDescriptionContract, DeviceAuthentication,
    DeviceAuthenticationContract,
};
use rsi_host::{HostPaths, ProfileEntry, ProfileFragment};
use rsi_meta::{
    ActivationPlan, ConfigValue, Context, FiberHandle, FiberState, MetaError, PluginFactory,
    PreparedActivation, ResolvedFactory, UpdateMode,
};
use rsi_service_host::{LocalServiceListener, LocalStream, ServiceOwnerContract};
use rsi_web_assets::{SharedAssetPool, SharedAssetPoolContract, WebAssetControlContract};
use rsi_web_control::{Assets, Command, Reply, Request, decode_frame, encode_frame};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio_util::sync::CancellationToken;

/// Interface offers of the linked native product, including its optional UI transport.
pub fn supported_protocols() -> Vec<rsi_api_protocol::ProtocolDescriptor> {
    let mut protocols = rsi::product_protocols();
    #[cfg(feature = "parity-counters")]
    protocols.push(rsi::parity_counters_descriptor());
    protocols.extend([
        rsi_web_control::protocol_descriptor(),
        rsi_web_assets_api::protocol_descriptor(),
    ]);
    protocols
}

#[test]
fn counter_descriptor_requires_the_instrumented_build() {
    let protocols = supported_protocols();
    assert_eq!(
        protocols
            .iter()
            .any(|protocol| protocol.name == "rsi.host.parity-counters"),
        cfg!(feature = "parity-counters")
    );
}

/// Explicit application-layer contribution to the resident Service composition.
pub fn service_addons(paths: HostPaths) -> rsi::Result<rsi::StandardAddonSet> {
    let mut builder = rsi::StandardAddonBuilder::new("rsi.resident.web");
    builder
        .register_local_contract::<rsi_extension::ExtensionContract>()
        .map_err(boot)?;
    builder
        .register_local_contract::<super::application::ApplicationContract>()
        .map_err(boot)?;
    builder
        .register_linked(
            "rsi.web.application",
            env!("CARGO_PKG_VERSION"),
            UpdateMode::RestartRequired,
            Arc::new(super::application::Factory(paths.clone())),
        )
        .map_err(boot)?;
    builder
        .register_local_contract::<HttpAssetsContract>()
        .map_err(boot)?;
    builder
        .register_local_contract::<HttpListenerContract>()
        .map_err(boot)?;
    builder
        .register_local_contract::<WebAssetControlContract>()
        .map_err(boot)?;
    builder
        .register_local_contract::<SharedAssetPoolContract>()
        .map_err(boot)?;
    builder
        .register_linked(
            "rsi.package.market",
            env!("CARGO_PKG_VERSION"),
            UpdateMode::RestartRequired,
            Arc::new(rsi::package_repository::PackageMarketFactory {
                paths: paths.clone(),
                interfaces: supported_protocols(),
            }),
        )
        .map_err(boot)?;
    builder
        .register_linked(
            "rsi.service.web",
            env!("CARGO_PKG_VERSION"),
            UpdateMode::RestartRequired,
            Arc::new(ManagerFactory(paths)),
        )
        .map_err(boot)?;
    builder
        .register_fragment(ProfileFragment::new(
            "rsi.resident.web",
            [
                ProfileEntry::new("rsi.service.web", "rsi.service.web", ConfigValue::Null),
                ProfileEntry::new(
                    "rsi.package.market",
                    "rsi.package.market",
                    ConfigValue::Null,
                ),
            ],
        ))
        .map_err(boot)?;
    rsi::StandardAddonSet::new([builder.build().map_err(boot)?]).map_err(boot)
}
fn boot(error: impl std::fmt::Display) -> rsi::RsiError {
    rsi::RsiError::Boot(error.to_string())
}
fn failure(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}

#[derive(Debug)]
struct ManagerFactory(HostPaths);
#[async_trait]
impl PluginFactory for ManagerFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(failure("Web manager takes no configuration"));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<ServiceOwnerContract>()
            .requiring_local::<ApiDispatchContract>()
            .requiring_local::<ConnectionDescriptionContract>()
            .requiring_local::<DeviceAuthenticationContract>()
            .requiring_local::<LocalBrowserAdministrationContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let listener = LocalServiceListener::bind(plan.local::<ServiceOwnerContract>()?, "web")
            .map_err(failure)?;
        let manager = Arc::new(Manager {
            context: plan.context().clone(),
            paths: self.0.clone(),
            epoch: plan
                .local::<ConnectionDescriptionContract>()?
                .host_epoch
                .clone(),
            browser: tokio::sync::Mutex::new(None),
            creation: tokio::sync::Mutex::new(()),
            desktop: tokio::sync::Mutex::default(),
            generation: std::sync::atomic::AtomicU64::new(0),
            assets: std::sync::Mutex::new(Vec::new()),
            shared_assets: SharedAssetPool::new(),
            attachments: tokio::sync::Semaphore::new(16),
            administration: plan.local::<LocalBrowserAdministrationContract>()?,
            authentication: plan.local::<DeviceAuthenticationContract>()?,
        });
        let stop = CancellationToken::new();
        let guard = stop.clone().drop_guard();
        let modules_changed = crate::workbench::on_plugin_web_modules_changed(plan.context(), {
            let manager = Arc::clone(&manager);
            move |trusted_inline_styles| manager.sync_plugin_web_modules(trusted_inline_styles)
        });
        let task = plan.context().runtime().execution().spawn(async move {
            let mut tasks = tokio::task::JoinSet::new();
            loop {
                let stream = tokio::select! { biased;
                    () = stop.cancelled() => break,
                    _ = tasks.join_next(), if !tasks.is_empty() => continue,
                    stream = listener.accept() => stream,
                };
                let Ok(mut stream) = stream else {
                    tokio::select! { () = stop.cancelled() => break, () = tokio::time::sleep(Duration::from_millis(50)) => {} }
                    continue;
                };
                rsi_counters::observe!(Budgets);
                if tasks.len() >= 32 {
                    let _ = tokio::time::timeout(Duration::from_millis(100), encode_frame(&mut stream,
                        &Reply::Error { message: "Web control capacity exhausted".into() })).await;
                    continue;
                }
                let manager = manager.clone();
                let stop = stop.child_token();
                tasks.spawn(async move { manager.serve(stream, stop).await; });
            }
            // Each admitted creation finishes adoption before cancellation disposes it.
            while tasks.join_next().await.is_some() {}
            manager.stop().await.map_err(|e| e.to_string())
        });
        plan.defer(
            "drain resident Web listeners",
            Box::new(move || {
                Box::pin(async move {
                    drop(modules_changed);
                    drop(guard);
                    task.await.map_err(|_| "Web manager failed".to_owned())?
                })
            }),
        )
    }
}

struct Manager {
    attachments: tokio::sync::Semaphore,
    assets: std::sync::Mutex<Vec<std::sync::Weak<ListenerAssets>>>,
    shared_assets: SharedAssetPool,
    context: Context,
    paths: HostPaths,
    epoch: rsi_api_protocol::HostEpoch,
    browser: tokio::sync::Mutex<Option<Listener>>,
    creation: tokio::sync::Mutex<()>,
    desktop: tokio::sync::Mutex<std::sync::Weak<DesktopWindow>>,
    generation: std::sync::atomic::AtomicU64,
    administration: Arc<dyn LocalBrowserAdministration>,
    authentication: Arc<dyn DeviceAuthentication>,
}
struct DesktopWindow {
    source: Assets,
    wake: tokio::sync::Notify,
}
struct Listener {
    desktop: Option<Arc<DesktopWindow>>,
    assets: Option<Arc<ListenerAssets>>,
    fiber: FiberHandle,
    http: Arc<dyn HttpListener>,
    requested_port: Option<u16>,
    tickets: Option<Arc<crate::tickets::Tickets>>,
    gateway_lifetime: Option<CancellationToken>,
}
struct ListenerAssets {
    source: Assets,
    control: Arc<rsi_web_assets::WebAssetControl>,
    workbench: Option<Arc<crate::workbench::WorkbenchDocumentHandler>>,
    package: tokio::sync::Mutex<Option<Arc<rsi_packages::PackageLease>>>,
}
impl Listener {
    fn ready(&self, ticket: Option<String>) -> Reply {
        Reply::Ready {
            address: self.http.address(),
            ticket,
            desktop_bridge: self
                .assets
                .as_ref()
                .and_then(|assets| assets.control.desktop_bridge().ok().flatten()),
        }
    }
    async fn wait_for_peer(&self, stream: &mut dyn LocalStream) {
        let mut byte = [0];
        let Some(window) = &self.desktop else {
            let _ = stream.read(&mut byte).await;
            return;
        };
        loop {
            tokio::select! {
                biased;
                _ = stream.read(&mut byte) => break,
                () = window.wake.notified() => {
                    if stream.write_u8(rsi_web_control::DESKTOP_WAKE).await.is_err() {
                        break;
                    }
                }
            }
        }
    }
    async fn close(self) -> rsi_meta::Result<()> {
        drop(self.desktop);
        if let Some(tickets) = &self.tickets {
            tickets.clear();
        }
        if let Some(lifetime) = &self.gateway_lifetime {
            lifetime.cancel();
        }
        let report = self.fiber.dispose().await;
        if report.is_clean() {
            Ok(())
        } else {
            Err(failure("listener cleanup failed"))
        }
    }
}
impl Manager {
    async fn desktop(&self, assets: Assets) -> rsi_meta::Result<Listener> {
        let state = self.paths.state().to_owned();
        let identity =
            tokio::task::spawn_blocking(move || crate::desktop_port::DesktopPort::load(&state))
                .await
                .map_err(failure)?
                .map_err(|error| failure(format!("Desktop port identity: {error}")))?;
        let port = identity.port.map_or(0, std::num::NonZeroU16::get);
        let listener = self
            .start(Some(assets), Some(port), None, Some(rsi_api_http::LoopbackFrontend::WebView))
            .await
            .map_err(|error| {
                failure(format!(
                    "Desktop listener on port {port}: {error}; close any other Desktop window or release the retained port"
                ))
            })?;
        let actual_bridge = listener
            .assets
            .as_ref()
            .and_then(|a| a.control.desktop_bridge().ok().flatten());
        if let Err(bridge_err) = rsi_desktop_bridge::admit_frontend(actual_bridge.as_ref()) {
            let _ = listener.close().await;
            return Err(failure(bridge_err));
        }
        if identity.port.is_none() {
            let bound = std::num::NonZeroU16::new(listener.http.address().port())
                .expect("bound TCP listener has a nonzero port");
            let published = tokio::task::spawn_blocking(move || identity.publish(bound))
                .await
                .map_err(failure)
                .and_then(|result| result.map_err(failure));
            if let Err(error) = published {
                listener.close().await?;
                return Err(failure(format!("Desktop port publication: {error}")));
            }
        }
        Ok(listener)
    }
    async fn acquire_package(
        &self,
        name: &str,
    ) -> rsi_meta::Result<Arc<rsi_packages::PackageLease>> {
        let path = self.paths.data().join("packages");
        let name = name.to_owned();
        tokio::task::spawn_blocking(move || {
            rsi_packages::PackageStore::open(&path)?
                .acquire(&name)
                .map(Arc::new)
        })
        .await
        .map_err(failure)?
        .map_err(failure)
    }
    async fn ticket(&self, listener: &Listener) -> rsi_meta::Result<String> {
        let device = self.administration.launch().await.map_err(failure)?;
        // A cached device must never resurrect a revoked or rotated credential.
        self.authentication
            .authenticate(&device.token)
            .map_err(failure)?;
        let ticket = listener
            .tickets
            .as_ref()
            .ok_or_else(|| failure("listener has no browser tickets"))?
            .mint(device.token)
            .map_err(failure)?;
        Ok(ticket.expose_secret().to_owned())
    }
    async fn launch(&self, port: Option<u16>, assets: Option<Assets>) -> rsi_meta::Result<Reply> {
        use futures_util::FutureExt as _;
        use std::sync::atomic::Ordering;
        let generation = self.generation.load(Ordering::Acquire);
        rsi_counters::observe!(Locking);
        let _creation = self.creation.lock().await;
        rsi_counters::observe!(Verification);
        if generation != self.generation.load(Ordering::Acquire) {
            return Err(failure("Web launch was stopped"));
        }
        rsi_counters::observe!(Locking);
        let mut browser = self.browser.lock().await;
        if browser
            .as_ref()
            .is_some_and(|active| active.http.stopped().now_or_never().is_some())
            && let Some(stopped) = browser.take()
        {
            drop(browser);
            stopped.close().await?;
            browser = rsi_counters::observe!(Locking, self.browser.lock()).await;
        }
        if let Some(active) = browser.as_ref() {
            if port.is_some_and(|p| {
                Some(p) != active.requested_port && p != active.http.address().port()
            }) || assets.as_ref().is_some_and(|source| {
                Some(source) != active.assets.as_ref().map(|assets| &assets.source)
            }) {
                return Err(failure(
                    "Web is already running with another port or source; use rsi web stop first",
                ));
            }
        } else {
            drop(browser);
            let listener = self
                .start(
                    Some(assets.unwrap_or_default()),
                    Some(port.unwrap_or(crate::local_web::DEFAULT_PORT)),
                    None,
                    None,
                )
                .await?;
            let ticket = match self.ticket(&listener).await {
                Ok(ticket) => ticket,
                Err(error) => {
                    listener.close().await?;
                    return Err(error);
                }
            };
            browser = rsi_counters::observe!(Locking, self.browser.lock()).await;
            rsi_counters::observe!(Verification);
            if generation != self.generation.load(Ordering::Acquire) {
                drop(browser);
                listener.close().await?;
                return Err(failure("Web launch was stopped"));
            }
            let ready = listener.ready(Some(ticket));
            *browser = Some(listener);
            return Ok(ready);
        }
        let active = browser.as_ref().expect("adopted listener");
        let ticket = self.ticket(active).await?;
        rsi_counters::observe!(Verification);
        if generation != self.generation.load(Ordering::Acquire) {
            return Err(failure("Web launch was stopped"));
        }
        Ok(active.ready(Some(ticket)))
    }
    async fn stop(&self) -> rsi_meta::Result<()> {
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        // Creation owns cleanup until it observes the fence. Status stays free.
        rsi_counters::observe!(Locking);
        let _creation = self.creation.lock().await;
        rsi_counters::observe!(Locking);
        let listener = self.browser.lock().await.take();
        if let Some(listener) = listener {
            listener.close().await?;
        }
        Ok(())
    }
    async fn status(&self) -> rsi_meta::Result<Reply> {
        use futures_util::FutureExt as _;
        rsi_counters::observe!(Locking);
        let mut browser = self.browser.lock().await;
        if browser
            .as_ref()
            .is_some_and(|active| active.http.stopped().now_or_never().is_some())
        {
            let stopped = browser.take().expect("observed listener");
            drop(browser);
            stopped.close().await?;
            return Ok(Reply::Stopped {});
        }
        Ok(browser
            .as_ref()
            .map_or(Reply::Stopped {}, |active| active.ready(None)))
    }
    fn sync_plugin_web_modules(&self, trusted_inline_styles: bool) {
        let listeners = {
            rsi_counters::observe!(Locking);
            let mut assets = self.assets.lock().expect("listener assets");
            assets.retain(|value| value.strong_count() != 0);
            assets
                .iter()
                .filter_map(std::sync::Weak::upgrade)
                .collect::<Vec<_>>()
        };
        for active in listeners {
            let _ = active
                .control
                .reconfigure_inline_styles(trusted_inline_styles);
            let ctx = self.context.clone();
            let control = Arc::clone(&active.control);
            let workbench = active.workbench.clone();
            let _ = self.context.runtime().execution().spawn(async move {
                // Reconcile against the committed local contract once `activate()` finishes
                // promoting its supplies from `Loading` to `Active`.
                crate::workbench::sync_host_inline_styles(&ctx, &control);
                if let Some(workbench) = workbench {
                    let _ = workbench.refresh(None).await;
                }
            });
        }
    }
    async fn refresh(&self, package: &str) -> rsi_meta::Result<Reply> {
        let listeners = {
            rsi_counters::observe!(Locking);
            let mut assets = self.assets.lock().expect("listener assets");
            assets.retain(|value| value.strong_count() != 0);
            assets
                .iter()
                .filter_map(std::sync::Weak::upgrade)
                .collect::<Vec<_>>()
        };
        let mut restart_required = false;
        for active in listeners {
            crate::workbench::sync_host_inline_styles(&self.context, &active.control);
            if let Assets::Package {
                package: name,
                export,
            } = &active.source
                && name == package
            {
                rsi_counters::observe!(Locking);
                let mut retained = active.package.lock().await;
                let lease = self.acquire_package(name).await?;
                if retained.as_ref().is_some_and(|old| {
                    rsi_counters::observe!(Verification, old.digest() == lease.digest())
                }) {
                    if let Some(workbench) = &active.workbench
                        && workbench.refresh(None).await.map_err(failure)?
                    {
                        restart_required = true;
                    }
                    continue;
                }
                lease
                    .manifest()
                    .admit_interfaces(&supported_protocols())
                    .map_err(failure)?;
                let directory = lease
                    .export(export, rsi_packages::ExportKind::WebAssets)
                    .map_err(failure)?;
                let previous = active.control.revision().map_err(failure)?;
                let candidate = active
                    .control
                    .stage_verified(directory)
                    .map_err(failure)?
                    .wait()
                    .await
                    .map_err(failure)?;
                match candidate.publish(&previous) {
                    Ok(_) => {
                        if let Some(workbench) = &active.workbench
                            && workbench
                                .refresh(Some(Arc::clone(&lease)))
                                .await
                                .map_err(failure)?
                        {
                            restart_required = true;
                        }
                        *retained = Some(lease);
                    }
                    Err(rsi_web_assets::AssetError::RestartRequired) => {
                        restart_required = true;
                    }
                    Err(error) => return Err(failure(error)),
                }
                continue;
            }
            if let Some(workbench) = &active.workbench
                && workbench.references_module_package(package)
            {
                let _ = self.acquire_package(package).await?;
                if workbench.refresh(None).await.map_err(failure)? {
                    restart_required = true;
                }
            }
        }
        Ok(Reply::Refreshed { restart_required })
    }
    #[allow(clippy::too_many_lines)]
    async fn start(
        &self,
        source: Option<Assets>,
        port: Option<u16>,
        config: Option<rsi_api_http::HttpConfig>,
        frontend: Option<rsi_api_http::LoopbackFrontend>,
    ) -> rsi_meta::Result<Listener> {
        if let Some(config) = &config {
            config.validate().map_err(failure)?;
        }
        crate::workbench::wait_for_plugin_host_if_loading(&self.context).await;
        let (directory, package) = match &source {
            Some(Assets::Directory { path })
                if path.is_absolute()
                    && rsi_counters::observe!(Budgets, path.as_os_str().len() <= 16 * 1024) =>
            {
                (Some(path.clone()), None)
            }
            Some(Assets::Directory { .. }) => {
                return Err(failure("assets require an absolute bounded directory"));
            }
            Some(Assets::Package { package, export }) => {
                let lease = self.acquire_package(package).await?;
                lease
                    .manifest()
                    .admit_interfaces(&supported_protocols())
                    .map_err(|err| {
                        failure(format!(
                            "Web package requires an unsupported wire interface ({err}); reinstall the web package with `rsi plugin install web`"
                        ))
                    })?;
                (
                    Some(
                        lease
                            .export(export, rsi_packages::ExportKind::WebAssets)
                            .map_err(failure)?,
                    ),
                    Some(lease),
                )
            }
            None => (None, None),
        };
        let mut context = self
            .context
            .clone()
            .isolate_local_fresh::<HttpListenerContract>()?
            .0;
        if directory.is_some() {
            context = context
                .isolate_local_fresh::<HttpAssetsContract>()?
                .0
                .isolate_local_fresh::<WebAssetControlContract>()?
                .0
                .isolate_local_fresh::<SharedAssetPoolContract>()?
                .0;
        }
        let mut gateway_lifetime = None;
        let mut workbench_handler = None;
        let mut upstream = self
            .context
            .lookup_local::<super::application::ApplicationContract>()
            .filter(|application| Some(&application.source) == source.as_ref())
            .map(|application| application.upstream.clone());
        if upstream.is_none() && source.is_some() {
            let requires_workbench = directory
                .as_deref()
                .is_some_and(bundle_requires_application_document);
            let lifetime = CancellationToken::new();
            match crate::workbench::WorkbenchDocumentHandler::try_new(
                &self.context,
                &self.paths,
                directory.as_deref(),
                package.clone(),
                Some(self.shared_assets.clone()),
                false,
                lifetime.child_token(),
            )
            .await
            {
                Ok(Some(handler)) => {
                    workbench_handler = Some(Arc::clone(&handler));
                    let in_proc = rsi_api_http::ApplicationUpstream::in_process(
                        handler,
                        crate::workbench::WorkbenchDocumentHandler::route_prefixes(),
                        lifetime.child_token(),
                    )
                    .map_err(failure)?;
                    upstream = Some(Arc::new(rsi_api_http::ApplicationRoutes::new(Arc::new(
                        in_proc,
                    ))));
                    gateway_lifetime = Some(lifetime);
                }
                Ok(None) if requires_workbench => {
                    return Err(failure(
                        "Web bundle requires verified workbench runtime assets; rebuild or reinstall the web package",
                    ));
                }
                Err(error) => {
                    return Err(failure(format!(
                        "Web workbench runtime failed to initialize: {error}"
                    )));
                }
                Ok(None) => {
                    let routes = crate::workbench::plugin_ingress_upstream(
                        &self.context,
                        lifetime.child_token(),
                    )
                    .map_err(failure)?;
                    upstream = Some(routes);
                    gateway_lifetime = Some(lifetime);
                }
            }
        } else if upstream.is_none() {
            let lifetime = CancellationToken::new();
            let routes =
                crate::workbench::plugin_ingress_upstream(&self.context, lifetime.child_token())
                    .map_err(failure)?;
            upstream = Some(routes);
            gateway_lifetime = Some(lifetime);
        }
        let module_graph = workbench_handler.as_ref().map(|h| h.graph_owner());
        let session_bootstrap = workbench_handler
            .as_ref()
            .map(|handler| handler.clone() as Arc<dyn rsi_api_http::BrowserSessionBootstrap>);
        let tickets = source.as_ref().filter(|_| config.is_none()).map(|_| {
            Arc::new(crate::tickets::Tickets::new(
                context.runtime().execution().clone(),
            ))
        });
        let http: Arc<dyn PluginFactory> = if let Some(tickets) = &tickets {
            let mut factory = crate::local_http(
                tickets.clone(),
                upstream,
                session_bootstrap,
                frontend.is_none(),
            );
            if let Some(frontend) = frontend {
                factory = factory.with_frontend(frontend);
            }
            Arc::new(factory)
        } else {
            crate::configured_http(directory.is_some(), upstream, session_bootstrap)
        };
        let fiber = context
            .apply(
                linked(
                    "rsi.web.listener",
                    Arc::new(ListenerFactory {
                        http,
                        assets: directory.map(|path| (path, self.shared_assets.clone())),
                        module_graph,
                        port,
                        config,
                    }),
                ),
                ConfigValue::Null,
            )
            .await?;
        let state = fiber.snapshot().state;
        if state != FiberState::Active {
            fiber.dispose().await;
            return Err(failure(format!(
                "HTTP listener activation failed: {state:?}; check Web assets and requested port"
            )));
        }
        let Some(http) = context.lookup_local::<HttpListenerContract>() else {
            fiber.dispose().await;
            return Err(failure("listener did not publish readiness"));
        };
        let assets = source
            .map(|source| -> rsi_meta::Result<_> {
                let assets = Arc::new(ListenerAssets {
                    source,
                    control: context
                        .lookup_local::<WebAssetControlContract>()
                        .ok_or_else(|| failure("missing asset publication owner"))?,
                    workbench: workbench_handler,
                    package: tokio::sync::Mutex::new(package),
                });
                rsi_counters::observe!(Locking);
                let mut retained = self.assets.lock().expect("listener assets");
                retained.retain(|value| value.strong_count() != 0);
                retained.push(Arc::downgrade(&assets));
                Ok(assets)
            })
            .transpose()?;
        Ok(Listener {
            desktop: None,
            assets,
            fiber,
            http,
            requested_port: port,
            tickets,
            gateway_lifetime,
        })
    }
    async fn attach_desktop(
        &self,
        assets: Assets,
        desktop_bridge: rsi_api_protocol::ProtocolDescriptor,
    ) -> rsi_meta::Result<(Option<Listener>, Reply)> {
        let expected_bridge = rsi_desktop_bridge::protocol_descriptor();
        if desktop_bridge != expected_bridge {
            return Err(failure(format!(
                "Desktop client declares {} v{}; Host requires {} v{}. Reinstall or update the Desktop package before launching.",
                desktop_bridge.name,
                desktop_bridge.version,
                expected_bridge.name,
                expected_bridge.version,
            )));
        }
        let mut current = rsi_counters::observe!(Locking, self.desktop.lock().await);
        if let Some(window) = current.upgrade() {
            if window.source != assets {
                return Err(failure(
                    "Quit the current Desktop before switching Web bundles",
                ));
            }
            window.wake.notify_one();
            return Ok((None, Reply::WakeRequested {}));
        }
        let mut listener = self.desktop(assets.clone()).await?;
        let ticket = match self.ticket(&listener).await {
            Ok(ticket) => ticket,
            Err(error) => {
                let _ = listener.close().await;
                return Err(error);
            }
        };
        let window = Arc::new(DesktopWindow {
            source: assets,
            wake: tokio::sync::Notify::new(),
        });
        *current = Arc::downgrade(&window);
        listener.desktop = Some(window);
        let reply = listener.ready(Some(ticket));
        Ok((Some(listener), reply))
    }

    async fn serve(&self, mut stream: Box<dyn LocalStream>, stop: CancellationToken) {
        let request = tokio::select! {
            () = stop.cancelled() => return,
            result = tokio::time::timeout(Duration::from_secs(3), decode_frame::<Request>(&mut stream)) => result,
        };
        let Ok(Ok(request)) = request else {
            return;
        };
        let _attachment_slot = if matches!(
            request.command,
            Command::Serve { .. } | Command::Desktop { .. } | Command::Watch { .. }
        ) {
            if let Ok(slot) = self.attachments.try_acquire() {
                Some(slot)
            } else {
                let _ = tokio::time::timeout(
                    Duration::from_secs(3),
                    encode_frame(
                        &mut stream,
                        &Reply::Error {
                            message: "Web attachment capacity exhausted".into(),
                        },
                    ),
                )
                .await;
                return;
            }
        } else {
            None
        };
        let mut attachment = None;
        let result = if rsi_counters::observe!(Verification, request.epoch != self.epoch)
            || request.protocol != rsi_web_control::protocol_descriptor()
        {
            Err(failure("Web control Host generation or interface differs"))
        } else {
            match request.command {
                Command::Launch { port, assets } => self.launch(port, assets).await,
                Command::Stop {} => self.stop().await.map(|()| Reply::Stopped {}),
                Command::Status {} => self.status().await,
                Command::Refresh { package } => self.refresh(&package).await,
                Command::Serve { config, assets } => {
                    match self.start(assets, None, Some(config), None).await {
                        Ok(listener) => {
                            let reply = listener.ready(None);
                            attachment = Some(listener);
                            Ok(reply)
                        }
                        Err(error) => Err(error),
                    }
                }
                Command::Desktop {
                    assets,
                    desktop_bridge,
                } => match self.attach_desktop(assets, desktop_bridge).await {
                    Ok((listener, reply)) => {
                        attachment = listener;
                        Ok(reply)
                    }
                    Err(error) => Err(error),
                },
                Command::Watch {
                    assets,
                    frontend_origin,
                } => match rsi_api_http::LoopbackBrowserOrigin::new(frontend_origin) {
                    Err(error) => Err(failure(error)),
                    Ok(origin) => match self
                        .start(
                            Some(assets),
                            Some(0),
                            None,
                            Some(rsi_api_http::LoopbackFrontend::Proxy(origin)),
                        )
                        .await
                    {
                        Ok(listener) => {
                            let reply = self
                                .ticket(&listener)
                                .await
                                .map(|ticket| listener.ready(Some(ticket)));
                            attachment = Some(listener);
                            reply
                        }
                        Err(error) => Err(error),
                    },
                },
            }
        };
        let reply = result.unwrap_or_else(|error| Reply::Error {
            message: error.to_string().chars().take(2048).collect(),
        });
        let sent =
            tokio::time::timeout(Duration::from_secs(3), encode_frame(&mut stream, &reply)).await;
        if let Some(listener) = attachment {
            if matches!(sent, Ok(Ok(()))) && matches!(reply, Reply::Ready { .. }) {
                tokio::select! {
                    () = stop.cancelled() => {},
                    () = listener.wait_for_peer(&mut *stream) => {},
                    _ = listener.http.stopped() => {},
                }
            }
            let _ = listener.close().await;
        }
    }
}
pub(super) fn linked(id: &str, factory: Arc<dyn PluginFactory>) -> ResolvedFactory {
    ResolvedFactory::linked(
        id,
        env!("CARGO_PKG_VERSION"),
        UpdateMode::RestartRequired,
        factory,
    )
}
#[derive(Debug)]
struct ListenerFactory {
    http: Arc<dyn PluginFactory>,
    assets: Option<(PathBuf, SharedAssetPool)>,
    module_graph: Option<Arc<rsi_web_assets::WebModuleGraph>>,
    port: Option<u16>,
    config: Option<rsi_api_http::HttpConfig>,
}
#[async_trait]
impl PluginFactory for ListenerFactory {
    fn prepare(&self, _: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::unchanged()
            .requiring_local::<ApiDispatchContract>()
            .requiring_local::<ConnectionDescriptionContract>()
            .requiring_local::<DeviceAuthenticationContract>())
    }
    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let mut context = plan.context().clone();
        if let Some((directory, pool)) = &self.assets {
            let supply =
                context.provide_local::<SharedAssetPoolContract>(Arc::new(pool.clone()))?;
            plan.defer(
                "withdraw listener shared web asset pool",
                Box::new(move || {
                    Box::pin(async move {
                        drop(supply);
                        Ok(())
                    })
                }),
            )?;
            apply(
                &context,
                "rsi.web.assets",
                Arc::new(rsi_web_assets::VerifiedWebAssetsFactory),
                serde_json::json!({"directory": directory}),
            )
            .await?;
            let assets = context
                .lookup_local::<WebAssetControlContract>()
                .ok_or_else(|| failure("missing assets owner"))?;
            crate::workbench::sync_host_inline_styles(&context, &assets);
            context = crate::web::prepare(
                &mut plan,
                context,
                "rsi.web.api",
                assets,
                self.module_graph.clone(),
            )
            .await?;
        }
        let config = match &self.config {
            Some(config) => rsi_counters::observe!(Serialization, serde_json::to_value(config))
                .map_err(failure)?,
            None => serde_json::json!(self.port.unwrap_or(0)),
        };
        apply(&context, "rsi.web.http", self.http.clone(), config).await
    }
}
pub(super) fn bundle_requires_application_document(directory: &std::path::Path) -> bool {
    if directory.join("document").exists() || directory.join("workbench.tree").exists() {
        return true;
    }
    let Ok(bytes) = std::fs::read(directory.join("rsi-build.json")) else {
        return false;
    };
    rsi_counters::observe!(Serialization);
    let Ok(receipt) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    receipt
        .get("bootstrap")
        .and_then(serde_json::Value::as_object)
        .is_some_and(serde_json::Map::is_empty)
        && receipt.get("document").is_some_and(|doc| !doc.is_null())
}

pub(super) async fn apply(
    context: &Context,
    id: &str,
    factory: Arc<dyn PluginFactory>,
    config: ConfigValue,
) -> rsi_meta::Result<()> {
    let child = context.apply(linked(id, factory), config).await?;
    let state = child.snapshot().state;
    if state == FiberState::Active {
        Ok(())
    } else {
        Err(failure(format!("{id} activation failed: {state:?}")))
    }
}
