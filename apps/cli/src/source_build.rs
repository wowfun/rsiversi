//! Caller-owned source leases; both installed and debug CLI use this path.
use super::boot;
use futures_util::{Stream, StreamExt as _, stream};
use rsi::{BuildRecipe, BuildUpdate, LocalHostLauncher as _};
#[cfg(windows)]
use std::os::windows::process::CommandExt as _;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) async fn watch_sources(
    paths: &rsi_host::HostPaths,
    configuration: &rsi::LaunchConfiguration,
    enabled: bool,
) -> rsi::Result<(
    impl Stream<Item = rsi::Result<String>> + Unpin + use<>,
    Option<Arc<rsi_serve::FrontendRecipe>>,
)> {
    if !enabled || configuration.sources.is_empty() {
        return Ok((stream::pending().left_stream(), None));
    }
    if configuration.sources.len() > 8 {
        return Err(boot(
            "at most eight simultaneous source recipes are supported",
        ));
    }
    let owner = super::host_cli::ProductHostLauncher
        .ensure_started(paths)
        .await?
        .into_owner();
    let environment = source_environment()?;
    let mut pending = Vec::with_capacity(configuration.sources.len());
    for (name, source) in &configuration.sources {
        let directory = rsi::normalize_launch_path(&source.directory, paths.config())?;
        let command = resolve_command(&source.command, &directory, &environment)?;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let lease = loop {
            let recipe = BuildRecipe {
                package: name.clone(),
                directory: directory.clone(),
                command: command.clone(),
                output: source.output.clone(),
                inputs: source.inputs.clone(),
                environment: environment.clone(),
            };
            match rsi::acquire_source_build(&owner, recipe).await {
                Ok(lease) => break lease,
                Err(rsi::SourceBuildError::Busy) if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                Err(failure) => return Err(boot(failure)),
            }
        };
        pending.push((name.clone(), lease));
    }
    let mut updates = stream::SelectAll::new();
    for (name, mut lease) in pending {
        loop {
            let update = tokio::select! {
                update = lease.next() => update?,
                _ = tokio::signal::ctrl_c() => return Err(boot("source startup interrupted")),
            };
            report(&name, &update);
            match update {
                BuildUpdate::Published { .. } => break,
                BuildUpdate::Failed { .. } => {
                    let store = rsi_packages::PackageStore::open(&paths.data().join("packages"))
                        .map_err(boot)?;
                    if store.acquire(&name).is_ok() {
                        break;
                    }
                }
                BuildUpdate::Building {} => {}
            }
        }
        updates.push(Box::pin(stream::try_unfold(
            (name, lease),
            |(name, mut lease)| async move {
                loop {
                    let update = lease.next().await?;
                    report(&name, &update);
                    if matches!(
                        update,
                        BuildUpdate::Published {
                            restart_required: false,
                            ..
                        }
                    ) {
                        return Ok(Some((name.clone(), (name, lease))));
                    }
                }
            },
        )));
    }
    let frontend = if let Some(source) = configuration.sources.get("web")
        && let Some(frontend) = &source.frontend
    {
        // The initial build can produce the executable. Resolve it after publication.
        let directory = rsi::normalize_launch_path(&source.directory, paths.config())?;
        let command = resolve_command(&frontend.command, &directory, &environment)?;
        let recipe = rsi_serve::FrontendRecipe::new(
            directory,
            command,
            environment,
            paths.data().join("packages"),
            frontend.port,
        )
        .map_err(boot)?;
        Some(Arc::new(recipe))
    } else {
        None
    };
    Ok((updates.right_stream(), frontend))
}

fn source_environment() -> rsi::Result<BTreeMap<String, String>> {
    rsi::scrub_child_environment(std::env::vars_os())
        .into_iter()
        .map(|(k, v)| {
            Ok((
                k.into_string()
                    .map_err(|_| boot("source environment key is not UTF-8"))?,
                v.into_string()
                    .map_err(|_| boot("source environment value is not UTF-8"))?,
            ))
        })
        .collect()
}

