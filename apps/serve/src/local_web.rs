//! Local Web invocation, asset selection and browser handoff.
use async_trait::async_trait;
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use std::{collections::BTreeMap, ffi::OsString, path::PathBuf, sync::Arc, time::Duration};

/// Default loopback port for `rsi web`; auto-increments on `AddrInUse`.
pub const DEFAULT_PORT: u16 = 58100;

/// Pure local Web help, available without application initialization.
pub const HELP: &str = "Usage: rsi [GLOBAL OPTIONS] web [--port PORT] [--no-open] [--assets PATH]\n\
  rsi web stop    Stop the browser listener, leaving the Host running\n\
  rsi web status  Inspect the browser listener\n\
  --port PORT     Loopback port (default 58100, increments if occupied; 0 selects a free port)\n\
  --no-open       Print the launch link without opening a browser\n\
  --assets PATH   Select an explicit local bundle instead of the installed web package\n\
  --help          Show this Web help without starting the application\n\
  Global reset example: rsi --reset-state web\n\
Equivalent: rsi run web -- [OPTIONS]\n";

/// Explicit OS browser handoff, injectable without opening a real browser in tests.
#[async_trait]
pub trait BrowserOpener: std::fmt::Debug + Send + Sync {
    /// Opens a launch URL; errors must never echo the URL or child output.
    async fn open(&self, url: &str) -> Result<(), String>;
}

/// OS opener with a launcher-supplied, scrubbed environment.
#[derive(Debug)]
pub struct SystemBrowserOpener {
    /// Explicit executable, e.g. rundll32.exe on Windows/WSL or xdg-open on Linux.
    pub command: OsString,
    /// Fixed OS launcher arguments preceding the separately passed URL.
    pub arguments: Vec<OsString>,
    /// Optional working directory (used on WSL so Windows executables run from a Windows drive).
    pub working_directory: Option<PathBuf>,
    /// Only desktop/session discovery variables, never provider credentials.
    pub environment: BTreeMap<OsString, OsString>,
}
#[async_trait]
impl BrowserOpener for SystemBrowserOpener {
    async fn open(&self, url: &str) -> Result<(), String> {
        let mut command = tokio::process::Command::new(&self.command);
        command
            .args(&self.arguments)
            .arg(url)
            .env_clear()
            .envs(&self.environment)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        if let Some(dir) = &self.working_directory {
            command.current_dir(dir);
        }
        let mut child = command
            .spawn()
            .map_err(|_| "browser opener unavailable".to_owned())?;
        match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
            Ok(Ok(status)) if status.success() => Ok(()),
            _ => {
                let _ = child.kill().await;
                Err("browser opener failed or timed out".into())
            }
        }
    }
}

/// Explicit application inputs and optional live handoff; no Service identity.
#[derive(Clone, Debug, Default)]
pub struct WebLaunchEnvironment {
    /// Frozen caller-owned source frontend, active only under ordinary `--watch`.
    pub frontend: Option<crate::FrontendRecipe>,
    /// Default absolute bundle path captured beside the actual executable.
    pub assets: Option<PathBuf>,
    /// Whether launch occurred through SSH.
    pub ssh: bool,
    /// Optional explicit browser-opening implementation.
    pub opener: Option<Arc<dyn BrowserOpener>>,
}

#[derive(Clone, Debug)]
pub(crate) struct Options {
    pub port: u16,
    pub assets: PathBuf,
    pub open: bool,
}

