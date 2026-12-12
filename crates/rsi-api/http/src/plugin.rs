use crate::{HttpConfig, HttpServer, HttpServices};
use async_trait::async_trait;
use rsi_api_protocol::{
    ApiDispatchContract, ApiError, ConnectionDescriptionContract, DeviceAuthenticationContract,
    Result,
};
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use std::{fmt, net::SocketAddr, sync::Arc};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// Read-only listener lifetime observed by the native Serve application.
#[async_trait]
pub trait HttpListener: fmt::Debug + Send + Sync + 'static {
    /// Actual bound address, including an ephemeral port when configured.
    fn address(&self) -> SocketAddr;
    /// Observes this generation's HTTP failures without access to request data.
    fn diagnostics(&self) -> crate::HttpDiagnostics;
    /// Waits for normal retirement or a listener failure; waiter drop cannot stop serving.
    async fn stopped(&self) -> Result<()>;
}
/// Nominal Local contract for native listener observation.
#[derive(Debug)]
pub struct HttpListenerContract;
impl LocalContract for HttpListenerContract {
    const KEY: &'static str = "rsi.api.http.listener";
    type Service = dyn HttpListener;
}
#[derive(Debug)]
struct Listener {
    address: SocketAddr,
    diagnostics: crate::HttpDiagnostics,
    stopped: watch::Receiver<Option<Result<()>>>,
}
#[async_trait]
impl HttpListener for Listener {
    fn address(&self) -> SocketAddr {
        self.address
    }
    fn diagnostics(&self) -> crate::HttpDiagnostics {
        self.diagnostics.clone()
    }
    async fn stopped(&self) -> Result<()> {
        let mut receiver = self.stopped.clone();
        loop {
            if let Some(result) = receiver.borrow_and_update().clone() {
                return result;
            }
            receiver
                .changed()
                .await
                .map_err(|_| ApiError::Backend("HTTP task stopped without status".into()))?;
        }
    }
}

/// Ordinary Meta owner of the authenticated HTTP listener.
#[derive(Clone, Debug, Default)]
pub struct HttpFactory {
    upstream: Option<Arc<crate::ApplicationRoutes>>,
}
impl HttpFactory {
    /// Creates an API-only HTTP listener factory with no application upstream.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
    /// Forwards authenticated application paths (such as `/plugins-http`) on this API listener.
    #[must_use]
    pub fn with_application_upstream(mut self, upstream: Arc<crate::ApplicationRoutes>) -> Self {
        self.upstream = Some(upstream);
        self
    }
}
#[async_trait]
impl PluginFactory for HttpFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config: HttpConfig = serde_json::from_value(desired.clone())
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        config
            .validate()
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        let bytes = std::mem::size_of::<HttpConfig>()
            + config.public_origin.len()
            + config.tls.as_ref().map_or(0, |files| {
                files.certificate.as_os_str().len() + files.key.as_os_str().len()
            });
        Ok(
            PreparedActivation::with_state(desired.clone(), config, bytes)
                .requiring_local::<ApiDispatchContract>()
                .requiring_local::<DeviceAuthenticationContract>()
                .requiring_local::<ConnectionDescriptionContract>(),
        )
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        activate(plan, None, None, None, self.upstream.clone(), None).await
    }
}

/// Ordinary HTTP listener requiring an independently owned static asset provider.
#[derive(Clone, Debug, Default)]
pub struct StaticHttpFactory {
    upstream: Option<Arc<crate::ApplicationRoutes>>,
    session_bootstrap: Option<Arc<dyn crate::BrowserSessionBootstrap>>,
}
impl StaticHttpFactory {
    /// Forwards authenticated application paths on this configured listener.
    #[must_use]
    pub fn with_application_upstream(mut self, upstream: Arc<crate::ApplicationRoutes>) -> Self {
        self.upstream = Some(upstream);
        self
    }
    /// Supplies non-secret workbench bootstrap data for authenticated `/` and `/api/v2/login`.
    #[must_use]
    pub fn with_browser_session_bootstrap(
        mut self,
        provider: Arc<dyn crate::BrowserSessionBootstrap>,
    ) -> Self {
        self.session_bootstrap = Some(provider);
        self
    }
}
#[async_trait]
impl PluginFactory for StaticHttpFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(HttpFactory::default()
            .prepare(desired)?
            .requiring_local::<crate::HttpAssetsContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let assets = plan.local::<crate::HttpAssetsContract>()?;
        activate(
            plan,
            Some(assets),
            None,
            None,
            self.upstream.clone(),
            self.session_bootstrap.clone(),
        )
        .await
    }
}
async fn activate(
    mut plan: ActivationPlan,
    assets: Option<Arc<dyn crate::HttpAssets>>,
    bootstrap: Option<Arc<dyn crate::BrowserBootstrap>>,
    frontend_origin: Option<crate::LoopbackBrowserOrigin>,
    upstream: Option<Arc<crate::ApplicationRoutes>>,
    session_bootstrap: Option<Arc<dyn crate::BrowserSessionBootstrap>>,
) -> rsi_meta::Result<()> {
    let mut config = plan.take_state::<HttpConfig>()?;
    let execution = plan.context().runtime().execution().clone();
    let description = plan.local::<ConnectionDescriptionContract>()?;
    let services = HttpServices {
        dispatch: plan.local::<ApiDispatchContract>()?,
        authentication: plan.local::<DeviceAuthenticationContract>()?,
        endpoint: description.endpoint_id.clone(),
        epoch: description.host_epoch.clone(),
    };
    let server = if let Some(bootstrap) = bootstrap {
        let listener = tokio::net::TcpListener::bind(config.bind)
            .await
            .map_err(|error| {
                MetaError::Activation(format!(
                    "Cannot listen on {}; use --port to select another port: {error}",
                    config.bind
                ))
            })?;
        config.bind = listener
            .local_addr()
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        config.public_origin = if let Some(origin) = frontend_origin {
            origin.as_str().to_owned()
        } else if config.bind.port() == 80 {
            "http://127.0.0.1".into()
        } else {
            format!("http://{}", config.bind)
        };
        HttpServer::from_listener(execution.clone(), listener, config, services)
            .await
            .and_then(|server| server.with_browser_bootstrap(bootstrap))
    } else {
        HttpServer::bind(execution.clone(), config, services).await
    }
    .map_err(|error| MetaError::Activation(error.to_string()))?;
    let mut server = server;
    server.set_browser_owner(plan.context().lookup_local::<crate::BrowserOwnerContract>());
    server.set_browser_session_bootstrap(session_bootstrap.or_else(|| {
        plan.context()
            .lookup_local::<crate::BrowserSessionBootstrapContract>()
    }));
    server.set_streaming_upload(
        plan.context()
            .lookup_local::<rsi_api_protocol::StreamingUploadContract>(),
    );
    if let Some(assets) = assets {
        server = server.with_assets(assets);
        if let Some(service) = plan
            .context()
            .lookup_local::<rsi_api_device_api::BrowserPairingContract>()
        {
            server.set_browser_pairing(&service);
        }
    }
    let server = match upstream {
        Some(upstream) => server.with_application_upstream(upstream),
        None => server,
    };
    let address = server
        .local_addr()
        .map_err(|error| MetaError::Activation(error.to_string()))?;
    let stop = CancellationToken::new();
    let diagnostics = server.diagnostics();
    let guard = stop.clone().drop_guard();
    let (sender, stopped) = watch::channel(None);
    let task = execution.spawn(async move {
        let result = server.serve(stop).await;
        sender.send_replace(Some(result));
    });
    plan.defer(
        "stop HTTP listener",
        Box::new(move || {
            Box::pin(async move {
                drop(guard);
                task.await
                    .map_err(|_| "HTTP task failed during retirement".to_owned())?;
                Ok(())
            })
        }),
    )?;
    let supply = plan
        .context()
        .provide_local::<HttpListenerContract>(Arc::new(Listener {
            address,
            diagnostics,
            stopped,
        }))?;
    plan.defer(
        "withdraw HTTP listener",
        Box::new(move || {
            Box::pin(async move {
                drop(supply);
                Ok(())
            })
        }),
    )
}

