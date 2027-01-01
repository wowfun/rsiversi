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

pub(super) enum Command {
    List,
    Collect,
    Import(rsi::PackageImport),
    Local(Vec<PathBuf>),
    Install(Vec<String>),
    Uninstall(Vec<String>),
}

pub(super) fn parse(arguments: Vec<OsString>) -> rsi::Result<Command> {
    let mut args = arguments.into_iter();
    let operation = args.next();
    let operands = args.as_slice();
    match operation.as_ref().and_then(|arg| arg.to_str()) {
        Some("list") if operands.is_empty() => Ok(Command::List),
        Some("gc") if operands.is_empty() => Ok(Command::Collect),
        Some("install") if operands.first().is_some_and(|arg| arg == "--importer") => {
            importer::parse(args.skip(1)).map(Command::Import)
        }
        Some("install") if operands.first().is_some_and(|arg| arg == "--local") => {
            if !(1..=128).contains(&operands[1..].len())
                || operands[1..].iter().any(|arg| arg.is_empty())
            {
                return Err(error(HELP));
            }
            Ok(Command::Local(args.skip(1).map(PathBuf::from).collect()))
        }
        Some(op @ ("install" | "uninstall")) if (1..=128).contains(&operands.len()) => {
            let names = args
                .map(|arg| {
                    let name = arg.into_string().map_err(|_| error(HELP))?;
                    if name.starts_with('-') {
                        return Err(error(HELP));
                    }
                    rsi_packages::validate_identifier(&name).map_err(error)?;
                    Ok(name)
                })
                .collect::<rsi::Result<_>>()?;
            Ok(if op == "install" {
                Command::Install(names)
            } else {
                Command::Uninstall(names)
            })
        }
        _ => Err(error(HELP)),
    }
}

pub(super) async fn run(command: Command) -> u8 {
    execute(command)
        .await
        .map_or_else(|error| super::report_error(&error), |()| 0)
}

async fn execute(command: Command) -> rsi::Result<()> {
    let startup = super::launch::current()?;
    let paths = &startup.paths;
    let store = PackageStore::open(&paths.data().join("packages")).map_err(error)?;
    let resolution = match command {
        Command::List => store.resolution().map_err(error)?,
        Command::Collect => {
            println!(
                "{}",
                rsi_counters::observe!(
                    Serialization,
                    serde_json::to_string_pretty(&store.collect().map_err(error)?)
                )
                .map_err(error)?
            );
            return Ok(());
        }
        Command::Import(invocation) => {
            importer::install(std::sync::Arc::new(store), invocation, paths.tmp()).await?
        }
        Command::Local(directories) => {
            let cwd = std::env::current_dir().map_err(error)?;
            let sources = directories
                .iter()
                .map(|path| local_dir_source(path, &cwd))
                .collect::<rsi::Result<Vec<_>>>()?;
            store
                .install(
                    &sources,
                    &[],
                    &rsi_serve::supported_protocols(),
                    &format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
                )
                .map_err(error)?
        }
        Command::Install(names) => {
            let repository = download::configured(startup.configuration()?.repository)?;
            download::install(
                &store,
                paths.tmp(),
                repository,
                names,
                &rsi_serve::supported_protocols(),
                &format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            )
            .await?
        }
        Command::Uninstall(names) => store.uninstall(&names).map_err(error)?,
    };
    println!(
        "{}",
        rsi_counters::observe!(Serialization, serde_json::to_string_pretty(&resolution))
            .map_err(error)?
    );
    Ok(())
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
