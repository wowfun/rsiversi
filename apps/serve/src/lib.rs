//! Native authenticated HTTP application over independently owned service capabilities.
#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]
mod application;
mod arguments;
mod desktop_port;
mod local_web;
pub use local_web::HELP as WEB_HELP;
pub use local_web::{
    BrowserOpener, LocalWebAssetsFactory, SystemBrowserOpener, WebLaunch, WebLaunchEnvironment,
};
mod frontend;
mod remote;
pub use frontend::{FrontendRecipe, FrontendRuntime, FrontendSession, register_frontend_contracts};
mod resident;
mod service;
mod tickets;
mod web;
mod workbench;
pub use remote::{RemoteFactory, request as request_listener};
pub use resident::{service_addons, supported_protocols};
use rsi::application_services::{
    LocalBrowserAdministrationContract, ServingService, ServingServiceContract,
};

use async_trait::async_trait;
use futures_util::future::BoxFuture;
use rsi_api_http::{HttpConfig, HttpListener, HttpListenerContract};
use rsi_api_protocol::{
    ApiDispatchContract, ConnectionDescriptionContract, DeviceAuthenticationContract,
};
use rsi_application::{ApplicationError, ApplicationRun, ApplicationRunContract, RsiError};
use rsi_meta::{
    ActivationPlan, ConfigValue, Execution, FiberState, MetaError, PluginFactory,
    PreparedActivation,
};
use std::{
    ffi::OsString,
    io::Write as _,
    sync::{Arc, Mutex},
};
use tokio::sync::oneshot;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

/// Pure launcher help; displaying it never initializes an application.
pub const HELP: &str = "Serve: rsi serve --bind ADDRESS --origin ORIGIN\n\
  --tls-certificate FILE --tls-key FILE   Production TLS\n\
  --assets PATH                          Optional authenticated Web bundle\n\
  --dev-http                            Explicit loopback HTTP development\n";

fn local_http(
    tickets: Arc<tickets::Tickets>,
    upstream: Option<Arc<rsi_api_http::ApplicationRoutes>>,
    session: Option<Arc<dyn rsi_api_http::BrowserSessionBootstrap>>,
    increment_on_conflict: bool,
) -> rsi_api_http::LocalBrowserHttpFactory {
    let mut factory = rsi_api_http::LocalBrowserHttpFactory::new(tickets)
        .with_port_increment(increment_on_conflict);
    if let Some(routes) = upstream {
        factory = factory.with_application_upstream(routes);
    }
    if let Some(provider) = session {
        factory = factory.with_browser_session_bootstrap(provider);
    }
    factory
}

fn configured_http(
    web_assets: bool,
    upstream: Option<Arc<rsi_api_http::ApplicationRoutes>>,
    session: Option<Arc<dyn rsi_api_http::BrowserSessionBootstrap>>,
) -> Arc<dyn PluginFactory> {
    if web_assets {
        let mut factory = rsi_api_http::StaticHttpFactory::default();
        if let Some(routes) = upstream {
            factory = factory.with_application_upstream(routes);
        }
        if let Some(provider) = session {
            factory = factory.with_browser_session_bootstrap(provider);
        }
        Arc::new(factory)
    } else {
        let mut factory = rsi_api_http::HttpFactory::new();
        if let Some(routes) = upstream {
            factory = factory.with_application_upstream(routes);
        }
        Arc::new(factory)
    }
}

#[derive(Debug, Default)]
struct BootDiagnostic(Mutex<Option<RsiError>>);

impl BootDiagnostic {
    fn record(&self, error: impl std::fmt::Display) -> String {
        let mut message = error.to_string();
        message.truncate(message.floor_char_boundary(4096));
        *rsi_counters::observe!(Locking, self.0.lock())
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(RsiError::Boot(message.clone()));
        message
    }

