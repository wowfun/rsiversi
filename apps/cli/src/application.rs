#[cfg(any(target_os = "linux", windows))]
use super::standard_coding_tools;
use super::{
    ApplicationInvocation, ProfileCatalog, RsiError, boot, capture_standard_environment, launch,
};
#[cfg(any(target_os = "linux", windows))]
use futures_util::StreamExt as _;
use std::sync::Arc;

pub(super) fn print_help(invocation: &ApplicationInvocation) -> bool {
    if invocation
        .arguments
        .iter()
        .take_while(|argument| argument.to_str() != Some("--"))
        .any(|argument| matches!(argument.to_str(), Some("-h" | "--help")))
    {
        print!("{}", help(invocation.profile.as_str()));
        return true;
    }
    false
}

fn help(profile: &str) -> &'static str {
    match profile {
        "tui" => rsi_terminal::TUI_HELP,
        "cli" => rsi_terminal::CLI_HELP,
        "headless" => rsi_terminal::HEADLESS_HELP,
        "acp" => rsi_acp_app::HELP,
        "web" => rsi_serve::WEB_HELP,
        "serve" => rsi_serve::HELP,
        "desktop" => rsi_app_catalog::DESKTOP_HELP,
        "devices" => rsi_terminal::DEVICES_HELP,
        "inspector" => rsi_terminal::INSPECTOR_HELP,
        "addons" => rsi_terminal::NATIVE_ADDONS_HELP,
        _ => super::cli::RUN_HELP,
    }
}

pub(super) async fn run_application(invocation: Option<ApplicationInvocation>) -> u8 {
    match start(invocation).await {
        Ok(exit) => exit,
        Err(error) => report_error(&error),
    }
}

