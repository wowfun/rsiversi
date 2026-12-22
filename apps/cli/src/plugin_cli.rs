use super::{OsString, RsiError};
use rsi::local_package_source as local_source;
use rsi::package_repository as download;
use rsi_packages::PackageStore;
use std::path::{Path, PathBuf};
mod importer;

fn local_dir_source(path: &Path, cwd: &Path) -> rsi::Result<rsi_packages::InstallSource> {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let resolved: PathBuf =
        rsi_installation::filesystem::canonicalize_plain(&joined).map_err(error)?;
    local_source(&resolved, cwd)
}

use super::cli::PLUGIN_HELP as HELP;

pub(super) async fn run(arguments: &[OsString]) -> u8 {
    let result: rsi::Result<()> = async {
        let command = match arguments.first().and_then(|arg| arg.to_str()) {
            Some("list" | "gc") if arguments.len() == 1 => arguments[0].to_str().unwrap(),
            Some("install") if arguments.get(1).is_some_and(|arg| arg == "--importer") => {
                "importer"
            }
            Some("install")
                if arguments.get(1).is_some_and(|arg| arg == "--local")
                    && (3..=130).contains(&arguments.len()) =>
            {
                "local"
            }
            Some("install" | "uninstall")
                if (2..=129).contains(&arguments.len())
                    && arguments[1..]
                        .iter()
                        .all(|arg| arg.to_str().is_some_and(|name| !name.starts_with('-'))) =>
            {
                arguments[0].to_str().unwrap()
            }
            _ => return Err(error(HELP)),
        };
        super::launch::maintain()?;
        let paths = super::launch::paths()?;
        let store = PackageStore::open(&paths.data().join("packages")).map_err(error)?;
        let resolution = if command == "importer" {
            importer::install(std::sync::Arc::new(store), &arguments[2..], paths.tmp()).await?
        } else if command == "local" {
            let cwd = std::env::current_dir().map_err(error)?;
            let sources = arguments[2..]
                .iter()
                .map(|arg| local_dir_source(Path::new(arg), &cwd))
                .collect::<rsi::Result<Vec<_>>>()?;
            store
                .install(
                    &sources,
                    &[],
                    &rsi_serve::supported_protocols(),
                    &format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
                )
                .map_err(error)?
        } else if command == "install" {
            let names = arguments[1..]
                .iter()
                .map(|arg| arg.to_str().unwrap().to_owned())
                .collect();
            let repository =
                download::configured(super::launch::current()?.configuration()?.repository)?;
            download::install(
                &store,
                paths.tmp(),
                repository,
                names,
                &rsi_serve::supported_protocols(),
                &format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            )
            .await?
        } else if command == "uninstall" {
            store
                .uninstall(
                    &arguments[1..]
                        .iter()
                        .map(|arg| arg.to_str().unwrap().to_owned())
                        .collect::<Vec<_>>(),
                )
                .map_err(error)?
        } else if command == "gc" {
            println!(
                "{}",
                rsi_counters::observe!(
                    Serialization,
                    serde_json::to_string_pretty(&store.collect().map_err(error)?)
                )
                .map_err(error)?
            );
            return Ok(());
        } else {
            store.resolution().map_err(error)?
        };
        println!(
            "{}",
            rsi_counters::observe!(Serialization, serde_json::to_string_pretty(&resolution))
                .map_err(error)?
        );
        Ok(())
    }
    .await;
    result.map_or_else(|error| super::report_error(&error), |()| 0)
}

#[cfg(any(target_os = "linux", windows))]
pub(super) async fn install_core(
    local: Option<&Path>,
    admit_manifest: impl Fn(&rsi_packages::Manifest) -> std::result::Result<(), String>,
) -> rsi::Result<rsi_packages::PackageLease> {
    use sha2::{Digest as _, Sha256};

    let paths = super::launch::paths()?;
    let store = PackageStore::open(&paths.data().join("packages")).map_err(error)?;
    let target = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let accepted_digest = if let Some(local) = local {
        let source = local_dir_source(local, &std::env::current_dir().map_err(error)?)?;
        let manifest = rsi_packages::Manifest::parse(&source.manifest).map_err(error)?;
        if manifest.name != "core" {
            return Err(error("core upgrade requires a core package"));
        }
        // Enforce caller policy BEFORE staging, copying, or publishing resolution.json.
        admit_manifest(&manifest).map_err(RsiError::Boot)?;
        let expected_digest = hex::encode(Sha256::digest(&source.manifest));
        store
            .install(&[source], &[], &rsi_serve::supported_protocols(), &target)
            .map_err(error)?;
        expected_digest
    } else {
        let repository =
            download::configured_core(super::launch::current()?.configuration()?.repository)?;
        let (_, digests) = download::install_with_policy(
            &store,
            paths.tmp(),
            repository,
            vec!["core".into()],
            &rsi_serve::supported_protocols(),
            &target,
            |manifest| {
                if manifest.name == "core" {
                    admit_manifest(manifest)
                } else {
                    Ok(())
                }
            },
        )
        .await?;
        digests
            .get("core")
            .cloned()
            .ok_or_else(|| error("core package missing from resolved repository closure"))?
    };
    store.acquire_exact("core", &accepted_digest).map_err(error)
}

fn error(error: impl std::fmt::Display) -> RsiError {
    RsiError::Boot(format!("plugin: {error}"))
}