/// Loopback Web listener with socket-derived origin and explicit launch exchange.
#[derive(Debug)]
pub struct LocalBrowserHttpFactory {
    /// Application-owned launch authority; ordinary HTTP listeners never receive it.
    bootstrap: Arc<dyn crate::BrowserBootstrap>,
    diagnostic: std::sync::Mutex<Option<String>>,
    frontend_origin: Option<crate::LoopbackBrowserOrigin>,
    upstream: Option<Arc<crate::ApplicationRoutes>>,
    session_bootstrap: Option<Arc<dyn crate::BrowserSessionBootstrap>>,
}
impl LocalBrowserHttpFactory {
    /// Freezes the explicit launch exchange without opening a listener.
    pub fn new(bootstrap: Arc<dyn crate::BrowserBootstrap>) -> Self {
        Self {
            bootstrap,
            diagnostic: std::sync::Mutex::new(None),
            frontend_origin: None,
            upstream: None,
            session_bootstrap: None,
        }
    }
    /// Attaches the application process selected for this document.
    #[must_use]
    pub fn with_application_upstream(mut self, upstream: Arc<crate::ApplicationRoutes>) -> Self {
        self.upstream = Some(upstream);
        self
    }
    /// Supplies non-secret workbench bootstrap data for authenticated `/`, `/api/v2/browser-bootstrap`, and `/api/v2/login`.
    #[must_use]
    pub fn with_browser_session_bootstrap(
        mut self,
        provider: Arc<dyn crate::BrowserSessionBootstrap>,
    ) -> Self {
        self.session_bootstrap = Some(provider);
        self
    }
    /// Supplies the exact Origin of a frontend whose socket the caller owns.
    /// The caller must retain that ownership until this listener is retired.
    #[must_use]
    pub fn with_frontend_origin(mut self, origin: crate::LoopbackBrowserOrigin) -> Self {
        self.frontend_origin = Some(origin);
        self
    }
    /// Takes a startup diagnostic without exposing credentials.
    ///
    /// # Panics
    /// Panics if another thread poisoned the diagnostic mutex.
    pub fn take_diagnostic(&self) -> Option<String> {
        self.diagnostic
            .lock()
            .expect("HTTP diagnostic poisoned")
            .take()
    }
}
#[async_trait]
impl PluginFactory for LocalBrowserHttpFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let port: u16 = serde_json::from_value(desired.clone())
            .map_err(|_| MetaError::InvalidInput("invalid local Web port".into()))?;
        let config = HttpConfig {
            bind: ([127, 0, 0, 1], port).into(),
            public_origin: "http://127.0.0.1".into(),
            tls: None,
            allow_loopback_http: true,
        };
        let config = serde_json::to_value(config)
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        Ok(HttpFactory::default()
            .prepare(&config)?
            .requiring_local::<crate::HttpAssetsContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let assets = plan.local::<crate::HttpAssetsContract>()?;
        activate(
            plan,
            Some(assets),
            Some(self.bootstrap.clone()),
            self.frontend_origin.clone(),
            self.upstream.clone(),
            self.session_bootstrap.clone(),
        )
        .await
        .inspect_err(|error| {
            *self.diagnostic.lock().expect("HTTP diagnostic poisoned") = Some(error.to_string());
        })
    }
}