    fn take(&self) -> Option<RsiError> {
        rsi_counters::observe!(Locking);
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

/// Ordinary owner of HTTP application configuration, signals and its single entry.
#[derive(Debug)]
pub struct ServeFactory {
    web_assets: bool,
    local_web: Option<Arc<WebLaunch>>,
    arguments: Vec<OsString>,
    diagnostic: BootDiagnostic,
}
impl ServeFactory {
    /// Freezes arguments without opening files, sockets or services.
    pub fn new(arguments: Vec<OsString>) -> Self {
        Self {
            web_assets: false,
            local_web: None,
            arguments,
            diagnostic: BootDiagnostic::default(),
        }
    }
    /// Selects an independently composed immutable Web asset capability.
    pub fn with_web_assets(arguments: Vec<OsString>) -> Self {
        Self {
            web_assets: true,
            ..Self::new(arguments)
        }
    }
    /// Selects the local one-command Web entry and its frozen invocation.
    pub fn local_web(launch: Arc<WebLaunch>) -> Self {
        Self {
            web_assets: true,
            local_web: Some(launch),
            ..Self::new(Vec::new())
        }
    }
    /// Takes this owner's bounded diagnostic; generic Profile failures stay redacted.
    pub fn take_diagnostic(&self) -> Option<RsiError> {
        self.diagnostic.take()
    }
    fn failure(&self, error: impl std::fmt::Display) -> MetaError {
        MetaError::Activation(self.diagnostic.record(error))
    }
    fn configuration(&self, desired: &ConfigValue) -> Result<(HttpConfig, bool), RsiError> {
        if let Some(web) = &self.local_web {
            if !desired.is_null() {
                return Err(RsiError::Boot(
                    "local Web takes application arguments".into(),
                ));
            }
            let options = web.options()?;
            return Ok((
                HttpConfig {
                    bind: ([127, 0, 0, 1], options.port).into(),
                    public_origin: "http://127.0.0.1".into(),
                    tls: None,
                    allow_loopback_http: true,
                },
                options.open,
            ));
        }
        if desired.is_null() {
            return arguments::parse(&self.arguments).map(|config| (config, false));
        }
        if !self.arguments.is_empty() {
            return Err(RsiError::Boot(
                "Serve accepts either Profile HTTP configuration or arguments, not both".into(),
            ));
        }
        Ok((arguments::from_profile(desired)?, false))
    }
}
#[async_trait]
impl PluginFactory for ServeFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let (config, open) = self
            .configuration(desired)
            .map_err(|error| MetaError::InvalidInput(self.diagnostic.record(error)))?;
        let bytes = arguments::http_bytes(&config);
        if !cfg!(any(unix, windows)) {
            return Err(MetaError::Activation(
                self.diagnostic
                    .record("native Serve signals are unsupported on this platform"),
            ));
        }
        let mut prepared = PreparedActivation::with_state(
            ConfigValue::Null,
            (config, open),
            size_of::<(HttpConfig, bool)>() + bytes,
        )
        .requiring_local::<ApiDispatchContract>()
        .requiring_local::<DeviceAuthenticationContract>()
        .requiring_local::<ConnectionDescriptionContract>()
        .requiring_local::<ServingServiceContract>();
        if self.local_web.is_some() {
            prepared = prepared.requiring_local::<LocalBrowserAdministrationContract>();
        }
        Ok(if self.web_assets {
            prepared
                .requiring_local::<rsi_api_http::HttpAssetsContract>()
                .requiring_local::<rsi_web_assets::WebAssetControlContract>()
        } else {
            prepared
        })
    }
    #[allow(clippy::too_many_lines)] // Listener admission, launch ticket and teardown form one activation transaction.
    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let (config, open) = plan.take_state::<(HttpConfig, bool)>()?;
        let context = plan
            .context()
            .clone()
            .isolate_local_fresh::<HttpListenerContract>()?
            .0;
        let mut launch_link = None;
        let mut opener = None;
        let mut local_listener = None;
        let mut module_graph = None;
        let mut session_bootstrap: Option<Arc<dyn rsi_api_http::BrowserSessionBootstrap>> = None;
        let assets = self
            .web_assets
            .then(|| plan.local::<rsi_web_assets::WebAssetControlContract>())
            .transpose()?;
        if assets.is_some() {
            workbench::wait_for_plugin_host_if_loading(&context).await;
        }
        let mut workbench_handler = None;
        let upstream = if let Some(assets_control) = &assets {
            workbench::sync_host_inline_styles(&context, assets_control);
            if let Some(application) = context.lookup_local::<application::ApplicationContract>() {
                Some(application.upstream.clone())
            } else {
                let assets_dir = assets_control
                    .directory()
                    .map_err(|error| self.failure(error))?;
                let requires_workbench =
                    resident::bundle_requires_application_document(&assets_dir);
                let paths = rsi::standard_paths().map_err(|error| self.failure(error))?;
                let lifetime = CancellationToken::new();
                match workbench::WorkbenchDocumentHandler::try_new(
                    &context,
                    &paths,
                    Some(&assets_dir),
                    None,
                    Some(assets_control.shared_pool()),
                    false,
                    lifetime.child_token(),
                )
                .await
                {
                    Ok(Some(handler)) => {
                        module_graph = Some(handler.graph_owner());
                        session_bootstrap = Some(handler.clone());
                        workbench_handler = Some(Arc::clone(&handler));
                        let in_proc = rsi_api_http::ApplicationUpstream::in_process(
                            handler,
                            workbench::WorkbenchDocumentHandler::route_prefixes(),
                            lifetime.child_token(),
                        )
                        .map_err(|error| self.failure(error))?;
                        let routes =
                            Arc::new(rsi_api_http::ApplicationRoutes::new(Arc::new(in_proc)));
                        let retiring_routes = routes.clone();
                        plan.defer(
                            "retire Serve workbench document routes",
                            Box::new(move || {
                                Box::pin(async move {
                                    lifetime.cancel();
                                    retiring_routes.retire();
                                    Ok(())
                                })
                            }),
                        )?;
                        Some(routes)
                    }
                    Ok(None) if requires_workbench => {
                        return Err(self.failure(
                            "Web bundle requires verified workbench runtime assets; rebuild or reinstall the web package",
                        ));
                    }
                    Err(error) if requires_workbench => {
                        return Err(self.failure(format!(
                            "Web workbench runtime failed to initialize: {error}"
                        )));
                    }
                    Ok(None) | Err(_) => None,
                }
            }
        } else {
            let lifetime = CancellationToken::new();
            let routes = workbench::plugin_ingress_upstream(&context, lifetime.child_token())
                .map_err(|error| self.failure(error))?;
            let retiring_routes = routes.clone();
            plan.defer(
                "retire Serve plugin ingress routes",
                Box::new(move || {
                    Box::pin(async move {
                        lifetime.cancel();
                        retiring_routes.retire();
                        Ok(())
                    })
                }),
            )?;
            Some(routes)
        };
        if let Some(assets_control) = &assets {
            let watch_ctx = context.clone();
            let watch_assets = Arc::clone(assets_control);
            let watch_wb = workbench_handler.clone();
            if let Some(handle) =
                workbench::on_plugin_web_modules_changed(&context, move |trusted_inline_styles| {
                    let _ = watch_assets.reconfigure_inline_styles(trusted_inline_styles);
                    let ctx = watch_ctx.clone();
                    let control = Arc::clone(&watch_assets);
                    let wb = watch_wb.clone();
                    let _ = watch_ctx.runtime().execution().spawn(async move {
                        workbench::sync_host_inline_styles(&ctx, &control);
                        if let Some(wb) = wb {
                            let _ = wb.refresh(None).await;
                        }
                    });
                })
            {
                plan.defer(
                    "withdraw Serve plugin web modules subscription",
                    Box::new(move || {
                        Box::pin(async move {
                            drop(handle);
                            Ok(())
                        })
                    }),
                )?;
            }
        }
        let context = if let Some(assets) = assets {
            web::prepare(
                &mut plan,
                context,
                "rsi.serve.web-api",
                assets,
                module_graph,
            )
            .await?
        } else {
            context
        };
        let factory: Arc<dyn PluginFactory> = if let Some(web) = &self.local_web {
            let device = plan
                .local::<LocalBrowserAdministrationContract>()?
                .launch()
                .await
                .map_err(|error| self.failure(error))?;
            let tickets = Arc::new(tickets::Tickets::new(context.runtime().execution().clone()));
            let secret = tickets
                .mint(device.token)
                .map_err(|error| self.failure(error))?;
            let cleanup = tickets.clone();
            plan.defer(
                "retire Web launch ticket",
                Box::new(move || {
                    Box::pin(async move {
                        cleanup.clear();
                        Ok(())
                    })
                }),
            )?;
            launch_link = Some(secret);
            if open {
                opener = web.environment.opener.clone();
            }
            let factory = Arc::new(local_http(tickets, upstream, session_bootstrap, true));
            local_listener = Some(factory.clone());
            factory
        } else {
            configured_http(self.web_assets, upstream, session_bootstrap)
        };
        let listener = context
            .apply(
                resident::linked("rsi.serve.http", factory),
                if self.local_web.is_some() {
                    serde_json::json!(config.bind.port())
                } else {
                    rsi_counters::observe!(Serialization);
                    serde_json::to_value(&config).map_err(|error| self.failure(error))?
                },
            )
            .await?;
        let state = listener.snapshot().state;
        if state != FiberState::Active {
            let report = listener.dispose().await;
            let detail = local_listener
                .and_then(|factory| factory.take_diagnostic())
                .unwrap_or_else(|| format!("HTTP listener activation failed: {state:?}"));
            let detail = if self.local_web.is_some() {
                format!(
                    "{detail}; cannot listen on 127.0.0.1:{}; stop the other listener or use rsi web --port 0",
                    config.bind.port()
                )
            } else {
                detail
            };
            return Err(self.failure(format!(
                "{detail}; {} cleanup failures",
                report.total_failures()
            )));
        }
        let listener = context
            .lookup_local::<HttpListenerContract>()
            .ok_or_else(|| self.failure("HTTP listener did not publish its capability"))?;
        let origin = if self.local_web.is_some() && listener.address().port() != 80 {
            format!("http://{}", listener.address())
        } else {
            config.public_origin
        };
        let runner = Arc::new(Runner {
            listener,
            origin,
            launch_link: Mutex::new(launch_link),
            opener,
            service: plan.local::<ServingServiceContract>()?,
            started: Mutex::new(false),
            stop: CancellationToken::new(),
            tasks: TaskTracker::new(),
            execution: context.runtime().execution().clone(),
        });
        publish_runner(&plan, runner)
    }
}

