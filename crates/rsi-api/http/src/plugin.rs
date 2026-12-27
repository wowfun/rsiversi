use crate::{HttpConfig, HttpServer, HttpServices, policy::ListenerConfig};
use async_trait::async_trait;
use rsi_api_protocol::{
    ApiDispatchContract, ApiError, ConnectionDescriptionContract, DeviceAuthenticationContract,
    Result,
};
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use serde::Deserialize;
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
fn require_services(prepared: PreparedActivation) -> PreparedActivation {
    prepared
        .requiring_local::<ApiDispatchContract>()
        .requiring_local::<DeviceAuthenticationContract>()
        .requiring_local::<ConnectionDescriptionContract>()
}

fn prepare_http(desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
    let config = HttpConfig::deserialize(desired)
        .map_err(|error| MetaError::InvalidInput(error.to_string()))?
        .admit()
        .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
    let bytes = size_of::<ListenerConfig>()
        + config.authority.as_str().len()
        + config.tls.as_ref().map_or(0, |files| {
            files.certificate.as_os_str().len() + files.key.as_os_str().len()
        });
    Ok(require_services(PreparedActivation::unchanged_with_state(
        config, bytes,
    )))
}

#[async_trait]
impl PluginFactory for HttpFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        prepare_http(desired)
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        activate(
            plan,
            ActivateOptions {
                upstream: self.upstream.clone(),
                ..ActivateOptions::default()
            },
        )
        .await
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
        Ok(prepare_http(desired)?.requiring_local::<crate::HttpAssetsContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let assets = plan.local::<crate::HttpAssetsContract>()?;
        activate(
            plan,
            ActivateOptions {
                assets: Some(assets),
                upstream: self.upstream.clone(),
                session_bootstrap: self.session_bootstrap.clone(),
                ..ActivateOptions::default()
            },
        )
        .await
    }
}
async fn bind_loopback(
    requested: u16,
    increment_on_conflict: bool,
) -> rsi_meta::Result<tokio::net::TcpListener> {
    let mut port = requested;
    loop {
        let bind = SocketAddr::from(([127, 0, 0, 1], port));
        match tokio::net::TcpListener::bind(bind).await {
            Ok(listener) => return Ok(listener),
            Err(error)
                if increment_on_conflict
                    && requested != 0
                    && error.kind() == std::io::ErrorKind::AddrInUse =>
            {
                if let Some(next) = port.checked_add(1) {
                    port = next;
                    continue;
                }
                return Err(MetaError::Activation(format!(
                    "Cannot listen on 127.0.0.1:{requested}..=65535; use --port to select another port: {error}",
                )));
            }
            Err(error) => {
                return Err(MetaError::Activation(format!(
                    "Cannot listen on {bind}; use --port to select another port: {error}",
                )));
            }
        }
    }
}
#[derive(Default)]
struct ActivateOptions<'a> {
    assets: Option<Arc<dyn crate::HttpAssets>>,
    bootstrap: Option<Arc<dyn crate::BrowserBootstrap>>,
    frontend: Option<&'a crate::LoopbackFrontend>,
    increment_on_conflict: bool,
    upstream: Option<Arc<crate::ApplicationRoutes>>,
    session_bootstrap: Option<Arc<dyn crate::BrowserSessionBootstrap>>,
}

async fn activate(mut plan: ActivationPlan, options: ActivateOptions<'_>) -> rsi_meta::Result<()> {
    let ActivateOptions {
        assets,
        bootstrap,
        frontend,
        increment_on_conflict,
        upstream,
        session_bootstrap,
    } = options;
    let execution = plan.context().runtime().execution().clone();
    let description = plan.local::<ConnectionDescriptionContract>()?;
    let services = HttpServices {
        dispatch: plan.local::<ApiDispatchContract>()?,
        authentication: plan.local::<DeviceAuthenticationContract>()?,
        endpoint: description.endpoint_id.clone(),
        epoch: description.host_epoch.clone(),
    };
    let mut server = if let Some(bootstrap) = bootstrap {
        let requested = plan.take_state::<u16>()?;
        let listener = bind_loopback(requested, increment_on_conflict).await?;
        HttpServer::browser(execution.clone(), listener, frontend, services, bootstrap)
    } else {
        HttpServer::bind_admitted(
            execution.clone(),
            plan.take_state::<ListenerConfig>()?,
            services,
        )
        .await
    }
    .map_err(|error| MetaError::Activation(error.to_string()))?;
    server.set_browser_owner(plan.context().lookup_local::<crate::BrowserOwnerContract>());
    server.set_browser_session_bootstrap(session_bootstrap.or_else(|| {
        plan.context()
            .lookup_local::<crate::BrowserSessionBootstrapContract>()
    }));
    if let Some(handler) = plan
        .context()
        .lookup_local::<rsi_api_protocol::StreamingDownloadContract>()
    {
        server = server.with_streaming_download(handler);
    }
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
    let address = server.local_addr();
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
    frontend: Option<crate::LoopbackFrontend>,
    increment_on_conflict: bool,
    upstream: Option<Arc<crate::ApplicationRoutes>>,
    session_bootstrap: Option<Arc<dyn crate::BrowserSessionBootstrap>>,
}
impl LocalBrowserHttpFactory {
    /// Freezes the explicit launch exchange without opening a listener.
    pub fn new(bootstrap: Arc<dyn crate::BrowserBootstrap>) -> Self {
        Self {
            bootstrap,
            diagnostic: std::sync::Mutex::new(None),
            frontend: None,
            increment_on_conflict: false,
            upstream: None,
            session_bootstrap: None,
        }
    }
    /// Increments non-zero ports sequentially on `AddrInUse` until a loopback port binds.
    #[must_use]
    pub fn with_port_increment(mut self, enabled: bool) -> Self {
        self.increment_on_conflict = enabled;
        self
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
    /// Couples this listener to its owning frontend for the listener's lifetime.
    #[must_use]
    pub fn with_frontend(mut self, frontend: crate::LoopbackFrontend) -> Self {
        self.frontend = Some(frontend);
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
        let port = u16::deserialize(desired)
            .map_err(|_| MetaError::InvalidInput("invalid local Web port".into()))?;
        Ok(require_services(PreparedActivation::unchanged_with_state(
            port,
            size_of::<u16>(),
        ))
        .requiring_local::<crate::HttpAssetsContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let assets = plan.local::<crate::HttpAssetsContract>()?;
        activate(
            plan,
            ActivateOptions {
                assets: Some(assets),
                bootstrap: Some(self.bootstrap.clone()),
                frontend: self.frontend.as_ref(),
                increment_on_conflict: self.increment_on_conflict,
                upstream: self.upstream.clone(),
                session_bootstrap: self.session_bootstrap.clone(),
            },
        )
        .await
        .inspect_err(|error| {
            *(self.diagnostic.lock()).expect("HTTP diagnostic poisoned") = Some(error.to_string());
        })
    }
}