#[allow(clippy::too_many_lines)] // Keep activation, watch ownership and orderly retirement in one lifetime.
async fn start(invocation: Option<ApplicationInvocation>) -> rsi::Result<u8> {
    launch::maintain()?;
    let startup = launch::current()?;
    let paths = &startup.paths;
    let watch = startup.options.watch;
    let mut edits = if watch {
        LaunchWatch::arm(paths.config())
    } else {
        LaunchWatch::Poll
    };
    let mut configuration = Arc::new(startup.configuration()?);
    let mut invocation = match invocation {
        Some(command) => command,
        None => ApplicationInvocation {
            profile: configuration.default_application.clone(),
            arguments: Vec::new(),
        },
    };
    #[cfg(any(target_os = "linux", windows))]
    let mut sources = super::source_build::watch_sources(paths, &configuration, watch).await?;
    let result = loop {
        let profile = {
            let configuration = Arc::clone(&configuration);
            let catalog = ProfileCatalog::new(paths.clone(), rsi_app_catalog::metadata());
            let id = invocation.profile.clone();
            tokio::task::spawn_blocking(move || configuration.application_profile(&catalog, &id))
                .await
                .map_err(boot)??
        };
        #[cfg(any(target_os = "linux", windows))]
        let coding = standard_coding_tools()?;
        #[cfg(not(any(target_os = "linux", windows)))]
        let coding = None;
        let program = profile.program().map_err(boot)?.with_source_watch(watch);
        let mut composition = rsi::StandardComposition::new(
            paths.clone(),
            capture_standard_environment()?,
            coding,
            rsi_app_catalog::metadata(),
        )
        .with_standard_personal_directories()?
        .with_source_watch(watch);
        #[cfg(any(target_os = "linux", windows))]
        {
            composition =
                composition.with_host_launcher(Arc::new(super::host_cli::ProductHostLauncher));
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let configuration = Arc::clone(&configuration);
            let catalog = ProfileCatalog::new(paths.clone(), rsi_app_catalog::metadata());
            let service =
                tokio::task::spawn_blocking(move || configuration.service_profile(&catalog))
                    .await
                    .map_err(boot)??;
            composition = composition.with_launch_service(service);
        }
        let web = web_environment()?;
        #[cfg(any(target_os = "linux", windows))]
        let web = {
            let mut web = web;
            if watch {
                web.frontend = super::source_build::frontend(paths, &configuration)?;
            }
            web
        };
        let application = rsi::ApplicationComposition::new(
            composition,
            Arc::new(rsi_app_catalog::Catalog::new(web)),
            rsi::StandardAddonSet::default(),
        )
        .map_err(boot)?;
        let arguments = if watch {
            invocation.arguments.clone()
        } else {
            std::mem::take(&mut invocation.arguments)
        };
        let running = rsi::start_application(application, arguments, program).await?;
        #[cfg(target_os = "linux")]
        super::host_runtime::startup_memory::published();
        let lifetime = rsi_application::ApplicationLifetime::default().retain_background(watch);
        if !watch {
            drop(configuration);
            break lifetime.run(&running).await;
        }
        #[cfg(any(target_os = "linux", windows))]
        let observation = {
            let active = rsi_service_host::ServiceHostPaths::from_host_paths(paths)
                .and_then(|paths| paths.read_metadata());
            match active {
                Ok(None) => Ok(None),
                Ok(Some(owner)) => rsi::acquire_configuration_watch(&owner).await.map(Some),
                Err(error) => Err(boot(error)),
            }
        };
        #[cfg(any(target_os = "linux", windows))]
        let mut observation = match observation {
            Ok(observation) => observation,
            Err(error) => {
                running.shutdown().await;
                return Err(error);
            }
        };
        let run = lifetime.run(&running);
        tokio::pin!(run);
        let mut reconfigure = None;
        let result = tokio::select! {
            result = &mut run => Some(result),
            result = async {
                #[cfg(any(target_os = "linux", windows))]
                {
                    while let Some(publication) = sources.next().await {
                        match source_requires_restart(paths, &configuration, &invocation.profile, &publication?).await {
                            Ok(true) => return Ok::<(), RsiError>(()),
                            Ok(false) => {},
                            Err(error) => eprintln!("Application update rejected; current generation retained: {error}"),
                        }
                    }
                    Err(boot("source build Host disconnected"))
                }
                #[cfg(not(any(target_os = "linux", windows)))]
                { std::future::pending::<rsi::Result<()>>().await }
            } => {
                lifetime.request_stop();
                run.await.map_err(|error| RsiError::Run(error.to_string()))?;
                result?;
                None
            },
            next = changed_configuration(paths, &mut edits, &configuration, &invocation.profile) => {
                lifetime.request_stop();
                run.await.map_err(|error| RsiError::Run(error.to_string()))?;
                reconfigure = Some(next?);
                None
            },
            signal = tokio::signal::ctrl_c() => {
                lifetime.request_stop();
                let result = run.await;
                signal.map_err(|error| RsiError::Run(error.to_string()))?;
                Some(result)
            }
            () = async {
                #[cfg(any(target_os = "linux", windows))]
                if let Some(lease) = &mut observation {
                    lease.disconnected().await;
                    return;
                }
                std::future::pending::<()>().await;
            } => {
                lifetime.request_stop();
                run.await.map_err(|error| RsiError::Run(error.to_string()))?;
                return Err(RsiError::Run("Service Host disconnected during observation".into()));
            }
        };
        #[cfg(any(target_os = "linux", windows))]
        drop(observation);
        if let Some(result) = result {
            break result;
        }
        if let Some(next) = reconfigure {
            #[cfg(any(target_os = "linux", windows))]
            if next.sources != configuration.sources {
                drop(sources);
                sources = super::source_build::watch_sources(paths, &next, watch).await?;
            }
            configuration = Arc::new(next);
        }
        eprintln!("Application source changed; resolving the selected package again.");
    };
    result.map_err(|error| match error {
        rsi_application::ApplicationError::MissingEntry => boot(error),
        _ => RsiError::Run(error.to_string()),
    })
}

enum LaunchWatch {
    #[cfg(target_os = "linux")]
    File(tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>),
    Poll,
}

