//! Supervised custom HTTP document application process (`rsi.web.application`).

use async_trait::async_trait;
use rsi_credentials_protocol::SecretValue;
use rsi_extension::ExtensionContract;
use rsi_host::HostPaths;
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use rsi_web_control::Assets;
use serde::Deserialize;
use std::{path::PathBuf, sync::Arc};

#[derive(Debug)]
pub(crate) struct Application {
    pub source: Assets,
    pub upstream: Arc<rsi_api_http::ApplicationRoutes>,
}

#[derive(Debug)]
pub(crate) struct ApplicationContract;
impl LocalContract for ApplicationContract {
    const KEY: &'static str = "rsi.web.application";
    type Service = Application;
}

#[derive(Debug)]
pub(crate) struct Factory(pub HostPaths);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    source: Assets,
    profile: String,
    process: ConfigValue,
    #[serde(default)]
    host_desktop: bool,
    #[serde(default)]
    routes: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ready {
    protocol: u32,
    port: u16,
    prefixes: Vec<String>,
}

fn failure(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}

fn desktop_environment_names() -> &'static [&'static str] {
    #[cfg(target_os = "linux")]
    {
        &[
            "SSH_TTY",
            "SSH_CONNECTION",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XDG_RUNTIME_DIR",
            "XAUTHORITY",
            "DBUS_SESSION_BUS_ADDRESS",
        ]
    }
    #[cfg(not(target_os = "linux"))]
    {
        &["SSH_TTY", "SSH_CONNECTION"]
    }
}

fn preparing(
    routes: &[String],
    lifetime: &tokio_util::sync::CancellationToken,
) -> rsi_meta::Result<(SecretValue, Arc<rsi_api_http::ApplicationUpstream>)> {
    let mut entropy = [0; 32];
    getrandom::fill(&mut entropy).map_err(failure)?;
    let key = SecretValue::new(hex::encode(entropy)).map_err(failure)?;
    let upstream = rsi_api_http::ApplicationUpstream::preparing(
        key.clone(),
        routes.to_vec(),
        lifetime.child_token(),
    )
    .map_err(failure)?;
    Ok((key, Arc::new(upstream)))
}

#[async_trait]
impl PluginFactory for Factory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let input: Config = serde_json::from_value(config.clone()).map_err(failure)?;
        rsi_packages::validate_identifier(&input.profile).map_err(failure)?;
        rsi::package_extension_factory(self.0.data().join("packages")).prepare(&input.process)?;
        Ok(PreparedActivation::with_state(config.clone(), input, 0)
            .requiring_local::<rsi_api_http::BrowserOwnerContract>()
            .requiring_local::<rsi_process::DuplexProcessContract>()
            .requiring_local::<rsi_sandbox::SandboxContract>())
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let mut config: Config = plan.take_state()?;
        if config.host_desktop {
            let environment = config.process["environment"]
                .as_object_mut()
                .expect("prepare validated the package process environment");
            for &name in desktop_environment_names() {
                if let Ok(value) = std::env::var(name) {
                    environment.entry(name).or_insert_with(|| value.into());
                }
            }
            if let Some(home) = rsi::capture_standard_home().map_err(failure)?
                && let Some(path) = home.to_str()
            {
                environment
                    .entry("RSI_HOST_HOME")
                    .or_insert_with(|| path.into());
            }
        }
        let owner = plan.local::<rsi_api_http::BrowserOwnerContract>()?;
        let paths = self.0.clone();
        let profile = self
            .0
            .state()
            .join("web-applications")
            .join(&config.profile);
        let scope = plan.context().clone();
        let lifetime = tokio_util::sync::CancellationToken::new();
        let (mut key, mut current_upstream) = preparing(&config.routes, &lifetime)?;
        let upstream = Arc::new(rsi_api_http::ApplicationRoutes::new(
            current_upstream.clone(),
        ));
        let listener = upstream.clone();
        let stop = lifetime.clone();
        let routes = config.routes;
        let process = config.process;

        let task = scope.runtime().execution().clone().spawn(async move {
            loop {
                let child = scope.clone().isolate_local_fresh::<ExtensionContract>()?.0;
                let pub_upstream = current_upstream.clone();
                let operation = start_process(
                    child,
                    paths.clone(),
                    profile.clone(),
                    process.clone(),
                    key,
                    owner.clone(),
                    pub_upstream.clone(),
                    stop.clone(),
                );
                let result = tokio::select! {
                    biased;
                    () = stop.cancelled() => return Ok(()),
                    result = operation => result,
                };
                pub_upstream.retire();
                if stop.is_cancelled() {
                    return Ok(());
                }
                if let Err(error) = &result {
                    eprintln!("Web application stopped: {error}");
                }
                if !pub_upstream.published() {
                    return result;
                }
                let (next_key, next) = preparing(&routes, &stop)?;
                listener.replace(next.clone());
                current_upstream = next;
                key = next_key;
                tokio::select! {
                    biased;
                    () = stop.cancelled() => return Ok(()),
                    () = tokio::time::sleep(std::time::Duration::from_secs(1)) => {}
                }
            }
        });

        plan.defer(
            "drain application process preparation",
            Box::new(move || {
                Box::pin(async move {
                    lifetime.cancel();
                    task.await
                        .map_err(|err| err.to_string())?
                        .map_err(|err| err.to_string())
                })
            }),
        )?;
        plan.context()
            .provide_local::<ApplicationContract>(Arc::new(Application {
                source: config.source,
                upstream,
            }))?;
        Ok(())
    }
}

