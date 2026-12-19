//! Application entry that attaches to a Host-owned listener.
use async_trait::async_trait;
use futures_util::future::BoxFuture;
use rsi::application_services::RemoteServiceContract;
use rsi_application::{ApplicationError, ApplicationRun, ApplicationRunContract, RsiError};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_web_control::{Assets, Command, Reply, Request, decode_frame, encode_frame};
use serde::Deserialize;
use std::{
    ffi::OsString,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::AsyncReadExt as _;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[derive(Debug)]
enum Invocation {
    Web {
        port: Option<u16>,
        assets: Option<Assets>,
        open: bool,
    },
    Serve {
        config: rsi_api_http::HttpConfig,
        assets: Option<Assets>,
    },
}

impl Invocation {
    fn retained_bytes(&self) -> usize {
        rsi_counters::observe!(Budgets);
        let (assets, http) = match self {
            Self::Web { assets, .. } => (assets, 0),
            Self::Serve { config, assets } => (assets, crate::arguments::http_bytes(config)),
        };
        size_of::<Self>()
            + http
            + match assets {
                Some(Assets::Package { package, export }) => package.capacity() + export.capacity(),
                Some(Assets::Directory { path }) => path.capacity(),
                None => 0,
            }
    }
}

/// Product application adapter; HTTP work remains in the selected Host.
#[derive(Debug)]
pub struct RemoteFactory {
    web: Option<Arc<crate::WebLaunch>>,
    arguments: Vec<OsString>,
    diagnostic: crate::BootDiagnostic,
}
impl RemoteFactory {
    /// Foreground authenticated Serve attachment.
    pub fn serve(arguments: Vec<OsString>) -> Self {
        Self {
            web: None,
            arguments,
            diagnostic: crate::BootDiagnostic::default(),
        }
    }
    /// Short browser launch attachment.
    pub fn web(web: Arc<crate::WebLaunch>) -> Self {
        Self {
            web: Some(web),
            arguments: Vec::new(),
            diagnostic: crate::BootDiagnostic::default(),
        }
    }
    fn invocation(&self, config: &ConfigValue) -> rsi::Result<Invocation> {
        if let Some(web) = &self.web {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct WebConfig {
                assets: Assets,
            }
            let (port, assets, open) = web.requested()?;
            let configured = if config.is_null() {
                None
            } else {
                Some(
                    WebConfig::deserialize(config)
                        .map_err(|error| RsiError::Boot(error.to_string()))?
                        .assets,
                )
            };
            if configured.is_some() && assets.is_some() {
                return Err(RsiError::Boot(
                    "Web assets are selected by either Profile or --assets".into(),
                ));
            }
            Ok(Invocation::Web {
                port,
                open,
                assets: configured.or_else(|| assets.map(|path| Assets::Directory { path })),
            })
        } else {
            let (config, assets) = if config.is_null() {
                let skip = usize::from(self.arguments.first().is_some_and(|arg| arg == "--"));
                crate::arguments::parse_product(&self.arguments[skip..])?
            } else {
                if !self.arguments.is_empty() {
                    return Err(RsiError::Boot(
                        "Serve accepts either configuration or arguments".into(),
                    ));
                }
                (crate::arguments::from_profile(config)?, None)
            };
            Ok(Invocation::Serve { config, assets })
        }
    }
}
impl rsi_application::ApplicationDiagnostic for RemoteFactory {
    fn take_diagnostic(&self) -> Option<RsiError> {
        self.web
            .as_ref()
            .and_then(|web| web.take_diagnostic())
            .or_else(|| self.diagnostic.take())
    }
}
#[async_trait]
impl PluginFactory for RemoteFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let invocation = self
            .invocation(config)
            .map_err(|error| MetaError::InvalidInput(self.diagnostic.record(error)))?;
        let bytes = invocation.retained_bytes();
        Ok(
            PreparedActivation::with_state(ConfigValue::Null, invocation, bytes)
                .requiring_local::<RemoteServiceContract>(),
        )
    }
    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let invocation = plan.take_state::<Invocation>()?;
        let frontend = if let Some(web) = &self.web
            && let Some(recipe) = &web.environment.frontend
        {
            Some(
                crate::FrontendRuntime::prepare(plan.context(), recipe.clone())
                    .await
                    .map_err(|error| web.failure(error))?,
            )
        } else {
            None
        };
        let open = matches!(&invocation, Invocation::Web { open: true, .. });
        let runner = Arc::new(Runner {
            returns_after_launch: self.web.is_some() && frontend.is_none(),
            frontend,
            owner: plan.local::<RemoteServiceContract>()?,
            invocation: Mutex::new(Some(invocation)),
            opener: self
                .web
                .as_ref()
                .filter(|_| open)
                .and_then(|web| web.environment.opener.clone()),
            stop: CancellationToken::new(),
            tasks: TaskTracker::new(),
            execution: plan.context().runtime().execution().clone(),
        });
        let supply = plan
            .context()
            .provide_local::<ApplicationRunContract>(runner.clone())?;
        plan.defer(
            "close listener client attachment",
            Box::new(move || {
                Box::pin(async move {
                    {
                        rsi_counters::observe!(Locking);
                        let _entry = runner.invocation.lock().expect("application entry");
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
}
#[derive(Debug)]
struct Runner {
    frontend: Option<crate::FrontendRuntime>,
    owner: Arc<rsi_service_host::HostOwnerMetadata>,
    invocation: Mutex<Option<Invocation>>,
    returns_after_launch: bool,
    opener: Option<Arc<dyn crate::BrowserOpener>>,
    stop: CancellationToken,
    tasks: TaskTracker,
    execution: rsi_meta::Execution,
}

impl ApplicationRun for Runner {
    fn returns_after_launch(&self) -> bool {
        self.returns_after_launch
    }
    fn run(self: Arc<Self>) -> BoxFuture<'static, rsi_application::Result<u8>> {
        rsi_counters::observe!(Locking);
        let mut entry = self.invocation.lock().expect("application entry");
        if self.stop.is_cancelled() {
            return Box::pin(async { Err(ApplicationError::ShuttingDown) });
        }
        let Some(invocation) = entry.take() else {
            return Box::pin(async { Err(ApplicationError::AlreadyStarted) });
        };
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let runner = self.clone();
        let task = self.tasks.track_future(async move {
            let result = runner.execute(invocation).await;
            let code = match result {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("error: {error}");
                    error.exit_code()
                }
            };
            let _ = sender.send(code);
        });
        drop(entry);
        self.execution.spawn_detached(task);
        Box::pin(async move { receiver.await.map_err(|_| ApplicationError::TaskStopped) })
    }
}
const READINESS_DEADLINE: Duration = Duration::from_secs(30);

/// Connects to an exact native Host identity and negotiates only Web control.
pub async fn request(
    owner: &rsi_service_host::HostOwnerMetadata,
    command: Command,
) -> Result<(Box<dyn rsi_service_host::LocalStream>, Reply), String> {
    tokio::time::timeout(READINESS_DEADLINE, async {
        let mut stream = rsi_service_host::connect_local_service(owner, "web")
            .await
            .map_err(|e| e.to_string())?;
        encode_frame(
            &mut stream,
            &Request {
                epoch: owner.host_epoch.clone(),
                protocol: rsi_web_control::protocol_descriptor(),
                command,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
        let reply = decode_frame(&mut stream).await.map_err(|e| e.to_string())?;
        if let Reply::Error { message } = reply {
            return Err(message);
        }
        Ok((stream, reply))
    })
    .await
    .map_err(|_| "Web control readiness deadline elapsed".to_owned())?
}
impl Runner {
    async fn execute(&self, invocation: Invocation) -> Result<(), RsiError> {
        match invocation {
            Invocation::Serve { config, assets } => {
                self.attach(Command::Serve { config, assets }, None).await
            }
            Invocation::Web { port, assets, .. } => {
                let Some(runtime) = &self.frontend else {
                    return self.attach(Command::Launch { port, assets }, None).await;
                };
                let assets = assets.unwrap_or_default();
                let mut frontend = tokio::select! {
                    () = self.stop.cancelled() => return Ok(()),
                    result = runtime.start(&assets) => result.map_err(RsiError::Boot)?,
                };
                let watch = Command::Watch {
                    assets,
                    frontend_origin: frontend.origin().into(),
                };
                let result = self.attach(watch, Some(&mut frontend)).await;
                frontend.close().await;
                result
            }
        }
    }
    async fn attach(
        &self,
        command: Command,
        mut frontend: Option<&mut crate::FrontendSession>,
    ) -> Result<(), RsiError> {
        let origin = match &command {
            Command::Serve { config, .. } => Some(config.public_origin.clone()),
            _ => None,
        };
        let (mut stream, reply) = tokio::select! {
            () = self.stop.cancelled() => return Ok(()),
            result = request(&self.owner, command) => result.map_err(RsiError::Boot)?,
        };
        let Reply::Ready {
            address, ticket, ..
        } = reply
        else {
            return Err(RsiError::Boot("listener did not report readiness".into()));
        };
        if origin.is_none() {
            let ticket = ticket.ok_or_else(|| RsiError::Boot("missing launch ticket".into()))?;
            let origin = if let Some(frontend) = frontend.as_mut() {
                tokio::select! {
                    () = self.stop.cancelled() => return Ok(()),
                    ready = frontend.configure(address) => ready.map_err(RsiError::Boot)?,
                }
                frontend.origin().to_owned()
            } else {
                format!("http://{address}")
            };
            let url = format!("{origin}#rsi-launch={ticket}");
            println!("rsi web: {url}");
            if let Some(opener) = &self.opener
                && opener.open(&url).await.is_err()
            {
                eprintln!("Could not open the browser; use the launch link printed above.");
            }
            if let Some(frontend) = &frontend {
                let mut byte = [0];
                return tokio::select! {
                    () = self.stop.cancelled() => Ok(()),
                    () = frontend.stopped() => Err(RsiError::Run("frontend exited during watch".into())),
                    _ = stream.read(&mut byte) => Err(RsiError::Run("Host watch listener stopped".into())),
                };
            }
            return Ok(());
        }
        println!(
            "{}",
            serde_json::json!({"event":"serving", "origin":origin, "bind":address.to_string()})
        );
        let mut signals = crate::service::Signals::new().map_err(RsiError::Run)?;
        let mut byte = [0];
        tokio::select! {
            () = self.stop.cancelled() => Ok(()),
            _ = signals.next(false) => Ok(()),
            _ = stream.read(&mut byte) => Err(RsiError::Run("Host listener stopped".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invocation_keeps_browser_policy_and_charges_only_selected_inputs() {
        for (ssh, open) in [(false, true), (true, false)] {
            let factory = RemoteFactory::web(crate::WebLaunch::new(
                Vec::new(),
                crate::WebLaunchEnvironment {
                    ssh,
                    ..Default::default()
                },
            ));
            let launch = factory.invocation(&ConfigValue::Null).unwrap();
            assert_eq!(launch.retained_bytes(), size_of::<Invocation>());
            assert!(matches!(launch, Invocation::Web { open: value, .. } if value == open));
        }
        let factory = RemoteFactory::serve(Vec::new());
        let mut config = serde_json::json!({
            "bind":"127.0.0.1:0",
            "public_origin":"https://localhost",
            "tls":{"certificate":"cert", "key":"key"}
        });
        let serve = factory.invocation(&config).unwrap();
        assert!(
            serve.retained_bytes() >= size_of::<Invocation>() + "https://localhostcertkey".len()
        );
        config["public_origin"] = "http://localhost".into();
        assert!(factory.prepare(&config).is_err());
    }

    #[test]
    fn profile_selects_an_installed_document_without_changing_invocation_options() {
        let factory = RemoteFactory::web(crate::WebLaunch::new(
            vec!["--port".into(), "4321".into(), "--no-open".into()],
            crate::WebLaunchEnvironment::default(),
        ));
        let config = serde_json::json!({"assets":{"kind":"package","package":"example-ui","export":"document"}});
        let Invocation::Web { port, assets, open } = factory.invocation(&config).unwrap() else {
            panic!("launch")
        };
        assert!(!open);
        assert_eq!(port, Some(4321));
        assert_eq!(
            assets,
            Some(Assets::Package {
                package: "example-ui".into(),
                export: "document".into()
            })
        );
        let path = std::env::temp_dir().join("explicit-assets");
        let factory = RemoteFactory::web(crate::WebLaunch::new(
            vec!["--assets".into(), path.into_os_string()],
            crate::WebLaunchEnvironment::default(),
        ));
        assert!(
            factory
                .invocation(&config)
                .unwrap_err()
                .to_string()
                .contains("either Profile")
        );
        assert!(
            factory
                .invocation(&serde_json::json!({"unknown":true}))
                .is_err()
        );
    }
}