/// Shared immutable invocation for the local Web asset and application factories.
#[derive(Debug)]
pub struct WebLaunch {
    arguments: Vec<OsString>,
    diagnostic: crate::BootDiagnostic,
    pub(crate) environment: WebLaunchEnvironment,
}
impl WebLaunch {
    /// Freezes inputs; validation happens only when this application's leaves prepare.
    pub fn new(arguments: Vec<OsString>, environment: WebLaunchEnvironment) -> Arc<Self> {
        Arc::new(Self {
            arguments,
            environment,
            diagnostic: crate::BootDiagnostic::default(),
        })
    }
    /// Takes the application-owned asset/argument diagnostic after bootstrap failure.
    pub fn take_diagnostic(&self) -> Option<crate::RsiError> {
        self.diagnostic.take()
    }
    pub(crate) fn failure(&self, error: impl std::fmt::Display) -> MetaError {
        MetaError::InvalidInput(self.diagnostic.record(error))
    }
    pub(crate) fn options(&self) -> Result<Options, crate::RsiError> {
        let (port, assets, open) = self.requested()?;
        let assets = assets
            .or_else(|| self.environment.assets.clone())
            .ok_or_else(|| {
                crate::RsiError::Boot("embedded Web requires an explicit assets directory".into())
            })?;
        Ok(Options {
            port: port.unwrap_or(DEFAULT_PORT),
            assets,
            open,
        })
    }
    pub(crate) fn requested(
        &self,
    ) -> Result<(Option<u16>, Option<PathBuf>, bool), crate::RsiError> {
        use rsi_application::arguments::{path_value, set_flag, set_option, string_value, utf8};
        let mut port = None;
        let mut assets = None;
        let mut no_open = false;
        let mut args = self
            .arguments
            .iter()
            .skip(usize::from(
                self.arguments.first().is_some_and(|arg| arg == "--"),
            ))
            .cloned();
        while let Some(arg) = args.next() {
            match utf8(arg)?.as_str() {
                "--port" => {
                    let text = string_value(&mut args, "--port")?;
                    let value = text
                        .parse::<u16>()
                        .ok()
                        .filter(|_| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
                        .ok_or_else(|| crate::RsiError::Boot("--port requires 0..65535".into()))?;
                    set_option(&mut port, value, "--port")?;
                }
                "--assets" => {
                    let path = path_value(&mut args, "--assets")?;
                    let resolved = crate::arguments::resolve_assets_path(path)?;
                    set_option(&mut assets, resolved, "--assets")?;
                }
                "--no-open" => set_flag(&mut no_open, "--no-open")?,
                _ => {
                    return Err(crate::RsiError::Boot(
                        "unknown Web option; use rsi web --help".into(),
                    ));
                }
            }
        }
        Ok((port, assets, !no_open && !self.environment.ssh))
    }
}

/// Application argument adapter over the ordinary Web asset owner.
#[derive(Debug)]
pub struct LocalWebAssetsFactory(pub Arc<WebLaunch>);
#[async_trait]
impl PluginFactory for LocalWebAssetsFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() {
            return Err(MetaError::InvalidInput(
                "local Web assets take application arguments".into(),
            ));
        }
        let options = self.0.options().map_err(|error| self.0.failure(error))?;
        rsi_web_assets::VerifiedWebAssetsFactory
            .prepare(&serde_json::json!({"directory": options.assets, "watch": false}))
            .map_err(|error| self.0.failure(error))
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let context = plan.context().clone();
        rsi_web_assets::VerifiedWebAssetsFactory.activate(plan).await.map_err(|error| {
            let path = self.0.options().map(|o| o.assets.display().to_string()).unwrap_or_default();
            self.0.failure(format!("Web bundle unavailable at {path}: {error}. Install it with `rsi plugin install web`, or select a complete local bundle with `rsi web --assets PATH`"))
        })?;
        if let Some(assets) = context.lookup_local::<rsi_web_assets::WebAssetControlContract>() {
            crate::workbench::sync_host_inline_styles(&context, &assets);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn assets(name: &str) -> PathBuf {
        Path::new(if cfg!(windows) { "C:/" } else { "/" }).join(name)
    }

    fn launch(args: &[&str], ssh: bool) -> Arc<WebLaunch> {
        WebLaunch::new(
            args.iter().map(OsString::from).collect(),
            WebLaunchEnvironment {
                frontend: None,
                assets: Some(assets("bundle")),
                ssh,
                opener: None,
            },
        )
    }
    #[test]
    fn web_failure_keeps_one_bounded_diagnostic() {
        let web = launch(&[], false);
        let long = format!("{}界", "x".repeat(4095));
        let MetaError::InvalidInput(message) = web.failure(long) else {
            panic!("expected a Web argument diagnostic");
        };
        assert_eq!(message.len(), 4095);
        assert_eq!(web.take_diagnostic(), Some(crate::RsiError::Boot(message)));
        assert_eq!(web.take_diagnostic(), None);
    }
    #[test]
    fn local_options_have_one_small_grammar_and_explicit_overrides() {
        let defaults = launch(&[], false).options().unwrap();
        assert_eq!(defaults.port, DEFAULT_PORT);
        assert_eq!(defaults.assets, assets("bundle"));
        assert!(defaults.open);
        let custom = assets("custom");
        let overridden = launch(
            &[
                "--port",
                "0",
                "--assets",
                custom.to_str().unwrap(),
                "--no-open",
            ],
            false,
        )
        .options()
        .unwrap();
        assert_eq!(overridden.port, 0);
        assert_eq!(overridden.assets, custom);
        assert!(!overridden.open);
        assert!(!launch(&[], true).options().unwrap().open);
        assert_eq!(
            launch(&["--assets", "relative"], false)
                .options()
                .unwrap()
                .assets,
            std::env::current_dir().unwrap().join("relative")
        );
        for args in [
            vec!["--port"],
            vec!["--port", "65536"],
            vec!["--port", "-1"],
            vec!["--port", "+1"],
            vec!["--port", "1", "--port", "2"],
            vec!["--no-open", "--no-open"],
            vec!["--bind", "0.0.0.0:80"],
            vec!["--origin", "http://localhost"],
        ] {
            assert!(launch(&args, false).options().is_err(), "{args:?}");
        }
    }
    #[derive(Debug)]
    #[cfg(unix)]
    struct HealthyService;
    #[async_trait]
    #[cfg(unix)]
    impl crate::ServingService for HealthyService {
        async fn stopped(&self) -> Result<(), String> {
            std::future::pending().await
        }
        async fn reload(&self) -> Result<(), String> {
            Ok(())
        }
    }
    #[async_trait]
    #[cfg(unix)]
    impl rsi_api_http::HttpListener for HealthyService {
        fn address(&self) -> std::net::SocketAddr {
            ([127, 0, 0, 1], DEFAULT_PORT).into()
        }
        fn diagnostics(&self) -> rsi_api_http::HttpDiagnostics {
            rsi_api_http::HttpDiagnostics::default()
        }
        async fn stopped(&self) -> rsi_api_protocol::Result<()> {
            std::future::pending().await
        }
    }
    #[derive(Debug, Default)]
    #[cfg(unix)]
    struct FailedOpener(tokio::sync::Notify);
    #[async_trait]
    #[cfg(unix)]
    impl BrowserOpener for FailedOpener {
        async fn open(&self, url: &str) -> Result<(), String> {
            assert_eq!(
                url,
                format!("http://127.0.0.1:{DEFAULT_PORT}#rsi-launch=fixture")
            );
            self.0.notify_one();
            Err("fixture failure".into())
        }
    }
    #[tokio::test]
    #[cfg(unix)]
    async fn opener_failure_keeps_serving_and_shutdown_fences_browser_handoff() {
        use rsi_credentials_protocol::SecretValue;
        use std::sync::Mutex;

        let opener = Arc::new(FailedOpener::default());
        let runner = Arc::new(crate::Runner {
            listener: Arc::new(HealthyService),
            service: Arc::new(HealthyService),
            origin: format!("http://127.0.0.1:{DEFAULT_PORT}"),
            launch_link: Mutex::new(Some(SecretValue::new("fixture").unwrap())),
            opener: Some(opener.clone()),
            started: Mutex::new(false),
            stop: tokio_util::sync::CancellationToken::new(),
            tasks: tokio_util::task::TaskTracker::new(),
            execution: rsi_meta::Execution::native(tokio::runtime::Handle::current()),
        });
        let serving = {
            let runner = runner.clone();
            tokio::spawn(async move { runner.serve().await })
        };
        tokio::time::timeout(Duration::from_secs(5), opener.0.notified())
            .await
            .unwrap();
        assert!(!serving.is_finished());
        runner.stop.cancel();
        assert_eq!(serving.await.unwrap(), 0);
        *runner.launch_link.lock().unwrap() = Some(SecretValue::new("fixture").unwrap());
        assert_eq!(runner.serve().await, 0);
        assert!(runner.launch_link.lock().unwrap().is_some());
    }
}