fn publish_runner(plan: &ActivationPlan, runner: Arc<Runner>) -> rsi_meta::Result<()> {
    let observation = plan
        .context()
        .provide_local::<HttpListenerContract>(runner.listener.clone())?;
    plan.defer(
        "withdraw Serve listener observation",
        Box::new(move || {
            Box::pin(async move {
                drop(observation);
                Ok(())
            })
        }),
    )?;
    let supply = plan
        .context()
        .provide_local::<ApplicationRunContract>(runner.clone())?;
    plan.defer(
        "withdraw Serve application",
        Box::new(move || {
            Box::pin(async move {
                {
                    rsi_counters::observe!(Locking);
                    let _started = runner.started.lock().expect("Serve entry poisoned");
                    runner.stop.cancel();
                    runner.tasks.close();
                }
                drop(supply);
                runner.tasks.wait().await;
                Ok(())
            })
        }),
    )
}

#[derive(Debug)]
struct Runner {
    listener: Arc<dyn HttpListener>,
    service: Arc<dyn ServingService>,
    origin: String,
    launch_link: Mutex<Option<rsi_credentials_protocol::SecretValue>>,
    opener: Option<Arc<dyn BrowserOpener>>,
    started: Mutex<bool>,
    stop: CancellationToken,
    tasks: TaskTracker,
    execution: Execution,
}
impl ApplicationRun for Runner {
    fn run(self: Arc<Self>) -> BoxFuture<'static, rsi_application::Result<u8>> {
        rsi_counters::observe!(Locking);
        let mut started = self.started.lock().expect("Serve entry poisoned");
        if self.stop.is_cancelled() {
            return Box::pin(async { Err(ApplicationError::ShuttingDown) });
        }
        if *started {
            return Box::pin(async { Err(ApplicationError::AlreadyStarted) });
        }
        *started = true;
        let runner = self.clone();
        let (sender, receiver) = oneshot::channel();
        let work = self.tasks.track_future(async move {
            let _ = sender.send(runner.serve().await);
        });
        drop(started);
        self.execution.spawn_detached(work);
        Box::pin(async move { receiver.await.map_err(|_| ApplicationError::TaskStopped) })
    }
}
impl Runner {
    async fn serve(&self) -> u8 {
        if self.stop.is_cancelled() {
            return 0;
        }
        let result: Result<(), String> = async {
            let mut signals = service::Signals::new()?;
            let mut reloading: Option<BoxFuture<'static, Result<(), String>>> = None;
            rsi_counters::observe!(Locking);
            let launch = self.launch_link.lock().expect("launch link poisoned").take();
            let open = async {
                if let Some(ticket) = launch {
                    let url = format!("{}#rsi-launch={}", self.origin, ticket.expose_secret());
                        writeln!(std::io::stdout(), "rsi web: {url}").map_err(|error| error.to_string())?;
                        if let Some(opener) = &self.opener && opener.open(&url).await.is_err() {
                            let _ = writeln!(std::io::stderr(), "Could not open the browser; use the launch link printed above.");
                        }
                } else {
                    writeln!(std::io::stdout(), "{}", serde_json::json!({"event":"serving", "origin":self.origin, "bind":self.listener.address().to_string()})).map_err(|error| error.to_string())?;
                }
                Ok::<(), String>(())
            };
            tokio::pin!(open);
            let mut opening = true;
            loop {
                tokio::select! { biased;
                    () = self.stop.cancelled() => return Ok(()),
                    result = &mut open, if opening => { result?; opening = false; },
                    event = signals.next(reloading.is_none()) => match event {
                        #[cfg(any(unix, windows))]
                        service::SignalEvent::Stop => {
                            return Ok(());
                        },
                        #[cfg(unix)]
                        service::SignalEvent::Reload => {
                            let service = self.service.clone();
                            reloading = Some(Box::pin(async move { service.reload().await }));
                        },
                    },
                    result = self.listener.stopped() => return result.map_err(|error| error.to_string()),
                    result = self.service.stopped() => return result.and(Err("selected service stopped".into())),
                    result = reload_finished(&mut reloading) => {
                        if let Err(error) = result { let _ = writeln!(std::io::stderr(), "Service reload failed: {error}"); }
                        reloading = None;
                    },
                }
            }
        }.await;
        match result {
            Ok(()) => 0,
            Err(error) => {
                let _ = writeln!(std::io::stderr(), "Serve failed: {error}");
                1
            }
        }
    }
}