const APPLICATION_PROTOCOL: u32 = 3;

#[expect(
    clippy::too_many_arguments,
    reason = "Direct process supervision inputs stay explicit at one call site."
)]
async fn start_process(
    scope: rsi_meta::Context,
    paths: HostPaths,
    profile: PathBuf,
    process: ConfigValue,
    key: SecretValue,
    owner: Arc<dyn rsi_api_http::BrowserOwner>,
    public_upstream: Arc<rsi_api_http::ApplicationUpstream>,
    stop: tokio_util::sync::CancellationToken,
) -> rsi_meta::Result<()> {
    let rsi::PackageProcess {
        launch,
        resolved,
        store,
    } = rsi::resolve_package_process(paths.data().join("packages"), process).await?;
    let profile_name = profile
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| failure("missing application profile name"))?;
    let engine = format!("application/{profile_name}");
    let bootstrap = std::collections::BTreeMap::from([(
        resolved.package.digest().to_owned(),
        resolved.package.manifest().name.clone(),
    )]);
    let old_bootstrap = tokio::task::spawn_blocking({
        let store = store.clone();
        let engine = engine.clone();
        move || store.profile_roots(&engine)
    })
    .await
    .map_err(failure)?
    .map_err(failure)?;
    let directory = tokio::task::spawn_blocking({
        let profile = profile.clone();
        move || rsi_files_native_fs::create_absolute_directory_no_follow(&profile)
    })
    .await
    .map_err(failure)?
    .map_err(failure)?;

    let factory = rsi_extension::ExtensionFactory::new(Arc::new(rsi_extension::RejectRequests))
        .retaining(resolved)
        .with_launch(launch)?;
    let child = scope
        .apply(
            super::resident::linked("rsi.web.application.process", Arc::new(factory)),
            ConfigValue::Null,
        )
        .await?;

    let result = async {
        let connection = scope
            .lookup_local::<ExtensionContract>()
            .ok_or_else(|| failure("missing application connection"))?;
        let disconnected = connection.disconnect_token();
        let owner_callback = public_upstream
            .open_callback(&rsi_api_protocol::AuthenticatedDevice {
                id: owner.owner_id().await.map_err(failure)?,
                revoked: disconnected.clone(),
            })
            .map_err(failure)?;
        let payload = serde_json::json!({
            "protocol": APPLICATION_PROTOCOL,
            "profile": profile,
            "key": key.expose_secret(),
            "owner": owner_callback.id(),
        });
        let reply = connection
            .request("application.open", payload, disconnected.clone())
            .await
            .map_err(failure)?;
        let ready: Ready = serde_json::from_value(reply).map_err(failure)?;
        if ready.protocol != APPLICATION_PROTOCOL {
            return Err(failure("incompatible application endpoint"));
        }
        tokio::task::spawn_blocking(move || {
            store.replace_profile_roots(&engine, &old_bootstrap, &bootstrap)
        })
        .await
        .map_err(failure)?
        .map_err(failure)?;
        public_upstream
            .publish(([127, 0, 0, 1], ready.port).into(), ready.prefixes)
            .map_err(failure)?;
        tokio::select! {
            biased;
            () = stop.cancelled() => {},
            () = disconnected.cancelled() => {},
        }
        public_upstream.retire();
        if stop.is_cancelled() {
            Ok(())
        } else {
            match connection.disconnect_cause() {
                Some((op, error)) if op != "shutdown" => {
                    Err(failure(format!("application connection ({op}): {error}")))
                }
                _ => Ok(()),
            }
        }
    }
    .await;
    let cleanup = child.dispose().await;
    drop(directory);
    if !cleanup.is_clean() && result.is_ok() {
        return Err(failure(format!(
            "application cleanup failed: {:?}",
            cleanup.failures()
        )));
    }
    result
}
