use async_trait::async_trait;
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Creates the package-backed process provider for this Host's store.
pub fn package_extension_factory(root: PathBuf) -> Arc<dyn PluginFactory> {
    Arc::new(PackageExtensionFactory { root })
}

#[derive(Debug)]
struct PackageExtensionFactory {
    root: PathBuf,
}

/// Exact package and process settings supplied by a Profile.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageProcessConfig {
    package: String,
    digest: String,
    export: String,
    program: PathBuf,
    /// Explicit child environment. Hosts may supply defaults for missing names.
    pub environment: BTreeMap<String, String>,
}

impl std::fmt::Debug for PackageProcessConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PackageProcessConfig")
            .field("package", &self.package)
            .field("export", &self.export)
            .finish_non_exhaustive()
    }
}

impl PackageProcessConfig {
    /// Checks the selection without opening the store or allocating a generation.
    ///
    /// # Errors
    /// Rejects invalid package identities, runtime paths or environment entries.
    pub fn validate(&self, root: &Path) -> rsi_meta::Result<()> {
        rsi_counters::observe!(Verification);
        rsi_packages::validate_identifier(&self.package).map_err(meta)?;
        rsi_packages::validate_identifier(&self.export).map_err(meta)?;
        rsi_packages::validate_digest(&self.digest).map_err(meta)?;
        rsi_extension::Launch::validate_selection(&self.program, root, &self.environment)
    }
}

fn meta(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}
#[async_trait]
impl PluginFactory for PackageExtensionFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        PackageProcessConfig::deserialize(config)
            .map_err(meta)?
            .validate(&self.root)?;
        Ok(PreparedActivation::unchanged()
            .requiring_local::<rsi_process::DuplexProcessContract>()
            .requiring_local::<rsi_sandbox::SandboxContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config = PackageProcessConfig::deserialize(plan.config().as_ref()).map_err(meta)?;
        let root = self.root.clone();
        let selected = tokio::task::spawn_blocking(move || resolve_package_process(&root, config))
            .await
            .map_err(meta)??;
        rsi_extension::ExtensionFactory::new(Arc::new(rsi_extension::RejectRequests))
            .retaining(selected.package)
            .activate_launch(plan, selected.launch)
            .await
    }
}

/// One resolved application launch and the store owning its active lease.
#[derive(Debug)]
pub struct PackageProcess {
    /// Admitted process arguments and environment.
    pub launch: rsi_extension::Launch,
    /// Exact immutable generation retained while the process runs.
    pub package: Arc<rsi_packages::PackageLease>,
    /// Store used by this generation for subsequent package operations.
    pub store: rsi_packages::PackageStore,
}

/// Resolves a prepared selection on a blocking worker before activation.
/// The provider admits the complete launch, including any host defaults.
///
/// # Errors
/// Fails when the generation cannot be allocated or its package cannot be resolved.
pub fn resolve_package_process(
    root: &Path,
    config: PackageProcessConfig,
) -> rsi_meta::Result<PackageProcess> {
    let mut entropy = [0_u8; 8];
    getrandom::fill(&mut entropy).map_err(meta)?;
    let generation = format!("{}-{}", config.digest, hex::encode(entropy));
    let store = rsi_packages::PackageStore::open(root).map_err(meta)?;
    let resolved = store
        .process_extension(&config.package, &config.digest, &config.export, &generation)
        .map_err(meta)?;
    let launch = rsi_extension::Launch {
        program: config.program,
        environment: config.environment,
        generation,
        cwd: resolved.cwd,
        arguments: resolved.arguments,
    };
    Ok(PackageProcess {
        launch,
        package: resolved.package,
        store,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_meta::{LocalContract, ResolvedFactory, Runtime, UpdateMode};
    use serde_json::json;

    #[tokio::test]
    async fn pending_package_keeps_one_selection_and_checks_inputs_before_store_access() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("packages");
        let factory = package_extension_factory(root.clone());
        let config = json!({
            "package":"service", "digest":"a".repeat(64), "export":"start",
            "program":parent.path().join("runtime"), "environment":{"NAME":"active"}
        });
        for (key, invalid) in [
            ("package", json!("../name")),
            ("digest", json!("A".repeat(64))),
            ("export", json!("")),
            ("program", json!(parent.path().join("foo.CmD"))),
            ("environment", json!({"A=B":"value"})),
            ("extra", json!(true)),
        ] {
            let mut bad = config.clone();
            bad[key] = invalid;
            assert!(factory.prepare(&bad).is_err(), "{key}");
        }

        let expected = "extension".len()
            + "1".len()
            + serde_json::to_vec(&config).unwrap().len()
            + rsi_process::DuplexProcessContract::KEY.len()
            + rsi_sandbox::SandboxContract::KEY.len();
        let runtime = Runtime::default();
        let pending = runtime
            .prepare(
                ResolvedFactory::linked("extension", "1", UpdateMode::Replayable, factory),
                config,
            )
            .unwrap();
        assert_eq!(
            runtime.resource_snapshot().retained_plugin_bytes.current,
            expected
        );
        drop(pending);
        assert_eq!(runtime.resource_snapshot().retained_plugin_bytes.current, 0);
        assert!(!root.exists());
    }
}