async fn reload_finished(
    reloading: &mut Option<BoxFuture<'static, Result<(), String>>>,
) -> Result<(), String> {
    match reloading {
        Some(task) => task.await,
        None => std::future::pending().await,
    }
}

impl rsi_application::ApplicationDiagnostic for ServeFactory {
    fn take_diagnostic(&self) -> Option<RsiError> {
        ServeFactory::take_diagnostic(self)
    }
}
impl rsi_application::ApplicationDiagnostic for LocalWebAssetsFactory {
    fn take_diagnostic(&self) -> Option<RsiError> {
        self.0.take_diagnostic()
    }
}

#[cfg(test)]
mod unsupported_platform_tests {
    use super::*;

    #[test]
    fn activation_failure_retains_one_bounded_unicode_boot_diagnostic() {
        let factory = ServeFactory::new(Vec::new());
        let failure = factory.failure("🦀".repeat(1025));
        let MetaError::Activation(message) = failure else {
            panic!("activation errors must preserve their phase");
        };
        assert_eq!(message, "🦀".repeat(1024));
        assert!(
            matches!(factory.take_diagnostic(), Some(RsiError::Boot(diagnostic)) if diagnostic == message)
        );
        assert!(factory.take_diagnostic().is_none());
    }

    #[test]
    fn profile_admission_bounds_decoded_fields_independently_of_json_escaping() {
        let factory = ServeFactory::new(Vec::new());
        let origin = "https://localhost";
        let key = "key";
        let certificate = "\\".repeat(64 * 1024 - origin.len() - key.len());
        let mut config = serde_json::json!({
            "bind": "127.0.0.1:0",
            "public_origin": origin,
            "tls": { "certificate": certificate, "key": key },
        });
        assert!(serde_json::to_vec(&config).unwrap().len() > 64 * 1024);
        if cfg!(any(unix, windows)) {
            factory.prepare(&config).unwrap();
        }
        config["tls"]["key"] = "keys".into();
        assert!(matches!(factory.prepare(&config),
            Err(MetaError::InvalidInput(message)) if message.contains("64 KiB")));
    }

    #[test]
    fn preparation_refuses_before_planning_an_http_child() {
        for factory in [
            ServeFactory::new(Vec::new()),
            ServeFactory::with_web_assets(Vec::new()),
        ] {
            assert!(matches!(
                factory.prepare(&ConfigValue::Null),
                Err(MetaError::InvalidInput(message)) if message.contains("--bind")
            ));
            let config = serde_json::to_value(HttpConfig {
                bind: ([127, 0, 0, 1], 0).into(),
                public_origin: "http://127.0.0.1".into(),
                tls: None,
                allow_loopback_http: true,
            })
            .unwrap();
            let result = factory.prepare(&config);
            if cfg!(any(unix, windows)) {
                result.unwrap();
            } else {
                assert!(matches!(result, Err(MetaError::Activation(_))));
                assert!(matches!(factory.take_diagnostic(),
                    Some(RsiError::Boot(message)) if message.contains("unsupported")));
            }
        }
    }
}