impl LaunchWatch {
    #[cfg(target_os = "linux")]
    fn arm(home: &std::path::Path) -> Self {
        use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
        use tokio::io::{Interest, unix::AsyncFd};

        let Ok(fd) = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC) else {
            return Self::Poll;
        };
        let mask = WatchFlags::ONESHOT
            | WatchFlags::DONT_FOLLOW
            | WatchFlags::ATTRIB
            | WatchFlags::CLOSE_WRITE
            | WatchFlags::MOVE_SELF
            | WatchFlags::DELETE_SELF;
        if inotify::add_watch(&fd, home.join(rsi::LAUNCH_FILE), mask).is_err() {
            return Self::Poll;
        }
        AsyncFd::with_interest(fd, Interest::READABLE).map_or(Self::Poll, Self::File)
    }

    #[cfg(not(target_os = "linux"))]
    fn arm(_: &std::path::Path) -> Self {
        Self::Poll
    }

    async fn wait(&self) {
        use std::time::Duration;
        match self {
            #[cfg(target_os = "linux")]
            Self::File(file) => {
                // A replaced parent or a remote write can bypass the watched inode.
                let _ = tokio::time::timeout(Duration::from_secs(30), file.readable()).await;
            }
            Self::Poll => tokio::time::sleep(Duration::from_millis(500)).await,
        }
    }
}

