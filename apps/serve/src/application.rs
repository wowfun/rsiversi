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
    process: rsi::PackageProcessConfig,
    #[serde(default)]
    host_desktop: bool,
    #[serde(default)]
    routes: Vec<String>,
}

struct ApplicationProfile {
    packages: PathBuf,
    directory: PathBuf,
    engine: String,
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
        let input = Config::deserialize(config).map_err(failure)?;
        rsi_packages::validate_identifier(&input.profile).map_err(failure)?;
        input.process.validate(&self.0.data().join("packages"))?;
        Ok(PreparedActivation::unchanged()
            .requiring_local::<rsi_api_http::BrowserOwnerContract>()
            .requiring_local::<rsi_process::DuplexProcessContract>()
            .requiring_local::<rsi_sandbox::SandboxContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let mut config = Config::deserialize(plan.config().as_ref()).map_err(failure)?;
        if config.host_desktop {
            let environment = &mut config.process.environment;
            for &name in desktop_environment_names() {
                if let Ok(value) = std::env::var(name) {
                    environment.entry(name.to_owned()).or_insert(value);
                }
            }
            if let Some(home) = rsi::capture_standard_home().map_err(failure)?
                && let Some(path) = home.to_str()
            {
                environment
                    .entry("RSI_HOST_HOME".to_owned())
                    .or_insert_with(|| path.into());
            }
        }
        let owner = plan.local::<rsi_api_http::BrowserOwnerContract>()?;
        let profile = Arc::new(ApplicationProfile {
            packages: self.0.data().join("packages"),
            directory: self
                .0
                .state()
                .join("web-applications")
                .join(&config.profile),
            engine: format!("application/{}", config.profile),
        });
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

async fn start_process(
    scope: rsi_meta::Context,
    profile: Arc<ApplicationProfile>,
    process: rsi::PackageProcessConfig,
    key: SecretValue,
    owner: Arc<dyn rsi_api_http::BrowserOwner>,
    public_upstream: Arc<rsi_api_http::ApplicationUpstream>,
    stop: tokio_util::sync::CancellationToken,
) -> rsi_meta::Result<()> {
    let (selected, old_bootstrap, directory, profile) = tokio::task::spawn_blocking(move || {
        let selected = rsi::resolve_package_process(&profile.packages, process)?;
        let old = selected
            .store
            .profile_roots(&profile.engine)
            .map_err(failure)?;
        let directory =
            rsi_files_native_fs::create_absolute_directory_no_follow(&profile.directory)
                .map_err(failure)?;
        Ok::<_, MetaError>((selected, old, directory, profile))
    })
    .await
    .map_err(failure)??;
    let rsi::PackageProcess {
        launch,
        package,
        store,
    } = selected;
    let bootstrap = std::collections::BTreeMap::from([(
        package.digest().to_owned(),
        package.manifest().name.clone(),
    )]);

    let factory = rsi_extension::ExtensionFactory::new(Arc::new(rsi_extension::RejectRequests))
        .retaining(package)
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
            "profile": profile.directory,
            "key": key.expose_secret(),
            "owner": owner_callback.id(),
        });
        let reply = connection
            .request("application.open", payload, disconnected.clone())
            .await
            .map_err(failure)?;
        rsi_counters::observe!(Serialization);
        let ready: Ready = serde_json::from_value(reply).map_err(failure)?;
        if ready.protocol != APPLICATION_PROTOCOL {
            return Err(failure("incompatible application endpoint"));
        }
        tokio::task::spawn_blocking(move || {
            store.replace_profile_roots(&profile.engine, &old_bootstrap, &bootstrap)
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn application_checks_nested_process_without_opening_a_store_or_retaining_a_second_profile()
     {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let factory = Factory(
            HostPaths::new(
                root.join("config"),
                root.join("data"),
                root.join("state"),
                root.join("cache"),
                root.join("tmp"),
            )
            .unwrap(),
        );
        let mut config = json!({
            "profile":"service","source":Assets::default(),"host_desktop":true,
            "process":{"package":"web","digest":"b".repeat(64),"export":"serve",
                "program":root.join("node"),"environment":{"SSH_TTY":"explicit"}}
        });
        config["process"]["unknown"] = json!(42);
        assert!(factory.prepare(&config).is_err());
        config["process"].as_object_mut().unwrap().remove("unknown");
        let runtime = rsi_meta::Runtime::default();
        let expected = "web".len()
            + env!("CARGO_PKG_VERSION").len()
            + serde_json::to_vec(&config).unwrap().len()
            + rsi_api_http::BrowserOwnerContract::KEY.len()
            + rsi_process::DuplexProcessContract::KEY.len()
            + rsi_sandbox::SandboxContract::KEY.len();
        let pending = runtime
            .prepare(crate::resident::linked("web", Arc::new(factory)), config)
            .unwrap();
        assert_eq!(
            runtime.resource_snapshot().retained_plugin_bytes.current,
            expected
        );
        assert!(!root.join("data/packages").exists());
        drop(pending);
    }
}