fn report(name: &str, update: &BuildUpdate) {
    match update {
        BuildUpdate::Building {} => eprintln!("Source {name}: building"),
        BuildUpdate::Published {
            digest,
            restart_required,
        } => eprintln!(
            "Source {name}: published {digest}{}",
            if *restart_required {
                "; restart-required: relaunch with the new core/TUI executable (installed core: rsi core upgrade --local PACKAGE_DIRECTORY)"
            } else {
                ""
            }
        ),
        BuildUpdate::Failed { reason } => eprintln!("Source {name}: {reason}"),
    }
}
fn resolve_command(
    command: &[String],
    directory: &Path,
    environment: &BTreeMap<String, String>,
) -> rsi::Result<Vec<String>> {
    let name = command
        .first()
        .ok_or_else(|| boot("source command is empty"))?;
    let path = Path::new(name);
    let find = |candidate: PathBuf| {
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        if path.extension().is_none() {
            for extension in [".exe", ".com", ".cmd", ".bat"] {
                let mut path = candidate.clone().into_os_string();
                path.push(extension);
                let path = PathBuf::from(path);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
        None
    };
    let executable = if path.is_absolute() || path.components().nth(1).is_some() {
        find(directory.join(path))
    } else {
        let (_, search) = environment
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
            .ok_or_else(|| boot("source command requires caller PATH"))?;
        std::env::split_paths(search)
            .filter(|p| p.is_absolute())
            .find_map(|root| find(root.join(path)))
    }
    .ok_or_else(|| boot("source executable is not available in the caller PATH"))?;
    // Invocation spelling is part of the tool contract (cargo/rustup and
    // BusyBox dispatch on argv[0]); canonicalizing a symlink changes the tool.
    let executable = rsi::normalize_launch_path(&executable, directory)?;
    let mut result = Vec::new();
    #[cfg(windows)]
    if executable
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
    {
        result.push(
            std::env::current_exe()
                .map_err(boot)?
                .to_str()
                .ok_or_else(|| boot("runtime path is not UTF-8"))?
                .into(),
        );
        result.push("__source-command".into());
    }
    result.push(
        executable
            .into_os_string()
            .into_string()
            .map_err(|_| boot("source executable is not UTF-8"))?,
    );
    result.extend_from_slice(&command[1..]);
    Ok(result)
}

#[cfg(windows)]
pub(super) fn run_batch_helper(arguments: &[std::ffi::OsString]) -> Option<u8> {
    let (marker, arguments) = arguments.split_first()?;
    if marker != "__source-command" {
        return None;
    }
    let Some((program, arguments)) = arguments.split_first() else {
        return Some(2);
    };
    let path = Path::new(program);
    if !path.is_absolute()
        || !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
    {
        return Some(2);
    }
    // Rust's Windows Command implementation owns batch argument escaping. This
    // native trampoline remains in the Process-owned Job with its descendants.
    Some(
        std::process::Command::new(program)
            .args(arguments)
            .creation_flags(0x0800_0000)
            .status()
            .ok()
            .and_then(|status| status.code())
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(1),
    )
}

#[cfg(all(test, unix))]
#[test]
fn first_absolute_path_match_preserves_the_invoked_symlink() {
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let driver = root.path().join("driver");
    std::fs::write(&driver, "").unwrap();
    std::os::unix::fs::symlink(&driver, bin.join("tool")).unwrap();
    std::fs::write(root.path().join("tool"), "").unwrap();
    let paths = std::env::join_paths([Path::new("relative"), &bin, root.path()]).unwrap();
    let environment = BTreeMap::from([("PATH".into(), paths.into_string().unwrap())]);
    let command = resolve_command(
        &["tool".into(), "two words".into()],
        root.path(),
        &environment,
    )
    .unwrap();
    assert_eq!(Path::new(&command[0]), bin.join("tool"));
    assert_eq!(&command[1..], ["two words"]);
}

#[cfg(all(test, windows))]
#[test]
fn batch_build_uses_the_invoking_executable() {
    let root = tempfile::tempdir().unwrap();
    let script = root.path().join("build.cmd");
    std::fs::write(
        &script,
        "@if \"%~1\"==\"two words\" exit /b 7\r\n@exit /b 1\r\n",
    )
    .unwrap();
    let command = resolve_command(
        &[script.to_str().unwrap().into(), "two words".into()],
        root.path(),
        &BTreeMap::new(),
    )
    .unwrap();
    assert_eq!(Path::new(&command[0]), std::env::current_exe().unwrap());
    assert_eq!(command[1], "__source-command");
    assert_eq!(
        Path::new(&command[2]).canonicalize().unwrap(),
        script.canonicalize().unwrap()
    );
    assert_eq!(&command[3..], ["two words"]);
    let args: Vec<_> = command[1..].iter().map(std::ffi::OsString::from).collect();
    assert_eq!(run_batch_helper(&args), Some(7));
    assert_eq!(run_batch_helper(&args[..1]), Some(2));
    assert_eq!(run_batch_helper(&args[1..]), None);
}