async fn changed_configuration(
    paths: &'static rsi_host::HostPaths,
    edits: &mut LaunchWatch,
    previous: &Arc<rsi::LaunchConfiguration>,
    application: &rsi::ApplicationProfileId,
) -> rsi::Result<rsi::LaunchConfiguration> {
    let mut last_error = None;
    loop {
        edits.wait().await;
        // Arm before reading. Keep the fired watch if a source update cancels this read.
        let previous = Arc::clone(previous);
        let application = application.clone();
        let (next, candidate) = tokio::task::spawn_blocking(move || {
            let mut next = LaunchWatch::arm(paths.config());
            let candidate = rsi::LaunchConfiguration::load(paths.config()).and_then(|candidate| {
                if candidate == *previous {
                    return Ok(None);
                }
                if candidate.service != previous.service {
                    return Err(RsiError::Boot(
                        "service selection changed; restart the Host and watch launcher explicitly"
                            .into(),
                    ));
                }
                let catalog = ProfileCatalog::new(paths.clone(), rsi_app_catalog::metadata());
                // A missing profile can be repaired without touching the launch file.
                candidate
                    .application_profile(&catalog, &application)
                    .and_then(|profile| profile.program().map_err(boot))
                    .inspect_err(|_| next = LaunchWatch::Poll)?;
                Ok(Some(candidate))
            });
            (next, candidate)
        })
        .await
        .map_err(boot)?;
        *edits = next;
        match candidate {
            Ok(Some(candidate)) => return Ok(candidate),
            Ok(None) => last_error = None,
            Err(error) => {
                let message = error.to_string();
                if last_error.as_ref() != Some(&message) {
                    eprintln!(
                        "Launch configuration update rejected; current configuration retained: {message}"
                    );
                    last_error = Some(message);
                }
            }
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
async fn source_requires_restart(
    paths: &rsi_host::HostPaths,
    configuration: &rsi::LaunchConfiguration,
    id: &rsi::ApplicationProfileId,
    package: &str,
) -> rsi::Result<bool> {
    let application = id.as_str();
    if package == "web" && matches!(application, "web" | "desktop") {
        let owner = rsi_service_host::ServiceHostPaths::from_host_paths(paths)
            .and_then(|paths| paths.read_metadata())
            .map_err(|e| RsiError::Run(e.to_string()))?
            .ok_or_else(|| RsiError::Run("Host stopped during source publication".into()))?;
        let reply = rsi_serve::request_listener(
            &owner,
            rsi_web_control::Command::Refresh {
                package: package.into(),
            },
        )
        .await
        .map_err(RsiError::Run)?
        .1;
        let rsi_web_control::Reply::Refreshed { restart_required } = reply else {
            return Err(RsiError::Run(
                "Host did not acknowledge source publication".into(),
            ));
        };
        if restart_required
            && application == "web"
            && configuration
                .sources
                .get("web")
                .is_none_or(|source| source.frontend.is_none())
        {
            rsi_serve::request_listener(&owner, rsi_web_control::Command::Stop {})
                .await
                .map_err(RsiError::Run)?;
        }
        return Ok(restart_required);
    }
    let selected = (application == "desktop" && package == "desktop")
        || matches!(configuration.applications.get(application), Some(rsi::LaunchProfile::Package { package:name,.. }) if name == package);
    if selected {
        let catalog = ProfileCatalog::new(paths.clone(), rsi_app_catalog::metadata());
        configuration
            .application_profile(&catalog, id)?
            .program()
            .map_err(|e| RsiError::Run(e.to_string()))?;
    }
    Ok(selected)
}

pub(super) fn report_error(error: &RsiError) -> u8 {
    eprintln!("error: {error}");
    error.exit_code()
}

pub(super) async fn web_control(stop: bool) -> u8 {
    let result = async {
        super::launch::maintain()?;
        let paths = rsi_service_host::ServiceHostPaths::from_host_paths(&super::launch::paths()?)
            .map_err(boot)?;
        let owner = paths.read_metadata().map_err(boot)?;
        let reply = if let Some(owner) = owner {
            if rsi_service_host::owner_process_is_current(&owner).map_err(boot)? {
                let command = if stop {
                    rsi_web_control::Command::Stop {}
                } else {
                    rsi_web_control::Command::Status {}
                };
                rsi_serve::request_listener(&owner, command)
                    .await
                    .map_err(RsiError::Boot)?
                    .1
            } else {
                rsi_web_control::Reply::Stopped {}
            }
        } else {
            rsi_web_control::Reply::Stopped {}
        };
        println!(
            "{}",
            rsi_counters::observe!(Serialization, serde_json::to_string(&reply)).map_err(boot)?
        );
        Ok::<(), RsiError>(())
    }
    .await;
    result.map_or_else(|error| report_error(&error), |()| 0)
}

pub(super) fn web_environment() -> rsi::Result<rsi_serve::WebLaunchEnvironment> {
    let executable = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|error| RsiError::Boot(format!("cannot locate executable: {error}")))?;
    let assets = executable.parent().map(|parent| parent.join("assets"));
    let ssh = ["SSH_CONNECTION", "SSH_TTY"]
        .into_iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    Ok(rsi_serve::WebLaunchEnvironment {
        frontend: None,
        assets,
        ssh,
        opener: Some(Arc::new(SystemBrowserOpener)),
    })
}

#[derive(Debug)]
struct SystemBrowserOpener;

#[async_trait::async_trait]
impl rsi_serve::BrowserOpener for SystemBrowserOpener {
    async fn open(&self, url: &str) -> Result<(), String> {
        let mut command = resolve_browser_opener().ok_or("browser opener unavailable")?;
        let environment = [
            "PATH",
            "HOME",
            "SystemRoot",
            "WINDIR",
            "USERPROFILE",
            "LOCALAPPDATA",
            "APPDATA",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XDG_RUNTIME_DIR",
            "DBUS_SESSION_BUS_ADDRESS",
            "XAUTHORITY",
            "WSL_INTEROP",
            "WSL_DISTRO_NAME",
            "WSLENV",
        ]
        .into_iter()
        .filter_map(|key| std::env::var_os(key).map(|value| (key, value)));
        command
            .arg(url)
            .env_clear()
            .envs(environment)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|_| "browser opener unavailable".to_owned())?;
        match tokio::time::timeout(std::time::Duration::from_secs(5), child.wait()).await {
            Ok(Ok(status)) if status.success() => Ok(()),
            _ => {
                let _ = child.kill().await;
                Err("browser opener failed or timed out".into())
            }
        }
    }
}

fn is_executable_file(path: &std::path::Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn find_in_path_env(program: &str, path_var: &std::ffi::OsStr) -> Option<std::path::PathBuf> {
    for dir in std::env::split_paths(path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(program);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn find_in_path(program: &str) -> Option<std::path::PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    find_in_path_env(program, &path_var)
}

fn is_wsl() -> bool {
    if cfg!(windows) {
        return false;
    }
    std::env::var_os("WSL_INTEROP").is_some()
        || std::env::var_os("WSL_DISTRO_NAME").is_some()
        || std::path::Path::new("/proc/sys/fs/binfmt_misc/WSLInterop").exists()
        || std::fs::read_to_string("/proc/version")
            .is_ok_and(|version| version.to_ascii_lowercase().contains("microsoft"))
}

fn resolve_browser_opener() -> Option<tokio::process::Command> {
    use tokio::process::Command;
    let handler = "url.dll,FileProtocolHandler";
    if cfg!(windows) {
        let system = std::path::PathBuf::from(std::env::var_os("SystemRoot")?);
        let mut command = Command::new(system.join("System32/rundll32.exe"));
        command.arg(handler);
        return Some(command);
    }
    if is_wsl() {
        let rundll32 = find_in_path("rundll32.exe").or_else(|| {
            let fallback = std::path::PathBuf::from("/mnt/c/Windows/System32/rundll32.exe");
            is_executable_file(&fallback).then_some(fallback)
        });
        if let Some(rundll32) = rundll32 {
            let mut command = Command::new(&rundll32);
            // Windows interop programs cannot inherit a Linux/UNC working directory.
            if let Some(dir) = rundll32.parent() {
                command.current_dir(dir);
            }
            command.arg(handler);
            return Some(command);
        }
        if let Some(wslview) = find_in_path("wslview") {
            return Some(Command::new(wslview));
        }
    }
    Some(Command::new("xdg-open"))
}

#[cfg(all(test, unix))]
mod opener_tests {
    use super::find_in_path_env;
    use std::ffi::OsString;

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn browser_handoff_resolves_on_demand_and_scrubs_environment() {
        use std::os::unix::fs::PermissionsExt as _;

        // Keep PATH and WSL detection private to this test process.
        if std::env::var_os("RSI_OPENER_TEST_CHILD").is_none() {
            let root = tempfile::tempdir().unwrap();
            let early = root.path().join("first");
            let late = root.path().join("fallback");
            std::fs::create_dir(&early).unwrap();
            std::fs::create_dir(&late).unwrap();
            let fallback = late.join("rundll32.exe");
            std::fs::write(&fallback, "#!/bin/sh\nexit 1\n").unwrap();
            std::fs::set_permissions(fallback, std::fs::Permissions::from_mode(0o700)).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("browser_handoff_resolves_on_demand_and_scrubs_environment")
                .env_clear()
                .env("PATH", std::env::join_paths([&early, &late]).unwrap())
                .env("WSL_DISTRO_NAME", "fixture")
                .env("RSI_OPENER_TEST_CHILD", "1")
                .current_dir(root.path())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let launch = super::web_environment().unwrap();
        let opener = std::path::Path::new("first/rundll32.exe");
        std::fs::write(
            opener,
            r#"#!/bin/sh
test "${RSI_OPENER_TEST_CHILD-unset}" = unset &&
test "$WSL_DISTRO_NAME" = fixture &&
test "${PWD##*/}" = first &&
test "$#" -eq 2 &&
test "$1" = url.dll,FileProtocolHandler &&
test "$2" = 'http://127.0.0.1/#rsi-launch=fixture&test'
"#,
        )
        .unwrap();
        std::fs::set_permissions(opener, std::fs::Permissions::from_mode(0o700)).unwrap();
        launch
            .opener
            .unwrap()
            .open("http://127.0.0.1/#rsi-launch=fixture&test")
            .await
            .unwrap();
    }

    #[test]
    fn find_in_path_skips_empty_entries_and_non_executable_files() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let non_exec_dir = dir.path().join("first");
        let exec_dir = dir.path().join("second");
        std::fs::create_dir_all(&non_exec_dir).unwrap();
        std::fs::create_dir_all(&exec_dir).unwrap();
        let non_exec = non_exec_dir.join("probe-bin");
        let exec = exec_dir.join("probe-bin");
        std::fs::write(&non_exec, b"not executable").unwrap();
        std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::write(&exec, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exec, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut path = OsString::from(":");
        path.push(&non_exec_dir);
        path.push(":");
        path.push(&exec_dir);
        assert_eq!(find_in_path_env("probe-bin", &path), Some(exec));
    }
}
